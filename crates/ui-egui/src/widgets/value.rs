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
use craft::ui::text::NumberField;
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

/// A compact, track-less `craft::ui::text::NumberField` bound to a whole `i32`
/// over `range` (the replacement for a bare `DragValue`): one step per
/// click/key, integer-only display and commit clamped to `range`. `unit` is the
/// symbol shown after the number (e.g. `"°"`). Returns `true` only on a pass
/// where the value changed; an emptied draft never clears an `i32`.
pub(crate) fn number_i32(
    ui: &mut egui::Ui,
    value: &mut i32,
    range: RangeInclusive<i32>,
    label: impl Into<Label>,
    unit: Option<&str>,
    salt: impl egui::AsIdSalt,
) -> bool {
    let mut v = Some(f64::from(*value));
    let (lo, hi) = (f64::from(*range.start()), f64::from(*range.end()));
    let mut field = NumberField::new(label, Bind::bound(&mut v))
        .range(lo..=hi)
        .step(1.0)
        .whole_only(true)
        .commit_decimals(0)
        .fixed_decimals(0)
        .id_salt(salt);
    if let Some(unit) = unit {
        field = field.unit(unit.to_owned());
    }
    let out = field.show(ui);
    if let Some(next) = out.value().and_then(|n| *n) {
        let next = next.round().clamp(lo, hi) as i32;
        if next != *value {
            *value = next;
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Vec2};
    use egui_kittest::kittest::{By, Queryable as _};
    use egui_kittest::Harness;

    fn install_runtime(ctx: &egui::Context) {
        use craft::host::target::{Backend, ShellInfo};
        use craft::ui::fonts::{I18nScripts, UiFonts};
        use craft::ui::runtime::{InstallError, InstallSpec};
        use craft::window::system::SystemWindows;
        use std::sync::Arc;
        let spec = InstallSpec::new(
            ShellInfo::default().backend(Backend::from_env()),
            Arc::new(SystemWindows),
        );
        match craft::ui::shell::embed::install(ctx, spec, &UiFonts::new(&I18nScripts)) {
            Ok(_) | Err(InstallError::AlreadyInstalled) => {}
            Err(e) => panic!("craft runtime: {e}"),
        }
    }

    #[derive(Default)]
    struct State {
        value: i32,
        changes: usize,
    }

    #[test]
    fn number_i32_clamps_range_and_reports_commits() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(Vec2::new(400.0, 300.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                |ui, state: &mut State| {
                    ui.horizontal(|ui| {
                        if number_i32(
                            ui,
                            &mut state.value,
                            1..=180,
                            "Fan step",
                            Some("°"),
                            "fan_step",
                        ) {
                            state.changes += 1;
                        }
                        ui.label("Fan step");
                    });
                },
                State {
                    value: 30,
                    changes: 0,
                },
            );
        h.run();
        assert_eq!(h.state().changes, 0, "idle pass does not report a change");

        let node = h
            .query_all(By::new().role(egui::accesskit::Role::SpinButton))
            .next()
            .expect("number field spin button");
        node.set_value_accesskit(999.0);
        h.run();
        assert_eq!(h.state().value, 180, "typed/set value clamps to range max");
        assert_eq!(h.state().changes, 1);

        h.query_all(By::new().role(egui::accesskit::Role::SpinButton))
            .next()
            .unwrap()
            .set_value_accesskit(-4.0);
        h.run();
        assert_eq!(h.state().value, 1, "typed/set value clamps to range min");
        assert_eq!(h.state().changes, 2);

        h.query_all(By::new().role(egui::accesskit::Role::SpinButton))
            .next()
            .unwrap()
            .focus();
        h.run();
        h.key_press(egui::Key::ArrowUp);
        h.run();
        assert_eq!(h.state().value, 2, "arrow key steps and applies live");
        assert_eq!(h.state().changes, 3);
    }
}
