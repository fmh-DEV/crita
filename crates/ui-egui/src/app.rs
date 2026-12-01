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
    factory_for, registry, CurveOption, Image, PaintOp, PenSample, PixelBrush, PixelBrushParams,
    Rgba, SensorData, SensorId, TipType,
};
use crita_input::TabletSample;
use eframe::egui;

use crate::canvas::{CanvasEvent, CanvasView, DirtyRect};
use crate::panels::{self, Specs, CANVAS, TOOLS, TOOL_GROUP, TOOL_SETTINGS};

const CANVAS_W: usize = 1024;
const CANVAS_H: usize = 640;

/// Tools in the left toolbar. The comic production set grows over time
/// (pen, pencil, decoration rulers, panel tools).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Brush,
    Eraser,
    Fill,
    Select,
}

impl Tool {
    const ALL: [(Tool, &'static str); 4] = [
        (Tool::Brush, "B"),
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
    undo_stack: Vec<Vec<Rgba>>,
    /// Latest tablet feed sample (Some = pen in use, None = mouse).
    tablet: Rc<RefCell<Option<TabletSample>>>,
    /// Keeps the AppKit monitor installed (macOS; None on failure — the
    /// pen paints as a mouse).
    #[cfg(target_os = "macos")]
    _tablet_monitor: Option<crita_input::macos::Monitor>,
    brush_size: f32,
    brush_hardness: f32,
    brush_opacity: f32,
    brush_spacing: f32,
    brush_flow: f32,
    brush_color: egui::Color32,
    pressure_sim: f32,
    dyn_size: bool,
    dyn_opacity: bool,
    dyn_flow: bool,
    line_ms_sum: f32,
    line_ms_worst: f32,
    line_n: u32,
    stats: String,
    stats_since: Instant,
}

impl CritaApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        // The craft runtime owns theming, fonts and the dock's window
        // system (ADR-0007). Installed once, at creation.
        let spec = InstallSpec::new(
            ShellInfo::default().backend(Backend::from_env()),
            Arc::new(SystemWindows),
        );
        match embed::install(&cc.egui_ctx, spec, &UiFonts::new(&I18nScripts)) {
            Ok(_) | Err(InstallError::AlreadyInstalled) => {}
            Err(e) => eprintln!("craft runtime: {e}"),
        }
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
            undo_stack: Vec::new(),
            tablet,
            #[cfg(target_os = "macos")]
            _tablet_monitor: monitor,
            brush_size: 24.0,
            brush_hardness: 80.0,
            brush_opacity: 100.0,
            brush_spacing: 15.0,
            brush_flow: 100.0,
            brush_color: egui::Color32::from_rgb(0x14, 0x14, 0x1a),
            pressure_sim: 100.0,
            dyn_size: true,
            dyn_opacity: false,
            dyn_flow: false,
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
        let mut size_option = CurveOption::new("Size").with_pressure_default();
        size_option.is_checked = self.dyn_size;
        let mut opacity_option = CurveOption::new("Opacity").with_pressure_default();
        opacity_option.is_checked = self.dyn_opacity;
        // Flow is NotCheckable in Krita (always applied): the checkbox
        // only toggles the pressure sensor.
        let mut flow_option = CurveOption::new("Flow");
        flow_option.strength = (self.brush_flow / 100.0) as f64;
        if self.dyn_flow {
            let mut pressure = SensorData::new(SensorId::Pressure);
            pressure.is_active = true;
            flow_option.sensors.push(pressure);
        }
        Box::new(PixelBrush::new(PixelBrushParams {
            size: self.brush_size,
            hardness: self.brush_hardness / 100.0,
            opacity: self.brush_opacity / 100.0,
            spacing: self.brush_spacing / 100.0,
            color: Rgba::rgb(
                self.brush_color.r() as f32 / 255.0,
                self.brush_color.g() as f32 / 255.0,
                self.brush_color.b() as f32 / 255.0,
            ),
            size_option,
            opacity_option,
            flow_option,
            // Dab geometry (Ratio/Softness/Rotation/Mirror): Krita defaults
            // (unchecked) until the shell grows UI for them.
            ..Default::default()
        }))
    }

    /// Dab sample: with an active pen (pressure > 0) uses the real tablet
    /// feed; otherwise the panel's simulated pressure (a mouse has no real
    /// pressure).
    fn sample(&self, cx: f32, cy: f32) -> PenSample {
        if let Some(t) = *self.tablet.borrow() {
            if t.pressure > 0.0 {
                return PenSample {
                    pos: (cx, cy),
                    pressure: t.pressure,
                    tilt: t.tilt,
                    rotation: t.rotation,
                    tip_type: if t.eraser {
                        TipType::Eraser
                    } else {
                        TipType::Pen
                    },
                };
            }
        }
        PenSample {
            pressure: self.pressure_sim / 100.0,
            ..PenSample::mouse(cx, cy)
        }
    }

    fn snapshot(&mut self) {
        self.undo_stack.push(self.canvas.data.clone());
        if self.undo_stack.len() > 8 {
            self.undo_stack.remove(0);
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Crita");
                ui.separator();
                ui.menu_button("window", |ui| {
                    for (id, label) in panels::ALL {
                        if id == CANVAS {
                            continue;
                        }
                        let shown = self.dock.layout().contains(&id.to_string());
                        if ui.selectable_label(shown, label).clicked() {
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
            });
        });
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
        ui.label("brushes");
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
            ui.label("no editable parameters for this engine yet");
            return;
        }
        ui.add_space(4.0);
        ui.label("tool settings");
        ui.separator();
        ui.add(egui::Slider::new(&mut self.brush_size, 2.0..=120.0).text("size"));
        ui.add(egui::Slider::new(&mut self.brush_hardness, 0.0..=100.0).text("hardness %"));
        ui.add(egui::Slider::new(&mut self.brush_opacity, 1.0..=100.0).text("opacity %"));
        ui.add(egui::Slider::new(&mut self.brush_flow, 1.0..=100.0).text("flow %"));
        ui.add(egui::Slider::new(&mut self.brush_spacing, 2.0..=100.0).text("spacing %"));
        ui.add(egui::Slider::new(&mut self.pressure_sim, 1.0..=100.0).text("sim pressure %"));
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.dyn_size, "size w/ pressure");
            ui.checkbox(&mut self.dyn_opacity, "opacity w/ pressure");
        });
        ui.checkbox(&mut self.dyn_flow, "flow w/ pressure");
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            for c in [
                egui::Color32::from_rgb(0x14, 0x14, 0x1a),
                egui::Color32::from_rgb(0xc0, 0x39, 0x2b),
                egui::Color32::from_rgb(0x2b, 0x50, 0xc0),
                egui::Color32::from_rgb(0x1e, 0x8a, 0x4c),
                egui::Color32::from_rgb(0xe6, 0x7e, 0x22),
            ] {
                let b = egui::Button::new("")
                    .fill(c)
                    .min_size(egui::vec2(26.0, 26.0));
                if ui.add(b).clicked() {
                    self.brush_color = c;
                }
            }
        });
        ui.color_edit_button_srgba(&mut self.brush_color);
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            if ui.button("undo").clicked() {
                if let Some(snap) = self.undo_stack.pop() {
                    self.canvas.data = snap;
                    self.view.upload_all(&self.canvas);
                }
            }
            if ui.button("clear").clicked() {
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
    fn upload_around(&mut self, a: (f32, f32), b: (f32, f32)) {
        let rect = DirtyRect::around(a, b, self.brush_size / 2.0, [CANVAS_W, CANVAS_H]);
        self.view.upload(&self.canvas, rect);
    }

    /// The canvas panel's body: stroke events in, dirty-rect uploads out.
    fn canvas_body(&mut self, ui: &mut egui::Ui) {
        for event in self.view.show(ui) {
            match event {
                CanvasEvent::StrokeStarted { pos } => {
                    if self.tool != Tool::Brush {
                        continue;
                    }
                    self.snapshot();
                    let mut brush = self.current_brush();
                    let s = self.sample(pos.0, pos.1);
                    brush.line_to(&mut self.canvas, &s);
                    self.brush = Some(brush);
                    self.upload_around(pos, pos);
                    self.last_pos = Some(pos);
                }
                CanvasEvent::StrokeMoved { pos } => {
                    let last = self.last_pos.unwrap_or(pos);
                    let s = self.sample(pos.0, pos.1);
                    if let Some(brush) = self.brush.as_mut() {
                        let t0 = Instant::now();
                        brush.line_to(&mut self.canvas, &s);
                        let ms = t0.elapsed().as_secs_f32() * 1000.0;
                        self.line_ms_sum += ms;
                        self.line_n += 1;
                        if ms > self.line_ms_worst {
                            self.line_ms_worst = ms;
                        }
                        self.upload_around(last, pos);
                        self.last_pos = Some(pos);
                    }
                }
                CanvasEvent::StrokeEnded => {
                    self.brush = None;
                    self.last_pos = None;
                }
            }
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
            CANVAS => self.app.canvas_body(ui),
            _ => {}
        }
    }
}

impl eframe::App for CritaApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw_input: &mut egui::RawInput) {
        embed::before_input(ctx, |_| FrameInput::new(RootEnv::new()));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        embed::logic(ctx, || CloseDecision::Close);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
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
