//! General/Color dynamics panels: the per-option curve/sensor editor and the
//! Color tree entry panels.

use std::borrow::Cow;

use craft::behavior::{
    ColumnKey, ColumnWidth, DisplayOrder, ItemSource, Selection, SelectionChange,
};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, ColumnSpec, HoverLead, SelectMode, ShowCollection as _,
    ToggleColumn,
};
use craft::ui::list::{List, ListRow, RowEvent, ToggleCell, ToggleState};
use craft::ui::runtime::env::Label;
use crita_brush_engine::CurveOption;
use eframe::egui;

use crate::brush_editor::curve_widget::{
    curve_editor, curve_mode_label, ensure_sensor, set_sensor,
};
use crate::brush_editor::options::{option_of, option_of_mut, ColorItem, OptionId};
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
        if crate::widgets::slider_f32_unit(
            ui,
            &mut pct,
            lo..=hi,
            t("Strength"),
            crate::widgets::Unit::Percent,
            0,
            false,
            true,
        ) {
            opt.strength = f64::from(pct / 100.0);
        }
        self.curve_sensors_panel(ui, opt);
    }

    /// The sensors + curve editor WITHOUT the title / `enabled` / `Strength`
    /// header — used by the Masked Brush Opacity/Flow (Krita: not checkable,
    /// no strength) and shared by [`curve_panel`] for the checkable options.
    pub(crate) fn curve_sensors_panel(&mut self, ui: &mut egui::Ui, opt: &mut CurveOption) {
        crate::widgets::checkbox_sm(ui, &mut opt.use_curve, t("Enable Pen Settings"));
        if !opt.use_curve {
            return;
        }
        crate::widgets::checkbox_sm(
            ui,
            &mut opt.use_same_curve,
            t("Share curve across all settings"),
        );
        ui.add_space(4.0);
        ui.label(t("Sensors"));
        // craft `List` with the left tree's conventions (ADR-0026 rule 1):
        // two columns [check | name], single selection, `HoverLead::Off`,
        // press-time selection on `LeadMoved`/`Selection`/`Activate`, and
        // `Toggle` landing on the check column.
        let mut selected_sensor = self.selected_sensor;
        sensors_list(ui, opt, selected_sensor, &mut selected_sensor);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(t("Curves calculation mode"));
            // Stable per-option salt so the Texture->Strength / Masked / General
            // panels do not share (and clobber) one combo's open/scroll state.
            let salt = format!("curve-mode-{}", opt.id);
            let options = [
                (
                    CurveMode::Multiply,
                    curve_mode_label(CurveMode::Multiply).to_string(),
                ),
                (CurveMode::Add, curve_mode_label(CurveMode::Add).to_string()),
                (CurveMode::Max, curve_mode_label(CurveMode::Max).to_string()),
                (CurveMode::Min, curve_mode_label(CurveMode::Min).to_string()),
                (
                    CurveMode::Difference,
                    curve_mode_label(CurveMode::Difference).to_string(),
                ),
            ];
            crate::widgets::select(ui, &mut opt.curve_mode, &options, salt);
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
        // KisSensorWithLengthData, KisFadeSensorData).
        ensure_sensor(opt, selected_sensor);
        if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
            let sensor = &mut opt.sensors[i];
            match selected_sensor {
                SensorId::DrawingAngle => {
                    crate::widgets::checkbox_sm(ui, &mut sensor.locked_angle_mode, t("Lock angle"));
                    crate::widgets::checkbox_sm(ui, &mut sensor.fan_corners, t("Fan corners"));
                    // Krita shows the fan step field always, even with
                    // Fan Corners off (it is the value it will use).
                    ui.horizontal(|ui| {
                        crate::widgets::number_i32(
                            ui,
                            &mut sensor.fan_corners_step,
                            1..=180,
                            t("Fan step"),
                            Some("°"),
                            "fan_corners_step",
                        );
                        ui.label(t("Fan step"));
                    });
                    let mut offset = sensor.angle_offset as f32;
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut offset,
                        -180.0..=180.0,
                        t("Angle offset °"),
                        crate::widgets::Unit::Degrees,
                        0,
                        false,
                        true,
                    ) {
                        sensor.angle_offset = f64::from(offset);
                    }
                }
                SensorId::Fade => {
                    crate::widgets::checkbox_sm(ui, &mut sensor.is_periodic, t("Repeat"));
                    ui.horizontal(|ui| {
                        ui.label(t("Length (dabs)"));
                        crate::widgets::number_i32(
                            ui,
                            &mut sensor.length,
                            1..=5000,
                            t("Length (dabs)"),
                            None,
                            "sensor_length_fade",
                        );
                    });
                }
                SensorId::Distance => {
                    crate::widgets::checkbox_sm(ui, &mut sensor.is_periodic, t("Repeat"));
                    ui.horizontal(|ui| {
                        ui.label(t("Length (px)"));
                        crate::widgets::number_i32(
                            ui,
                            &mut sensor.length,
                            1..=9999,
                            t("Length (px)"),
                            None,
                            "sensor_length_distance",
                        );
                    });
                }
                SensorId::Time => {
                    crate::widgets::checkbox_sm(ui, &mut sensor.is_periodic, t("Repeat"));
                    ui.horizontal(|ui| {
                        ui.label(t("Duration (ms)"));
                        crate::widgets::number_i32(
                            ui,
                            &mut sensor.length,
                            1..=10000,
                            t("Duration (ms)"),
                            None,
                            "sensor_length_time",
                        );
                    });
                }
                _ => {}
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
                let source_options: Vec<(SourceMode, String)> = [
                    SourceMode::PlainColor,
                    SourceMode::Gradient,
                    SourceMode::UniformRandom,
                    SourceMode::TotalRandom,
                    SourceMode::Pattern,
                    SourceMode::LockedPattern,
                ]
                .into_iter()
                .map(|m| (m, t(m.label())))
                .collect();
                crate::widgets::radio_group(
                    ui,
                    t("Source"),
                    &mut cd.source_mode,
                    &source_options,
                    true,
                    "source-mode",
                );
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
                crate::widgets::checkbox_sm(ui, &mut air.enabled, t("Airbrush"));
                ui.add_enabled_ui(air.enabled, |ui| {
                    // Krita range: 1.00..1000.00 dabs/s (Hz). Log bar so both
                    // the slow (1-10) and fast (100-1000) ends stay usable.
                    let _ = crate::widgets::slider_f32(
                        ui,
                        &mut air.rate,
                        AIRBRUSH_RATE_MIN..=AIRBRUSH_RATE_MAX,
                        t("Rate /s"),
                        true,
                        true,
                    );
                    crate::widgets::checkbox_sm(
                        ui,
                        &mut air.override_spacing,
                        t("Override Spacing"),
                    );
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
                    let painting_options = vec![
                        (PaintingMode::BuildUp, t("Build up")),
                        (PaintingMode::Wash, t("Wash")),
                    ];
                    crate::widgets::radio_group(
                        ui,
                        t("Painting Mode"),
                        &mut cd.painting_mode,
                        &painting_options,
                        !locked,
                        "painting-mode",
                    );
                    ui.small(t(
                        "Accumulate dabs (creamy build-up) or uniform coverage without build-up.",
                    ));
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
                let mix_options = vec![
                    (ColorMixMode::None, t("None")),
                    (ColorMixMode::Spectral, t("Spectral (K-M)")),
                    (ColorMixMode::Pbm, t("Pigment-Based Mixing")),
                ];
                crate::widgets::radio_group(
                    ui,
                    t("Pigment mixing model"),
                    mode,
                    &mix_options,
                    true,
                    "color-mix-mode",
                );
                ui.small(t("None paints as-is; Spectral is accurate 38-band K-M; PBM is fast analytic K-M."));
                if self.is_colorsmudge {
                    // Color Smudge mixes canvas ink per dab by design: the
                    // Pixel-only knobs below do not apply (Krita's Color Smudge
                    // op has no mix-per-dab / sample-radius options).
                    ui.small(t(
                        "In Color Smudge, Color Mixing applies directly to smudging, dulling, and color rate.",
                    ));
                    return;
                }
                ui.separator();
                // Mistura por dab: cada dab coleta a cor do canvas sob ele (do
                // tamanho do dab) e mistura com a cor do pincel — pincel sujo
                // real. No vazio pinta a cor do pincel.
                ui.add_enabled_ui(self.opts.color_mix_mode.is_active(), |ui| {
                    crate::widgets::checkbox_sm(ui, &mut self.opts.mix_per_dab, t("Mix per dab"));
                    ui.add_enabled_ui(self.opts.mix_per_dab, |ui| {
                        let mut amt = self.opts.color_mix_amount * 100.0;
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut amt,
                            0.0..=100.0,
                            t("Mix amount %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            self.opts.color_mix_amount = (amt / 100.0).clamp(0.0, 1.0);
                        }
                        let _ = crate::widgets::slider_f32(
                            ui,
                            &mut self.opts.mix_sample_scale,
                            0.5..=4.0,
                            t("Sample radius (× dab)"),
                            false,
                            true,
                        );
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
        // No generic title here: Opacity/Flow print their own label, and every
        // other option's title is printed once inside `curve_panel`.
        match id {
            OptionId::Opacity => {
                ui.label(t(id.label()));
                let mut pct = self.opts.opacity * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut pct,
                    0.0..=100.0,
                    t("Opacity %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    self.opts.opacity = (pct / 100.0).clamp(0.0, 1.0);
                }
                let mut opt = self.opts.opacity_option.clone();
                self.curve_sensors_panel(ui, &mut opt);
                self.opts.opacity_option = opt;
            }
            OptionId::Flow => {
                ui.label(t(id.label()));
                let mut pct = (self.opts.flow_option.strength * 100.0) as f32;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut pct,
                    0.0..=100.0,
                    t("Flow %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    self.opts.flow_option.strength = f64::from(pct / 100.0);
                }
                let mut opt = self.opts.flow_option.clone();
                self.curve_sensors_panel(ui, &mut opt);
                self.opts.flow_option = opt;
            }
            _ => {
                let mut opt = option_of(&self.opts, id).clone();
                self.curve_panel(ui, &mut opt, id.label());
                *option_of_mut(&mut self.opts, id) = opt;
            }
        }
        if id == OptionId::Mirror {
            ui.horizontal(|ui| {
                crate::widgets::checkbox_sm(ui, &mut mirror_h, t("horizontal"));
                crate::widgets::checkbox_sm(ui, &mut mirror_v, t("vertical"));
            });
        }
        if id == OptionId::Scatter {
            ui.horizontal(|ui| {
                crate::widgets::checkbox_sm(ui, &mut scatter_x, "X");
                crate::widgets::checkbox_sm(ui, &mut scatter_y, "Y");
            });
        }
        if id == OptionId::Sharpness {
            let mut s = i32::from(softness);
            if crate::widgets::slider_i32(ui, &mut s, 0..=100, "soft edge %", true) {
                softness = s.clamp(0, 100) as u8;
            }
        }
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

const SENSOR_CHECK: ColumnKey = ColumnKey::new("check");
const SENSOR_NAME: ColumnKey = ColumnKey::new("name");

/// Shows the `Sensors` list and applies its events to `opt`; updates
/// `selected` immediately on a press/contact (ADR-0026 rule 1).
fn sensors_list(
    ui: &mut egui::Ui,
    opt: &mut CurveOption,
    current: SensorId,
    selected: &mut SensorId,
) {
    // Snapshot the active flags so the row closure needs no borrow of `opt`
    // (the item source borrows it immutably, events apply after).
    let active: Vec<bool> = SENSORS
        .iter()
        .map(|(sid, _)| opt.sensors.iter().any(|s| s.id == *sid && s.is_active))
        .collect();
    let rows = SensorSource { active: &active };
    let mut selection = Selection::single(current);
    let columns = vec![
        ColumnSpec::toggle(SENSOR_CHECK, Label::Empty, ToggleColumn::sweepable()),
        ColumnSpec::new(SENSOR_NAME, Label::Empty, ColumnWidth::fill(1.0)),
    ];
    let out = List::<SensorId>::new("Sensors")
        .header(false)
        .natural_height(true)
        .select(SelectMode::Single)
        .allow_empty(false)
        .activate(ActivateOn::Click)
        .hover_lead(HoverLead::Off)
        .columns(columns)
        .selection(Bind::bound(&mut selection))
        .show_items(ui, &rows, &mut |sid, icx| {
            let i = SENSORS.iter().position(|(id, _)| id == sid).unwrap_or(0);
            let is_active = active.get(i).copied().unwrap_or(false);
            let name = SENSORS
                .iter()
                .find(|(id, _)| id == sid)
                .map(|(_, n)| t(n))
                .unwrap_or_default();
            ListRow::new(name.clone())
                .cells(icx.cells())
                .state(icx.row.clone())
                .toggle(ToggleCell::check(
                    SENSOR_CHECK,
                    ToggleState::of(is_active),
                    name,
                ))
        });
    apply_sensor_events(opt, selected, &out.events);
}

/// The item source over `SENSORS`, with each sensor's active flag.
struct SensorSource<'a> {
    active: &'a [bool],
}

impl DisplayOrder<SensorId> for SensorSource<'_> {
    fn len(&self) -> usize {
        SENSORS.len()
    }
    fn key(&self, at: usize) -> SensorId {
        SENSORS[at].0
    }
    fn index_of(&self, key: &SensorId) -> Option<usize> {
        SENSORS.iter().position(|(sid, _)| sid == key)
    }
    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        Some(Cow::Owned(t(SENSORS[at].1)))
    }
}

impl ItemSource<SensorId> for SensorSource<'_> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        column == &SENSOR_CHECK && self.active.get(at).copied().unwrap_or(false)
    }
}

fn apply_sensor_events(
    opt: &mut CurveOption,
    selected: &mut SensorId,
    events: &[CollectionEvent<SensorId, RowEvent>],
) {
    for event in events {
        match event {
            CollectionEvent::Toggle(edit) => {
                if let Some(cell) = edit.landed() {
                    if cell.column == SENSOR_CHECK {
                        set_sensor(opt, cell.key, cell.on);
                    }
                }
            }
            CollectionEvent::LeadMoved { key, .. } => select_sensor(opt, key, selected),
            CollectionEvent::Selection {
                change: SelectionChange::Set(keys),
                ..
            } => {
                if let Some(key) = keys.first() {
                    select_sensor(opt, key, selected);
                }
            }
            CollectionEvent::Activate(key) => select_sensor(opt, key, selected),
            _ => {}
        }
    }
}

fn select_sensor(opt: &mut CurveOption, key: &SensorId, selected: &mut SensorId) {
    *selected = *key;
    ensure_sensor(opt, *key);
}
