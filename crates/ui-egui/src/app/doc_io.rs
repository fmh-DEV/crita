//! Non-blocking `.crita` file lifecycle for `CritaApp` (ADR-0028 S3, §5).
//! OS pickers go through `craft::dialogs` (`file_service`); answers arrive on
//! later frames and handle BOTH `Picked::Paths` (Open) and `Picked::Saved`
//! (Save). Direct path methods stay headless-testable without native dialogs.

use std::path::Path;

use craft::host::{PickId, PickRequest, Picked};
use eframe::egui;

use super::commands::PendingDiscard;
use super::state::DocPreset;
use super::CritaApp;
use craft::behavior::kurbo::Point;
use craft::behavior::CanvasView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocPickKind {
    Open,
    SaveAs,
}

/// Grouped `.crita` file I/O and unsaved-discard UI state (ADR-0028 S3).
#[derive(Default)]
pub(crate) struct DocIoState {
    pub dirty: bool,
    pub path: Option<std::path::PathBuf>,
    pub picks: Vec<(PickId, DocPickKind)>,
    pub status: Option<String>,
    pub pending_discard: Option<PendingDiscard>,
}

impl CritaApp {
    pub(crate) fn command_new_document(&mut self) {
        self.cancel_liquify_session();
        let (w, h) = self.doc.size();
        self.document = crita_engine::Document::new(w, h, self.doc.dpi());
        self.reset_canvas_and_history_for_new_doc(w, h);
        self.doc_io.path = None;
        self.doc_io.dirty = false;
        self.doc_io.status = Some(crate::i18n::t("New document created"));
    }

    pub(crate) fn command_open_document_dialog(&mut self) {
        let req = PickRequest::open("crita-open")
            .title(crate::i18n::t("Open .crita document"))
            .filter("Crita document", &["crita"]);
        let id = self.file_service.pick(req);
        self.doc_io.picks.push((id, DocPickKind::Open));
    }

    pub(crate) fn command_save_document(&mut self) {
        match self.doc_io.path.clone() {
            Some(p) => self.save_document_to_path(&p),
            None => self.command_save_as_dialog(),
        }
    }

    pub(crate) fn command_save_as_dialog(&mut self) {
        let name = self
            .doc_io
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled.crita".to_owned());
        let req = PickRequest::save("crita-save-as")
            .title(crate::i18n::t("Save .crita document"))
            .filter("Crita document", &["crita"])
            .file_name(name)
            .suggested_extension("crita")
            .save_as(true);
        let id = self.file_service.pick(req);
        self.doc_io.picks.push((id, DocPickKind::SaveAs));
    }

    pub(crate) fn save_document_to_path(&mut self, path: &Path) {
        self.sync_tools_color();
        match crita_engine::io::save_document(
            path,
            &self.document,
            self.tools.foreground,
            self.tools.background,
        ) {
            Ok(()) => {
                self.doc_io.pending_discard = None;
                self.doc_io.path = Some(path.to_path_buf());
                self.doc_io.dirty = false;
                self.doc_io.status =
                    Some(format!("{} {}", crate::i18n::t("Saved"), path.display()));
            }
            Err(e) => {
                self.doc_io.status = Some(e.to_string());
            }
        }
    }

    /// Loads a `.crita` file into this app; on error leaves current document,
    /// display mirror, path and history untouched.
    pub(crate) fn open_document_from_path(&mut self, path: &Path) {
        match crita_engine::io::load_document(path) {
            Ok(loaded) => {
                let w = loaded.document.width;
                let h = loaded.document.height;
                if let Some(p) = DocPreset::ALL.iter().find(|p| p.size() == (w, h)) {
                    self.doc = *p;
                }
                self.cancel_liquify_session();
                self.document = loaded.document;
                self.brush_color = craft::theme::Srgba::rgb(
                    loaded.foreground.r,
                    loaded.foreground.g,
                    loaded.foreground.b,
                );
                self.tools.foreground = loaded.foreground;
                self.tools.background = loaded.background;
                self.reset_canvas_and_history_for_new_doc(w, h);
                self.doc_io.path = Some(path.to_path_buf());
                self.doc_io.dirty = false;
                self.preset_strategy_notice = None;
                self.doc_io.status =
                    Some(format!("{} {}", crate::i18n::t("Opened"), path.display()));
            }
            Err(e) => {
                self.doc_io.status = Some(e.to_string());
            }
        }
    }

    pub(crate) fn reset_canvas_and_history_for_new_doc(&mut self, w: usize, h: usize) {
        self.gpu_canvas.invalidate_for_document(w, h);
        // Drop previous CPU mirror so GPU mode stays at 0 bytes; CPU mode
        // lazily re-allocates and recomposites inside `recompose_display_full`.
        self.canvas = None;
        self.recompose_display_full();
        self.history.clear();
        self.layers_ui.clear_thumbs();
        self.stroke = None;
        self.live_stroke = None;
        self.stroke_recorder = None;
        self.stroke_band = None;
        self.stroke_brush = None;
        self.stroke_points.clear();
        self.stroke_sample = None;
        self.last_pos = None;
        self.last_input = None;
        self.doc_io.dirty = false;
        self.doc_io.pending_discard = None;
        self.canvas_view = CanvasView::new(
            egui::Rect::NOTHING,
            Point::new(w as f64 * 0.5, h as f64 * 0.5),
            CanvasView::points_per_unit(1.0, self.pixels_per_point.max(1.0)),
        );
    }

    pub(crate) fn collect_document_pick_answers(&mut self) {
        if self.doc_io.picks.is_empty() {
            return;
        }
        let mut still: Vec<(PickId, DocPickKind)> = Vec::new();
        let mut answers: Vec<Option<Picked>> = Vec::new();
        for (id, kind) in self.doc_io.picks.drain(..) {
            match self.file_service.take_answer(id) {
                None => still.push((id, kind)),
                other => answers.push(other),
            }
        }
        self.doc_io.picks = still;
        for answer in answers.into_iter().flatten() {
            match answer {
                Picked::Paths(paths) => {
                    if let Some(p) = paths.into_iter().next() {
                        self.open_document_from_path(&p);
                    }
                }
                Picked::Saved { path, .. } => {
                    self.save_document_to_path(&path);
                }
                _ => {}
            }
        }
    }
}
