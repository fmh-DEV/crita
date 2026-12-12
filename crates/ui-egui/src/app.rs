//! CritaApp — the refined shell.
//!
//! The dock is craft's (ADR-0007): `panels` names the panels and builds
//! the CSP Studio Mode layout; the `DockArea` renders it as a pure view
//! and returns actions, applied through `panels::apply` — the single
//! mutation path. Painting goes through `crita-brush-engine` (a `PaintOp`
//! per stroke); the canvas widget owns the texture and dirty-rect upload.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft::behavior::dock::{Action, Workspace};
use craft::behavior::kurbo::{Point, Size};
use craft::behavior::CanvasView;
use craft::host::target::{Backend, ShellInfo};
use craft::ui::canvas::{
    tool_pass, Canvas, CanvasTool, NavigationOptions, PasteboardColor, RasterDisplay, ToolAction,
    ToolContext, ToolHost, ToolPath, ToolPointer,
};
use craft::ui::contract::{Bind, BodyCx, Show as _, ShowContainer as _, Tracked};
use craft::ui::docking::{DockConfig, DockPanels};
use craft::ui::fonts::{I18nScripts, UiFonts};
use craft::ui::patterns::dock::DockArea;
use craft::ui::runtime::env::RootEnv;
use craft::ui::runtime::frame::FrameInput;
use craft::ui::runtime::{InstallError, InstallSpec};
use craft::ui::shell::embed::{self, CloseDecision};
use craft::window::system::SystemWindows;
use crita_brush_engine::{
    factory_for, registry, Image, PaintOp, PenSample, PixelBrush, PixelBrushParams, Rgba,
    Stabilization, StrokeCommand, StrokeSample, StrokeSession, Surface, TipType,
};
use crita_engine::{Journal, ToolState};
use crita_input::TabletSample;
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::canvas::{CanvasDamage, CanvasSource, DirtyRect};
use crate::color_panel::ColorPanelCtx;
use crate::panels::{self, Specs, BRUSH_EDITOR, CANVAS, COLOR, TOOLS, TOOL_GROUP, TOOL_SETTINGS};
use craft::theme::Srgba;
use craft::ui::runtime::env::Label;

/// Starting swatches for the color panel (trabalho de ilustração).
const PALETTE: [[f32; 3]; 16] = [
    [0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0],
    [0.55, 0.55, 0.55],
    [0.85, 0.15, 0.15],
    [0.95, 0.55, 0.10],
    [0.95, 0.85, 0.15],
    [0.15, 0.65, 0.30],
    [0.10, 0.45, 0.80],
    [0.30, 0.18, 0.55],
    [0.75, 0.25, 0.55],
    [0.55, 0.35, 0.20],
    [0.90, 0.70, 0.55],
    [0.25, 0.60, 0.65],
    [0.45, 0.70, 0.30],
    [0.20, 0.20, 0.23],
    [0.98, 0.95, 0.85],
];

/// A4 document size at a print dpi: the canvas buffer is the physical document
/// (A4 = 210×297 mm), so 300 dpi = 2480×3508 px etc. The sheet aspect is A4
/// (portrait). `dpi` also drives the print intent; the on-screen `pixels_per_point`
/// stays a separate display factor (`device_scale`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DocPreset {
    /// A4 portrait at 300 dpi: 2480×3508 px (~139 MB f32 buffer).
    #[default]
    A4_300,
    /// A4 portrait at 450 dpi: 3721×5262 px (~313 MB f32 buffer).
    A4_450,
    /// A4 portrait at 600 dpi: 4961×7016 px (~557 MB f32 buffer).
    A4_600,
}

impl DocPreset {
    pub const ALL: [DocPreset; 3] = [DocPreset::A4_300, DocPreset::A4_450, DocPreset::A4_600];
    /// Physical document size in pixels (A4 = 8.27×11.69 in).
    pub fn size(self) -> (usize, usize) {
        match self {
            // 210 mm = 8.2677 in; 297 mm = 11.6929 in.
            DocPreset::A4_300 => (2480, 3508),
            DocPreset::A4_450 => (3721, 5262),
            DocPreset::A4_600 => (4961, 7016),
        }
    }
    pub fn dpi(self) -> u32 {
        match self {
            DocPreset::A4_300 => 300,
            DocPreset::A4_450 => 450,
            DocPreset::A4_600 => 600,
        }
    }
    pub fn label(self) -> String {
        let (w, h) = self.size();
        format!("A4 {} dpi ({}×{})", self.dpi(), w, h)
    }
}

/// Tools in the left toolbar. The comic production set grows over time
/// (pen, pencil, decoration rulers, panel tools).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Brush,
    Eyedropper,
    Eraser,
    Fill,
    Select,
}

impl Tool {
    const ALL: [(Tool, &'static str); 5] = [
        (Tool::Brush, "B"),
        (Tool::Eyedropper, "I"),
        (Tool::Eraser, "E"),
        (Tool::Fill, "G"),
        (Tool::Select, "S"),
    ];
}

/// The last finished stroke kept editable on the canvas (live preview).
///
/// `baseline` is the canvas state *before* this stroke (shared with the
/// `undo_stack` entry via `Rc`, so it costs no extra full-buffer copy). To
/// re-render: copy `baseline` back into the canvas, then replay `points` with
/// the CURRENT brush — deterministic, the same path as undo/`paint.stroke`.
/// `command.brush` is deliberately not stored: the live preview always uses
/// the current tool brush so parameter edits (size, colour, curves...) show up.
struct LiveStroke {
    baseline: Rc<Vec<Rgba>>,
    points: Vec<StrokeSample>,
}

pub struct CritaApp {
    /// The live dock workspace; changes only through `panels::apply`.
    dock: Arc<Workspace<String>>,
    /// Panel specs, kept across frames (the dock reads them every pass).
    specs: Arc<Tracked<Specs>>,
    tool: Tool,
    /// `paintopid` of the engine selected in the tool group panel.
    /// Tool state owned by the core: engine, brush preset and smoothing.
    tools: ToolState,
    /// Command journal (`tools.setBrush`, `paint.stroke`).
    journal: Journal,

    /// Physical scale factor (Retina/HiDPI): canvas dimensions are multiplied
    /// by this, pointer coordinates are divided by it (golden rule 3: the
    /// brush engine works in physical pixels so anti-aliasing stays sharp).
    pixels_per_point: f32,
    /// Display scale the canvas buffer was rasterized at. Kept equal to the
    /// live `pixels_per_point`; when the display factor changes (window moved
    /// to another monitor, or the CreationContext reported a provisional 1.0
    /// before the real 2.0 arrives) the buffer is resampled and rebuilt at the
    /// new factor so it is never upscaled blocky on screen.
    canvas_scale: f32,
    canvas: Image,
    /// Document size preset (A4 at 300/450/600 dpi). Changing it rebuilds the
    /// canvas at the new physical size.
    doc: DocPreset,
    /// The craft canvas view (fit/zoom/pan are craft's, ADR-0016/0018).
    canvas_view: CanvasView,
    /// Dirty tracking/revision the craft `RasterSource` reads.
    canvas_damage: CanvasDamage,
    /// Box window (physical px) each display texel is averaged over when the
    /// view minifies, so a bilinear-minified sample reads an area average
    /// instead of a single texel and the AA ramp survives. `1` = off.
    prefilter: u32,
    /// Active stroke: path filter + paint op (created per stroke, like Krita).
    stroke: Option<StrokeSession>,
    /// Wall-clock instant of the last Airbrush tick, for the per-frame `dt`
    /// fed to the engine (Airbrush dabs by time). Reset each stroke start.
    airbrush_clock: Option<Instant>,
    /// Last raw input, for the normalized drawing speed the filter takes.
    last_input: Option<(f32, f32, f64)>,
    /// Raw samples of the active stroke: the `paint.stroke` command record.
    stroke_points: Vec<StrokeSample>,
    /// Physical brush captured at stroke start, recorded into the
    /// `StrokeCommand` so replay reproduces the same dabs (DPI-independent).
    stroke_brush: Option<PixelBrushParams>,
    last_pos: Option<(f32, f32)>,
    /// Last sample emitted this stroke: reused when the tablet feed blinks
    /// (pen lift, proximity hiccup) so a dab never jumps to full pressure.
    stroke_sample: Option<PenSample>,
    shot_done: bool,
    /// Undo snapshots. Shared via `Rc` so the live-preview baseline (the same
    /// pre-stroke buffer) is not duplicated in memory.
    undo_stack: Vec<Rc<Vec<Rgba>>>,
    /// The last finished stroke, kept "live": editing a brush parameter
    /// re-renders it in place on the canvas (restore `baseline`, replay with the
    /// current brush). A new stroke freezes this one (it stays baked into the
    /// canvas) and takes over as the live stroke. `baseline` is an `Rc` shared
    /// with the matching `undo_stack` entry — no extra full-buffer copy.
    live_stroke: Option<LiveStroke>,
    /// The paint colour the current live stroke was last rendered with. Used to
    /// detect a colour change (from the colour wheel) and re-render, since the
    /// colour is not part of `tools.brush`.
    live_render_for_color: Option<Srgba>,
    /// Latest tablet feed sample (Some = pen in use, None = mouse).
    tablet: Rc<RefCell<Option<TabletSample>>>,
    /// Keeps the AppKit monitor installed (macOS; None on failure — the
    /// pen paints as a mouse).
    #[cfg(target_os = "macos")]
    _tablet_monitor: Option<crita_input::macos::Monitor>,
    /// Working color (foreground) and the craft Color panel's settings
    /// (ADR-0009; craft-color-ui).
    brush_color: Srgba,
    color_ctx: ColorPanelCtx,
    /// Swatches shown under the panel and the colours used by recent strokes.
    palette: Vec<(Label, Srgba)>,
    color_history: Vec<Srgba>,
    pressure_sim: f32,
    /// Curve options shared by the tool settings, brush editor and strokes.
    brush_editor: BrushEditor,
    /// Who draws the window frame, decided once at startup (craft-window).
    frame: crate::window::Frame,
    /// The macOS menu bar driver, polled each frame.
    #[cfg(target_os = "macos")]
    native_menu: Option<craft::menu::NativeMenu>,
    /// Interface language preference (`auto` or a code) and its resolution.
    language: String,
    lang: craft::i18n::Lang,
    /// The craft framework's host, rebuilt when the language changes.
    host: Arc<craft::host::Host>,
    line_ms_sum: f32,
    line_ms_worst: f32,
    line_n: u32,
    stats: String,
    stats_since: Instant,
}

impl CritaApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        Self::with_decision(cc, crate::window::decide())
    }

    /// Builds the shell with the frame decided by the caller, so `main` can
    /// apply the same frame to the viewport it opens.
    pub fn with_decision(cc: &eframe::CreationContext, decision: crate::window::Decision) -> Self {
        // The craft runtime owns theming, fonts and the dock's window
        // system (ADR-0007). Installed once, at creation.
        let frame = decision.frame.clone();
        let spec = InstallSpec::new(
            ShellInfo::default().backend(Backend::from_env()),
            Arc::new(SystemWindows),
        )
        .frame(decision);
        match embed::install(&cc.egui_ctx, spec, &UiFonts::new(&I18nScripts)) {
            Ok(_) | Err(InstallError::AlreadyInstalled) => {}
            Err(e) => eprintln!("craft runtime: {e}"),
        }
        #[cfg(target_os = "macos")]
        let native_menu = crate::window::install_menu(&cc.egui_ctx);
        let language = "auto".to_string();
        let lang = crate::i18n::lang_from_pref(&language);
        crate::i18n::set_current(lang);
        let host = crate::i18n::build_host(lang);
        let pixels_per_point = cc.egui_ctx.pixels_per_point();
        let doc = DocPreset::default();
        let (canvas_w, canvas_h) = doc.size();
        let canvas = Image::new(canvas_w, canvas_h, Rgba::TRANSPARENT);
        let canvas_view = CanvasView::new(
            egui::Rect::NOTHING,
            Point::new(canvas_w as f64 * 0.5, canvas_h as f64 * 0.5),
            // Document = physical buffer. At 100% one physical pixel is one
            // device pixel; the first fit keeps the sheet at the same logical
            // size on screen (it divides by `pixels_per_point`).
            CanvasView::points_per_unit(1.0, pixels_per_point),
        );
        // Tablet monitor beside winit (ADR-0003): position comes from
        // egui; pressure/tilt/rotation/eraser come from this feed.
        let tablet = Rc::new(RefCell::new(None));
        #[cfg(target_os = "macos")]
        let monitor = {
            let feed = tablet.clone();
            match crita_input::macos::Monitor::install(move |s| *feed.borrow_mut() = s) {
                Ok(m) => Some(m),
                Err(e) => {
                    eprintln!("tablet: {e} (pen paints as mouse)");
                    None
                }
            }
        };
        let tools = ToolState::default();
        let mut brush_editor = BrushEditor::default();
        brush_editor.opts = tools.brush.clone();
        Self {
            dock: panels::csp_default(),
            specs: Arc::new(Tracked::new(Specs)),
            tool: Tool::Brush,
            tools,
            journal: Journal::default(),
            pixels_per_point,
            doc,
            canvas_scale: pixels_per_point,
            canvas,
            canvas_view,
            canvas_damage: CanvasDamage::new(),
            prefilter: 1,
            stroke: None,
            airbrush_clock: None,
            last_input: None,
            stroke_points: Vec::new(),
            stroke_brush: None,
            last_pos: None,
            stroke_sample: None,
            shot_done: false,
            undo_stack: Vec::new(),
            live_stroke: None,
            live_render_for_color: None,
            tablet,
            #[cfg(target_os = "macos")]
            _tablet_monitor: monitor,
            brush_color: Srgba::rgb(0.078, 0.078, 0.102),
            color_ctx: ColorPanelCtx::default(),
            palette: PALETTE
                .iter()
                .map(|c| {
                    let color = Srgba::rgb(c[0], c[1], c[2]);
                    (Label::from(color.to_hex()), color)
                })
                .collect(),
            color_history: Vec::new(),
            pressure_sim: 100.0,
            brush_editor,
            frame,
            #[cfg(target_os = "macos")]
            native_menu,
            language,
            lang,
            host,
            line_ms_sum: 0.0,
            line_ms_worst: 0.0,
            line_n: 0,
            stats: "paint with the mouse or the pen".to_string(),
            stats_since: Instant::now(),
        }
    }

    /// Brush diameter in document pixels. The canvas buffer IS the physical
    /// document (A4 at 300/450/600 dpi), so the brush `size` is already in
    /// document px — it is NOT multiplied by `pixels_per_point` (that is the
    /// on-screen display factor, fed to the engine as `device_scale` for the
    /// dab's AA width).
    fn physical_brush_size(&self) -> f32 {
        self.tools.brush.size
    }

    /// Size of the physical backing buffer; dirty rects are tracked in these
    /// and craft's document is this size (100 % = one physical px per device
    /// px, so the view's framing and zoom stay exact).
    fn physical_size(&self) -> [usize; 2] {
        [self.canvas.width, self.canvas.height]
    }

    /// Window, in physical pixels, each display texel is averaged over when the
    /// view minifies. `1` at 100 % or zoomed in. Derived from device pixels per
    /// physical pixel (`p = zoom × ppp`): when `p < 1` one device pixel spans
    /// `1/p` physical pixels, so a window of that size makes a bilinear sample
    /// read a local area average — the AA ramp survives instead of collapsing
    /// into a 1 px step. The document stays physical; only the sampled
    /// texture is low-passed.
    ///
    /// Takes the zoom of the pass being drawn (after craft applies a fit or a
    /// zoom command) so the prefilter reflects the current view in the same
    /// frame, with no one-frame stale (sharp) render.
    fn update_prefilter(&mut self, zoom: f64) {
        let p = zoom * f64::from(self.pixels_per_point.max(1.0));
        let desired = if p.is_finite() && p > 0.0 && p < 1.0 {
            // One device pixel spans `1/p` physical px; average over that.
            ((1.0 / p).round() as u32).clamp(2, 16)
        } else {
            1
        };
        if desired != self.prefilter {
            self.prefilter = desired;
            // The sampled pixels change: re-read the whole texture once.
            self.canvas_damage.mark_all(self.physical_size());
        }
    }

    /// Padding for the dirty rectangle of a segment: the brush radius plus
    /// the extra extent a non-circular tip can reach when rotated. A rotated
    /// rectangle protrudes up to `radius·√2` from its center; uploading only
    /// `radius` clipped its corners and left the outer edge of curves broken.
    fn dirty_radius(&self) -> f32 {
        let radius = self.physical_brush_size() * 0.5;
        if self.tools.engine_id == "defaultbrush" {
            self.brush_editor
                .opts
                .tip
                .max_alpha_half_extent(radius, self.brush_editor.opts.rotation_option.is_checked)
        } else {
            radius
        }
    }

    /// Keeps the canvas buffer at the display's physical resolution. When the
    /// live `pixels_per_point` differs from the factor the buffer was built
    /// at, the existing painting is resampled (bilinear) to the new physical
    /// size and the texture is re-uploaded — so a buffer created before the
    /// real scale factor was known is never shown upscaled (which is what
    /// made large strokes look blocky). No-op when the scale is unchanged.
    fn sync_canvas_scale(&mut self, ctx: &egui::Context) {
        // The canvas buffer is the PHYSICAL document (A4 at its dpi), so the
        // display scale factor no longer resizes it — `pixels_per_point` only
        // feeds `device_scale` (the dab's AA width in device px) and the
        // display zoom. We just track the live factor; the buffer is untouched.
        let pp = ctx.pixels_per_point();
        if (pp - self.canvas_scale).abs() <= 1e-3 || pp <= 0.0 {
            return;
        }
        self.pixels_per_point = pp;
        self.canvas_scale = pp;
        // AA width depends on device px: re-read the texture once so the edges
        // stay sharp when the monitor's scale factor changes.
        self.prefilter = 1;
        self.canvas_damage.mark_all(self.physical_size());
    }

    /// Rebuilds the canvas for a new document preset (A4 300/450/600 dpi),
    /// clearing undo (old snapshots were a different size).
    fn set_document(&mut self, preset: DocPreset) {
        let (w, h) = preset.size();
        self.doc = preset;
        self.canvas = Image::new(w.max(1), h.max(1), Rgba::TRANSPARENT);
        self.undo_stack.clear();
        self.stroke = None;
        self.live_stroke = None;
        self.last_pos = None;
        self.stroke_sample = None;
        self.canvas_damage.mark_all(self.physical_size());
        self.canvas_view = CanvasView::new(
            egui::Rect::NOTHING,
            Point::new(w as f64 * 0.5, h as f64 * 0.5),
            CanvasView::points_per_unit(1.0, self.pixels_per_point.max(1.0)),
        );
    }

    /// Typed configuration per engine (the brush editor knows which engine
    /// it edits, like Krita's option widgets — ADR-0006, item 2). Engines
    /// without an editor in the shell yet get factory defaults.
    fn current_brush(&self) -> Box<dyn PaintOp> {
        if self.tools.engine_id != "defaultbrush" {
            return factory_for(&self.tools.engine_id)
                .map(|f| (f.create)())
                .unwrap_or_else(|| Box::new(PixelBrush::new(PixelBrushParams::default())));
        }
        Box::new(PixelBrush::new(self.physical_brush_params()))
    }

    /// The brush exactly as the canvas paints with it: physical size,
    /// `device_scale` = DPI, foreground/background colours, auto-mix and the
    /// stabilization in physical units. Used both to build the live paint op
    /// and to record `StrokeCommand.brush`, so a replay reproduces the same
    /// dabs on any DPI (logical vs physical divergence was the replay bug).
    fn physical_brush_params(&self) -> PixelBrushParams {
        let mut params = self.tools.brush.clone();
        params.size = self.physical_brush_size();
        // The canvas buffer IS the physical document (A4 at its dpi), so one
        // buffer pixel is one document pixel: `device_scale = 1` keeps the
        // dab's AA at 1 document px (same AA/brush ratio as before, without a
        // spurious 2x from the old doc×ppp buffer convention).
        params.device_scale = 1.0;
        params.color = Rgba {
            r: self.brush_color.r,
            g: self.brush_color.g,
            b: self.brush_color.b,
            a: 1.0,
        };
        // "Transparent color": the brush erases (destination-out) instead of
        // painting; the active colour is ignored while it is set.
        if self.color_ctx.no_color() {
            params.color_dynamics.painting_mode = crita_brush_engine::PaintingMode::Erase;
        }
        // Background colour feeds Mix/Gradient sources in Color dynamics.
        let bg = self.color_ctx.background();
        params.background = Rgba {
            r: bg.r,
            g: bg.g,
            b: bg.b,
            a: 1.0,
        };
        // Stabilization in physical units (the replay must not re-scale).
        params.stabilization = self.physical_smoothing();
        params
    }

    fn sample(&self, cx: f32, cy: f32) -> PenSample {
        // A tablet reading is the pen, even at pressure 0 (proximity); the
        // fallback to the simulated pressure is only for a mouse (feed None).
        let (mut s, fallback) = match *self.tablet.borrow() {
            Some(t) => (
                PenSample {
                    pos: (cx, cy),
                    pressure: t.pressure,
                    tilt: t.tilt,
                    rotation: t.rotation,
                    tangential_pressure: 0.0,
                    perspective: 1.0,
                    time_ms: 0.0, // set by StrokeSample::new from the pass time
                    tip_type: if t.eraser {
                        TipType::Eraser
                    } else {
                        TipType::Pen
                    },
                },
                false,
            ),
            None => (
                PenSample {
                    pressure: self.pressure_sim / 100.0,
                    ..PenSample::mouse(cx, cy)
                },
                true,
            ),
        };
        // Mid-stroke, a feed hiccup (proximity lost, pen lift) falls back to
        // the mouse pressure; keep the last pen pressure instead so it never
        // stamps a full-size dab.
        if fallback && self.stroke.is_some() {
            if let Some(prev) = self.stroke_sample {
                s.pressure = prev.pressure;
                s.tilt = prev.tilt;
                s.rotation = prev.rotation;
                s.tip_type = prev.tip_type;
            }
        }
        s
    }

    /// Eyedropper tool: copies the visible canvas colour under `pos` (the
    /// canvas is shown over white, so transparent paper reads as white).
    fn pick_at(&mut self, pos: (f32, f32)) {
        let x = pos.0.floor();
        let y = pos.1.floor();
        if x < 0.0 || y < 0.0 || x >= self.canvas.width as f32 || y >= self.canvas.height as f32 {
            return;
        }
        let px = self.canvas.get(x as usize, y as usize);
        let over = |v: f32| (v * px.a + (1.0 - px.a)).clamp(0.0, 1.0);
        self.brush_color = Srgba {
            r: over(px.r),
            g: over(px.g),
            b: over(px.b),
            a: 1.0,
        };
    }

    fn snapshot(&mut self) {
        self.undo_stack.push(Rc::new(self.canvas.data.clone()));
        if self.undo_stack.len() > 8 {
            self.undo_stack.remove(0);
        }
    }

    fn tick_stats(&mut self, ctx: &egui::Context) {
        if self.stats_since.elapsed() >= Duration::from_millis(500) {
            let avg = if self.line_n > 0 {
                self.line_ms_sum / self.line_n as f32
            } else {
                0.0
            };
            self.stats = format!(
                "engine: avg {:.2} ms/line | worst {:.2} ms | n={} | undo: {}",
                avg,
                self.line_ms_worst,
                self.line_n,
                self.undo_stack.len()
            );
            self.line_ms_sum = 0.0;
            self.line_ms_worst = 0.0;
            self.line_n = 0;
            self.stats_since = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        // macOS integrated frame: the native title bar is hidden (full-size
        // content view), so the app's bar IS the title bar. It has to be a
        // window-drag region: drag to move, double-click to maximize/restore.
        // (The previous code only sent StartDrag on the panel's own
        // `drag_started`, which never fired for a drag over the bar's widgets,
        // so the window could not be moved or maximized.)
        let inset = match &self.frame {
            crate::window::Frame::Inset(inset) => Some(*inset),
            _ => None,
        };
        let is_inset = inset.is_some();
        let panel = egui::Panel::top("top_bar").show(ui, |ui| {
            let bar_rect = ui.max_rect();
            // A window-drag surface over the whole bar, registered BEFORE the
            // widgets: egui picks the last (topmost) hit, so the menus and
            // buttons drawn afterwards win the pointer where they sit, and the
            // bar only sees the empty area (icon, title spacing).
            let drag = ui.interact(
                bar_rect,
                ui.scope_id().with("titlebar_drag"),
                egui::Sense::click_and_drag(),
            );
            ui.horizontal(|ui| {
                if let Some(inset) = &inset {
                    ui.add_space(inset.leading);
                }
                ui.strong("Crita");
                ui.separator();
                ui.menu_button(crate::i18n::t("Window"), |ui| {
                    for (id, label) in panels::ALL {
                        if id == CANVAS {
                            continue;
                        }
                        let shown = self.dock.layout().contains(&id.to_string());
                        if ui.selectable_label(shown, crate::i18n::t(label)).clicked() {
                            let action = if shown {
                                Action::close(id.to_string())
                            } else {
                                Action::open(id.to_string(), None)
                            };
                            if let Err(e) = panels::apply(&mut self.dock, vec![action]) {
                                eprintln!("dock: {e}");
                            }
                            ui.close();
                        }
                    }
                });
                ui.separator();
                ui.menu_button(crate::i18n::t("Language"), |ui| {
                    for (lang, name) in crate::i18n::languages() {
                        let selected = lang == self.lang;
                        if ui.selectable_label(selected, &name).clicked() {
                            self.language = crate::i18n::code(lang).to_string();
                            ui.close();
                        }
                    }
                });
            });
            if is_inset {
                if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let maximized = ui.ctx().input(|i| i.viewport().maximized).unwrap_or(false);
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
            }
        });
        let _ = panel;
    }

    /// Color panel: composited craft pieces (ADRs 0009) — persistent wheel,
    /// channel rows and swatch palette.
    fn color_panel(&mut self, ui: &mut egui::Ui) {
        self.color_ctx.show(
            ui,
            &mut self.brush_color,
            &self.palette,
            &self.color_history,
        );
    }

    fn brush_editor_panel(&mut self, ui: &mut egui::Ui) {
        // The preview strip is a logical-space thumbnail (1 px ≈ 1 point), so
        // it keeps the logical `brush_size`; the real canvas below paints in
        // physical pixels via `physical_brush_size`.
        let mut preview = self.brush_editor.opts.clone();
        preview.color = Rgba {
            r: self.brush_color.r,
            g: self.brush_color.g,
            b: self.brush_color.b,
            a: 1.0,
        };
        self.brush_editor.show(ui, &preview);
    }

    fn tools_panel(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            for (tool, label) in Tool::ALL {
                if ui.selectable_label(self.tool == tool, label).clicked() {
                    self.tool = tool;
                }
            }
        });
    }

    fn tool_group_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.label(crate::i18n::t("Brushes"));
        ui.separator();
        for factory in registry() {
            if ui
                .selectable_label(self.tools.engine_id == factory.id, factory.name)
                .clicked()
            {
                self.tools.engine_id = factory.id.to_string();
            }
        }
    }

    fn tool_settings_panel(&mut self, ui: &mut egui::Ui) {
        if self.tools.engine_id != "defaultbrush" {
            ui.label(crate::i18n::t("No editable parameters for this engine yet"));
            return;
        }
        ui.add_space(4.0);
        ui.label(crate::i18n::t("Tool Settings"));
        ui.separator();
        // CSP flow: Advanced Tool Settings marks options with an eye; those
        // appear here, in a fixed order, as compact controls.
        use crate::brush_editor::OptionId;
        let mut opt_changed = false;
        for id in OptionId::ALL {
            if !self.brush_editor.exposed[id.index()] {
                continue;
            }
            match id {
                OptionId::Size => {
                    ui.add(
                        egui::Slider::new(&mut self.brush_editor.opts.size, 2.0..=120.0)
                            .text(crate::i18n::t("Brush size")),
                    );
                }
                OptionId::Opacity => {
                    let mut v = self.brush_editor.opts.opacity * 100.0;
                    if ui
                        .add(
                            egui::Slider::new(&mut v, 1.0..=100.0)
                                .text(crate::i18n::t("Opacity %")),
                        )
                        .changed()
                    {
                        self.brush_editor.opts.opacity = f64::from(v / 100.0) as f32;
                    }
                }
                OptionId::Flow => {
                    let mut v = (self.brush_editor.opts.flow_option.strength * 100.0) as f32;
                    if ui
                        .add(egui::Slider::new(&mut v, 1.0..=100.0).text(crate::i18n::t("Flow %")))
                        .changed()
                    {
                        self.brush_editor.opts.flow_option.strength = f64::from(v / 100.0);
                    }
                }
                OptionId::Spacing => {
                    // Same unit as the Brush Tip field and Krita: a decimal
                    // fraction of the diameter (0.02 = 2 %, 1.00 = 100 %).
                    // Non-linear bar (see brush_editor::spacing_slider).
                    crate::brush_editor::spacing_slider(
                        ui,
                        &mut self.brush_editor.opts.spacing,
                        &crate::i18n::t("Spacing"),
                    );
                }
                OptionId::Rotation => {
                    let mut deg = self.brush_editor.opts.tip.angle.to_degrees();
                    if ui
                        .add(
                            egui::Slider::new(&mut deg, -180.0..=180.0)
                                .text(crate::i18n::t("Angle °")),
                        )
                        .changed()
                    {
                        self.brush_editor.opts.tip.angle = deg.to_radians();
                        opt_changed = true;
                    }
                }
                OptionId::Ratio => {
                    let mut v = self.brush_editor.opts.ratio_option.strength as f32;
                    if ui
                        .add(egui::Slider::new(&mut v, 0.0..=1.0).text(crate::i18n::t("Ratio")))
                        .changed()
                    {
                        self.brush_editor.opts.ratio_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Softness => {
                    let mut v = self.brush_editor.opts.softness_option.strength as f32;
                    if ui
                        .add(egui::Slider::new(&mut v, 0.0..=1.0).text(crate::i18n::t("Softness")))
                        .changed()
                    {
                        self.brush_editor.opts.softness_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Sharpness => {
                    let mut v = self.brush_editor.opts.sharpness_option.strength as f32;
                    if ui
                        .add(egui::Slider::new(&mut v, 0.0..=1.0).text(crate::i18n::t("Sharpness")))
                        .changed()
                    {
                        self.brush_editor.opts.sharpness_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Scatter => {
                    let mut v = self.brush_editor.opts.scatter_option.strength as f32;
                    if ui
                        .add(egui::Slider::new(&mut v, 0.0..=5.0).text(crate::i18n::t("Scatter")))
                        .changed()
                    {
                        self.brush_editor.opts.scatter_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Mirror => {
                    ui.horizontal(|ui| {
                        ui.label(crate::i18n::t("Mirror"));
                        opt_changed |= ui
                            .checkbox(
                                &mut self.brush_editor.opts.mirror_option.enable_horizontal,
                                "H",
                            )
                            .changed();
                        opt_changed |= ui
                            .checkbox(
                                &mut self.brush_editor.opts.mirror_option.enable_vertical,
                                "V",
                            )
                            .changed();
                    });
                }
            }
        }
        let _ = opt_changed;
        // Color section mirror: items marked with the "eye" in Advanced Tool
        // Settings appear here. Compact enable toggles (the same on/off flag
        // the tree edits), so the eye is functional; mode-only items show a
        // label since they have no enable flag.
        use crate::brush_editor::ColorItem;
        let mut color_changed = false;
        for item in ColorItem::ALL {
            if !self.brush_editor.color_exposed[item.index()] {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(crate::i18n::t(item.label()));
                if item.is_checkable() {
                    let mut on = item.is_enabled(&self.brush_editor.opts);
                    if ui.checkbox(&mut on, "").changed() {
                        item.set_enabled(&mut self.brush_editor.opts, on);
                        color_changed = true;
                    }
                } else {
                    ui.small(crate::i18n::t("(mode)"));
                }
            });
        }
        if color_changed {
            opt_changed = true;
        }
        let _ = opt_changed;
        ui.add_space(6.0);
        ui.label(crate::i18n::t(
            "More options in the Advanced Tool Settings tab",
        ));
        ui.add_space(6.0);

        ui.separator();
        ui.label(crate::i18n::t("Document"));
        let mut chosen = self.doc;
        egui::ComboBox::from_id_salt("doc_preset")
            .selected_text(self.doc.label())
            .show_ui(ui, |ui| {
                for preset in DocPreset::ALL {
                    ui.selectable_value(&mut chosen, preset, preset.label());
                }
            });
        if chosen != self.doc {
            self.set_document(chosen);
        }
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            if ui.button(crate::i18n::t("Undo")).clicked() {
                if let Some(snap) = self.undo_stack.pop() {
                    self.canvas.data.clone_from(&snap);
                    // The live stroke's baseline may be the snapshot we just
                    // consumed or an older one; either way it is no longer valid.
                    self.live_stroke = None;
                    self.canvas_damage.mark_all(self.physical_size());
                }
            }
            if ui
                .button(crate::i18n::t("Save diagnostic dump"))
                .on_hover_text(crate::i18n::t(
                    "Writes the canvas and window pixels to target/tmp",
                ))
                .clicked()
            {
                dump_canvas(&self.canvas);
                request_window_dump(ui.ctx());
            }
            if ui.button(crate::i18n::t("Clear")).clicked() {
                self.snapshot();
                let (w, h) = self.doc.size();
                self.canvas = Image::new(w, h, Rgba::TRANSPARENT);
                self.stroke = None;
                self.live_stroke = None;
                self.canvas_damage.mark_all(self.physical_size());
            }
        });
    }

    /// Status bar: latency telemetry and the live tablet readout (the
    /// "early tablet debugger" from ADR-0003).
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.stats);
                ui.separator();
                let tablet_info = match *self.tablet.borrow() {
                    Some(t) => format!(
                        "pen: p={:.4} tilt=({:.2}, {:.2}) rot={:.0}°{}",
                        t.pressure,
                        t.tilt.0,
                        t.tilt.1,
                        t.rotation.to_degrees(),
                        if t.eraser { " [eraser]" } else { "" }
                    ),
                    None => "tablet: mouse".to_string(),
                };
                ui.label(tablet_info);
            });
        });
    }

    /// Re-upload the region touched by the segment `a`→`b`. The pad uses the
    /// slider size (the maximum the engine can dab) inflated by the tip's
    /// rotated support, so rectangle corners are never clipped; accurate
    /// dirty rects come with the compositor.
    fn canvas_body(&mut self, ui: &mut egui::Ui) {
        // craft owns the view/zoom/pan and the display cache; the ToolHost
        // turns the canvas's background press into CanvasTool calls, and the
        // picture is shown after the tool ran, in the same pass (no lag).
        let rect = ui.available_rect_before_wrap();
        let doc = self.physical_size();
        let document = Size::new(doc[0] as f64, doc[1] as f64);
        let ctx = ui.ctx().clone();
        let mut new_view = self.canvas_view;
        {
            let app = &mut *self;
            let canvas = Canvas::new("canvas")
                .view(Bind::bound(&mut new_view))
                .document(document)
                .navigation(NavigationOptions::default())
                .pasteboard(PasteboardColor::Default);
            let _ = canvas.show_at(ui, rect, |ui, body| {
                if let Some(pass) = tool_pass(&body.env) {
                    let mut tool = BrushTool {
                        app,
                        ctx: ctx.clone(),
                    };
                    let _ = ToolHost::new().run(ui, &pass, &mut tool);
                }
                // Airbrush timer: while the stroke is active, feed the elapsed
                // frame time to the engine, which emits the time-based dabs
                // (even if the pointer is still). The engine computes the dirty
                // bbox; the UI only re-uploads it. Skipped (fast path) unless
                // the active stroke's brush has Airbrush enabled.
                app.airbrush_step(&ctx);
                // The prefilter is derived from the view craft is showing this
                // pass (after any fit/zoom command), so it never lags a frame.
                let zoom = craft::ui::canvas::canvas_space(&body.env)
                    .map_or(app.canvas_view.zoom, |space| space.view.zoom);
                app.update_prefilter(zoom);
                let prefilter = app.prefilter;
                // The tool painted into the canvas above: the display reads the
                // same pass's pixels with this pass's prefilter.
                let source = CanvasSource::new(&app.canvas, &app.canvas_damage, prefilter);
                let display = RasterDisplay::new(
                    "canvas-display",
                    &source as &dyn craft::ui::canvas::RasterSource,
                );
                let _ = display.show_at(ui, body.rect);
            });
        }
        self.canvas_view = new_view;
    }

    /// Stabilization of the current brush (per brush, CSP-style), in the
    /// engine's units. The backing buffer IS the physical document (A4 at its
    /// dpi), so distances are already in document px — no `pixels_per_point`
    /// scaling (that was only needed when the buffer was doc×ppp).
    fn physical_smoothing(&self) -> Stabilization {
        let mut opts = self.tools.brush.stabilization.clone();
        opts.zoom = 1.0;
        opts
    }

    fn stroke_input(&self, pen: PenSample, time_ms: f64) -> StrokeSample {
        let speed = match self.last_input {
            Some((x, y, t)) => {
                let dt = (time_ms - t).max(1.0);
                let d = ((pen.pos.0 - x).powi(2) + (pen.pos.1 - y).powi(2)).sqrt();
                (f64::from(d) / dt / 2.0).clamp(0.0, 1.0) as f32
            }
            None => 0.0,
        };
        StrokeSample::new(pen, speed, time_ms)
    }

    /// Starts a brush stroke at a physical canvas position. `time_s` is the
    /// pass time; samples carry it into the smoother.
    fn begin_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        self.snapshot();
        // A new stroke takes over the live-preview role. The previous live
        // stroke is already baked into the canvas (and into this snapshot), so
        // it is safe to drop its baseline now; `end_stroke` re-establishes the
        // live state for the stroke starting here.
        self.live_stroke = None;
        let c = self.brush_color;
        self.color_history.retain(|h| *h != c);
        self.color_history.insert(0, c);
        self.color_history.truncate(16);
        let brush = self.current_brush();
        // The recorded command carries the PHYSICAL brush (size/device_scale/
        // stabilization), so replay is deterministic regardless of DPI.
        self.stroke_brush = Some(self.physical_brush_params());
        let smoothing = self.physical_smoothing();
        let mut session = StrokeSession::new(brush, smoothing);
        self.stroke_sample = None;
        self.last_input = None;
        // Arm the Airbrush timer for this stroke (dt is measured from here).
        self.airbrush_clock = Some(Instant::now());
        let sample = self.sample(pos.0, pos.1);
        let time_ms = time_s * 1000.0;
        let input = self.stroke_input(sample, time_ms);
        self.stroke_points.clear();
        self.stroke_points.push(input);
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let mut dirty: Option<DirtyRect> = None;
        let mut last = pos;
        session.point_with(&mut self.canvas, input, |p| {
            let rect = DirtyRect::around(last, p.pos, radius, size);
            dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
            last = p.pos;
        });
        self.stroke = Some(session);
        self.stroke_sample = Some(sample);
        self.last_input = Some((pos.0, pos.1, time_ms));
        self.last_pos = Some(pos);
        if let Some(rect) = dirty {
            self.canvas_damage.mark(rect);
        }
    }

    fn continue_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        if self.stroke.is_none() {
            return;
        }
        if let Some(t) = *self.tablet.borrow() {
            if t.pressure <= 0.0 {
                return;
            }
        }
        let sample = self.sample(pos.0, pos.1);
        let time_ms = time_s * 1000.0;
        let input = self.stroke_input(sample, time_ms);
        self.stroke_points.push(input);
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let last = self.last_pos.unwrap_or(pos);
        let mut dirty: Option<DirtyRect> = None;
        let mut painted = last;
        let session = self.stroke.as_mut().expect("checked above");
        let t0 = Instant::now();
        session.point_with(&mut self.canvas, input, |p| {
            let rect = DirtyRect::around(painted, p.pos, radius, size);
            dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
            painted = p.pos;
        });
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.line_ms_sum += ms;
        self.line_n += 1;
        if ms > self.line_ms_worst {
            self.line_ms_worst = ms;
        }
        self.stroke_sample = Some(sample);
        self.last_input = Some((pos.0, pos.1, time_ms));
        self.last_pos = Some(pos);
        if let Some(rect) = dirty {
            self.canvas_damage.mark(rect);
        }
    }

    fn end_stroke(&mut self, ctx: &egui::Context) {
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let mut dirty: Option<DirtyRect> = None;
        if let Some(session) = self.stroke.as_mut() {
            let mut painted = self.last_pos.unwrap_or((0.0, 0.0));
            session.finish_with(&mut self.canvas, |p| {
                let rect = DirtyRect::around(painted, p.pos, radius, size);
                dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
                painted = p.pos;
            });
        }
        if let Some(rect) = dirty {
            self.canvas_damage.mark(rect);
        }
        if !self.stroke_points.is_empty() {
            let points = std::mem::take(&mut self.stroke_points);
            // Baseline for live preview = the canvas BEFORE this stroke, which
            // is exactly the snapshot `begin_stroke` just pushed (the last
            // `undo_stack` entry). Share the same `Rc` — no extra buffer copy,
            // and not vulnerable to the 8-entry undo trim.
            let baseline = match self.undo_stack.last() {
                Some(snap) => Rc::clone(snap),
                None => Rc::new(self.canvas.data.clone()),
            };
            let brush = self
                .stroke_brush
                .take()
                .unwrap_or_else(|| self.physical_brush_params());
            self.journal.paint_stroke(StrokeCommand {
                points: points.clone(),
                brush,
            });
            // This stroke is now the live/editable one (parameter edits
            // re-render it in place); the previous live stroke is already baked
            // into `baseline`, so dropping it is correct.
            self.live_stroke = Some(LiveStroke { baseline, points });
            // Remember the colour this stroke was painted with, so a colour
            // change on the wheel is detected and re-renders it.
            self.live_render_for_color = Some(self.brush_color);
        }
        if std::env::var_os("CRITA_DUMP").is_some() {
            dump_canvas(&self.canvas);
            request_window_dump(ctx);
        }
        self.stroke = None;
        self.last_pos = None;
        self.stroke_sample = None;
        self.last_input = None;
        self.airbrush_clock = None;
    }

    /// Re-renders the live (last) stroke in place with the CURRENT brush:
    /// restores its pre-stroke baseline, replays the recorded path, and marks
    /// the document dirty. Stateless engine + deterministic replay (the same
    /// path as `paint.stroke`/undo), so the result is pixel-identical to having
    /// painted the stroke with the current parameters. No-op when idle/none.
    fn rerender_live_stroke(&mut self) {
        let Some(live) = self.live_stroke.as_ref() else {
            return;
        };
        // Restore the pre-stroke canvas (undoes the previous render, so the
        // stroke never doubles on itself when replaying again).
        self.canvas.data.clone_from_slice(&live.baseline);
        let command = StrokeCommand {
            points: live.points.clone(),
            brush: self.physical_brush_params(),
        };
        command.play_from_brush(&mut self.canvas);
        self.canvas_damage.mark_all(self.physical_size());
        // Remember the colour this render used so the wheel check is stable.
        self.live_render_for_color = Some(self.brush_color);
    }

    /// Gated live-preview step used by the per-frame hook: re-render the last
    /// stroke only when the editor's "Live Preview" checkbox is on and no
    /// stroke is in flight. Off = edits change the current brush only, the
    /// canvas is left untouched.
    fn maybe_rerender_live_stroke(&mut self) {
        if self.brush_editor.live_preview && self.stroke.is_none() {
            self.rerender_live_stroke();
        }
    }

    /// Airbrush timer step: while a stroke is active on a brush with Airbrush
    /// enabled, feed the frame's elapsed time to the engine, which paints the
    /// time-based dabs (even with the pointer still) and returns the dirty
    /// bbox. The UI only re-uploads that rect — no painting logic here.
    fn airbrush_step(&mut self, ctx: &egui::Context) {
        let Some(session) = self.stroke.as_mut() else {
            self.airbrush_clock = None;
            return;
        };
        // Fast path: only the Pixel engine has Airbrush, and only when the
        // brush captured for THIS stroke enabled it (editing mid-stroke must
        // not change the active op's behaviour).
        let airbrush_on = self.tools.engine_id == "defaultbrush"
            && self
                .stroke_brush
                .as_ref()
                .is_some_and(|b| b.airbrush.enabled);
        if !airbrush_on {
            return;
        }
        let now = Instant::now();
        let dt = match self.airbrush_clock {
            Some(prev) => (now - prev).as_secs_f32(),
            None => 0.0,
        };
        self.airbrush_clock = Some(now);
        if let Some((min, max)) = session.tick_airbrush(&mut self.canvas, dt) {
            self.canvas_damage.mark(DirtyRect { min, max });
        }
        // Keep animating while the stroke is alive (the pointer may be still).
        ctx.request_repaint();
    }
}

/// The selected tool as craft's `CanvasTool`: the host calls it for the
/// background presses/drags/releases the canvas controls did not claim, and
/// the picture is shown after it in the same pass.
struct BrushTool<'a> {
    app: &'a mut CritaApp,
    ctx: egui::Context,
}

impl BrushTool<'_> {
    fn pos(&self, cx: &ToolContext<'_>, pointer: &ToolPointer) -> Option<(f32, f32)> {
        let space = cx.space()?;
        // Document = physical buffer: `to_doc` returns physical pixels.
        let p = space.view.to_doc(pointer.pos);
        Some((p.x as f32, p.y as f32))
    }
}

impl CanvasTool for BrushTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        let Some(pos) = self.pos(cx, pointer) else {
            return ToolAction::Ignored;
        };
        match self.app.tool {
            Tool::Eyedropper => {
                self.app.pick_at(pos);
                ToolAction::Done
            }
            Tool::Brush => {
                self.app.begin_stroke(pos, pointer.time);
                ToolAction::Claimed
            }
            _ => ToolAction::Ignored,
        }
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        if let Some(pos) = self.pos(cx, pointer) {
            self.app.continue_stroke(pos, pointer.time);
        }
    }

    /// The brush is a freehand tool: it needs EVERY pointer move of the pass,
    /// not just the latest position. With the default (`false`) the host hands
    /// the tool one sample per frame, so a fast stroke degenerates into a
    /// polyline (straight chords between sparse samples). Taking every move
    /// feeds the real high-rate samples, so fast curves stay smooth.
    fn takes_every_move(&self) -> bool {
        self.app.tool == Tool::Brush
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        if let Some(pos) = self.pos(cx, pointer) {
            // The release sample is the final point of the stroke.
            self.app.continue_stroke(pos, pointer.time);
        }
        if self.app.stroke.is_some() {
            self.app.end_stroke(&self.ctx);
        }
    }

    fn cancel(&mut self, _reason: craft::behavior::CancelReason, _cx: &mut ToolContext<'_>) {
        if self.app.stroke.is_some() {
            self.app.end_stroke(&self.ctx);
        }
    }

    fn paint(&self, draw: &craft::ui::primitives::Draw<'_>, cx: &ToolContext<'_>) {
        if self.app.tool != Tool::Brush {
            return;
        }
        let (Some(pointer), Some(space)) = (cx.pointer.as_ref(), cx.space()) else {
            return;
        };
        // Document = physical buffer: the brush's radius is `size × ppp / 2`
        // physical px; `view.zoom` is points per document unit.
        let radius = (self.app.physical_brush_size() * 0.5 * space.view.zoom as f32).max(0.5);
        let circle = craft::ui::primitives::PaintShape::Circle(pointer.pos, radius);
        draw.stroke(
            &circle,
            craft::ui::primitives::DataWidth::points(1.0),
            craft::ui::style::DataColor::new(egui::Color32::from_rgba_unmultiplied(
                255, 255, 255, 170,
            )),
        );
        draw.stroke(
            &craft::ui::primitives::PaintShape::Circle(pointer.pos, radius + 1.0),
            craft::ui::primitives::DataWidth::points(1.0),
            craft::ui::style::DataColor::new(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 120)),
        );
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Freehand("no keyboard path: a brush stroke is pointer only")
    }
}

/// Draws each panel's body inside the dock (the dock itself is a pure
/// view; it never touches `CritaApp` state directly).
struct Bodies<'a> {
    app: &'a mut CritaApp,
}

impl DockPanels<String> for Bodies<'_> {
    fn body(&mut self, panel: &String, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>) {
        match panel.as_str() {
            TOOLS => self.app.tools_panel(ui),
            TOOL_GROUP => self.app.tool_group_panel(ui),
            TOOL_SETTINGS => self.app.tool_settings_panel(ui),
            BRUSH_EDITOR => self.app.brush_editor_panel(ui),
            COLOR => self.app.color_panel(ui),
            CANVAS => self.app.canvas_body(ui),
            _ => {}
        }
    }
}

impl eframe::App for CritaApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw_input: &mut egui::RawInput) {
        let host = Arc::clone(&self.host);
        embed::before_input(ctx, move |_| FrameInput::new(RootEnv::new()).host(host));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        embed::logic(ctx, || CloseDecision::Close);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Keep the canvas buffer at the live display resolution (handles the
        // real scale factor arriving after CreationContext, and monitor moves).
        self.sync_canvas_scale(ui.ctx());
        // CRITA_SHOT takes one window screenshot after the first frames (a
        // headless check of the layout); F12 does it on demand.
        if !self.shot_done
            && std::env::var_os("CRITA_SHOT").is_some()
            && ui.ctx().input(|i| i.time) > 1.5
        {
            self.shot_done = true;
            request_window_dump(ui.ctx());
        }
        // F12 dumps the window pixels (diagnostics: canvas vs display).
        if ui.ctx().input(|i| i.key_pressed(egui::Key::F12)) {
            dump_canvas(&self.canvas);
            request_window_dump(ui.ctx());
        }
        // Interface language: resolve the preference, apply it (no restart) and
        // rebuild the framework host so its widgets follow.
        let lang = crate::i18n::lang_from_pref(&self.language);
        if lang != self.lang {
            self.lang = lang;
            self.host = crate::i18n::build_host(lang);
        }
        crate::i18n::sync_context(ui.ctx(), self.lang);
        #[cfg(target_os = "macos")]
        if let Some(menu) = self.native_menu.as_mut() {
            crate::window::poll_menu(menu, ui.ctx());
        }
        embed::before_ui(ui.ctx(), frame);
        self.top_bar(ui);
        self.status_bar(ui);
        let output = {
            let dock = self.dock.clone();
            let specs = self.specs.clone();
            let mut bodies = Bodies { app: self };
            DockArea::new(
                "panels",
                Bind::given(dock),
                &specs,
                &mut bodies,
                DockConfig::default(),
            )
            .show(ui)
        };
        let actions: Vec<_> = output.actions.into_iter().chain(output.requested).collect();
        if let Err(e) = panels::apply(&mut self.dock, actions) {
            eprintln!("dock: {e}");
        }
        // UI edits the draft; commit it as one `tools.setBrush` command per
        // gesture (a drag = one command, like PhotoCraft's coalesce).
        let coalesce = if ui.input(|i| i.pointer.any_down()) {
            Some("brush")
        } else {
            None
        };
        let brush_before = self.tools.brush.clone();
        self.tools
            .set_brush(&mut self.journal, self.brush_editor.opts.clone(), coalesce);
        let brush_changed = self.tools.brush != brush_before;
        self.brush_editor.opts = self.tools.brush.clone();
        // Live preview: re-render the last stroke when a brush parameter changed
        // OR the paint colour changed (the colour lives in `brush_color`, outside
        // `tools.brush`, so it needs its own check). Only if the user enabled it.
        let color_changed = self
            .live_render_for_color
            .is_some_and(|c| c != self.brush_color);
        if brush_changed || color_changed {
            self.maybe_rerender_live_stroke();
        }
        self.tick_stats(ui.ctx());
    }
}

/// Directory diagnostics are written to: `<workspace>/target/tmp`. Derived
/// from the crate's manifest dir (the workspace member), so it does not depend
/// on the process' working directory.
fn dump_dir() -> std::path::PathBuf {
    // `crates/ui-egui` → `crates` → workspace root.
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    workspace.join("target").join("tmp")
}

/// Writes `stem` as both `target/tmp/<stem>.ppm` (binary P6, exact) and
/// `target/tmp/<stem>.png` (opens directly in any image viewer — no `sips`
/// needed). The PPM is the byte-exact diagnostic; the PNG is a convenience
/// copy of the same pixels. Both paths are logged to stderr.
pub(crate) fn write_dumps(
    stem: &str,
    width: usize,
    height: usize,
    rgb: impl Iterator<Item = [u8; 3]> + Clone,
) {
    let dir = dump_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("dump {}: {e}", dir.display());
        return;
    }
    write_ppm(&dir.join(format!("{stem}.ppm")), width, height, rgb.clone());
    write_png(&dir.join(format!("{stem}.png")), width, height, rgb);
}

/// Writes a binary PPM (P6) with no external dep.
fn write_ppm(
    path: &std::path::Path,
    width: usize,
    height: usize,
    rgb: impl Iterator<Item = [u8; 3]>,
) {
    let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
    for p in rgb {
        out.extend_from_slice(&p);
    }
    match std::fs::write(path, out) {
        Ok(()) => eprintln!("dump: {}", path.display()),
        Err(e) => eprintln!("dump {}: {e}", path.display()),
    }
}

/// Writes an RGB8 PNG via the `png` crate (a small, well-tested encoder, same
/// as the `image` crate uses). Any image viewer can open it.
fn write_png(
    path: &std::path::Path,
    width: usize,
    height: usize,
    rgb: impl Iterator<Item = [u8; 3]>,
) {
    let mut data = Vec::with_capacity(width * height * 3);
    for p in rgb {
        data.extend_from_slice(&p);
    }
    let file = match std::fs::File::create(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("dump {}: {e}", path.display());
            return;
        }
    };
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    match encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&data))
    {
        Ok(()) => eprintln!("dump: {}", path.display()),
        Err(e) => eprintln!("dump {}: {e}", path.display()),
    }
}

fn dump_canvas(image: &Image) {
    let rgb = image.data.iter().map(|p| {
        let c = |v: f32| ((v * p.a + (1.0 - p.a)).clamp(0.0, 1.0) * 255.0) as u8;
        [c(p.r), c(p.g), c(p.b)]
    });
    write_dumps("crita-canvas", image.width, image.height, rgb);
}

fn request_window_dump(ctx: &egui::Context) {
    ctx.request_screenshot(|image| {
        let rgb = image.pixels.iter().map(|p| [p.r(), p.g(), p.b()]);
        write_dumps("crita-window", image.width(), image.height(), rgb);
    });
}

/// Verifies a PPM written by [`write_ppm`]: checks the `P6` magic, the
/// `width height`, the `255` maxval and that the file is exactly
/// `header + width·height·3` bytes (no truncation). Cheap sanity check used by
/// the tests and usable from a terminal diagnostic.
#[cfg(test)]
fn verify_ppm_header(bytes: &[u8], width: usize, height: usize) -> Result<(), String> {
    // Parse the four header tokens, honoring `#` comments like netpbm.
    let mut pos = 0;
    let mut tokens: Vec<&[u8]> = Vec::new();
    let len = bytes.len();
    while tokens.len() < 4 {
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < len && bytes[pos] == b'#' {
            while pos < len && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let start = pos;
        while pos < len && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return Err("header truncado".into());
        }
        tokens.push(&bytes[start..pos]);
    }
    pos += 1; // single whitespace separating the header from the raster
    if tokens[0] != b"P6" {
        return Err(format!("magic não é P6: {:?}", tokens[0]));
    }
    let parse = |t: &[u8]| {
        std::str::from_utf8(t)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
    };
    if parse(tokens[1]) != Some(width) || parse(tokens[2]) != Some(height) {
        return Err(format!(
            "dimensões no header != {width}×{height}: {:?} {:?}",
            tokens[1], tokens[2]
        ));
    }
    if parse(tokens[3]) != Some(255) {
        return Err(format!("maxval != 255: {:?}", tokens[3]));
    }
    let expected = pos + width * height * 3;
    if bytes.len() != expected {
        return Err(format!(
            "tamanho {} != esperado {} (header {pos} + {}×{}×3)",
            bytes.len(),
            expected,
            width,
            height
        ));
    }
    Ok(())
}

#[cfg(test)]
mod dump_tests {
    use super::*;

    fn sample_pixels() -> Vec<[u8; 3]> {
        // 3×2 RGB image with distinct colors.
        vec![
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [10, 20, 30],
            [40, 50, 60],
            [70, 80, 90],
        ]
    }

    #[test]
    fn dumps_round_trip_ppm_and_png() {
        let pixels = sample_pixels();
        let (w, h) = (3usize, 2usize);
        let stem = "crita-test-verify";
        write_dumps(stem, w, h, pixels.iter().copied());

        let dir = dump_dir();
        let ppm = dir.join(format!("{stem}.ppm"));
        let png_path = dir.join(format!("{stem}.png"));

        // PPM: header + exact byte count.
        let bytes = std::fs::read(&ppm).expect("ppm escrito");
        verify_ppm_header(&bytes, w, h).expect("PPM válido");
        // Pixels after the header match the input exactly.
        let offset = bytes.len() - w * h * 3;
        assert_eq!(&bytes[offset..], pixels.concat().as_slice());

        // PNG: decodes back to the same size and pixels.
        let file = std::fs::File::open(&png_path).expect("png escrito");
        let decoder = png::Decoder::new(file);
        let mut reader = decoder.read_info().expect("png info");
        let info = reader.info();
        assert_eq!((info.width as usize, info.height as usize), (w, h));
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buf).expect("png frame");
        assert_eq!(&buf[..frame.buffer_size()], pixels.concat().as_slice());

        let _ = std::fs::remove_file(&ppm);
        let _ = std::fs::remove_file(&png_path);
    }

    #[test]
    fn verify_rejects_truncated_and_wrong_dims() {
        let pixels = sample_pixels();
        let mut bytes = b"P6\n3 2\n255\n".to_vec();
        for p in &pixels {
            bytes.extend_from_slice(p);
        }
        verify_ppm_header(&bytes, 3, 2).expect("válido");

        let mut truncated = bytes.clone();
        truncated.truncate(bytes.len() - 1);
        assert!(
            verify_ppm_header(&truncated, 3, 2).is_err(),
            "truncado deve falhar"
        );
        assert!(
            verify_ppm_header(&bytes, 4, 2).is_err(),
            "dimensão errada deve falhar"
        );
    }
}

#[cfg(test)]
mod doc_preset_tests {
    use super::*;

    #[test]
    fn a4_presets_have_the_right_physical_sizes() {
        // A4 = 210×297 mm. px = round(mm / 25.4 * dpi).
        let expect = |dpi: u32| {
            let w = (210.0 / 25.4 * dpi as f64).round() as usize;
            let h = (297.0 / 25.4 * dpi as f64).round() as usize;
            (w, h)
        };
        for p in DocPreset::ALL {
            let (w, h) = p.size();
            let (ew, eh) = expect(p.dpi());
            assert!(
                (w as i64 - ew as i64).abs() <= 1,
                "{} w: {w} vs {ew}",
                p.label()
            );
            assert!(
                (h as i64 - eh as i64).abs() <= 1,
                "{} h: {h} vs {eh}",
                p.label()
            );
            assert!(w < h, "A4 é retrato (w<h): {w}x{h}");
        }
        assert_eq!(DocPreset::A4_300.size(), (2480, 3508));
        assert_eq!(DocPreset::A4_600.size(), (4961, 7016));
    }
}

#[cfg(test)]
mod airbrush_app_tests {
    use super::*;

    fn make() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        CritaApp::with_decision(&cc, crate::window::decide())
    }

    /// The exact user scenario: Airbrush on, Override Spacing on, pointer held
    /// still. Drives the real per-frame step (`airbrush_step`) with a forced
    /// dt and asserts the centre accumulates paint from time-based dabs.
    #[test]
    fn airbrush_override_still_pointer_paints_through_app_step() {
        let mut app = make();
        let mut draft = app.tools.brush.clone();
        draft.airbrush.enabled = true;
        draft.airbrush.rate = 50.0;
        draft.airbrush.override_spacing = true;
        // Low flow so the alpha builds up per dab (default opacity 1 saturates
        // on the first dab, which would mask the count).
        draft.opacity = 1.0;
        draft.flow_option.use_curve = false;
        draft.flow_option.strength = 0.1;
        app.tools.set_brush(&mut app.journal, draft.clone(), None);
        app.brush_editor.opts = app.tools.brush.clone();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;

        let (cx, cy) = (
            app.canvas.width as f32 / 2.0,
            app.canvas.height as f32 / 2.0,
        );
        app.begin_stroke((cx, cy), 0.0);
        assert!(app.stroke.is_some(), "stroke started");
        let (px, py) = (app.canvas.width / 2, app.canvas.height / 2);
        let a0 = app.canvas.get(px, py).a;

        // ~2 s at 120 Hz, forcing dt = 8 ms per step.
        let ctx = egui::Context::default();
        for _ in 0..240 {
            app.airbrush_clock = Some(Instant::now() - Duration::from_millis(8));
            app.airbrush_step(&ctx);
        }
        let a1 = app.canvas.get(px, py).a;
        assert!(
            a1 > a0 + 0.1,
            "Override + ponteiro parado deve pintar por tempo (a {a0} -> {a1})"
        );
        app.end_stroke(&ctx);
    }

    /// Fast path: with Airbrush off, driving `airbrush_step` never paints.
    #[test]
    fn airbrush_step_is_noop_when_disabled() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let (cx, cy) = (
            app.canvas.width as f32 / 2.0,
            app.canvas.height as f32 / 2.0,
        );
        app.begin_stroke((cx, cy), 0.0);
        let (px, py) = (app.canvas.width / 2, app.canvas.height / 2);
        let a0 = app.canvas.get(px, py).a;
        let ctx = egui::Context::default();
        for _ in 0..120 {
            app.airbrush_clock = Some(Instant::now() - Duration::from_millis(8));
            app.airbrush_step(&ctx);
        }
        assert_eq!(
            app.canvas.get(px, py).a,
            a0,
            "Airbrush off não pinta por tempo"
        );
        app.end_stroke(&ctx);
    }

    /// Live preview: after a stroke is finished, changing the brush re-renders
    /// that same stroke in place with the new parameters — and the result must
    /// equal painting the identical path with the new brush from a clean canvas.
    #[test]
    fn editing_the_brush_rerenders_the_last_stroke_in_place() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        // A wide-ish brush so the size change is obvious, and no stabilization
        // (so replay is a straight `line_to` sequence, deterministic).
        let mut draft = app.tools.brush.clone();
        draft.size = 20.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();

        let ctx = egui::Context::default();
        let h = app.canvas.height as f32;
        let cx = app.canvas.width as f32 / 2.0;
        // Paint a short horizontal stroke through the centre.
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(app.live_stroke.is_some(), "o traço fica live após terminar");

        // The recorded points, for an independent replay.
        let points = app.live_stroke.as_ref().unwrap().points.clone();

        // Change the brush size and re-render.
        let mut draft = app.tools.brush.clone();
        draft.size = 44.0;
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();
        app.rerender_live_stroke();

        // Reference: paint the same path with the new brush on a clean canvas.
        let mut reference = Image::new(app.canvas.width, app.canvas.height, Rgba::TRANSPARENT);
        let command = StrokeCommand {
            points,
            brush: app.physical_brush_params(),
        };
        command.play_from_brush(&mut reference);

        assert_eq!(
            app.canvas.data, reference.data,
            "o live preview deve ser idêntico a repintar o traço com o brush novo"
        );
    }

    /// With the "Live Preview" checkbox OFF, changing the brush must leave the
    /// canvas untouched (edits only change the current brush).
    #[test]
    fn live_preview_off_leaves_the_canvas_untouched() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 20.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();

        let ctx = egui::Context::default();
        let h = app.canvas.height as f32;
        let cx = app.canvas.width as f32 / 2.0;
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(app.live_stroke.is_some());
        let painted = app.canvas.data.clone();

        // Disable live preview, change the brush, run the gated step.
        app.brush_editor.live_preview = false;
        let mut draft = app.tools.brush.clone();
        draft.size = 44.0;
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();
        app.maybe_rerender_live_stroke();

        assert_eq!(
            app.canvas.data, painted,
            "live preview off não altera o canvas"
        );

        // Turning it back on and running the step re-renders the last stroke.
        app.brush_editor.live_preview = true;
        app.maybe_rerender_live_stroke();
        assert_ne!(
            app.canvas.data, painted,
            "live preview on volta a alterar o traço"
        );
    }

    /// Changing the paint colour (colour wheel) re-renders the last stroke with
    /// the new colour — the colour lives in `brush_color`, not `tools.brush`, so
    /// it needs its own change check.
    #[test]
    fn changing_the_color_recolors_the_last_stroke() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 24.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();
        app.brush_color = Srgba::rgb(1.0, 0.0, 0.0); // red stroke

        let ctx = egui::Context::default();
        let h = app.canvas.height as f32;
        let cx = app.canvas.width as f32 / 2.0;
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert_eq!(app.live_render_for_color, Some(app.brush_color));

        // Sample a pixel on the stroke: it should be red-dominated.
        let (px, py) = ((cx) as usize, (h / 2.0) as usize);
        let before = app.canvas.get(px, py);

        // Change the colour to blue and run the same per-frame computation the
        // UI hook does (colour_changed ⇒ maybe_rerender).
        app.brush_color = Srgba::rgb(0.0, 0.0, 1.0);
        let color_changed = app
            .live_render_for_color
            .is_some_and(|c| c != app.brush_color);
        assert!(color_changed, "mudança de cor detectada");
        app.maybe_rerender_live_stroke();

        let after = app.canvas.get(px, py);
        assert!(
            before.r > before.b,
            "traço original era vermelho ({before:?})"
        );
        assert!(
            after.b > after.r,
            "após a cor azul, o traço fica azul ({after:?})"
        );
        assert_eq!(app.live_render_for_color, Some(app.brush_color));
    }

    /// A new stroke freezes the previous one: it stays baked into the canvas and
    /// the new stroke becomes the live one.
    #[test]
    fn a_new_stroke_takes_over_the_live_preview() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();

        let ctx = egui::Context::default();
        let (w, h) = (app.canvas.width as f32, app.canvas.height as f32);

        app.begin_stroke((w * 0.3, h * 0.3), 0.0);
        app.continue_stroke((w * 0.4, h * 0.4), 16.0);
        app.end_stroke(&ctx);
        let first_points = app.live_stroke.as_ref().unwrap().points.clone();

        app.begin_stroke((w * 0.6, h * 0.6), 32.0);
        app.continue_stroke((w * 0.7, h * 0.7), 48.0);
        app.end_stroke(&ctx);
        let second_points = app.live_stroke.as_ref().unwrap().points.clone();

        assert_ne!(
            first_points, second_points,
            "o novo traço assumiu o papel live"
        );
        // The first stroke is still on the canvas (frozen), so its region is
        // not transparent.
        let fx = (w * 0.3) as usize;
        let fy = (h * 0.3) as usize;
        assert!(
            app.canvas.get(fx, fy).a > 0.0,
            "o traço anterior permanece congelado na canvas"
        );
    }

    /// "Transparent color": with the color panel's no-color toggle on, the brush
    /// erases (destination-out) instead of painting, even though the active
    /// colour is opaque. It must drop the canvas alpha where it passes.
    #[test]
    fn no_color_mode_erases_instead_of_painting() {
        use crita_brush_engine::{Image, Rgba, Surface};
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 30.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(&mut app.journal, draft, None);
        app.brush_editor.opts = app.tools.brush.clone();

        // Fill the whole canvas opaque red.
        let (w, h) = (app.canvas.width, app.canvas.height);
        app.canvas = Image::new(w, h, Rgba::rgb(0.9, 0.1, 0.1));
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        assert!(app.canvas.get(cx as usize, cy as usize).a > 0.99);

        // Enable transparent color and draw a stroke through the centre.
        app.color_ctx.set_no_color(true);
        assert!(app
            .physical_brush_params()
            .color_dynamics
            .painting_mode
            .is_erase());
        let ctx = egui::Context::default();
        app.begin_stroke((cx - 40.0, cy), 0.0);
        for i in 1..=8 {
            app.continue_stroke((cx - 40.0 + i as f32 * 10.0, cy), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);

        let after = app.canvas.get(cx as usize, cy as usize);
        assert!(
            after.a < 0.05,
            "no-color deve apagar a cobertura: {after:?}"
        );

        // With the toggle back off, the same brush paints again.
        app.color_ctx.set_no_color(false);
        assert!(!app
            .physical_brush_params()
            .color_dynamics
            .painting_mode
            .is_erase());
        app.begin_stroke((cx - 40.0, cy), 100.0);
        for i in 1..=8 {
            app.continue_stroke((cx - 40.0 + i as f32 * 10.0, cy), 100.0 + i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(
            app.canvas.get(cx as usize, cy as usize).a > 0.5,
            "cor normal volta a pintar"
        );
    }
}
