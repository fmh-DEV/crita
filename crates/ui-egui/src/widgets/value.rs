//! Thin helpers over `craft::ui::value_drag` (ADR-0018 craft-first).
//!
//! They keep numeric controls on the same `craft` slider the rest of the app
//! draws (keyboard/wheel stepping, the `Role::Slider` accessibility node with
//! a numeric value and SetValue) while the call sites stay terse and keep
//! working on the domain `f32`/`i32` fields (the `craft` slider binds an
//! `f64`). A logarithmic track is used where the range spans orders of
//! magnitude (`Diameter`/`Brush size`, `1..=1000 px`).
//!
//! The bare `craft` slider names its accessibility node with the label but does
//! not paint it; these helpers draw a caption row (the label at the start, the
//! current value at the end) above the track, matching the previous look.

use std::ops::RangeInclusive;

use craft::ui::contract::{Bind, Props as _, Show as _, Sizing};
use craft::ui::runtime::env::Label;
use craft::ui::value_drag::{Slider, SliderScale};
use eframe::egui;

/// One `craft` slider row: the caption `label` + value text over a full-width
/// track over `range`, bound to `value`. `log` selects a logarithmic track
/// (`SliderScale::Log`); `enabled` false disables it (the node reads
/// `is_disabled` and takes no edit). Returns whether the value changed.
fn slider_row(
    ui: &mut egui::Ui,
    value: &mut f64,
    range: RangeInclusive<f64>,
    label: &Label,
    decimals: usize,
    log: bool,
    enabled: bool,
) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let text = format_value(*value, decimals);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(label.as_str()).small());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(text).small());
            });
        });
        let mut slider = Slider::new(Bind::bound(value), range)
            .label(label.clone())
            .enabled(enabled)
            .sizing(Sizing::FillWidth);
        if log {
            slider = slider.scale(SliderScale::Log);
        }
        slider.show(ui).response.changed()
    })
    .inner
}

/// The value as the caption shows it: `decimals` places, trailing zeros
/// dropped so a whole number reads "40" and a fine one "8.01".
fn format_value(value: f64, decimals: usize) -> String {
    let mut s = format!("{value:.decimals$}");
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_owned();
    }
    s
}

/// A `craft` slider bound to the `f32` `value`, labelled `label`, over
/// `range`. `log` selects a logarithmic track (`SliderScale::Log`); `enabled`
/// false disables it. Returns whether the value changed this pass.
pub(crate) fn slider_f32(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    label: impl Into<Label>,
    log: bool,
    enabled: bool,
) -> bool {
    let mut v = f64::from(*value);
    let (lo, hi) = (f64::from(*range.start()), f64::from(*range.end()));
    // Two decimals show fine values (8.01 px) without a noisy integer.
    let changed = slider_row(ui, &mut v, lo..=hi, &label.into(), 2, log, enabled);
    if changed {
        *value = v as f32;
    }
    changed
}

/// [`slider_f32`] for a whole-number field (`Spikes`, sample counts): the value
/// is rounded to the nearest integer on write-back and shown without decimals.
pub(crate) fn slider_i32(
    ui: &mut egui::Ui,
    value: &mut i32,
    range: RangeInclusive<i32>,
    label: impl Into<Label>,
    enabled: bool,
) -> bool {
    let mut v = f64::from(*value);
    let (lo, hi) = (f64::from(*range.start()), f64::from(*range.end()));
    let changed = slider_row(ui, &mut v, lo..=hi, &label.into(), 0, false, enabled);
    if changed {
        *value = v.round() as i32;
    }
    changed
}
