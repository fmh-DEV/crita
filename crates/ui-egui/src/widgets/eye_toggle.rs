//! `EyeToggle`: a compact eye button that toggles whether a setting is
//! mirrored into the Tool Settings panel (CSP-style "eye").
//!
//! It is a thin wrapper over `craft::ui::buttons::ToggleButton` (ADR-0018,
//! craft-first): the eye/eye-off pair is the native `"eye"` / `"eye_off"` icon
//! of the `craft` catalog, drawn icon-only while the accessible name stays the
//! `"Show <item> in Tool Settings"` label (set as the button's label).
//!
//! Used for the standalone rows that are not part of the `List::tree` (the
//! `Stabilization` section header); every other eye is the `ToggleCell::eye`
//! of the tree's `EYE` column.

use craft::behavior::IconId;
use craft::ui::buttons::ToggleButton;
use craft::ui::contract::{Bind, Props as _, Show as _};
use eframe::egui;

use crate::brush_editor::options::{ExposedSettings, ToolSettingId};

/// An eye toggle (true = exposed in Tool Settings) for a [`ToolSettingId`].
pub struct EyeToggle<'a> {
    exposed: &'a mut ExposedSettings,
    id: ToolSettingId,
    name: String,
    salt: String,
}

impl<'a> EyeToggle<'a> {
    /// Bind to the shared visibility registry by id; `item_name` builds the
    /// accessible `"Show <item> in Tool Settings"` name.
    pub fn setting(
        exposed: &'a mut ExposedSettings,
        id: ToolSettingId,
        item_name: impl Into<String>,
    ) -> Self {
        let item_name = item_name.into();
        let name = format!("Show {item_name} in Tool Settings");
        let salt = format!("eye-{item_name}");
        EyeToggle {
            exposed,
            id,
            name,
            salt,
        }
    }

    /// Shows the toggle; returns the response (`.changed()` when it flipped).
    pub fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let mut on = self.exposed.is_exposed(self.id);
        let out = ToggleButton::new(self.name, Bind::bound(&mut on))
            .icon(IconId::new("eye_off"))
            .on_icon(IconId::new("eye"))
            .icon_only()
            .id_salt(self.salt)
            .show(ui);
        if out.response.changed() {
            self.exposed.set_exposed(self.id, on);
        }
        out.response.clone()
    }
}
