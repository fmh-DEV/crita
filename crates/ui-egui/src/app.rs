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
use craft::host::target::{Backend, ShellInfo};
use craft::ui::contract::{Bind, BodyCx, Tracked};
use craft::ui::docking::{DockConfig, DockPanels};
use craft::ui::fonts::{I18nScripts, UiFonts};
use craft::ui::patterns::dock::DockArea;
use craft::ui::runtime::env::RootEnv;
use craft::ui::runtime::frame::FrameInput;
use craft::ui::runtime::{InstallError, InstallSpec};
use craft::ui::shell::embed::{self, CloseDecision};
use craft::window::system::SystemWindows;
use crita_brush_engine::{
    factory_for, registry, AutoMix, ColorMixMode, Image, PaintOp, PenSample, PixelBrush,
    PixelBrushParams, Rgba, Surface, TipType,
};
use crita_input::TabletSample;
use eframe::egui;

use craft::ui::runtime::env::Label;
use craft::theme::Srgba;
use crate::brush_editor::BrushEditor;
use crate::canvas::{CanvasEvent, CanvasView, DirtyRect};
use crate::color_panel::ColorPanelCtx;
use crate::panels::{
    self, Specs, BRUSH_EDITOR, CANVAS, COLOR, TOOLS, TOOL_GROUP, TOOL_SETTINGS,
};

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

const CANVAS_W: usize = 1024;
const CANVAS_H: usize = 640;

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

pub struct CritaApp {
    /// The live dock workspace; changes only through `panels::apply`.
    dock: Arc<Workspace<String>>,
    /// Panel specs, kept across frames (the dock reads them every pass).
    specs: Arc<Tracked<Specs>>,
    tool: Tool,
    /// `paintopid` of the engine selected in the tool group panel.
    engine_id: &'static str,
    canvas: Image,
    view: CanvasView,
    /// Active stroke's paint op (created per stroke, like Krita).
    brush: Option<Box<dyn PaintOp>>,
    last_pos: Option<(f32, f32)>,
    /// Stroke stabiliser (quadratic through midpoints): the last two input
    /// points and whether we have started. Smooths the polyline the pointer
    /// samples make; half a segment of lag, no overshoot.
    stab_prev: Option<(f32, f32)>,
    stab_mid: Option<(f32, f32)>,
    stabilizer: f32,
    /// Last sample emitted this stroke: reused when the tablet feed blinks
    /// (pen lift, proximity hiccup) so a dab never jumps to full pressure.
    stroke_sample: Option<PenSample>,
    undo_stack: Vec<Vec<Rgba>>,
    /// Latest tablet feed sample (Some = pen in use, None = mouse).
    tablet: Rc<RefCell<Option<TabletSample>>>,
    /// Keeps the AppKit monitor installed (macOS; None on failure — the
    /// pen paints as a mouse).
    #[cfg(target_os = "macos")]
    _tablet_monitor: Option<crita_input::macos::Monitor>,
    brush_size: f32,
    brush_opacity: f32,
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
    /// Auto-mix: brush color dirties with the canvas pigment each stroke.
    auto_mix_on: bool,
    auto_mix_amount: f32,
    auto_mix_radius: f32,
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
    pub fn with_decision(
        cc: &eframe::CreationContext,
        decision: crate::window::Decision,
    ) -> Self {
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
        let canvas = Image::new(CANVAS_W, CANVAS_H, Rgba::TRANSPARENT);
        let view = CanvasView::new(&cc.egui_ctx, "canvas", &canvas);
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
        Self {
            dock: panels::csp_default(),
            specs: Arc::new(Tracked::new(Specs)),
            tool: Tool::Brush,
            engine_id: "defaultbrush",
            canvas,
            view,
            brush: None,
            last_pos: None,
            stab_prev: None,
            stab_mid: None,
            stabilizer: 1.0,
            stroke_sample: None,
            undo_stack: Vec::new(),
            tablet,
            #[cfg(target_os = "macos")]
            _tablet_monitor: monitor,
            brush_size: 24.0,
            brush_opacity: 100.0,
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
            brush_editor: BrushEditor::default(),
            frame,
            #[cfg(target_os = "macos")]
            native_menu,
            language,
            lang,
            host,
            auto_mix_on: false,
            auto_mix_amount: 50.0,
            auto_mix_radius: 8.0,
            line_ms_sum: 0.0,
            line_ms_worst: 0.0,
            line_n: 0,
            stats: "paint with the mouse or the pen".to_string(),
            stats_since: Instant::now(),
        }
    }

    /// Typed configuration per engine (the brush editor knows which engine
    /// it edits, like Krita's option widgets — ADR-0006, item 2). Engines
    /// without an editor in the shell yet get factory defaults.
    fn current_brush(&self) -> Box<dyn PaintOp> {
        if self.engine_id != "defaultbrush" {
            return factory_for(self.engine_id)
                .map(|f| (f.create)())
                .unwrap_or_else(|| Box::new(PixelBrush::new(PixelBrushParams::default())));
        }
        let mut params = PixelBrushParams {
            size: self.brush_size,
            opacity: self.brush_opacity / 100.0,
            color: Rgba {
                r: self.brush_color.r,
                g: self.brush_color.g,
                b: self.brush_color.b,
                a: 1.0,
            },
            ..Default::default()
        };
        self.brush_editor.opts.apply(&mut params);
        params.auto_mix = if self.auto_mix_on {
            Some(AutoMix {
                amount: self.auto_mix_amount / 100.0,
                sample_radius: self.auto_mix_radius,
                mode: ColorMixMode::Spectral,
            })
        } else {
            None
        };
        Box::new(PixelBrush::new(params))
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
                    tip_type: if t.eraser { TipType::Eraser } else { TipType::Pen },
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
        if fallback && self.brush.is_some() {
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
        if x < 0.0 || y < 0.0 || x >= CANVAS_W as f32 || y >= CANVAS_H as f32 {
            return;
        }
        let px = self.canvas.get(x as usize, y as usize);
        let over = |v: f32| (v * px.a + (1.0 - px.a)).clamp(0.0, 1.0);
        self.brush_color = Srgba { r: over(px.r), g: over(px.g), b: over(px.b), a: 1.0 };
    }

    fn snapshot(&mut self) {
        self.undo_stack.push(self.canvas.data.clone());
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
        // macOS integrated frame: leave room for the traffic lights and let
        // the bar drag the window (AppKit's title bar is hidden).
        let inset = match &self.frame {
            crate::window::Frame::Inset(inset) => Some(*inset),
            _ => None,
        };
        let panel = egui::Panel::top("top_bar").show(ui, |ui| {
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
        });
        if inset.is_some() && panel.response.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
    }

    /// Color panel: composited craft pieces (ADRs 0009) — persistent wheel,
    /// channel rows and swatch palette.
    fn color_panel(&mut self, ui: &mut egui::Ui) {
        self.color_ctx.show(ui, &mut self.brush_color, &self.palette, &self.color_history);
    }

    fn brush_editor_panel(&mut self, ui: &mut egui::Ui) {
        let mut preview = PixelBrushParams {
            size: self.brush_size,
            opacity: self.brush_opacity / 100.0,
            color: Rgba {
                r: self.brush_color.r,
                g: self.brush_color.g,
                b: self.brush_color.b,
                a: 1.0,
            },
            ..Default::default()
        };
        self.brush_editor.opts.apply(&mut preview);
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
                .selectable_label(self.engine_id == factory.id, factory.name)
                .clicked()
            {
                self.engine_id = factory.id;
            }
        }
    }

    fn tool_settings_panel(&mut self, ui: &mut egui::Ui) {
        if self.engine_id != "defaultbrush" {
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
                    ui.add(egui::Slider::new(&mut self.brush_size, 2.0..=120.0).text(crate::i18n::t("Brush size")));
                }
                OptionId::Opacity => {
                    ui.add(egui::Slider::new(&mut self.brush_opacity, 1.0..=100.0).text(crate::i18n::t("Opacity %")));
                }
                OptionId::Flow => {
                    let mut v = (self.brush_editor.opts.flow.strength * 100.0) as f32;
                    if ui.add(egui::Slider::new(&mut v, 1.0..=100.0).text(crate::i18n::t("Flow %"))).changed() {
                        self.brush_editor.opts.flow.strength = f64::from(v / 100.0);
                    }
                }
                OptionId::Spacing => {
                    let mut v = self.brush_editor.opts.spacing_base * 100.0;
                    if ui.add(egui::Slider::new(&mut v, 1.0..=200.0).text(crate::i18n::t("Spacing %"))).changed() {
                        self.brush_editor.opts.spacing_base = v / 100.0;
                    }
                }
                OptionId::Rotation => {
                    let mut deg = self.brush_editor.opts.tip.angle.to_degrees();
                    if ui.add(egui::Slider::new(&mut deg, -180.0..=180.0).text(crate::i18n::t("Angle °"))).changed() {
                        self.brush_editor.opts.tip.angle = deg.to_radians();
                        opt_changed = true;
                    }
                }
                OptionId::Ratio => {
                    let mut v = self.brush_editor.opts.ratio.strength as f32;
                    if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).text(crate::i18n::t("Ratio"))).changed() {
                        self.brush_editor.opts.ratio.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Softness => {
                    let mut v = self.brush_editor.opts.softness.strength as f32;
                    if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).text(crate::i18n::t("Softness"))).changed() {
                        self.brush_editor.opts.softness.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Sharpness => {
                    let mut v = self.brush_editor.opts.sharpness.strength as f32;
                    if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).text(crate::i18n::t("Sharpness"))).changed() {
                        self.brush_editor.opts.sharpness.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Scatter => {
                    let mut v = self.brush_editor.opts.scatter.strength as f32;
                    if ui.add(egui::Slider::new(&mut v, 0.0..=5.0).text(crate::i18n::t("Scatter"))).changed() {
                        self.brush_editor.opts.scatter.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Mirror => {
                    ui.horizontal(|ui| {
                        ui.label(crate::i18n::t("Mirror"));
                        opt_changed |= ui
                            .checkbox(&mut self.brush_editor.opts.mirror.enable_horizontal, "H")
                            .changed();
                        opt_changed |= ui
                            .checkbox(&mut self.brush_editor.opts.mirror.enable_vertical, "V")
                            .changed();
                    });
                }
            }
        }
        let _ = opt_changed;
        ui.add_space(4.0);
        ui.label(crate::i18n::t("More options in the Advanced Tool Settings tab"));
        ui.add_space(6.0);

        ui.separator();
        ui.label(crate::i18n::t("Stroke"));
        let mut stab = self.stabilizer * 100.0;
        if ui
            .add(egui::Slider::new(&mut stab, 0.0..=100.0).text(crate::i18n::t("Stabilizer %")))
            .changed()
        {
            self.stabilizer = (stab / 100.0).clamp(0.0, 1.0);
        }
        ui.add_space(6.0);

        ui.separator();
        ui.label(crate::i18n::t("Auto-mix (pigment)"));
        ui.checkbox(&mut self.auto_mix_on, crate::i18n::t("Pick up canvas color"))
            .on_hover_text(
                "At the start of each stroke the brush color mixes with the paint already on \
                 the canvas (Kubelka-Munk). Blue over yellow paints green; edges stay sharp.",
            );
        ui.add_enabled(
            self.auto_mix_on,
            egui::Slider::new(&mut self.auto_mix_amount, 0.0..=100.0).text(crate::i18n::t("Canvas mix %")),
        );
        ui.add_enabled(
            self.auto_mix_on,
            egui::Slider::new(&mut self.auto_mix_radius, 1.0..=64.0).text(crate::i18n::t("Sample radius (px)")),
        );
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            if ui.button(crate::i18n::t("Undo")).clicked() {
                if let Some(snap) = self.undo_stack.pop() {
                    self.canvas.data = snap;
                    self.view.upload_all(&self.canvas);
                }
            }
            if ui.button(crate::i18n::t("Clear")).clicked() {
                self.snapshot();
                self.canvas = Image::new(CANVAS_W, CANVAS_H, Rgba::TRANSPARENT);
                self.brush = None;
                self.view.upload_all(&self.canvas);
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

    /// Re-upload the region touched by the segment `a`→`b`. The radius
    /// estimate uses the slider size (the maximum the engine can dab);
    /// accurate dirty rects come with the compositor.
    fn canvas_body(&mut self, ui: &mut egui::Ui) {
        // One upload per frame: several pointer moves may arrive per frame, and
        // each upload is a texture update.
        let mut dirty: Option<DirtyRect> = None;
        let radius = self.brush_size * 0.5;
        let mark = |dirty: &mut Option<DirtyRect>, a: (f32, f32), b: (f32, f32)| {
            let rect = DirtyRect::around(a, b, radius, [CANVAS_W, CANVAS_H]);
            *dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
        };
        let events = self.view.show(ui);
        for event in events {
            match event {
                CanvasEvent::StrokeStarted { pos } => {
                    if self.tool == Tool::Eyedropper {
                        self.pick_at(pos);
                        continue;
                    }
                    if self.tool != Tool::Brush {
                        continue;
                    }
                    self.snapshot();
                    let c = self.brush_color;
                    self.color_history.retain(|h| *h != c);
                    self.color_history.insert(0, c);
                    self.color_history.truncate(16);
                    let mut brush = self.current_brush();
                    self.stroke_sample = None;
                    let s = self.sample(pos.0, pos.1);
                    brush.line_to(&mut self.canvas, &s);
                    self.brush = Some(brush);
                    self.stroke_sample = Some(s);
                    mark(&mut dirty, pos, pos);
                    self.last_pos = Some(pos);
                    self.stab_prev = Some(pos);
                    self.stab_mid = Some(pos);
                }
                CanvasEvent::StrokeMoved { pos } => {
                    if self.tool == Tool::Eyedropper {
                        self.pick_at(pos);
                        continue;
                    }
                    if self.tool != Tool::Brush {
                        continue;
                    }
                    if self.brush.is_none() {
                        continue;
                    }
                    // A pen reading at pressure 0 is not in contact (the lift
                    // often arrives as a final move): painting it would leave a
                    // 1 px hairline past the stroke.
                    if let Some(t) = *self.tablet.borrow() {
                        if t.pressure <= 0.0 {
                            continue;
                        }
                    }
                    let k = self.stabilizer.clamp(0.0, 1.0);
                    // Quadratic Bézier through midpoints: control = previous
                    // input point, end = midpoint(prev, current). Emitted as
                    // short samples so the engine sees a smooth curve, not a
                    // polyline. `k` blends toward the raw point (0 = no lag).
                    let (prev_in, last_mid) = match (self.stab_prev, self.stab_mid) {
                        (Some(a), Some(m)) => (a, m),
                        _ => (pos, pos),
                    };
                    let mid = (0.5 * (prev_in.0 + pos.0), 0.5 * (prev_in.1 + pos.1));
                    // k = 0: straight to the raw point; k = 1: the classic
                    // midpoint quadratic (C1, corners cut, half-segment lag).
                    let control = (
                        last_mid.0 + (prev_in.0 - last_mid.0) * k,
                        last_mid.1 + (prev_in.1 - last_mid.1) * k,
                    );
                    let end_pt = (
                        pos.0 + (mid.0 - pos.0) * k,
                        pos.1 + (mid.1 - pos.1) * k,
                    );
                    // Sample the curve from last_mid to end_pt with prev_in as
                    // control; enough steps for smooth large moves.
                    let span = ((end_pt.0 - last_mid.0).hypot(end_pt.1 - last_mid.1)).ceil() as usize;
                    let steps = span.clamp(1, 24);
                    let t0 = Instant::now();
                    let mut from = self.last_pos.unwrap_or(last_mid);
                    // Sample once (pressure is the same for the whole step), then
                    // move the cursor sample along the curve.
                    let base = self.sample(pos.0, pos.1);
                    self.stroke_sample = Some(base);
                    let brush = self.brush.as_mut().expect("checked above");
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        let it = 1.0 - t;
                        let x = it * it * last_mid.0 + 2.0 * it * t * control.0 + t * t * end_pt.0;
                        let y = it * it * last_mid.1 + 2.0 * it * t * control.1 + t * t * end_pt.1;
                        let s = PenSample { pos: (x, y), ..base };
                        brush.line_to(&mut self.canvas, &s);
                        mark(&mut dirty, from, (x, y));
                        from = (x, y);
                    }
                    let ms = t0.elapsed().as_secs_f32() * 1000.0;
                    self.line_ms_sum += ms;
                    self.line_n += 1;
                    if ms > self.line_ms_worst {
                        self.line_ms_worst = ms;
                    }
                    self.last_pos = Some(from);
                    self.stab_prev = Some(pos);
                    self.stab_mid = Some(end_pt);
                }
                CanvasEvent::StrokeEnded => {
                    // Flush the lagged midpoint so the stroke ends where the
                    // pointer did.
                    if let (Some(raw), Some(prev)) = (self.stab_prev, self.last_pos) {
                        if (raw.0 - prev.0).abs() > 1e-3 || (raw.1 - prev.1).abs() > 1e-3 {
                            // Keep the stroke's last real pressure at the end:
                            // re-sampling here can read 0 (pen lifted).
                            let s = PenSample {
                                pos: raw,
                                ..self.stroke_sample.unwrap_or_else(|| self.sample(raw.0, raw.1))
                            };
                            if let Some(brush) = self.brush.as_mut() {
                                brush.line_to(&mut self.canvas, &s);
                            }
                            mark(&mut dirty, prev, raw);
                        }
                    }
                    self.brush = None;
                    self.last_pos = None;
                    self.stab_prev = None;
                    self.stab_mid = None;
                    self.stroke_sample = None;
                }
            }
        }
        if let Some(rect) = dirty {
            self.view.upload(&self.canvas, rect);
        }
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
        self.tick_stats(ui.ctx());
    }
}

/// Writes an RGB PPM (no deps). Used by the F12 diagnostic to compare the
/// canvas image with the pixels the window actually shows.
fn write_ppm(path: &str, width: usize, height: usize, rgb: impl Iterator<Item = [u8; 3]>) {
    let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
    for p in rgb {
        out.extend_from_slice(&p);
    }
    if let Err(e) = std::fs::write(path, out) {
        eprintln!("dump {path}: {e}");
    } else {
        eprintln!("dump: {path}");
    }
}

fn dump_canvas(image: &Image) {
    let rgb = image.data.iter().map(|p| {
        let c = |v: f32| ((v * p.a + (1.0 - p.a)).clamp(0.0, 1.0) * 255.0) as u8;
        [c(p.r), c(p.g), c(p.b)]
    });
    write_ppm("/tmp/crita-canvas.ppm", image.width, image.height, rgb);
}

fn request_window_dump(ctx: &egui::Context) {
    ctx.request_screenshot(|image| {
        let rgb = image.pixels.iter().map(|p| [p.r(), p.g(), p.b()]);
        write_ppm("/tmp/crita-window.ppm", image.width(), image.height(), rgb);
    });
}
