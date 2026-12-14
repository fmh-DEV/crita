//! A reusable tree row for the brush editor's General / Color / Masked Brush
//! sections: (1) an eye-icon visibility toggle (show in Tool Settings), (2) an
//! on/off checkbox (or an aligned empty gap for non-checkable rows), and (3) a
//! selectable label. One helper keeps every section visually identical.
//!
//! The eye is the shared [`crate::widgets::EyeToggle`]; the row binds it to the
//! `ExposedSettings` registry by [`ToolSettingId`].

use eframe::egui;

use crate::brush_editor::options::{ExposedSettings, ToolSettingId};
use crate::widgets::EyeToggle;

/// What the row did this frame.
#[derive(Default)]
pub struct TreeRowOut {
    pub exposed_changed: bool,
    pub toggle_changed: bool,
    pub clicked: bool,
}

/// Draws the eye "show in Tool Settings" toggle for `id` in `set`. Returns true
/// if the user clicked it. Thin wrapper over [`EyeToggle`], kept for the
/// standalone rows (Masked Enabled / Texture / Stabilization) that are not full
/// `tree_row`s.
pub fn eye_for(
    ui: &mut egui::Ui,
    set: &mut ExposedSettings,
    id: ToolSettingId,
    item_name: &str,
) -> bool {
    let before = set.is_exposed(id);
    ui.add(EyeToggle::setting(set, id, item_name));
    set.is_exposed(id) != before
}

/// Draws one tree row: eye (column 1), on/off toggle or an aligned empty gap
/// (column 2), and a selectable label (column 3).
#[allow(clippy::too_many_arguments)] // a row needs eye + toggle + label state together
pub fn tree_row(
    ui: &mut egui::Ui,
    set: &mut ExposedSettings,
    id: ToolSettingId,
    checkable: Option<&mut bool>,
    checked: bool,
    label: &str,
    selected: bool,
    item_name: &str,
    toggle_enabled: bool,
) -> TreeRowOut {
    let mut out = TreeRowOut::default();
    ui.horizontal(|ui| {
        // Column 1: eye icon (shared widget).
        if eye_for(ui, set, id, item_name) {
            out.exposed_changed = true;
        }

        // Column 2: on/off toggle or an aligned empty gap.
        match checkable {
            Some(on) => {
                let mut v = *on;
                let changed = ui
                    .add_enabled_ui(toggle_enabled, |ui| ui.checkbox(&mut v, "").changed())
                    .inner;
                if changed {
                    *on = v;
                    out.toggle_changed = true;
                }
            }
            None => {
                let gap = ui.spacing().interact_size.y + ui.spacing().item_spacing.x;
                ui.add_space(gap);
            }
        }

        // Column 3: selectable label with readable contrast.
        let ink = ui.visuals().text_color();
        let text = if checked {
            egui::RichText::new(label).color(ink)
        } else {
            egui::RichText::new(label).color(ink.gamma_multiply(0.65))
        };
        if ui.selectable_label(selected, text).clicked() {
            out.clicked = true;
        }
    });
    out
}
