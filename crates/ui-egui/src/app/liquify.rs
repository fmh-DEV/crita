//! Multi-stroke CSP-style Liquify session workflow in the app shell.
//!
//! Dabs accumulate only into the `LiquifySession` field; the preview flushes
//! once per frame from `flush_liquify_preview`. `Apply` (or `Enter`) commits a
//! single `History` entry with `Bicubic` from the intact CoW snapshot; `Cancel`
//! (`Escape`), `Reset` and document/layer switches never leave an orphaned
//! `original` snapshot or a dirty preview.

use crita_brush_engine::{LiquifyMode, LiquifyParams};

use super::CritaApp;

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

    /// `Enter` applies and `Escape` cancels an open session; never steals keys
    /// from text fields, search inputs or open popovers.
    pub(crate) fn liquify_session_shortcuts(&mut self, ui: &eframe::egui::Ui) {
        if self.liquify_session.is_none() || ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (enter, escape) = ui.ctx().input_mut(|i| {
            let e = i.consume_key(eframe::egui::Modifiers::NONE, eframe::egui::Key::Enter);
            let esc = i.consume_key(eframe::egui::Modifiers::NONE, eframe::egui::Key::Escape);
            (e, esc)
        });
        if enter {
            self.commit_liquify_session();
        } else if escape {
            self.cancel_liquify_session();
        }
    }
}
