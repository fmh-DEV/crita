//! Thin helpers over `craft::ui::form::SliderField` (ADR-0018 craft-first).
//!
//! `SliderField` is PhotoCraft's composite numeric row: the label, an editable
//! `NumberField` with a unit, and the slider track underneath. These helpers
//! bind it to the app's domain fields (`f32`/`i32`, where `SliderField` binds an
//! `f64`) and keep the call sites terse.
//!
//! The live value is read from `out.value().is_some()`, not `response.changed()`:
//! during a drag the field emits `EditEvent::Update` (a proposal) and
//! `response.changed()` is only true on the `Commit`/`Set`, so reading
//! `changed()` would drop every in-drag move and only react to a track click.

use std::ops::RangeInclusive;

use craft::ui::contract::{Bind, Props as _, Show as _, Tooltip};
use craft::ui::form::SliderField;
use craft::ui::runtime::env::{Label, UnitKind};
use craft::ui::value_drag::SliderScale;
use eframe::egui;

/// The unit a numeric field shows beside its number.
#[derive(Clone, Copy)]
pub(crate) enum Unit {
    None,
    Px,
    Percent,
    Degrees,
}

impl Unit {
    fn kind(self) -> Option<UnitKind> {
        match self {
            Unit::None => None,
            Unit::Px => Some(UnitKind::Pixels),
            Unit::Percent => Some(UnitKind::Percent),
            Unit::Degrees => Some(UnitKind::Degrees),
        }
    }
}

/// Builds and shows one `SliderField` (bound to the `f64` `value`) in a vertical
/// container so a caller can place it beside a checkbox in a `ui.horizontal`
/// without squeezing either. Returns the output's live value, if any.
#[allow(clippy::too_many_arguments)]
fn show_field(
    ui: &mut egui::Ui,
    value: &mut f64,
    range: RangeInclusive<f64>,
    label: &Label,
    unit: Unit,
    decimals: usize,
    log: bool,
    step: Option<f64>,
    enabled: bool,
    tip: Option<Tooltip>,
) -> Option<f64> {
    let mut field = SliderField::new(label.clone(), Bind::bound(value), range)
        .enabled(enabled)
        .typed_decimals(decimals);
    if let Some(kind) = unit.kind() {
        field = field.unit_kind(kind);
    }
    if log {
        field = field.scale(SliderScale::Log);
    }
    if let Some(step) = step {
        field = field.step(step);
    }
    if let Some(tip) = tip {
        field = field.tooltip(tip);
    }
    ui.vertical(|ui| field.show(ui)).inner.value().copied()
}

/// A `SliderField` bound to the `f32` `value`, labelled `label`, over `range`.
/// `log` selects a logarithmic track; `enabled` false disables it. Returns
/// whether the value changed this pass (a drag's live proposal counts).
pub(crate) fn slider_f32(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    label: impl Into<Label>,
    log: bool,
    enabled: bool,
) -> bool {
    slider_f32_unit(ui, value, range, label, Unit::None, 2, log, enabled)
}

/// [`slider_f32`] with an explicit `unit` and display `decimals`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_f32_unit(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    label: impl Into<Label>,
    unit: Unit,
    decimals: usize,
    log: bool,
    enabled: bool,
) -> bool {
    slider_f32_tip(ui, value, range, label, unit, decimals, log, enabled, None)
}

/// [`slider_f32_unit`] with a tooltip (shown while enabled or disabled).
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_f32_tip(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    label: impl Into<Label>,
    unit: Unit,
    decimals: usize,
    log: bool,
    enabled: bool,
    tip: Option<Tooltip>,
) -> bool {
    let mut v = f64::from(*value);
    let (lo, hi) = (f64::from(*range.start()), f64::from(*range.end()));
    let live = show_field(
        ui,
        &mut v,
        lo..=hi,
        &label.into(),
        unit,
        decimals,
        log,
        None,
        enabled,
        tip,
    );
    if live.is_some() {
        *value = v as f32;
    }
    live.is_some()
}

/// A whole-number `SliderField` (`Spikes`, sample counts, neutral point): the
/// value is rounded on write-back, steps by one and shows no decimals.
pub(crate) fn slider_i32(
    ui: &mut egui::Ui,
    value: &mut i32,
    range: RangeInclusive<i32>,
    label: impl Into<Label>,
    enabled: bool,
) -> bool {
    slider_i32_tip(ui, value, range, label, enabled, None)
}

/// [`slider_i32`] with a tooltip (shown while enabled or disabled).
pub(crate) fn slider_i32_tip(
    ui: &mut egui::Ui,
    value: &mut i32,
    range: RangeInclusive<i32>,
    label: impl Into<Label>,
    enabled: bool,
    tip: Option<Tooltip>,
) -> bool {
    let mut v = f64::from(*value);
    let (lo, hi) = (f64::from(*range.start()), f64::from(*range.end()));
    let live = show_field(
        ui,
        &mut v,
        lo..=hi,
        &label.into(),
        Unit::None,
        0,
        false,
        Some(1.0),
        enabled,
        tip,
    );
    if live.is_some() {
        *value = v.round() as i32;
    }
    live.is_some()
}
