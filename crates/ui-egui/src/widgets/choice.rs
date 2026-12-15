//! Thin helpers over `craft::ui::choice` (ADR-0018 craft-first).
//!
//! They keep the `craft` check box / radio look identical everywhere — what the
//! left tree's `ToggleCell::check` draws — while keeping the call sites terse:
//! a `ui.checkbox(...)` becomes [`checkbox`], and a row of `ui.radio_value(...)`
//! becomes a [`radio_group`].

use craft::theme::ControlSize;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::runtime::env::Label;
use eframe::egui;

/// A `craft` check box bound to `value`, labelled `label`; `size` picks the
/// control density (`None` keeps the ambient one).
pub(crate) fn checkbox(
    ui: &mut egui::Ui,
    value: &mut bool,
    label: impl Into<Label>,
    size: Option<ControlSize>,
) -> bool {
    checkbox_salted(ui, value, label, size, None)
}

/// [`checkbox`] with an explicit `id_salt`, for check boxes that share a label
/// (or an empty label) in the same scope (`"H"`/`"V"`, per-item toggles).
pub(crate) fn checkbox_salted(
    ui: &mut egui::Ui,
    value: &mut bool,
    label: impl Into<Label>,
    size: Option<ControlSize>,
    salt: Option<&str>,
) -> bool {
    let mut cb = Checkbox::new(Bind::bound(value)).label(label);
    if let Some(size) = size {
        cb = cb.size(size);
    }
    if let Some(salt) = salt {
        cb = cb.id_salt(salt);
    }
    let out = cb.show(ui);
    // `value()` carries a proposal/commit/set only in the pass the box changed.
    out.value().is_some()
}

/// A compact check box (the dense sub-rows and tool settings): `Size::Sm`.
/// Returns whether it changed this pass.
pub(crate) fn checkbox_sm(ui: &mut egui::Ui, value: &mut bool, label: impl Into<Label>) -> bool {
    checkbox(ui, value, label, Some(ControlSize::Sm))
}

/// An exclusive `craft` radio group bound to `value`, named `label` for a
/// screen reader, over `(value, text)` `options`. Disabled when `enabled` is
/// false. `id_salt`/`salt` keeps two groups of one value apart.
pub(crate) fn radio_group<T>(
    ui: &mut egui::Ui,
    label: impl Into<Label>,
    value: &mut T,
    options: &[(T, String)],
    enabled: bool,
    salt: &str,
) where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let group = RadioGroup::new(label, Bind::bound(value))
        .enabled(enabled)
        .id_salt(salt);
    group.show(ui, |ui, _| {
        for (value, text) in options {
            Radio::new(value.clone()).label(text.clone()).show(ui);
        }
    });
}
