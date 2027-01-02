//! Multi-stroke CSP-style Liquify session workflow in the app shell.
//!
//! Dabs accumulate only into the `LiquifySession` field; the preview flushes
//! once per frame from `flush_liquify_preview`. `Apply` (or `Enter`) commits a
//! single `History` entry with `Bicubic` from the intact CoW snapshot; `Cancel`
//! (`Escape`), `Reset` and document/layer switches never leave an orphaned
//! `original` snapshot or a dirty preview.

use crita_brush_engine::{LiquifyMode, LiquifyParams};

use super::CritaApp;

pub(crate) fn liquify_mode_options() -> Vec<(LiquifyMode, String)> {
    use crate::brush_editor::liquify_mode_label;
    [
        LiquifyMode::Push,
        LiquifyMode::Expand,
        LiquifyMode::Pinch,
        LiquifyMode::PushLeft,
        LiquifyMode::PushRight,
        LiquifyMode::TwirlCw,
        LiquifyMode::TwirlCcw,
        LiquifyMode::Reconstruct,
        LiquifyMode::Smooth,
    ]
    .into_iter()
    .map(|m| (m, liquify_mode_label(m)))
    .collect()
}

impl CritaApp {
    /// Whether the active tool/engine routes canvas gestures to Liquify.
    pub(crate) fn is_liquify_active(&self) -> bool {
        self.tools.engine_id == "deformbrush"
    }

    fn liquify_editing_bounds(&self) -> Option<[i32; 4]> {
        None
    }

    fn clear_liquify_stroke(&mut self) {
        self.liquify_stroke.reset();
        self.liquify_last_pos = None;
    }

    fn notify_liquify_dirty(&mut self, layer_id: crita_engine::LayerId, rect: crita_engine::Rect) {
        self.recompose_display_rect(rect);
        self.layers_ui.mark_thumb_dirty(layer_id);
    }

    pub(crate) fn begin_liquify_drag(&mut self, pos: (f32, f32)) {
        if self.document.active_layer().locked {
            self.doc_io.status = Some(crate::i18n::t("Layer is locked"));
            return;
        }
        if self
            .liquify_session
            .as_ref()
            .is_some_and(|s| s.layer_id() != self.document.active)
        {
            self.commit_liquify_session();
        }
        if self.liquify_session.is_none() {
            self.liquify_session =
                crita_engine::LiquifySession::begin(&self.document, self.document.active);
        }
        self.liquify_stroke.reset();
        self.liquify_last_pos = None;

        let params = self.tools.physical_liquify_params(1.0);
        let step = (params.size * 0.15).max(1.0);
        // Anchor the spacing state at the press point without emitting a duplicate dab.
        self.liquify_stroke.line_to(step, pos.0, pos.1, |_, _| {});
        self.liquify_last_pos = Some([pos.0, pos.1]);

        let pressure = self.sample(pos.0, pos.1).pressure;
        if !matches!(
            params.mode,
            LiquifyMode::Push | LiquifyMode::PushLeft | LiquifyMode::PushRight
        ) {
            if let Some(session) = self.liquify_session.as_mut() {
                session.push_dab(&params, [pos.0, pos.1], [0.0, 0.0], pressure);
            }
        }
    }

    pub(crate) fn continue_liquify_drag(&mut self, pos: (f32, f32)) {
        if self.liquify_session.is_none() {
            if self.document.active_layer().locked {
                return;
            }
            self.liquify_session =
                crita_engine::LiquifySession::begin(&self.document, self.document.active);
        }
        let params: LiquifyParams = self.tools.physical_liquify_params(1.0);
        let step = (params.size * 0.15).max(1.0);
        let mut dabs = Vec::new();
        self.liquify_stroke
            .line_to(step, pos.0, pos.1, |px, py| dabs.push((px, py)));
        if dabs.is_empty() {
            return;
        }
        let pressure = self.sample(pos.0, pos.1).pressure;
        if let Some(session) = self.liquify_session.as_mut() {
            for (px, py) in dabs {
                match self.liquify_last_pos {
                    Some(prev) => {
                        let delta = [px - prev[0], py - prev[1]];
                        self.liquify_last_pos = Some([px, py]);
                        session.push_dab(&params, [px, py], delta, pressure);
                    }
                    None => {
                        self.liquify_last_pos = Some([px, py]);
                    }
                }
            }
        }
    }

    pub(crate) fn end_liquify_drag(&mut self) {
        self.clear_liquify_stroke();
    }

    pub(crate) fn flush_liquify_preview(&mut self) {
        let params = self.tools.physical_liquify_params(1.0);
        let bounds = self.liquify_editing_bounds();
        if let Some(session) = self.liquify_session.as_mut() {
            if session.has_pending_preview() {
                let lid = session.layer_id();
                if let Some(rect) = session.flush_preview(&mut self.document, &params, bounds) {
                    self.notify_liquify_dirty(lid, rect);
                }
            }
        }
    }

    pub(crate) fn reset_liquify_session(&mut self) {
        self.clear_liquify_stroke();
        if let Some(session) = self.liquify_session.as_mut() {
            let lid = session.layer_id();
            if let Some(rect) = session.reset(&mut self.document) {
                self.notify_liquify_dirty(lid, rect);
            }
        }
    }

    pub(crate) fn cancel_liquify_session(&mut self) {
        self.clear_liquify_stroke();
        if let Some(s) = self.liquify_session.take() {
            let lid = s.layer_id();
            if let Some(rect) = s.cancel(&mut self.document) {
                self.notify_liquify_dirty(lid, rect);
            }
        }
    }

    pub(crate) fn commit_liquify_session(&mut self) {
        self.clear_liquify_stroke();
        if let Some(s) = self.liquify_session.take() {
            let lid = s.layer_id();
            let had_effect = !s.is_empty();
            let params = self.tools.physical_liquify_params(1.0);
            let bounds = self.liquify_editing_bounds();
            if let Some(rect) = s.commit(&mut self.document, &mut self.history, &params, bounds) {
                self.notify_liquify_dirty(lid, rect);
                if had_effect {
                    self.doc_io.dirty = true;
                }
            }
        }
    }

    pub(crate) fn draw_liquify_item_control(
        &mut self,
        ui: &mut eframe::egui::Ui,
        item: crate::brush_editor::LiquifyItem,
        combo_id: &str,
        show_mode_label: bool,
    ) {
        use crate::brush_editor::LiquifyItem;
        use crate::i18n::t;
        use crate::widgets::{checkbox_sm, select, slider_f32_unit, Unit};

        match item {
            LiquifyItem::Size => {
                slider_f32_unit(
                    ui,
                    &mut self.tools.liquify.size,
                    1.0..=1000.0,
                    t("Size"),
                    Unit::Px,
                    0,
                    false,
                    true,
                );
            }
            LiquifyItem::Mode => {
                let mode_options = liquify_mode_options();
                if show_mode_label {
                    ui.horizontal(|ui| {
                        ui.label(t("Mode"));
                        select(ui, &mut self.tools.liquify.mode, &mode_options, combo_id);
                    });
                } else {
                    select(ui, &mut self.tools.liquify.mode, &mode_options, combo_id);
                }
            }
            LiquifyItem::Strength => {
                slider_f32_unit(
                    ui,
                    &mut self.tools.liquify.strength,
                    0.0..=100.0,
                    t("Strength"),
                    Unit::Percent,
                    0,
                    false,
                    true,
                );
            }
            LiquifyItem::SizePressure => {
                checkbox_sm(
                    ui,
                    &mut self.tools.liquify.size_option.is_checked,
                    t(item.label()),
                );
            }
            LiquifyItem::StrengthPressure => {
                checkbox_sm(
                    ui,
                    &mut self.tools.liquify.strength_option.is_checked,
                    t(item.label()),
                );
            }
            LiquifyItem::Hardness => {
                slider_f32_unit(
                    ui,
                    &mut self.tools.liquify.hardness,
                    0.0..=100.0,
                    t("Hardness"),
                    Unit::Percent,
                    0,
                    false,
                    true,
                );
            }
            LiquifyItem::AntiAliasing => {
                checkbox_sm(
                    ui,
                    &mut self.tools.liquify.anti_aliasing,
                    t("Anti-aliasing"),
                );
            }
            LiquifyItem::EditingArea => {
                checkbox_sm(
                    ui,
                    &mut self.tools.liquify.only_refer_to_editing_area,
                    t("Only refer to editing area"),
                );
            }
        }
    }

    pub(crate) fn liquify_editing_area_notice(&self, ui: &mut eframe::egui::Ui) {
        if self.liquify_editing_bounds().is_none() && self.tools.liquify.only_refer_to_editing_area
        {
            ui.small(crate::i18n::t("No active selection — full layer is used."));
        }
    }

    /// Advanced Tool Settings body when `engine_id == "deformbrush"`: CSP rows
    /// with an EyeToggle on the left, no pixel-brush sections, no duplicate labels.
    pub(crate) fn advanced_liquify_panel(&mut self, ui: &mut eframe::egui::Ui) {
        use crate::brush_editor::{LiquifyItem, ToolSettingId};
        use crate::i18n::t;
        use crate::widgets::EyeToggle;

        ui.add_space(4.0);
        ui.label(t("Advanced Tool Settings"));
        ui.separator();

        eframe::egui::CollapsingHeader::new(
            eframe::egui::RichText::new(t("Liquify")).color(ui.visuals().text_color()),
        )
        .default_open(true)
        .show(ui, |ui| {
            for item in LiquifyItem::ALL {
                ui.horizontal(|ui| {
                    EyeToggle::setting(
                        &mut self.brush_editor.exposed,
                        ToolSettingId::Liquify(item),
                        item.label(),
                    )
                    .show(ui);
                    self.draw_liquify_item_control(ui, item, "adv_liquify_mode", false);
                });
            }
            self.liquify_editing_area_notice(ui);
            if matches!(
                self.tools.liquify.mode,
                LiquifyMode::Smooth | LiquifyMode::Reconstruct
            ) {
                ui.small(t(
                    "Affects only active deformations in the current session (before Apply).",
                ));
            }
        });
    }

    /// `Enter` applies and `Escape` cancels an open session; never steals keys
    /// from text fields, search inputs or open popovers.
    pub(crate) fn liquify_session_shortcuts(&mut self, ui: &eframe::egui::Ui) {
        if self.liquify_session.is_none()
            || ui.ctx().egui_wants_keyboard_input()
            || ui.ctx().text_edit_focused()
        {
            return;
        }
        // `consume_key` strips Key events from `InputState::events`, which also
        // keeps downstream `i.key_pressed(Enter)` readers (Asset Manager apply)
        // from seeing an Enter already applied here.
        let (mut enter, mut escape) = ui.ctx().input_mut(|i| {
            let e = i.consume_key(eframe::egui::Modifiers::NONE, eframe::egui::Key::Enter);
            let esc = i.consume_key(eframe::egui::Modifiers::NONE, eframe::egui::Key::Escape);
            (e, esc)
        });
        // The craft runtime's key stage removes plain Escape from egui's RawInput
        // and routes it as `Intent::Cancel` (and window Enter as `Intent::Submit`).
        // Take the untaken window intents too: focused text fields and layers
        // above the window keep or withhold theirs inside `offer_window_intents`.
        let _ = craft::ui::runtime::keys::with_window_intents(ui.ctx(), false, |intents| {
            use craft::ui::runtime::keys::Intent;
            let submit = intents.take(Intent::Submit);
            let cancel = intents.take(Intent::Cancel);
            enter |= submit;
            escape |= cancel;
            submit || cancel
        });
        if enter {
            self.commit_liquify_session();
        } else if escape {
            self.cancel_liquify_session();
        }
    }
}
