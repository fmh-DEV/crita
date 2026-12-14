//! General/Color dynamics panels: the per-option curve/sensor editor and the
//! Color tree entry panels.

use crita_brush_engine::CurveOption;
use eframe::egui;

use crate::brush_editor::curve_widget::{
    curve_editor, curve_mode_label, ensure_sensor, set_sensor,
};
use crate::brush_editor::options::{option_of_mut, ColorItem, OptionId};
use crate::brush_editor::BrushEditor;
use crate::brush_editor::SENSORS;
use crate::i18n::t;
use crita_brush_engine::{CurveMode, SensorId, AIRBRUSH_RATE_MAX, AIRBRUSH_RATE_MIN};

impl BrushEditor {
    pub(crate) fn curve_panel(&mut self, ui: &mut egui::Ui, opt: &mut CurveOption, title: &str) {
        ui.label(title);
        // Krita shows Strength as a percentage (0..100%).
        let max = opt.strength_max.max(opt.strength);
        let (mut lo, mut hi, mut pct) = (
            (opt.strength_min * 100.0) as f32,
            (max * 100.0) as f32,
            (opt.strength * 100.0) as f32,
        );
        if hi < lo {
            core::mem::swap(&mut lo, &mut hi);
        }
        if ui
            .add(
                egui::Slider::new(&mut pct, lo..=hi)
                    .text(t("Strength"))
                    .suffix("%"),
            )
            .changed()
        {
            opt.strength = f64::from(pct / 100.0);
        }
        self.curve_sensors_panel(ui, opt);
    }

    /// The sensors + curve editor WITHOUT the title / `enabled` / `Strength`
    /// header — used by the Masked Brush Opacity/Flow (Krita: not checkable,
    /// no strength) and shared by [`curve_panel`] for the checkable options.
    pub(crate) fn curve_sensors_panel(&mut self, ui: &mut egui::Ui, opt: &mut CurveOption) {
        ui.checkbox(&mut opt.use_curve, t("Enable Pen Settings"));
        if !opt.use_curve {
            return;
        }
        ui.checkbox(
            &mut opt.use_same_curve,
            t("Share curve across all settings"),
        );
        ui.add_space(4.0);
        ui.label(t("Sensors"));
        let mut selected_sensor = self.selected_sensor;
        for (sid, name) in SENSORS {
            let mut active = opt.sensors.iter().any(|s| s.id == sid && s.is_active);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut active, "").changed() {
                    set_sensor(opt, sid, active);
                }
                let selected = selected_sensor == sid;
                if ui.selectable_label(selected, t(name)).clicked() {
                    selected_sensor = sid;
                    ensure_sensor(opt, sid);
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(t("Curves calculation mode"));
            egui::ComboBox::from_id_salt("curve-mode-color")
                .selected_text(curve_mode_label(opt.curve_mode))
                .show_ui(ui, |ui| {
                    for mode in [
                        CurveMode::Multiply,
                        CurveMode::Add,
                        CurveMode::Max,
                        CurveMode::Min,
                        CurveMode::Difference,
                    ] {
                        ui.selectable_value(&mut opt.curve_mode, mode, curve_mode_label(mode));
                    }
                });
        });
        ui.add_space(4.0);
        if opt.use_same_curve {
            curve_editor(ui, &mut opt.common_curve, &mut self.drag_point);
        } else {
            ensure_sensor(opt, selected_sensor);
            if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
                let name = SENSORS
                    .iter()
                    .find(|(sid, _)| *sid == selected_sensor)
                    .map(|(_, n)| *n)
                    .unwrap_or("sensor");
                ui.label(format!("{} {name}", t("Curve:")));
                curve_editor(ui, &mut opt.sensors[i].curve, &mut self.drag_point);
            }
        }
        self.selected_sensor = selected_sensor;
    }

    pub(crate) fn color_item_panel(&mut self, ui: &mut egui::Ui, item: ColorItem) {
        use crita_brush_engine::{PaintingMode, SourceMode};
        match item {
            ColorItem::Source => {
                let cd = &mut self.opts.color_dynamics;
                ui.label(t("Source"));
                for m in [
                    SourceMode::PlainColor,
                    SourceMode::Gradient,
                    SourceMode::UniformRandom,
                    SourceMode::TotalRandom,
                    SourceMode::Pattern,
                    SourceMode::LockedPattern,
                ] {
                    ui.radio_value(&mut cd.source_mode, m, t(m.label()));
                }
                // Descrição curta da opção escolhida (Krita mostra o tooltip).
                let desc = match cd.source_mode {
                    SourceMode::PlainColor => "Foreground colour.",
                    SourceMode::Gradient => "Foreground -> background by the source curve.",
                    SourceMode::UniformRandom => "Random colour per dab.",
                    SourceMode::TotalRandom => "Per-pixel random noise.",
                    SourceMode::Pattern => "Canvas pattern (canvas-aligned).",
                    SourceMode::LockedPattern => "Pattern locked to the dab.",
                };
                ui.small(t(desc));
                // Gradient usa a curva do fator "source" (0=fg, 1=bg).
                if cd.source_mode == SourceMode::Gradient {
                    let mut opt = self.opts.color_dynamics.source.clone();
                    self.curve_panel(ui, &mut opt, &t("Source curve"));
                    self.opts.color_dynamics.source = opt;
                }
            }
            ColorItem::Darken => {
                let mut opt = self.opts.color_dynamics.darken.clone();
                self.curve_panel(ui, &mut opt, &t("Darken"));
                self.opts.color_dynamics.darken = opt;
            }
            ColorItem::Mix => {
                ui.horizontal(|ui| {
                    ui.small(t("Foreground"));
                    ui.add_space(6.0);
                    ui.small(t("Background"));
                });
                let mut opt = self.opts.color_dynamics.mix.clone();
                self.curve_panel(ui, &mut opt, &t("Mix"));
                self.opts.color_dynamics.mix = opt;
            }
            ColorItem::Hue => {
                ui.horizontal(|ui| {
                    ui.small("+180°");
                    ui.add_space(6.0);
                    ui.small("-180°");
                });
                let mut opt = self.opts.color_dynamics.hsv.clone();
                self.curve_panel(ui, &mut opt, &t("Hue"));
                self.opts.color_dynamics.hsv = opt;
            }
            ColorItem::Saturation => {
                ui.horizontal(|ui| {
                    ui.small("+100%");
                    ui.add_space(6.0);
                    ui.small("-100%");
                });
                let mut opt = self.opts.color_dynamics.sat.clone();
                self.curve_panel(ui, &mut opt, &t("Saturation"));
                self.opts.color_dynamics.sat = opt;
            }
            ColorItem::Value => {
                ui.horizontal(|ui| {
                    ui.small("+100%");
                    ui.add_space(6.0);
                    ui.small("-100%");
                });
                let mut opt = self.opts.color_dynamics.val.clone();
                self.curve_panel(ui, &mut opt, &t("Value"));
                self.opts.color_dynamics.val = opt;
            }
            ColorItem::Rate => {
                // Krita: "Rate" é um curve option (sensores/curva) que modula
                // a taxa do Airbrush. O slider base fica no painel Airbrush.
                ui.small(t("Rate modulated by speed/pressure/fade (when enabled)."));
                let mut opt = self.opts.airbrush.option.clone();
                self.curve_panel(ui, &mut opt, &t("Rate"));
                self.opts.airbrush.option = opt;
            }
            ColorItem::Airbrush => {
                let air = &mut self.opts.airbrush;
                ui.checkbox(&mut air.enabled, t("Airbrush"))
                    .on_hover_text(t("Emit dabs by time while the cursor is still"));
                ui.add_enabled_ui(air.enabled, |ui| {
                    // Krita range: 1.00..1000.00 dabs/s (Hz). Log bar so both
                    // the slow (1-10) and fast (100-1000) ends stay usable.
                    ui.add(
                        egui::Slider::new(&mut air.rate, AIRBRUSH_RATE_MIN..=AIRBRUSH_RATE_MAX)
                            .text(t("Rate /s"))
                            .logarithmic(true)
                            .fixed_decimals(2),
                    );
                    ui.checkbox(&mut air.override_spacing, t("Override Spacing"));
                });
            }
            ColorItem::PaintingMode => {
                // Krita Masked Brush forces Wash: lock the radios and explain.
                let locked = self.opts.masked_brush.enabled
                    && self.opts.masked_brush.behavior
                        == crita_brush_engine::MaskingBehavior::Krita;
                ui.label(t("Painting Mode"));
                ui.add_enabled_ui(!locked, |ui| {
                    let cd = &mut self.opts.color_dynamics;
                    ui.radio_value(&mut cd.painting_mode, PaintingMode::BuildUp, t("Build up"));
                    ui.small(t("Accumulate dabs (creamy build-up)."));
                    ui.radio_value(&mut cd.painting_mode, PaintingMode::Wash, t("Wash"));
                    ui.small(t("Uniform coverage without build-up."));
                });
                if locked {
                    ui.small(t("Locked to Wash while Krita Masked Brush is active"));
                }
            }
            ColorItem::ColorMixing => {
                // Propriedade do brush (como o tip): modelo de mistura de tinta.
                use crita_brush_engine::ColorMixMode;
                let mode = &mut self.opts.color_mix_mode;
                ui.label(t("Pigment mixing model"));
                ui.radio_value(mode, ColorMixMode::None, t("None"));
                ui.small(t("Paint the brush colour as-is (no pickup)."));
                ui.radio_value(mode, ColorMixMode::Spectral, t("Spectral (K-M)"));
                ui.small(t("Physical 38-band Kubelka-Munk (accurate, heavier)."));
                ui.radio_value(mode, ColorMixMode::Pbm, t("Pigment-Based Mixing"));
                ui.small(t("O(1) analytic Kubelka-Munk, no LUT (fast)."));
                ui.separator();
                // Mistura por dab: cada dab coleta a cor do canvas sob ele (do
                // tamanho do dab) e mistura com a cor do pincel — pincel sujo
                // real. No vazio pinta a cor do pincel.
                ui.add_enabled_ui(self.opts.color_mix_mode.is_active(), |ui| {
                    ui.checkbox(&mut self.opts.mix_per_dab, t("Mix per dab"))
                        .on_hover_text(t("Each dab picks up the canvas colour under it and mixes. Empty areas keep the brush colour."));
                    ui.add_enabled_ui(self.opts.mix_per_dab, |ui| {
                        let mut amt = self.opts.color_mix_amount * 100.0;
                        if ui
                            .add(egui::Slider::new(&mut amt, 0.0..=100.0).text(t("Mix amount %")))
                            .changed()
                        {
                            self.opts.color_mix_amount = (amt / 100.0).clamp(0.0, 1.0);
                        }
                        ui.add(
                            egui::Slider::new(&mut self.opts.mix_sample_scale, 0.5..=4.0)
                                .text(t("Sample radius (× dab)")),
                        )
                        .on_hover_text(t("How much of the canvas around each dab is sampled for the mix."));
                    });
                });
            }
        }
    }

    pub(crate) fn option_panel(&mut self, ui: &mut egui::Ui) {
        let id = self.selected;
        // Mirror/Scatter/Sharpness carry extra non-CurveOption fields; read
        // them out before borrowing the option itself.
        let (mut mirror_h, mut mirror_v) = (
            self.opts.mirror_option.enable_horizontal,
            self.opts.mirror_option.enable_vertical,
        );
        let (mut scatter_x, mut scatter_y, mut softness) = (
            self.opts.scatter_x,
            self.opts.scatter_y,
            self.opts.sharpness_softness,
        );
        let mut selected_sensor = self.selected_sensor;
        {
            ui.label(id.label());
            // Opacity/Flow: ONE clean percent slider (base value); the tree
            // checkbox toggles curve modulation. No "enabled" checkbox here
            // (it lives in the tree), no second Strength slider.
            match id {
                OptionId::Opacity => {
                    let mut pct = self.opts.opacity * 100.0;
                    if ui
                        .add(
                            egui::Slider::new(&mut pct, 0.0..=100.0)
                                .text(t("Opacity %"))
                                .fixed_decimals(0),
                        )
                        .changed()
                    {
                        self.opts.opacity = (pct / 100.0).clamp(0.0, 1.0);
                    }
                }
                OptionId::Flow => {
                    let mut pct = (self.opts.flow_option.strength * 100.0) as f32;
                    if ui
                        .add(
                            egui::Slider::new(&mut pct, 0.0..=100.0)
                                .text(t("Flow %"))
                                .fixed_decimals(0),
                        )
                        .changed()
                    {
                        self.opts.flow_option.strength = f64::from(pct / 100.0);
                    }
                }
                _ => {
                    let opt = option_of_mut(&mut self.opts, id);
                    let max = opt.strength_max.max(opt.strength);
                    let (mut lo, mut hi, mut pct) = (
                        (opt.strength_min * 100.0) as f32,
                        (max * 100.0) as f32,
                        (opt.strength * 100.0) as f32,
                    );
                    if hi < lo {
                        core::mem::swap(&mut lo, &mut hi);
                    }
                    if ui
                        .add(
                            egui::Slider::new(&mut pct, lo..=hi)
                                .text(t("Strength"))
                                .suffix("%"),
                        )
                        .changed()
                    {
                        opt.strength = f64::from(pct / 100.0);
                    }
                }
            }
            let opt = option_of_mut(&mut self.opts, id);
            ui.checkbox(&mut opt.use_curve, "Enable Pen Settings");
            if opt.use_curve {
                ui.checkbox(&mut opt.use_same_curve, "Share curve across all settings");
                ui.add_space(4.0);
                ui.label("sensors");
                // Krita: each sensor row is selectable on its own; the name
                // highlights in blue and edits THAT sensor's curve, whether or
                // not the checkbox (activation) is ticked.
                for (sid, name) in SENSORS {
                    let mut active = opt.sensors.iter().any(|s| s.id == sid && s.is_active);
                    ui.horizontal(|ui| {
                        // Every sensor has the same enabled checkbox and styling.
                        if ui.checkbox(&mut active, "").changed() {
                            set_sensor(opt, sid, active);
                        }
                        // The row itself selects the sensor for curve editing
                        // (blue when selected, Krita style) even if the
                        // activation checkbox is empty.
                        let selected = selected_sensor == sid;
                        if ui.selectable_label(selected, t(name)).clicked() {
                            selected_sensor = sid;
                            ensure_sensor(opt, sid);
                        }
                    });
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("mode");
                    egui::ComboBox::from_id_salt("curve-mode")
                        .selected_text(curve_mode_label(opt.curve_mode))
                        .show_ui(ui, |ui| {
                            for mode in [
                                CurveMode::Multiply,
                                CurveMode::Add,
                                CurveMode::Max,
                                CurveMode::Min,
                                CurveMode::Difference,
                            ] {
                                ui.selectable_value(
                                    &mut opt.curve_mode,
                                    mode,
                                    curve_mode_label(mode),
                                );
                            }
                        });
                });
                ui.add_space(4.0);
                if opt.use_same_curve {
                    curve_editor(ui, &mut opt.common_curve, &mut self.drag_point);
                } else {
                    ensure_sensor(opt, selected_sensor);
                    if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
                        let name = SENSORS
                            .iter()
                            .find(|(sid, _)| *sid == selected_sensor)
                            .map(|(_, n)| *n)
                            .unwrap_or("sensor");
                        ui.label(format!("{} {name}", t("Curve:")));
                        curve_editor(ui, &mut opt.sensors[i].curve, &mut self.drag_point);
                    }
                }
                // Per-sensor options (Krita: KisDrawingAngleSensorData,
                // KisSensorWithLengthData).
                ensure_sensor(opt, selected_sensor);
                if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
                    let sensor = &mut opt.sensors[i];
                    match selected_sensor {
                        SensorId::DrawingAngle => {
                            ui.checkbox(&mut sensor.locked_angle_mode, t("Lock angle"));
                            ui.checkbox(&mut sensor.fan_corners, t("Fan corners"));
                            // Krita shows the fan step field always, even with
                            // Fan Corners off (it is the value it will use).
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut sensor.fan_corners_step)
                                        .range(1..=180)
                                        .speed(1.0)
                                        .suffix("°"),
                                );
                                ui.label(t("Fan step"));
                            });
                            let mut offset = sensor.angle_offset as f32;
                            if ui
                                .add(
                                    egui::Slider::new(&mut offset, -180.0..=180.0)
                                        .text(t("Angle offset °")),
                                )
                                .changed()
                            {
                                sensor.angle_offset = f64::from(offset);
                            }
                        }
                        SensorId::Fade => {
                            ui.checkbox(&mut sensor.is_periodic, t("Repeat"));
                            ui.add(
                                egui::DragValue::new(&mut sensor.length)
                                    .range(1..=5000)
                                    .prefix(format!("{} ", t("Length (dabs)"))),
                            );
                        }
                        SensorId::Distance => {
                            ui.checkbox(&mut sensor.is_periodic, t("Repeat"));
                            ui.add(
                                egui::DragValue::new(&mut sensor.length)
                                    .range(1..=9999)
                                    .prefix(format!("{} ", t("Length (px)"))),
                            );
                        }
                        SensorId::Time => {
                            ui.checkbox(&mut sensor.is_periodic, t("Repeat"));
                            ui.add(
                                egui::DragValue::new(&mut sensor.length)
                                    .range(1..=10000)
                                    .prefix(format!("{} ", t("Duration (ms)"))),
                            );
                        }
                        _ => {}
                    }
                }
            }
            if id == OptionId::Mirror {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut mirror_h, "horizontal");
                    ui.checkbox(&mut mirror_v, "vertical");
                });
            }
            if id == OptionId::Scatter {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut scatter_x, "X");
                    ui.checkbox(&mut scatter_y, "Y");
                });
            }
            if id == OptionId::Sharpness {
                ui.add(egui::Slider::new(&mut softness, 0..=100).text("soft edge %"));
            }
        }
        self.selected_sensor = selected_sensor;
        if id == OptionId::Mirror {
            self.opts.mirror_option.enable_horizontal = mirror_h;
            self.opts.mirror_option.enable_vertical = mirror_v;
        }
        if id == OptionId::Scatter {
            self.opts.scatter_x = scatter_x;
            self.opts.scatter_y = scatter_y;
        }
        if id == OptionId::Sharpness {
            self.opts.sharpness_softness = softness;
        }
    }
}
