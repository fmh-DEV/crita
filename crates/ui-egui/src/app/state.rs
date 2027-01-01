//! Application state: `CritaApp` and its document/history/tool management,
//! plus the document presets, tool enum and the live-stroke state.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft::behavior::dock::Workspace;
use craft::behavior::kurbo::Point;
use craft::behavior::CanvasView;
use craft::host::target::{Backend, ShellInfo};
use craft::ui::contract::Tracked;
use craft::ui::fonts::{I18nScripts, UiFonts};
use craft::ui::runtime::{InstallError, InstallSpec};
use craft::ui::shell::embed::{self};
use craft::window::system::SystemWindows;
use crita_brush_engine::{
    Image, PaintOp, PenSample, PixelBrushParams, Rgba, StrokeSample, StrokeSession, Surface,
    TipType,
};
use crita_engine::{max_scatter_reach_px, History, LiveStroke, SparseTileCapture, ToolState};
use crita_input::TabletSample;
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::canvas::{CanvasDamage, DirtyRect};
use crate::color_panel::ColorPanelCtx;
use crate::panels::{self, Specs};
use craft::theme::Srgba;
use craft::ui::runtime::env::Label;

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
    Eraser,
    Eyedropper,
}

impl Tool {
    /// Tools exposed on the left toolbar with their `craft` SVG icon id
    /// (ADR-0026). Only tools with real canvas behaviour exist in the enum:
    /// Brush paints, Eraser removes alpha (destination-out) and Eyedropper
    /// picks colour; Fill and Select stay off until they have a handler.
    pub(crate) const ICONS: [(Tool, &'static str); 3] = [
        (Tool::Brush, "brush"),
        (Tool::Eraser, "eraser"),
        (Tool::Eyedropper, "eyedropper"),
    ];

    /// The tool's accessible name and tooltip, as a lookup key for `i18n::t`
    /// ("Brush", "Eraser", "Eyedropper").
    pub(crate) fn label(self) -> &'static str {
        match self {
            Tool::Brush => "Brush",
            Tool::Eraser => "Eraser",
            Tool::Eyedropper => "Eyedropper",
        }
    }

    /// A stable, ASCII name for ids and salts.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Tool::Brush => "brush",
            Tool::Eraser => "eraser",
            Tool::Eyedropper => "eyedropper",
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

pub struct CritaApp {
    /// The live dock workspace; changes only through `panels::apply`.
    pub(crate) dock: Arc<Workspace<String>>,
    /// Panel specs, kept across frames (the dock reads them every pass).
    pub(crate) specs: Arc<Tracked<Specs>>,
    pub(crate) tool: Tool,
    /// `paintopid` of the engine selected in the tool group panel.
    /// Tool state owned by the core: engine, brush preset and smoothing.
    pub(crate) tools: ToolState,
    /// Unified document undo/redo history (`TilePatch` strokes and reversible
    /// layer tree edits; `SetBrush` slider changes never enter it, ADR-0028 §3).
    pub(crate) history: History,
    /// Per-stroke sparse `before` tile backup accumulator over the active layer.
    pub(crate) stroke_recorder: Option<SparseTileCapture>,
    /// Sliding 128-row-aligned band staging for the active layer during an
    /// in-progress stroke (ADR-0029 Phase 2.5): brush kernels paint on native
    /// `Image` slices inside `BandScratch` without a full-canvas `to_dense()`,
    /// flushing dirty rows back into the layer `SparseImage` per segment.
    pub(crate) stroke_band: Option<(crita_engine::LayerId, crita_brush_engine::BandScratch)>,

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
    /// Lazy CPU display mirror read by the non-GPU `CanvasSource` fallback and
    /// diagnostic dumps. Stays `None` (0 bytes) while the GPU compositor is active.
    pub(crate) canvas: Option<Image>,
    /// Layer stack document (paint target is `active` layer; `canvas` above is the display mirror).
    pub(crate) document: crita_engine::Document,
    /// Grouped `.crita` file I/O and unsaved-discard UI state (S3).
    pub(crate) doc_io: super::doc_io::DocIoState,
    /// Display mirror recomposition ms accumulated per stats window.
    pub(crate) comp_ms_window: f64,
    /// Layer panel thumbnail cache, per-layer revisions and rename draft.
    pub(crate) layers_ui: super::layers::LayersUiState,
    /// Document size preset (A4 at 300/450/600 dpi). Changing it rebuilds the
    /// canvas at the new physical size.
    pub(crate) doc: DocPreset,
    /// The craft canvas view (fit/zoom/pan are craft's, ADR-0016/0018).
    pub(crate) canvas_view: CanvasView,
    /// Dirty tracking/revision the craft `RasterSource` reads.
    pub(crate) canvas_damage: CanvasDamage,
    pub(crate) gpu_canvas: crate::canvas_wgpu::CanvasGpuState,
    /// Box window (physical px) each display texel is averaged over when the
    /// view minifies, so a bilinear-minified sample reads an area average
    /// instead of a single texel and the AA ramp survives. `1` = off.
    pub(crate) prefilter: u32,
    /// When true (inside `canvas_body`'s `ToolHost::run`), stroke dirty rects
    /// are unioned here and recomposed once per frame instead of once per
    /// pointer-move event. Standalone test calls keep immediate recomposition.
    pub(crate) defer_stroke_recompose: bool,
    pub(crate) pending_stroke_dirty: Option<DirtyRect>,
    /// Active stroke: path filter + paint op (created per stroke, like Krita).
    pub(crate) stroke: Option<StrokeSession>,
    /// Active multi-stroke CSP-style Liquify session (non-destructive).
    pub(crate) liquify_session: Option<crita_engine::LiquifySession>,
    pub(crate) liquify_stroke: crita_brush_engine::StrokeState,
    pub(crate) liquify_last_pos: Option<[f32; 2]>,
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
    /// The last finished stroke, kept "live": editing a brush parameter
    /// re-renders it in place with the active engine op and updates its
    /// `PaintEdit` in `history` in place (no extra history push).
    pub(crate) live_stroke: Option<LiveStroke>,
    /// The paint colour the current live stroke was last rendered with. Used to
    /// detect a colour change (from the colour wheel) and re-render, since the
    /// colour is not part of `tools.brush`.
    pub(crate) live_render_for_color: Option<Srgba>,
    /// Cached brush-editor preview: `(source draft, paint colour, recoloured
    /// preview)`. The panel rebuilds only when the draft or colour changed, so
    /// an idle frame does zero clones and zero recolours.
    pub(super) preview_cache: Option<(PixelBrushParams, Srgba, PixelBrushParams)>,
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
    /// Persistent notice when the installed ColorSmudge preset fell back from
    /// an unported strategy (cleared on next preset install).
    pub(crate) preset_strategy_notice: Option<String>,
    pub(crate) line_ms_sum: f32,
    pub(crate) line_ms_worst: f32,
    pub(crate) line_n: u32,
    /// Hot-path telemetry window (500 ms): raw move calls, their travelled
    /// distance, frames that had moves, raster read/prefilter cost and active
    /// frame intervals.
    pub(crate) move_events_window: u32,
    pub(crate) move_dist_window: f64,
    pub(crate) moves_this_frame: u32,
    pub(crate) active_frames_window: u32,
    pub(crate) read_ms_window: f64,
    pub(crate) read_px_window: u64,
    pub(crate) read_calls_window: u64,
    pub(crate) frame_ms_sum: f64,
    pub(crate) frame_ms_worst: f32,
    pub(crate) frame_dt_n: u32,
    pub(crate) last_frame_tick: Option<Instant>,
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
            history: History::default(),
            stroke_recorder: None,
            stroke_band: None,
            pixels_per_point,
            doc,
            canvas_scale: pixels_per_point,
            canvas: None,
            document: crita_engine::Document::new(canvas_w, canvas_h, doc.dpi()),
            doc_io: super::doc_io::DocIoState::default(),
            comp_ms_window: 0.0,
            layers_ui: super::layers::LayersUiState::default(),
            canvas_view,
            canvas_damage: CanvasDamage::new(),
            gpu_canvas: crate::canvas_wgpu::CanvasGpuState::new(
                cc.wgpu_render_state.as_ref(),
                (canvas_w, canvas_h),
            ),
            prefilter: 1,
            defer_stroke_recompose: false,
            pending_stroke_dirty: None,
            stroke: None,
            liquify_session: None,
            liquify_stroke: crita_brush_engine::StrokeState::default(),
            liquify_last_pos: None,
            airbrush_clock: None,
            last_input: None,
            stroke_points: Vec::new(),
            stroke_brush: None,
            last_pos: None,
            stroke_sample: None,
            shot_done: false,
            pending_window_dump: false,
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
            preset_strategy_notice: None,
            line_ms_sum: 0.0,
            line_ms_worst: 0.0,
            line_n: 0,
            move_events_window: 0,
            move_dist_window: 0.0,
            moves_this_frame: 0,
            active_frames_window: 0,
            read_ms_window: 0.0,
            read_px_window: 0,
            read_calls_window: 0,
            frame_ms_sum: 0.0,
            frame_ms_worst: 0.0,
            frame_dt_n: 0,
            last_frame_tick: None,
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
        if self.tools.engine_id == "deformbrush" {
            return self.tools.physical_liquify_params(1.0).size;
        }
        self.tools.physical_brush_params(1.0).size
    }

    /// Size of the physical backing buffer; dirty rects are tracked in these
    /// and craft's document is this size (100 % = one physical px per device
    /// px, so the view's framing and zoom stay exact).
    pub(crate) fn physical_size(&self) -> [usize; 2] {
        [self.document.width, self.document.height]
    }

    #[cfg(test)]
    pub(crate) fn canvas_ref(&self) -> &Image {
        self.canvas.as_ref().expect("cpu canvas mirror allocated")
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
    pub(super) fn update_prefilter(&mut self, zoom: f64) {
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
        let base = if self.tools.engine_id == "defaultbrush" {
            self.brush_editor
                .opts
                .tip
                .max_alpha_half_extent(radius, self.brush_editor.opts.rotation_option.is_checked)
        } else {
            // ColorSmudge dabs stamp the sampled/predefined bitmap rotated by
            // `tip.angle`: a non-square tip reaches beyond size/2 along its
            // diagonal (`(a,b)` rotated half-extents), which plain `radius`
            // clipped from display uploads at e.g. 45°.
            let p = self.tools.physical_brush_params(1.0);
            let (w, h) = (p.sampled.bitmap.width, p.sampled.bitmap.height);
            if p.brush_type != crita_brush_engine::BrushType::Predefined || w == 0 || h == 0 {
                p.tip
                    .max_alpha_half_extent(radius, p.rotation_option.is_checked)
            } else {
                let maxwh = w.max(h) as f32;
                let ax = (w as f32 / maxwh) * radius;
                let ay = (h as f32 / maxwh) * radius;
                if p.rotation_option.is_checked {
                    (ax * ax + ay * ay).sqrt()
                } else {
                    let (sin, cos) = p.tip.angle.sin_cos();
                    (ax * cos.abs() + ay * sin.abs()).max(ax * sin.abs() + ay * cos.abs())
                }
            }
        };
        // Scatter can land dabs far from the path point; include its proven max
        // reach so BOTH pre-paint tile capture and display damage cover them.
        base + max_scatter_reach_px(&self.tools.brush)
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
    pub(crate) fn set_document(&mut self, preset: DocPreset) {
        self.cancel_liquify_session();
        let (w, h) = preset.size();
        let (w, h) = (w.max(1), h.max(1));
        self.doc = preset;
        self.canvas = None;
        self.document = crita_engine::Document::new(w, h, preset.dpi());
        self.gpu_canvas.invalidate_for_document(w, h);
        self.doc_io.dirty = false;
        self.layers_ui.clear_thumbs();
        self.history.clear();
        self.stroke = None;
        self.live_stroke = None;
        self.stroke_band = None;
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
        if self.tool == Tool::Eraser {
            let mut tools = self.tools.clone();
            tools.transparent_erase = true;
            tools.brush.composite_op = crita_brush_engine::BrushCompositeOp::Erase;
            tools.brush.color_dynamics.painting_mode = crita_brush_engine::PaintingMode::Erase;
            if tools.engine_id == "colorsmudge" {
                // Legacy ColorSmudge scales Step-3 erase alpha by `sr * op`
                // (`final_opacity = smudge_rate * opacity`), so a low SmudgeRate
                // or pressure curve on `sr` makes a weak/dead eraser. Pin `sr = 1`
                // on this scratch clone only: NewEngine keeps `final_opacity = 1`
                // and Legacy computes `1 * opacity`. `ToolState` is untouched.
                let mut cs = tools.colorsmudge.unwrap_or_default();
                cs.smudge_rate = 1.0;
                tools.colorsmudge = Some(cs);
                if let Some(curves) = tools.colorsmudge_curves.as_mut() {
                    curves.smudge_rate.is_checked = false;
                }
            }
            let overlay_provider = self.overlay_projection_provider_for(&tools);
            return tools.build_paint_op_with_overlay_provider(1.0, overlay_provider);
        }
        let overlay_provider = self.overlay_projection_provider_for(&self.tools);
        self.tools
            .build_paint_op_with_overlay_provider(1.0, overlay_provider)
    }

    /// Zero-copy CoW snapshot of the visible layer stack + paper for lazy
    /// OverlayMode projection reads. Cloning `SparseImage` shares tile `Arc`s,
    /// so later layer edits never mutate the pre-stroke projection.
    pub(crate) fn overlay_projection_provider_for(
        &self,
        tools: &crita_engine::ToolState,
    ) -> Option<std::sync::Arc<dyn crita_brush_engine::OverlayProjectionProvider>> {
        if tools.engine_id == "colorsmudge"
            && tools
                .colorsmudge
                .is_some_and(|cs| cs.overlay_mode && cs.krita_engine)
        {
            let t0 = perf_log_enabled().then(Instant::now);
            let layers = self
                .document
                .layers
                .iter()
                .filter(|l| l.visible && l.opacity > 0.0)
                .map(|l| DocLayerSnapshot {
                    image: l.image.clone_cow(),
                    opacity: l.opacity,
                    blend: super::layers::layer_blend_to_render(l.blend_mode),
                })
                .collect();
            let prov = std::sync::Arc::new(DocProjectionProvider {
                width: self.document.width,
                height: self.document.height,
                paper: self.document.paper.unwrap_or(Rgba::TRANSPARENT),
                layers,
            });
            if let Some(t0) = t0 {
                eprintln!(
                    "[perf] overlay provider snapshot: {:.3}ms",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
            Some(prov)
        } else {
            None
        }
    }

    /// Snapshots `self.canvas` (the composited layer projection mirror) ONLY
    /// when the active brush is a Krita-engine ColorSmudge with `OverlayMode`
    /// (`MergedPaint`) enabled (`KisColorSmudgeStrategyWithOverlay.cpp:26-33`
    /// reads `image->projection()`). `None` — zero clone/allocation — otherwise.
    /// Test oracle only; live strokes use `overlay_projection_provider_for`.
    #[cfg(test)]
    pub(crate) fn prepare_overlay_projection_mirror(&mut self) {
        if self.tools.engine_id == "colorsmudge"
            && self
                .tools
                .colorsmudge
                .is_some_and(|cs| cs.overlay_mode && cs.krita_engine)
        {
            self.sync_cpu_canvas_mirror();
        }
    }

    #[cfg(test)]
    pub(crate) fn overlay_projection_snapshot_for(
        &self,
        tools: &crita_engine::ToolState,
    ) -> Option<crita_brush_engine::Image> {
        if tools.engine_id == "colorsmudge"
            && tools
                .colorsmudge
                .is_some_and(|cs| cs.overlay_mode && cs.krita_engine)
        {
            let (w, h) = (self.document.width, self.document.height);
            let t0 = perf_log_enabled().then(Instant::now);
            // Test oracle: compute fresh CPU projection when `self.canvas` is
            // absent, stale, or mismatched; live strokes use `overlay_projection_provider_for`.
            let fresh_canvas = self
                .canvas
                .as_ref()
                .filter(|c| !self.gpu_canvas.cpu_stale && c.width == w && c.height == h);
            let data = if let Some(canvas) = fresh_canvas {
                if let Some(paper) = self.document.paper {
                    use crita_engine::LayerBlendMode;
                    let is_white_paper = paper == crita_brush_engine::Rgba::WHITE;
                    let fast_over_paper = self
                        .document
                        .layers
                        .iter()
                        .filter(|l| l.visible && l.opacity > 0.0)
                        .all(|l| match l.blend_mode {
                            LayerBlendMode::Normal => true,
                            LayerBlendMode::Multiply => is_white_paper,
                            _ => false,
                        });
                    if fast_over_paper {
                        canvas
                            .data
                            .iter()
                            .map(|&px| {
                                crita_brush_engine::blend_pixel_with_op(
                                    crita_brush_engine::BrushCompositeOp::Normal,
                                    paper,
                                    px,
                                    px.a.clamp(0.0, 1.0),
                                )
                            })
                            .collect()
                    } else {
                        self.compute_cpu_projection().data
                    }
                } else {
                    canvas.data.clone()
                }
            } else {
                self.compute_cpu_projection().data
            };
            if let Some(t0) = t0 {
                eprintln!(
                    "[perf] overlay snapshot clone: {:.3}ms ({}x{} px)",
                    t0.elapsed().as_secs_f64() * 1000.0,
                    w,
                    h
                );
            }
            Some(crita_brush_engine::Image {
                width: w,
                height: h,
                data,
            })
        } else {
            None
        }
    }

    /// The brush exactly as the canvas paints with it: physical size,
    /// `device_scale` = DPI, foreground/background colours, auto-mix and the
    /// stabilization in physical units. Used both to build the live paint op
    /// and to record `StrokeCommand.brush`, so a replay reproduces the same
    /// dabs on any DPI (logical vs physical divergence was the replay bug).
    pub(crate) fn physical_brush_params(&self) -> PixelBrushParams {
        // The backing buffer is the physical document, so dpi_scale = 1.
        let mut params = self.tools.physical_brush_params(1.0);
        if self.tool == Tool::Eraser {
            params.color_dynamics.painting_mode = crita_brush_engine::PaintingMode::Erase;
            params.composite_op = crita_brush_engine::BrushCompositeOp::Erase;
        }
        params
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

    /// Eyedropper tool: copies the visible canvas colour under `pos`. Over an
    /// opaque document paper the layer composite is sampled over that paper;
    /// with transparent paper it picks the pure layer RGB (never the checker).
    pub(crate) fn pick_at(&mut self, pos: (f32, f32)) {
        let x = pos.0.floor();
        let y = pos.1.floor();
        if x < 0.0 || y < 0.0 || x >= self.document.width as f32 || y >= self.document.height as f32
        {
            return;
        }
        let (ix, iy) = (x as usize, y as usize);
        // Read layer composite directly when stale or unallocated (zero full-A4
        // allocation/recompute) and apply the document paper once.
        let layer_px = match self.canvas.as_ref().filter(|c| {
            !self.gpu_canvas.cpu_stale
                && c.width == self.document.width
                && c.height == self.document.height
        }) {
            Some(canvas) => canvas.get(ix, iy),
            None => {
                let views = super::layers::layer_views_src(&self.document);
                crita_render::composite_pixel_at_src(&views, ix, iy)
            }
        };
        match self.document.paper {
            Some(p) => {
                let over =
                    |v: f32, b: f32| (v * layer_px.a + b * (1.0 - layer_px.a)).clamp(0.0, 1.0);
                self.brush_color = Srgba {
                    r: over(layer_px.r, p.r),
                    g: over(layer_px.g, p.g),
                    b: over(layer_px.b, p.b),
                    a: 1.0,
                };
            }
            None => {
                // On transparent paper, never pick the display checkerboard grey:
                // keep the pure straight-alpha layer color, and leave brush_color
                // untouched on fully transparent pixels.
                if layer_px.a > f32::EPSILON {
                    self.brush_color = Srgba {
                        r: layer_px.r.clamp(0.0, 1.0),
                        g: layer_px.g.clamp(0.0, 1.0),
                        b: layer_px.b.clamp(0.0, 1.0),
                        a: 1.0,
                    };
                }
            }
        }
    }

    pub(crate) fn tick_stats(&mut self, ctx: &egui::Context) {
        self.brush_editor.assets.flush_user_meta_if_due();
        // Runs once per frame from dock end-of-frame: track active frame
        // intervals (excluding the 500 ms idle timer repaints) and drain the
        // `RasterSource::read` counters accumulated since the last tick.
        let now = Instant::now();
        if let Some(prev) = self.last_frame_tick.replace(now) {
            let dt_ms = now.duration_since(prev).as_secs_f32() * 1000.0;
            if self.moves_this_frame > 0 || dt_ms < 100.0 {
                self.frame_ms_sum += f64::from(dt_ms);
                self.frame_ms_worst = self.frame_ms_worst.max(dt_ms);
                self.frame_dt_n += 1;
            }
        }
        if self.moves_this_frame > 0 {
            self.active_frames_window += 1;
        }
        self.moves_this_frame = 0;
        let (read_ns, read_px, read_calls) = self.canvas_damage.take_read_stats();
        self.read_ms_window += (read_ns as f64) / 1e6;
        self.read_px_window = self.read_px_window.saturating_add(read_px);
        self.read_calls_window = self.read_calls_window.saturating_add(read_calls);

        if self.stats_since.elapsed() >= Duration::from_millis(500) {
            let avg = if self.line_n > 0 {
                self.line_ms_sum / self.line_n as f32
            } else {
                0.0
            };
            let moves_per_frame = if self.active_frames_window > 0 {
                f64::from(self.move_events_window) / f64::from(self.active_frames_window)
            } else {
                0.0
            };
            let avg_seg_px = if self.move_events_window > 0 {
                self.move_dist_window / f64::from(self.move_events_window)
            } else {
                0.0
            };
            let canvas_px = (self.document.width * self.document.height).max(1) as f64;
            let avg_read_pct = if self.read_calls_window > 0 {
                (self.read_px_window as f64 / self.read_calls_window as f64) / canvas_px * 100.0
            } else {
                0.0
            };
            let frame_avg = if self.frame_dt_n > 0 {
                (self.frame_ms_sum / f64::from(self.frame_dt_n)) as f32
            } else {
                0.0
            };
            self.stats = format!(
                "engine: {:.2}/{:.1}ms | comp: {:.2}ms | read: {:.2}ms ({:.1}%area) | mv/f: {:.1} ({:.1}px) | frame: {:.1}/{:.1}ms | undo: {}",
                avg,
                self.line_ms_worst,
                self.comp_ms_window,
                self.read_ms_window,
                avg_read_pct,
                moves_per_frame,
                avg_seg_px,
                frame_avg,
                self.frame_ms_worst,
                self.history.applied_len()
            );
            let perf_log = perf_log_enabled();
            if perf_log
                && (self.line_n > 0
                    || self.active_frames_window > 0
                    || self.comp_ms_window > 0.0
                    || self.read_ms_window > 0.0)
            {
                eprintln!(
                    "[perf] brush={} {}x{} {} | n={} | {}",
                    self.tools.engine_id,
                    self.document.width,
                    self.document.height,
                    self.tools
                        .colorsmudge
                        .map(|cs| format!("mix={:?} ov={}", cs.color_mix_mode, cs.overlay_mode))
                        .unwrap_or_else(|| format!("mix={:?}", self.tools.brush.color_mix_mode)),
                    self.line_n,
                    self.stats
                );
            }
            self.line_ms_sum = 0.0;
            self.line_ms_worst = 0.0;
            self.line_n = 0;
            self.move_events_window = 0;
            self.move_dist_window = 0.0;
            self.active_frames_window = 0;
            self.comp_ms_window = 0.0;
            self.read_ms_window = 0.0;
            self.read_px_window = 0;
            self.read_calls_window = 0;
            self.frame_ms_sum = 0.0;
            self.frame_ms_worst = 0.0;
            self.frame_dt_n = 0;
            self.stats_since = now;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    pub(crate) fn flush_brush_editor_colorsmudge(&mut self) {
        if self.brush_editor.colorsmudge_dirty {
            self.tools.colorsmudge = Some(self.brush_editor.colorsmudge);
            self.brush_editor.colorsmudge_dirty = false;
            let gates = std::mem::take(&mut self.brush_editor.colorsmudge_dirty_flags);
            self.reactivate_colorsmudge_gates(gates);
        }
    }
}

/// Cached `CRITA_PERF_LOG` switch (`1` / any non-zero non-empty value enables).
/// Reads the environment once per process via `OnceLock`; when unset it never
/// calls `Instant::now()` and only adds a single cached boolean check at the
/// two log sites.
fn perf_log_enabled() -> bool {
    static PERF_LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PERF_LOG.get_or_init(|| {
        std::env::var_os("CRITA_PERF_LOG").is_some_and(|v| v != "0" && !v.is_empty())
    })
}

/// Converts the UI dirty rect (inclusive `min`/`max`) to the engine undo rect.
pub(crate) fn dirty_to_rect(rect: DirtyRect) -> crita_engine::UndoRect {
    crita_engine::UndoRect::new(
        [rect.min[0] as i32, rect.min[1] as i32],
        [rect.max[0] as i32, rect.max[1] as i32],
    )
}

struct DocLayerSnapshot {
    image: crita_brush_engine::SparseImage,
    opacity: f32,
    blend: crita_render::LayerBlend,
}

struct DocProjectionProvider {
    width: usize,
    height: usize,
    paper: Rgba,
    layers: Vec<DocLayerSnapshot>,
}

impl crita_brush_engine::OverlayProjectionProvider for DocProjectionProvider {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn render_rect(&self, x0: usize, y0: usize, x1: usize, y1: usize, dst: &mut [Rgba]) {
        let views: Vec<crita_render::LayerViewSrc<'_>> = self
            .layers
            .iter()
            .map(|l| crita_render::LayerViewSrc {
                image: crita_render::LayerSource::Sparse(&l.image),
                opacity: l.opacity,
                visible: true,
                blend: l.blend,
            })
            .collect();
        crita_render::composite_layers_rect_src_into_slice(
            &views,
            dst,
            crita_render::PixelRect::new(x0 as i32, y0 as i32, x1 as i32, y1 as i32),
            self.paper,
        );
    }
}
