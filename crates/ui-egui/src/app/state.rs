//! Application state: `CritaApp` and its document/history/tool management,
//! plus the document presets, tool enum and the live-stroke state.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft::behavior::dock::Workspace;
use craft::behavior::kurbo::{Point, Size};
use craft::behavior::CanvasView;
use craft::host::target::{Backend, ShellInfo};
use craft::ui::canvas::{
    tool_pass, Canvas, NavigationOptions, PasteboardColor, RasterDisplay, ToolHost,
};
use craft::ui::contract::{Bind, Show as _, ShowContainer as _, Tracked};
use craft::ui::fonts::{I18nScripts, UiFonts};
use craft::ui::runtime::{InstallError, InstallSpec};
use craft::ui::shell::embed::{self};
use craft::window::system::SystemWindows;
use crita_brush_engine::{
    registry, Image, PaintOp, PenSample, PixelBrushParams, Rgba, Stabilization, StrokeCommand,
    StrokeSample, StrokeSession, Surface, TipType,
};
use crita_engine::{Journal, LiveStroke, PaintRecorder, ToolState};
use crita_input::TabletSample;
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::canvas::{CanvasDamage, CanvasSource, DirtyRect};
use crate::color_panel::ColorPanelCtx;
use crate::panels::{self, Specs, CANVAS};
use craft::theme::Srgba;
use craft::ui::runtime::env::Label;

use super::commands::AppCommand;
use super::diagnostics::{dump_canvas, request_window_dump};
use super::tool::BrushTool;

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
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tool {
    Brush,
    Eyedropper,
    Eraser,
    Fill,
    Select,
}

impl Tool {
    /// Every tool with its `craft` SVG icon id (ADR-0026): the icon the
    /// responsive toolbar draws. All are in craft's built-in catalog.
    pub(crate) const ICONS: [(Tool, &'static str); 5] = [
        (Tool::Brush, "brush"),
        (Tool::Eyedropper, "eyedropper"),
        (Tool::Eraser, "eraser"),
        (Tool::Fill, "paint_bucket"),
        (Tool::Select, "lasso_select"),
    ];

    /// The tool's accessible name and tooltip, as a lookup key for `i18n::t`
    /// ("Brush", "Eyedropper", "Eraser", "Fill", "Select").
    pub(crate) fn label(self) -> &'static str {
        match self {
            Tool::Brush => "Brush",
            Tool::Eyedropper => "Eyedropper",
            Tool::Eraser => "Eraser",
            Tool::Fill => "Fill",
            Tool::Select => "Select",
        }
    }

    /// A stable, ASCII name for ids and salts.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Tool::Brush => "brush",
            Tool::Eyedropper => "eyedropper",
            Tool::Eraser => "eraser",
            Tool::Fill => "fill",
            Tool::Select => "select",
        }
    }

    /// The `craft` SVG icon of the tool.
    pub(crate) fn icon_id(self) -> craft::behavior::IconId {
        let name = Self::ICONS
            .iter()
            .find(|(tool, _)| *tool == self)
            .map(|(_, icon)| *icon)
            .unwrap_or("brush");
        craft::behavior::IconId::new(name)
    }
}

/// One undo step. `Tiles` is the normal, incremental case (only the touched
/// 128-px tiles are backed up); `Full` is the fallback for `clear_canvas` and
/// document reset, where the whole buffer must come back.
pub(crate) enum UndoEntry {
    Tiles(std::rc::Rc<crita_engine::UndoTilePatch>),
    Full(std::rc::Rc<Vec<Rgba>>),
}

pub struct CritaApp {
    /// The live dock workspace; changes only through `panels::apply`.
    pub(crate) dock: Arc<Workspace<String>>,
    /// Panel specs, kept across frames (the dock reads them every pass).
    pub(crate) specs: Arc<Tracked<Specs>>,
    pub(crate) tool: Tool,
    /// `paintopid` of the engine selected in the tool group panel.
    /// Tool state owned by the core: engine, brush preset and smoothing.
    pub(crate) tools: ToolState,
    /// Command journal (`tools.setBrush`, `paint.stroke`).
    pub(crate) journal: Journal,

    /// Physical scale factor (Retina/HiDPI): canvas dimensions are multiplied
    /// by this, pointer coordinates are divided by it (golden rule 3: the
    /// brush engine works in physical pixels so anti-aliasing stays sharp).
    pub(crate) pixels_per_point: f32,
    /// Display scale the canvas buffer was rasterized at. Kept equal to the
    /// live `pixels_per_point`; when the display factor changes (window moved
    /// to another monitor, or the CreationContext reported a provisional 1.0
    /// before the real 2.0 arrives) the buffer is resampled and rebuilt at the
    /// new factor so it is never upscaled blocky on screen.
    pub(crate) canvas_scale: f32,
    pub(crate) canvas: Image,
    /// Document size preset (A4 at 300/450/600 dpi). Changing it rebuilds the
    /// canvas at the new physical size.
    pub(crate) doc: DocPreset,
    /// The craft canvas view (fit/zoom/pan are craft's, ADR-0016/0018).
    pub(crate) canvas_view: CanvasView,
    /// Dirty tracking/revision the craft `RasterSource` reads.
    pub(crate) canvas_damage: CanvasDamage,
    /// Box window (physical px) each display texel is averaged over when the
    /// view minifies, so a bilinear-minified sample reads an area average
    /// instead of a single texel and the AA ramp survives. `1` = off.
    pub(crate) prefilter: u32,
    /// Active stroke: path filter + paint op (created per stroke, like Krita).
    pub(crate) stroke: Option<StrokeSession>,
    /// Wall-clock instant of the last Airbrush tick, for the per-frame `dt`
    /// fed to the engine (Airbrush dabs by time). Reset each stroke start.
    pub(crate) airbrush_clock: Option<Instant>,
    /// Last raw input, for the normalized drawing speed the filter takes.
    pub(crate) last_input: Option<(f32, f32, f64)>,
    /// Raw samples of the active stroke: the `paint.stroke` command record.
    pub(crate) stroke_points: Vec<StrokeSample>,
    /// Physical brush captured at stroke start, recorded into the
    /// `StrokeCommand` so replay reproduces the same dabs (DPI-independent).
    pub(crate) stroke_brush: Option<PixelBrushParams>,
    pub(crate) last_pos: Option<(f32, f32)>,
    /// Last sample emitted this stroke: reused when the tablet feed blinks
    /// (pen lift, proximity hiccup) so a dab never jumps to full pressure.
    pub(crate) stroke_sample: Option<PenSample>,
    pub(crate) shot_done: bool,
    /// Set by `AppCommand::SaveDiagnosticDump`; `App::ui` flushes it with the
    /// window screenshot the command cannot take without the egui context.
    pub(crate) pending_window_dump: bool,
    /// Undo stack: incremental per-tile patches (128-px) — each entry backs up
    /// only the tiles a stroke touched. Shared via `Rc` with the live stroke so
    /// there is no full-buffer copy. A full snapshot (`None` patch) is only used
    /// for `clear_canvas` / document reset (the `bool` marks a full-buffer undo).
    pub(crate) undo_stack: Vec<UndoEntry>,
    /// The active stroke's original-tile recorder (captures tiles *before* they
    /// are painted). `None` when no stroke is in flight.
    pub(crate) stroke_recorder: Option<PaintRecorder>,
    /// The last finished stroke, kept "live": editing a brush parameter
    /// re-renders it in place on the canvas (restore `baseline`, replay with the
    /// current brush). A new stroke freezes this one (it stays baked into the
    /// canvas) and takes over as the live stroke. `baseline` is an `Rc` shared
    /// with the matching `undo_stack` entry — no extra full-buffer copy.
    pub(crate) live_stroke: Option<LiveStroke>,
    /// The paint colour the current live stroke was last rendered with. Used to
    /// detect a colour change (from the colour wheel) and re-render, since the
    /// colour is not part of `tools.brush`.
    pub(crate) live_render_for_color: Option<Srgba>,
    /// Cached brush-editor preview: `(source draft, paint colour, recoloured
    /// preview)`. The panel rebuilds only when the draft or colour changed, so
    /// an idle frame does zero clones and zero recolours.
    preview_cache: Option<(PixelBrushParams, Srgba, PixelBrushParams)>,
    /// Latest tablet feed sample (Some = pen in use, None = mouse). An `Arc` +
    /// `Mutex` because craft-tablet's X11 reader calls the sink from a
    /// background thread (the sink must be `Send + Sync`); reads take the lock
    /// only briefly and never across rendering/painting.
    pub(crate) tablet: Arc<Mutex<Option<TabletSample>>>,
    /// The `craft::tablet::egui::Tablet` driver: owns the per-platform pen
    /// readers (AppKit, XInput2, Wayland tablet-v2, Windows Ink/WinTab) and
    /// adds the pen to each frame's input from `raw_input_hook` (ADR-0003).
    pub(crate) tablet_driver: Option<craft::tablet::egui::Tablet>,
    /// Working color (foreground) and the craft Color panel's settings
    /// (ADR-0009; craft-color-ui).
    pub(crate) brush_color: Srgba,
    pub(crate) color_ctx: ColorPanelCtx,
    /// Swatches shown under the panel and the colours used by recent strokes.
    pub(crate) palette: Vec<(Label, Srgba)>,
    pub(crate) color_history: Vec<Srgba>,
    pub(crate) pressure_sim: f32,
    /// Curve options shared by the tool settings, brush editor and strokes.
    pub(crate) brush_editor: BrushEditor,
    /// Who draws the window frame, decided once at startup (craft-window).
    pub(crate) frame: crate::window::Frame,
    /// The macOS menu bar driver, polled each frame.
    #[cfg(target_os = "macos")]
    pub(crate) native_menu: Option<craft::menu::NativeMenu>,
    /// Interface language preference (`auto` or a code) and its resolution.
    pub(crate) language: String,
    pub(crate) lang: craft::i18n::Lang,
    /// The craft framework's host, rebuilt when the language changes.
    pub(crate) host: Arc<craft::host::Host>,
    /// Native file-picker service (craft::dialogs): queued picks answered on a
    /// later frame, never a blocking dialog inside a UI handler (ADR-0022).
    pub(crate) file_service: Arc<dyn craft::host::Files>,
    /// The file-picker panels, pumped once per frame with the window as parent.
    pub(crate) file_panels: crate::app::file_import::FilePanels,
    /// Live asset import picks, keyed by the ticket that asked for them.
    pub(crate) import_picks: Vec<(craft::host::PickId, crate::app::file_import::ImportTarget)>,
    /// The docked CSP-style Asset Manager panel state.
    pub(crate) asset_manager: crate::asset_manager::AssetManagerState,
    pub(crate) line_ms_sum: f32,
    pub(crate) line_ms_worst: f32,
    pub(crate) line_n: u32,
    pub(crate) stats: String,
    pub(crate) stats_since: Instant,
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
        // Native file picker (craft::dialogs): queued, answered on a later
        // frame. Wired into the host so any host.files() path uses it too.
        let (file_service, file_panels) = crate::app::file_import::build_service(&cc.egui_ctx);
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
        // Pen tablet input beside winit (ADR-0003): craft-tablet reads the pen
        // on every desktop platform (AppKit, XInput2/Xwayland, native Wayland
        // tablet-v2, Windows Ink/WinTab). Position still comes from egui; the
        // sink converts each `craft::tablet::Sample` into the workspace's
        // normalized `TabletSample`, which the stroke path reads.
        let tablet = Arc::new(Mutex::new(None));
        let tablet_driver = {
            let feed = tablet.clone();
            let sink = move |sample: Option<craft::tablet::Sample>| {
                let mapped = sample.map(|s| {
                    crita_input::TabletSample::from_radians(
                        s.pressure, s.tilt, s.rotation, s.eraser,
                    )
                });
                if let Ok(mut slot) = feed.lock() {
                    *slot = mapped;
                }
            };
            let options = craft::tablet::egui::Options::new("crita")
                // Windows Ink (the default on Windows) is filtered by
                // `frame_force`; `CRITA_WINTAB=1` opts into WinTab for drivers
                // with Windows Ink off.
                .wintab(std::env::var_os("CRITA_WINTAB").is_some())
                .sink(sink);
            let driver = craft::tablet::egui::Tablet::start(
                &cc.egui_ctx,
                cc.winit_window().cloned(),
                options,
            );
            // Native Wayland: the compositor stops moving the pointer with the
            // pen outside the surface the reader owns, so embed viewports to
            // keep the pen reaching the app's floating windows.
            if driver.wayland_reader_started() {
                cc.egui_ctx.set_embed_viewports(true);
            }
            Some(driver)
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
            pending_window_dump: false,
            undo_stack: Vec::new(),
            stroke_recorder: None,
            live_stroke: None,
            live_render_for_color: None,
            preview_cache: None,
            tablet,
            tablet_driver,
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
            file_service: file_service.clone(),
            file_panels,
            import_picks: Vec::new(),
            asset_manager: crate::asset_manager::AssetManagerState::default(),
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
    pub(crate) fn physical_brush_size(&self) -> f32 {
        // The backing buffer is the physical document, so dpi_scale = 1.
        self.tools.physical_brush_params(1.0).size
    }

    /// Size of the physical backing buffer; dirty rects are tracked in these
    /// and craft's document is this size (100 % = one physical px per device
    /// px, so the view's framing and zoom stay exact).
    pub(crate) fn physical_size(&self) -> [usize; 2] {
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
        // Quantize the desired window to powers of two (1,2,4,8,16). Small zoom
        // steps then keep the same prefilter, so a full-document
        // `box_blur_premultiplied` + `mark_all` no longer fires every tick.
        let desired = if p.is_finite() && p > 0.0 && p < 1.0 {
            let want = ((1.0 / p).round() as u32).clamp(1, 16);
            want.next_power_of_two().min(16)
        } else {
            1
        };
        // Hysteresis (~15 %): only switch a step when clearly past it, so
        // zooming near a threshold does not flap between two levels.
        if desired == self.prefilter {
            return;
        }
        let current = self.prefilter.max(1) as f32;
        let ratio = desired as f32 / current;
        let crossed = ratio >= 1.15 || ratio <= 1.0 / 1.15;
        if !crossed && desired != 1 && self.prefilter != 1 {
            return;
        }
        self.prefilter = desired;
        // The sampled pixels change: re-read the whole texture once.
        self.canvas_damage.mark_all(self.physical_size());
    }

    /// Padding for the dirty rectangle of a segment: the brush radius plus
    /// the extra extent a non-circular tip can reach when rotated. A rotated
    /// rectangle protrudes up to `radius·√2` from its center; uploading only
    /// `radius` clipped its corners and left the outer edge of curves broken.
    pub(crate) fn dirty_radius(&self) -> f32 {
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
    pub(crate) fn sync_canvas_scale(&mut self, ctx: &egui::Context) {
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
    pub(crate) fn current_brush(&self) -> Box<dyn PaintOp> {
        self.tools.build_paint_op(1.0)
    }

    /// The brush exactly as the canvas paints with it: physical size,
    /// `device_scale` = DPI, foreground/background colours, auto-mix and the
    /// stabilization in physical units. Used both to build the live paint op
    /// and to record `StrokeCommand.brush`, so a replay reproduces the same
    /// dabs on any DPI (logical vs physical divergence was the replay bug).
    pub(crate) fn physical_brush_params(&self) -> PixelBrushParams {
        // The backing buffer is the physical document, so dpi_scale = 1.
        self.tools.physical_brush_params(1.0)
    }

    pub(crate) fn sample(&self, cx: f32, cy: f32) -> PenSample {
        // A tablet reading is the pen, even at pressure 0 (proximity); the
        // fallback to the simulated pressure is only for a mouse (feed None).
        let current = *self
            .tablet
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut s, fallback) = match current {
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
    pub(crate) fn pick_at(&mut self, pos: (f32, f32)) {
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

    /// Pushes a **full-buffer** undo entry. Used only by `clear_canvas` and the
    /// document reset, where the whole canvas must come back (a stroke uses the
    /// incremental per-tile recorder instead).
    pub(crate) fn snapshot(&mut self) {
        self.undo_stack
            .push(UndoEntry::Full(Rc::new(self.canvas.data.clone())));
        if self.undo_stack.len() > 8 {
            self.undo_stack.remove(0);
        }
    }

    /// Runs any native-import request the brush editor queued this frame (its
    /// pickers' Import buttons, the Predefined tab's Import…) through the
    /// craft::dialogs service, recording the ticket to collect later.
    pub(crate) fn service_import_requests(&mut self) {
        use crate::app::file_import::{queue_pick, ImportTarget};
        // Requests raised by the brush editor's pickers (a tip/texture import).
        if let Some(req) = self.brush_editor.pending_import.take() {
            let target = ImportTarget::BrushPicker(req.kind);
            let id = queue_pick(self.file_service.as_ref(), target);
            self.import_picks.push((id, target));
        }
        // Requests raised by the Asset Manager panel.
        for target in self.asset_manager.take_import_requests() {
            let id = queue_pick(self.file_service.as_ref(), target);
            self.import_picks.push((id, target));
        }
    }

    /// Collects answered import picks: indexes each file with the catalog and
    /// selects it in the editor (or shows the failure inline on its picker).
    pub(crate) fn collect_import_answers(&mut self) {
        if self.import_picks.is_empty() {
            return;
        }
        use crate::app::file_import::ImportTarget;
        let answers =
            crate::app::file_import::collect(self.file_service.as_ref(), &mut self.import_picks);
        for (target, result) in answers {
            match (target, result) {
                (ImportTarget::File, Ok(path)) => match self.brush_editor.assets.import_file(&path)
                {
                    Some(id) => {
                        self.asset_manager.select_imported(&id);
                        self.asset_manager.refresh(&self.brush_editor.assets);
                    }
                    None => self
                        .asset_manager
                        .set_status(format!("Could not read {}", path.display())),
                },
                (ImportTarget::BrushPicker(kind), Ok(path)) => {
                    // Force the picked kind so a tip/texture import classifies
                    // correctly regardless of its folder.
                    let hint = match kind {
                        crita_assets::AssetKind::Pattern
                        | crita_assets::AssetKind::PaperTexture => {
                            crate::brush_assets::CatalogKind::Pattern
                        }
                        _ => kind,
                    };
                    match self.brush_editor.assets.import_file_as(&path, Some(hint)) {
                        Some(id) => {
                            // Apply to the active brush immediately + select in
                            // the Asset Manager.
                            self.apply_brush_picker_import(kind, &id);
                            self.asset_manager.select_imported(&id);
                            self.asset_manager.refresh(&self.brush_editor.assets);
                        }
                        None => self.brush_editor.report_picker_import_error(
                            kind,
                            format!("Could not read {}", path.display()),
                        ),
                    }
                }
                (ImportTarget::Bundle, Ok(path)) => {
                    match self.brush_editor.assets.import_bundle(&path) {
                        Ok(slug) => {
                            self.asset_manager
                                .set_status(format!("Imported pack '{slug}'"));
                            self.asset_manager.refresh(&self.brush_editor.assets);
                        }
                        Err(e) => self
                            .asset_manager
                            .set_status(format!("Bundle import failed: {e}")),
                    }
                }
                (ImportTarget::BrushPicker(kind), Err(msg)) => {
                    self.brush_editor.report_picker_import_error(kind, msg)
                }
                (_, Err(msg)) => self.asset_manager.set_status(msg),
            }
        }
    }

    pub(crate) fn tick_stats(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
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
                            self.dispatch(AppCommand::TogglePanel(id.to_string()));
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
    pub(crate) fn color_panel(&mut self, ui: &mut egui::Ui) {
        self.color_ctx.show(
            ui,
            &mut self.brush_color,
            &self.palette,
            &self.color_history,
        );
        // The core owns the paint state; the UI panel only reflects/edits it.
        self.tools.foreground = Rgba {
            r: self.brush_color.r,
            g: self.brush_color.g,
            b: self.brush_color.b,
            a: 1.0,
        };
        let bg = self.color_ctx.background();
        self.tools.background = Rgba {
            r: bg.r,
            g: bg.g,
            b: bg.b,
            a: 1.0,
        };
        self.tools.transparent_erase = self.color_ctx.no_color();
    }

    pub(crate) fn brush_editor_panel(&mut self, ui: &mut egui::Ui) {
        // The preview strip is a logical-space thumbnail (1 px ≈ 1 point), so
        // it keeps the logical `brush_size`; the real canvas below paints in
        // physical pixels via `physical_brush_size`.
        //
        // Rebuild the recoloured preview params only when the draft or the paint
        // colour changed (an idle frame reuses the cache, no clone).
        // Compare the cached preview's brush AND colour against the current
        // draft/content. `preview.color` was set to the paint colour, so we must
        // compare against `opts` with that same colour applied (a raw
        // `*brush != opts` always differed because `opts.color` is BLACK — the
        // stroke colour comes from `foreground`/the picker, not `opts.color`).
        // Compare the cached *source* draft + colour against the current ones:
        // no clone when unchanged (an idle frame is a cheap struct compare). The
        // earlier version compared the recoloured preview against `opts` and
        // always differed, rebuilding every frame.
        let need = match &self.preview_cache {
            Some((draft, color, _)) => {
                *draft != self.brush_editor.opts || *color != self.brush_color
            }
            None => true,
        };
        if need {
            let mut preview = self.brush_editor.opts.clone();
            preview.color = Rgba {
                r: self.brush_color.r,
                g: self.brush_color.g,
                b: self.brush_color.b,
                a: 1.0,
            };
            self.preview_cache = Some((self.brush_editor.opts.clone(), self.brush_color, preview));
        }
        let preview = &self.preview_cache.as_ref().expect("built above").2;
        self.brush_editor.show(ui, preview);
    }

    /// The CSP-style Asset Manager panel: browse/filter libraries, apply tips /
    /// textures / presets to the active brush. Applies the selection into the
    /// `ToolState` + `BrushEditor` (the same fields the brush editor commits).
    pub(crate) fn asset_manager_panel(&mut self, ui: &mut egui::Ui) {
        let active_engine = self.tools.engine_id.clone();
        let apply = crate::asset_manager::show(
            ui,
            &mut self.asset_manager,
            &mut self.brush_editor.assets,
            &active_engine,
        );

        // A `.kpp` preset mapped by the panel is installed into the active brush.
        if let Some((params, _unsupported, name)) = self.asset_manager.preset_to_apply.take() {
            // Preserve the current colour (foreground comes from the picker).
            let color = self.brush_editor.opts.color;
            self.brush_editor.opts = params;
            self.brush_editor.opts.color = color;
            // A preset's texture is resolved by filename inside the engine; the
            // display name is only known for picker/manager selections, so clear
            // it here to avoid showing a stale name.
            self.brush_editor.texture_name.clear();
            // Name the applied preset (or the resolved tip), cleared for Auto.
            self.brush_editor.selected_tip_id = None;
            self.brush_editor.predefined_name =
                if self.brush_editor.opts.brush_type == crita_brush_engine::BrushType::Auto {
                    String::new()
                } else {
                    name
                };
            // The dock's end-of-frame commit (`set_brush`) installs it.
        }

        if let crate::asset_manager::AssetApply::Applied { id } = apply {
            self.apply_asset_to_brush(&id);
        }
    }

    /// Applies a freshly imported (picker) file to the active brush: a tip is
    /// bound as the sampled tip, a texture as the texture bitmap.
    fn apply_brush_picker_import(
        &mut self,
        kind: crita_assets::AssetKind,
        id: &crita_assets::AssetId,
    ) {
        match kind {
            crita_assets::AssetKind::Pattern
            | crita_assets::AssetKind::PaperTexture
            | crita_assets::AssetKind::Tone => {
                if let Some(tile) = self.brush_editor.assets.load_texture(id) {
                    self.brush_editor.opts.texture.bitmap = Some(tile);
                    self.brush_editor.opts.texture.enabled = true;
                    if let Some(name) = self.brush_editor.assets.name_of(id) {
                        self.brush_editor.texture_name = name;
                    }
                }
            }
            _ => {
                let spacing = self.brush_editor.assets.suggested_spacing(id);
                let name = self
                    .brush_editor
                    .assets
                    .name_of(id)
                    .unwrap_or_else(|| "Imported".to_owned());
                self.brush_editor.apply_picked_tip(id, &name, spacing);
            }
        }
    }

    /// Applies an asset id from the Asset Manager to the active brush: a tip
    /// becomes the sampled tip, a texture becomes the texture bitmap.
    fn apply_asset_to_brush(&mut self, id: &crita_assets::AssetId) {
        let Some(entry) = self.brush_editor.assets.entry(id) else {
            return;
        };
        match entry.kind {
            crita_assets::AssetKind::BrushTip => {
                let spacing = self.brush_editor.assets.suggested_spacing(id);
                let name = entry.name.clone();
                self.brush_editor.apply_picked_tip(id, &name, spacing);
                // `brush_editor.opts.sampled` is committed by the dock next frame.
            }
            crita_assets::AssetKind::PaperTexture | crita_assets::AssetKind::Pattern => {
                if let Some(tile) = self.brush_editor.assets.load_texture(id) {
                    self.brush_editor.opts.texture.bitmap = Some(tile);
                    self.brush_editor.opts.texture.enabled = true;
                    if let Some(name) = self.brush_editor.assets.name_of(id) {
                        self.brush_editor.texture_name = name;
                    }
                }
            }
            _ => {}
        }
    }

    /// The left tool bar (ADR-0026): a frame-responsive palette of `craft` SVG
    /// icons that selects on the primary press, inside the panel's live room.
    pub(crate) fn tools_panel(&mut self, ui: &mut egui::Ui) {
        let items: Vec<_> = Tool::ICONS
            .iter()
            .map(|(tool, _)| (tool.icon_id(), *tool))
            .collect();
        let mut palette = crate::widgets::ToolPalette::new(&items, self.tool);
        if let Some(tool) = palette.show(ui) {
            self.dispatch(AppCommand::SelectTool(tool));
        }
    }

    pub(crate) fn tool_group_panel(&mut self, ui: &mut egui::Ui) {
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

    pub(crate) fn tool_settings_panel(&mut self, ui: &mut egui::Ui) {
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
            if !self
                .brush_editor
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::General(id))
            {
                continue;
            }
            match id {
                OptionId::Size => {
                    // Same range/scale as Brush Tip -> Diameter (both edit
                    // `opts.size`) so the two never disagree above 120 px.
                    crate::widgets::slider_f32_unit(
                        ui,
                        &mut self.brush_editor.opts.size,
                        1.0..=1000.0,
                        crate::i18n::t("Brush size"),
                        crate::widgets::Unit::Px,
                        2,
                        true,
                        true,
                    );
                }
                OptionId::Opacity => {
                    // Both Tool Settings and Advanced Tool Settings -> General ->
                    // Opacity mirror the same `opts.opacity` (0..=1, shown as a
                    // 0..100 % control), exactly like the General panel in
                    // dynamics_tab. `opacity_option.strength` stays at 1.0 (see
                    // params.rs) so the curve never attenuates opacity twice.
                    let mut v = self.brush_editor.opts.opacity * 100.0;
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut v,
                        0.0..=100.0,
                        crate::i18n::t("Opacity %"),
                        crate::widgets::Unit::Percent,
                        0,
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.opacity = (v / 100.0).clamp(0.0, 1.0);
                    }
                }
                OptionId::Flow => {
                    let mut v = (self.brush_editor.opts.flow_option.strength * 100.0) as f32;
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut v,
                        0.0..=100.0,
                        crate::i18n::t("Flow %"),
                        crate::widgets::Unit::Percent,
                        0,
                        false,
                        true,
                    ) {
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
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut deg,
                        -180.0..=180.0,
                        crate::i18n::t("Angle °"),
                        crate::widgets::Unit::Degrees,
                        0,
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.tip.angle = deg.to_radians();
                        opt_changed = true;
                    }
                }
                OptionId::Ratio => {
                    let mut v = self.brush_editor.opts.ratio_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=1.0,
                        crate::i18n::t("Ratio"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.ratio_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Softness => {
                    let mut v = self.brush_editor.opts.softness_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=1.0,
                        crate::i18n::t("Softness"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.softness_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Sharpness => {
                    let mut v = self.brush_editor.opts.sharpness_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=1.0,
                        crate::i18n::t("Sharpness"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.sharpness_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Scatter => {
                    let mut v = self.brush_editor.opts.scatter_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=5.0,
                        crate::i18n::t("Scatter"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.scatter_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Mirror => {
                    ui.horizontal(|ui| {
                        ui.label(crate::i18n::t("Mirror"));
                        opt_changed |= crate::widgets::checkbox_salted(
                            ui,
                            &mut self.brush_editor.opts.mirror_option.enable_horizontal,
                            "H",
                            Some(craft::theme::ControlSize::Sm),
                            Some("ts-mirror-h"),
                        );
                        opt_changed |= crate::widgets::checkbox_salted(
                            ui,
                            &mut self.brush_editor.opts.mirror_option.enable_vertical,
                            "V",
                            Some(craft::theme::ControlSize::Sm),
                            Some("ts-mirror-v"),
                        );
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
            if !self
                .brush_editor
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::Color(item))
            {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(crate::i18n::t(item.label()));
                if item.is_checkable() {
                    let mut on = item.is_enabled(&self.brush_editor.opts);
                    if crate::widgets::checkbox_salted(
                        ui,
                        &mut on,
                        "",
                        Some(craft::theme::ControlSize::Sm),
                        Some(&format!("ts-color-{}", item.label())),
                    ) {
                        item.set_enabled(&mut self.brush_editor.opts, on);
                        color_changed = true;
                    }
                } else {
                    // Mode-only items: real compact selectors (not just text).
                    use crate::brush_editor::ColorItem as CI;
                    use crita_brush_engine::{ColorMixMode, PaintingMode, SourceMode};
                    let cd = &mut self.brush_editor.opts.color_dynamics;
                    match item {
                        CI::PaintingMode => {
                            let locked = self.brush_editor.opts.masked_brush.enabled
                                && self.brush_editor.opts.masked_brush.behavior
                                    == crita_brush_engine::MaskingBehavior::Krita;
                            let mut mode = cd.painting_mode;
                            ui.add_enabled_ui(!locked, |ui| {
                                egui::ComboBox::from_id_salt("ts_painting_mode")
                                    .selected_text(match mode {
                                        PaintingMode::BuildUp => crate::i18n::t("Build up"),
                                        PaintingMode::Wash => crate::i18n::t("Wash"),
                                        PaintingMode::Erase => crate::i18n::t("Erase"),
                                    })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut mode,
                                            PaintingMode::BuildUp,
                                            crate::i18n::t("Build up"),
                                        );
                                        ui.selectable_value(
                                            &mut mode,
                                            PaintingMode::Wash,
                                            crate::i18n::t("Wash"),
                                        );
                                    });
                            });
                            if mode != cd.painting_mode {
                                cd.painting_mode = mode;
                                color_changed = true;
                            }
                        }
                        CI::Source => {
                            let mut sm = cd.source_mode;
                            let src_label = |m: SourceMode| match m {
                                SourceMode::PlainColor => crate::i18n::t("Plain"),
                                SourceMode::Gradient => crate::i18n::t("Gradient"),
                                SourceMode::UniformRandom => crate::i18n::t("Uniform Random"),
                                SourceMode::TotalRandom => crate::i18n::t("Total Random"),
                                SourceMode::Pattern => crate::i18n::t("Pattern"),
                                SourceMode::LockedPattern => crate::i18n::t("Locked Pattern"),
                            };
                            egui::ComboBox::from_id_salt("ts_source_mode")
                                .selected_text(src_label(sm))
                                .show_ui(ui, |ui| {
                                    for m in [
                                        SourceMode::PlainColor,
                                        SourceMode::Gradient,
                                        SourceMode::UniformRandom,
                                        SourceMode::TotalRandom,
                                        SourceMode::Pattern,
                                        SourceMode::LockedPattern,
                                    ] {
                                        ui.selectable_value(&mut sm, m, src_label(m));
                                    }
                                });
                            if sm != cd.source_mode {
                                cd.source_mode = sm;
                                color_changed = true;
                            }
                        }
                        CI::ColorMixing => {
                            let mut cm = self.brush_editor.opts.color_mix_mode;
                            egui::ComboBox::from_id_salt("ts_color_mix")
                                .selected_text(match cm {
                                    ColorMixMode::None => crate::i18n::t("None"),
                                    ColorMixMode::Spectral => crate::i18n::t("Spectral (K-M)"),
                                    ColorMixMode::Pbm => crate::i18n::t("Pigment-Based Mixing"),
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut cm,
                                        ColorMixMode::None,
                                        crate::i18n::t("None"),
                                    );
                                    ui.selectable_value(
                                        &mut cm,
                                        ColorMixMode::Spectral,
                                        crate::i18n::t("Spectral (K-M)"),
                                    );
                                    ui.selectable_value(
                                        &mut cm,
                                        ColorMixMode::Pbm,
                                        crate::i18n::t("Pigment-Based Mixing"),
                                    );
                                });
                            self.brush_editor.opts.color_mix_mode = cm;
                            color_changed = true;
                        }
                        _ => {
                            ui.small(crate::i18n::t("(mode)"));
                        }
                    }
                }
            });
        }
        if color_changed {
            opt_changed = true;
        }
        // Masked Brush mirror: the `Enabled` toggle + any sub-items marked with
        // the "eye" in Advanced Tool Settings. Compact controls edit
        // `opts.masked_brush` exactly like the tree, so live preview still works
        // through the normal set_brush flow.
        {
            use crate::brush_editor::MaskedItem;
            use crita_brush_engine::MaskingCompositeOp;
            let mut masked_changed = false;
            if self
                .brush_editor
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::MaskedEnabled)
            {
                ui.horizontal(|ui| {
                    if crate::widgets::checkbox_sm(
                        ui,
                        &mut self.brush_editor.opts.masked_brush.enabled,
                        crate::i18n::t("Masked Brush"),
                    ) {
                        masked_changed = true;
                    }
                });
            }
            for item in MaskedItem::ALL {
                if !self
                    .brush_editor
                    .exposed
                    .is_exposed(crate::brush_editor::ToolSettingId::Masked(item))
                {
                    continue;
                }
                let mb = &mut self.brush_editor.opts.masked_brush;
                match item {
                    MaskedItem::BrushTip => {
                        // Behavior (Krita vs CSP/Photoshop) — compact.
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::t("Behavior"));
                            let mut beh = mb.behavior;
                            egui::ComboBox::from_id_salt("ts_masked_behavior")
                                .selected_text(match beh {
                                    crita_brush_engine::MaskingBehavior::Krita => {
                                        crate::i18n::t("Krita (Mask)")
                                    }
                                    crita_brush_engine::MaskingBehavior::CspPhotoshop => {
                                        crate::i18n::t("CSP / Photoshop (Dual)")
                                    }
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut beh,
                                        crita_brush_engine::MaskingBehavior::Krita,
                                        crate::i18n::t("Krita (Mask)"),
                                    );
                                    ui.selectable_value(
                                        &mut beh,
                                        crita_brush_engine::MaskingBehavior::CspPhotoshop,
                                        crate::i18n::t("CSP / Photoshop (Dual)"),
                                    );
                                });
                            if beh != mb.behavior {
                                mb.behavior = beh;
                                masked_changed = true;
                            }
                        });
                        // Masked spacing.
                        if crate::widgets::slider_f32(
                            ui,
                            &mut mb.spacing,
                            0.02..=10.0,
                            crate::i18n::t("Masked Spacing"),
                            false,
                            true,
                        ) {
                            masked_changed = true;
                        }
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::t("Masked Blending"));
                            let mut op = mb.composite_op;
                            egui::ComboBox::from_id_salt("ts_masked_op")
                                .selected_text(crate::i18n::t(op.label()))
                                .show_ui(ui, |ui| {
                                    for &m in &MaskingCompositeOp::ALL {
                                        ui.selectable_value(&mut op, m, crate::i18n::t(m.label()));
                                    }
                                });
                            if op != mb.composite_op {
                                mb.composite_op = op;
                                masked_changed = true;
                            }
                        });
                    }
                    MaskedItem::Opacity => {
                        // Single control = the option Strength (the same value
                        // the editor edits). No separate base opacity field.
                        let mut pct = mb.opacity * 100.0;
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut pct,
                            0.0..=100.0,
                            crate::i18n::t("Masked Opacity %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            mb.opacity = pct / 100.0;
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Flow => {
                        let mut pct = mb.flow * 100.0;
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut pct,
                            0.0..=100.0,
                            crate::i18n::t("Masked Flow %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            mb.flow = pct / 100.0;
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Size => {
                        if crate::widgets::checkbox_sm(
                            ui,
                            &mut mb.use_master_size,
                            crate::i18n::t("Use master size"),
                        ) {
                            masked_changed = true;
                        }
                        // Own vertical block, disabled while the master size wins.
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut mb.size,
                            1.0..=500.0,
                            crate::i18n::t("Masked Size"),
                            crate::widgets::Unit::Px,
                            2,
                            false,
                            !mb.use_master_size,
                        ) {
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Ratio => {
                        if crate::widgets::slider_f32(
                            ui,
                            &mut mb.tip.ratio,
                            0.0..=1.0,
                            crate::i18n::t("Masked Ratio"),
                            false,
                            true,
                        ) {
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Rotation => {
                        let mut deg = mb.tip.angle.to_degrees();
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut deg,
                            -180.0..=180.0,
                            crate::i18n::t("Masked Angle °"),
                            crate::widgets::Unit::Degrees,
                            0,
                            false,
                            true,
                        ) {
                            mb.tip.angle = deg.to_radians();
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Mirror => {
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::t("Masked Mirror"));
                            if crate::widgets::checkbox_salted(
                                ui,
                                &mut mb.mirror_option.enable_horizontal,
                                "H",
                                Some(craft::theme::ControlSize::Sm),
                                Some("ts-masked-mirror-h"),
                            ) {
                                masked_changed = true;
                            }
                            if crate::widgets::checkbox_salted(
                                ui,
                                &mut mb.mirror_option.enable_vertical,
                                "V",
                                Some(craft::theme::ControlSize::Sm),
                                Some("ts-masked-mirror-v"),
                            ) {
                                masked_changed = true;
                            }
                        });
                    }
                    MaskedItem::Scatter => {
                        let mut amt = mb.scatter_option.strength as f32;
                        if crate::widgets::slider_f32(
                            ui,
                            &mut amt,
                            0.0..=5.0,
                            crate::i18n::t("Masked Scatter"),
                            false,
                            true,
                        ) {
                            mb.scatter_option.strength = amt as f64;
                            masked_changed = true;
                        }
                    }
                }
            }
            if masked_changed {
                // Behavior/Enabled edits from Tool Settings must re-evaluate the
                // Painting Mode lock (Krita → Wash).
                self.brush_editor.sync_painting_mode_lock();
                opt_changed = true;
            }
        }
        // Texture mirror (eye in the Texture section).
        if self
            .brush_editor
            .exposed
            .is_exposed(crate::brush_editor::ToolSettingId::Texture)
        {
            use crita_brush_engine::TexturePattern;
            let tex = &mut self.brush_editor.opts.texture;
            let mut tex_changed = false;
            ui.horizontal(|ui| {
                if crate::widgets::checkbox_sm(ui, &mut tex.enabled, crate::i18n::t("Texture")) {
                    tex_changed = true;
                }
            });
            ui.add_enabled_ui(tex.enabled, |ui| {
                let mut pat = tex.pattern;
                let p_label = |m: TexturePattern| match m {
                    TexturePattern::Checker => crate::i18n::t("Checker"),
                    TexturePattern::Dots => crate::i18n::t("Dots"),
                    TexturePattern::Noise => crate::i18n::t("Noise"),
                };
                egui::ComboBox::from_id_salt("ts_texture_pattern")
                    .selected_text(p_label(pat))
                    .show_ui(ui, |ui| {
                        for m in [
                            TexturePattern::Checker,
                            TexturePattern::Dots,
                            TexturePattern::Noise,
                        ] {
                            ui.selectable_value(&mut pat, m, p_label(m));
                        }
                    });
                if pat != tex.pattern {
                    tex.pattern = pat;
                    tex_changed = true;
                }
                let mut strength = tex.strength * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut strength,
                    0.0..=100.0,
                    crate::i18n::t("Strength %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    tex.strength = strength / 100.0;
                    tex_changed = true;
                }
            });
            if tex_changed {
                opt_changed = true;
            }
        }
        // Stabilization mirror (eye in the Stabilization section).
        if self
            .brush_editor
            .exposed
            .is_exposed(crate::brush_editor::ToolSettingId::Stabilization)
        {
            use crita_brush_engine::StabilizationMode;
            let st = &mut self.brush_editor.opts.stabilization;
            let mut st_changed = false;
            let current = st.mode.name();
            egui::ComboBox::from_id_salt("ts_stabilization_mode")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for mode in [
                        StabilizationMode::None,
                        StabilizationMode::Basic,
                        StabilizationMode::Weighted,
                        StabilizationMode::Stabilizer,
                        StabilizationMode::Pixel,
                    ] {
                        if ui
                            .selectable_value(&mut st.mode, mode, mode.name())
                            .changed()
                        {
                            st_changed = true;
                        }
                    }
                });
            if st_changed {
                opt_changed = true;
            }
        }
        let _ = opt_changed;
        ui.add_space(6.0);
        ui.label(crate::i18n::t(
            "More options in the Advanced Tool Settings tab",
        ));
        ui.add_space(6.0);

        // Document: a separate, visually delimited block below the tool
        // settings (preset + history).
        ui.add_space(8.0);
        ui.separator();
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.label(egui::RichText::new(crate::i18n::t("Document")).strong());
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
            ui.horizontal(|ui| {
                if ui.button(crate::i18n::t("Undo")).clicked() {
                    self.dispatch(AppCommand::Undo);
                }
                if ui.button(crate::i18n::t("Clear")).clicked() {
                    self.dispatch(AppCommand::ClearCanvas);
                }
            });
        });

        // Diagnostics: tucked away so it does not clutter the artist's flow.
        ui.add_space(4.0);
        egui::CollapsingHeader::new(crate::i18n::t("Diagnostics"))
            .default_open(false)
            .show(ui, |ui| {
                if ui
                    .button(crate::i18n::t("Save diagnostic dump"))
                    .on_hover_text(crate::i18n::t(
                        "Writes the canvas and window pixels to target/tmp",
                    ))
                    .clicked()
                {
                    self.dispatch(AppCommand::SaveDiagnosticDump);
                }
            });
    }

    /// Status bar: latency telemetry and the live tablet readout (the
    /// "early tablet debugger" from ADR-0003).
    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.stats);
                ui.separator();
                let tablet_current = *self
                    .tablet
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let tablet_info = match tablet_current {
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
    pub(crate) fn canvas_body(&mut self, ui: &mut egui::Ui) {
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
    pub(crate) fn physical_smoothing(&self) -> Stabilization {
        self.tools.physical_smoothing(1.0)
    }

    pub(crate) fn stroke_input(&self, pen: PenSample, time_ms: f64) -> StrokeSample {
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
    /// Copies the colour panel's current paint state into the core `ToolState`
    /// (the single source of truth). Called before any painting/replay so the
    /// engine always sees the up-to-date foreground/background/erase flag.
    pub(crate) fn sync_tools_color(&mut self) {
        self.tools.foreground = Rgba {
            r: self.brush_color.r,
            g: self.brush_color.g,
            b: self.brush_color.b,
            a: 1.0,
        };
        let bg = self.color_ctx.background();
        self.tools.background = Rgba {
            r: bg.r,
            g: bg.g,
            b: bg.b,
            a: 1.0,
        };
        self.tools.transparent_erase = self.color_ctx.no_color();
    }

    pub(crate) fn begin_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        self.sync_tools_color();
        // Start the incremental undo recorder for this stroke (no full-buffer
        // snapshot): the tiles this segment touches are backed up *before* they
        // are painted, in the callbacks below.
        self.stroke_recorder = Some(PaintRecorder::new());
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
        // Take the recorder out of `self` so the capture closure can borrow the
        // canvas immutably while the session borrows it mutably (the recorder is
        // independent memory): put it back after.
        // Back up the tiles this segment can paint BEFORE the engine paints.
        // The stabilization filter only emits points on the raw-input segment,
        // so a radius-padded bbox around it is a safe superset.
        if let Some(rec) = self.stroke_recorder.as_mut() {
            let seg = DirtyRect::around(pos, pos, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(seg));
        }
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

    pub(crate) fn continue_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        if self.stroke.is_none() {
            return;
        }
        let tablet_current = *self
            .tablet
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(t) = tablet_current {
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
        // Back up the tiles the segment [last, pos] can paint BEFORE the engine
        // paints (radius-padded bbox is a safe superset of the filtered points).
        if let Some(rec) = self.stroke_recorder.as_mut() {
            let seg = DirtyRect::around(last, pos, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(seg));
        }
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

    pub(crate) fn end_stroke(&mut self, ctx: &egui::Context) {
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let mut dirty: Option<DirtyRect> = None;
        let last_pos = self.last_pos.unwrap_or((0.0, 0.0));
        // Back up the tiles the finishing tail can paint BEFORE it paints.
        if let Some(rec) = self.stroke_recorder.as_mut() {
            let seg = DirtyRect::around(last_pos, last_pos, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(seg));
        }
        if let Some(session) = self.stroke.as_mut() {
            let mut painted = last_pos;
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
            let brush = self
                .stroke_brush
                .take()
                .unwrap_or_else(|| self.physical_brush_params());
            self.journal.paint_stroke(StrokeCommand {
                points: points.clone(),
                brush,
            });
            // Close the recorder into an `Rc<UndoTilePatch>` shared by the undo
            // stack AND the live stroke (one copy). The patch holds the tiles'
            // pre-stroke originals, captured before painting.
            let dirty_bounds = dirty.map(dirty_to_rect).unwrap_or_default();
            let recorder = self.stroke_recorder.take();
            match recorder.and_then(PaintRecorder::finish) {
                Some(patch) => {
                    self.undo_stack.push(UndoEntry::Tiles(Rc::clone(&patch)));
                    while self.undo_stack.len() > 8 {
                        self.undo_stack.remove(0);
                    }
                    self.live_stroke = Some(LiveStroke::new(patch, points, dirty_bounds));
                }
                None => {
                    // Nothing was captured (e.g. a zero-area stroke): no undo.
                    self.live_stroke = None;
                }
            }
            // Remember the colour this stroke was painted with, so a colour
            // change on the wheel is detected and re-renders it.
            self.live_render_for_color = Some(self.brush_color);
        }
        if std::env::var_os("CRITA_DUMP").is_some() {
            dump_canvas(&self.canvas);
            request_window_dump(ctx);
        }
        self.stroke = None;
        self.stroke_recorder = None;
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
    pub(crate) fn rerender_live_stroke(&mut self) {
        self.sync_tools_color();
        let brush = self.physical_brush_params();
        let Some(live) = self.live_stroke.as_mut() else {
            return;
        };
        // `rerender` restores only the stroke's original tiles, replays the
        // points, and returns the union rect that changed — so we re-upload only
        // that rect instead of the whole document.
        let dirty = live.rerender(&mut self.canvas, brush);
        if !dirty.is_empty() {
            self.canvas_damage.mark(DirtyRect {
                min: [dirty.min[0].max(0) as usize, dirty.min[1].max(0) as usize],
                max: [dirty.max[0].max(0) as usize, dirty.max[1].max(0) as usize],
            });
        }
        // Remember the colour this render used so the wheel check is stable.
        self.live_render_for_color = Some(self.brush_color);
    }

    /// Gated live-preview step used by the per-frame hook: re-render the last
    /// stroke only when the editor's "Live Preview" checkbox is on and no
    /// stroke is in flight. Off = edits change the current brush only, the
    /// canvas is left untouched.
    pub(crate) fn maybe_rerender_live_stroke(&mut self) {
        if self.brush_editor.live_preview && self.stroke.is_none() {
            self.rerender_live_stroke();
        }
    }

    /// Airbrush timer step: while a stroke is active on a brush with Airbrush
    /// enabled, feed the frame's elapsed time to the engine, which paints the
    /// time-based dabs (even with the pointer still) and returns the dirty
    /// bbox. The UI only re-uploads that rect — no painting logic here.
    pub(crate) fn airbrush_step(&mut self, ctx: &egui::Context) {
        if self.stroke.is_none() {
            self.airbrush_clock = None;
            return;
        }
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
        // Capture the tiles the airbrush dabs can reach (around the last pointer
        // position, within the brush radius) BEFORE the engine paints them, so
        // undo/live-preview can restore them.
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        if let (Some(rec), Some(last)) = (self.stroke_recorder.as_mut(), self.last_pos) {
            let rect = DirtyRect::around(last, last, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(rect));
        }
        let Some(session) = self.stroke.as_mut() else {
            return;
        };
        if let Some((min, max)) = session.tick_airbrush(&mut self.canvas, dt) {
            self.canvas_damage.mark(DirtyRect { min, max });
        }
        // Keep animating while the stroke is alive (the pointer may be still).
        ctx.request_repaint();
    }
}

/// Converts the UI dirty rect (inclusive `min`/`max`) to the engine undo rect.
fn dirty_to_rect(rect: DirtyRect) -> crita_engine::UndoRect {
    crita_engine::UndoRect::new(
        [rect.min[0] as i32, rect.min[1] as i32],
        [rect.max[0] as i32, rect.max[1] as i32],
    )
}
