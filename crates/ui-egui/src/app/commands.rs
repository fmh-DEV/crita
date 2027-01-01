//! Command catalog and dispatcher (ADR-0026, rule 3: commands decoupled from
//! the widgets).
//!
//! Every user action goes through [`AppCommand`] and [`CritaApp::dispatch`].
//! The dock buttons, a future floating bar, a keyboard shortcut or a thumb HUD
//! only build a command; the behavior lives here, in one place. This keeps the
//! pen/touch surfaces additive and the behavior identical everywhere.

use craft::behavior::dock::Action;

use super::diagnostics::{dump_canvas, request_window_dump};
use super::state::{CritaApp, DocPreset, Tool};
use crate::panels;

/// One user-level action. Deliberately small: these are the direct actions
/// the shell already had. Parameter edits stay in `ToolState` (ADR-0019) and
/// are mirrored by `ExposedSettings`, not encoded here.
pub(crate) enum PendingDiscard {
    NewDocument,
    OpenDialog,
    OpenPath(std::path::PathBuf),
    SetPreset(DocPreset),
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppCommand {
    /// Undo the last document edit (stroke or layer edit; never brush sliders).
    Undo,
    /// Redo the next undone command.
    Redo,
    /// Clear the document to transparent (undoable).
    ClearCanvas,
    /// Select the active tool.
    SelectTool(Tool),
    /// Open/close a dock panel by its stable id (`panels::ALL`).
    TogglePanel(String),
    /// Write the canvas pixels to `target/tmp`.
    SaveDiagnosticDump,
    /// Select the active layer (selection is UI state, not undoable).
    SelectLayer(crita_engine::LayerId),
    /// Add a transparent layer directly above the active layer (undoable).
    AddLayer,
    /// Remove a layer by id (undoable; refused on the last remaining layer).
    RemoveLayer(crita_engine::LayerId),
    /// Toggle layer visibility (undoable).
    SetLayerVisibility(crita_engine::LayerId, bool),
    /// Set layer opacity (undoable).
    SetLayerOpacity(crita_engine::LayerId, f32),
    /// Duplicate a layer's pixels and properties directly above it (undoable).
    DuplicateLayer(crita_engine::LayerId),
    /// Move a layer one step toward the visual top of the stack (undoable).
    MoveLayerUp(crita_engine::LayerId),
    /// Move a layer one step toward the visual bottom of the stack (undoable).
    MoveLayerDown(crita_engine::LayerId),
    /// Set layer blend mode (undoable).
    SetLayerBlendMode(crita_engine::LayerId, crita_engine::LayerBlendMode),
    /// Rename a layer (undoable; empty/whitespace-only names ignored).
    SetLayerName(crita_engine::LayerId, String),
    /// Lock/unlock pixel edits on a layer (undoable).
    SetLayerLocked(crita_engine::LayerId, bool),
    /// Set document paper background (`None` = transparent paper) (undoable).
    SetPaper(Option<crita_brush_engine::Rgba>),
    /// Merge the active layer down into the layer directly below it (undoable).
    MergeDown,
    /// Switch document preset — guarded by unsaved-changes confirmation.
    SetDocPreset(DocPreset),
    /// Confirm discarding unsaved changes for the pending action.
    ConfirmDiscard,
    /// Cancel pending unsaved-changes confirmation.
    CancelDiscard,
    /// Create a new empty document at current preset size/dpi (clears undo).
    NewDocument,
    /// Open a `.crita` file via non-blocking picker.
    OpenDocument,
    /// Open a `.crita` file at an explicit path (CLI / recent files / tests).
    OpenDocumentPath(std::path::PathBuf),
    /// Save to current path, or prompt Save As if never saved.
    SaveDocument,
    /// Prompt Save As via non-blocking picker.
    SaveDocumentAs,
}

impl CritaApp {
    pub(crate) fn open_document_path_cmd(&mut self, path: std::path::PathBuf) {
        self.dispatch(AppCommand::OpenDocumentPath(path));
    }

    fn guard_discard_or(&mut self, action: PendingDiscard) {
        if self.doc_io.dirty {
            self.doc_io.pending_discard = Some(action);
        } else {
            self.run_discard_action(action);
        }
    }

    fn run_discard_action(&mut self, action: PendingDiscard) {
        match action {
            PendingDiscard::NewDocument => self.command_new_document(),
            PendingDiscard::OpenDialog => self.command_open_document_dialog(),
            PendingDiscard::OpenPath(p) => self.open_document_from_path(&p),
            PendingDiscard::SetPreset(p) => self.set_document(p),
        }
    }

    /// Runs one command. Single mutation path for these actions.
    pub(crate) fn dispatch(&mut self, cmd: AppCommand) {
        match cmd {
            AppCommand::Undo => self.undo(),
            AppCommand::Redo => self.redo(),
            AppCommand::ClearCanvas => self.clear_canvas(),
            AppCommand::SelectTool(tool) => {
                if self.tool == Tool::Brush && tool != Tool::Brush && self.liquify_session.is_some()
                {
                    self.commit_liquify_session();
                }
                self.tool = tool;
            }
            AppCommand::TogglePanel(id) => self.toggle_panel(&id),
            AppCommand::SelectLayer(id) => {
                if self.document.layer(id).is_some() && self.document.active != id {
                    self.commit_liquify_session();
                    self.stroke = None;
                    self.stroke_recorder = None;
                    self.stroke_band = None;
                    self.document.active = id;
                }
            }
            AppCommand::AddLayer => {
                if !self
                    .document
                    .can_add_layer_within(crita_engine::DEFAULT_MAX_DOCUMENT_BYTES)
                {
                    self.doc_io.status =
                        Some(crate::i18n::t("Memory limit reached for new layer (4 GiB)"));
                    return;
                }
                let prev_active = self.document.active;
                let index = self.document.active_index() + 1;
                let id = self.document.allocate_layer_id();
                let name = format!("Layer {}", self.document.layers.len() + 1);
                let meta = crita_engine::LayerMeta {
                    locked: false,
                    id,
                    name,
                    visible: true,
                    opacity: 1.0,
                    blend_mode: crita_engine::LayerBlendMode::Normal,
                };
                self.apply_layer_edit(crita_engine::LayerTreeEdit::AddLayer {
                    meta,
                    index,
                    prev_active,
                });
            }
            AppCommand::RemoveLayer(id) => {
                if self.document.layers.len() <= 1 {
                    return;
                }
                if let Some(idx) = self.document.layer_index(id) {
                    let prev_active = self.document.active;
                    let neighbor = if idx + 1 < self.document.layers.len() {
                        idx + 1
                    } else {
                        idx - 1
                    };
                    let next_active = self.document.layers[neighbor].id;
                    self.apply_layer_edit(crita_engine::LayerTreeEdit::RemoveLayer {
                        layer_id: id,
                        layer: None,
                        index: idx,
                        prev_active,
                        next_active,
                    });
                }
            }
            AppCommand::SetLayerVisibility(id, after) => {
                if let Some(l) = self.document.layer(id) {
                    if l.visible != after {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::SetLayerVisibility {
                            layer_id: id,
                            before: l.visible,
                            after,
                        });
                    }
                }
            }
            AppCommand::SetLayerOpacity(id, after) => {
                if let Some(l) = self.document.layer(id) {
                    let clamped = after.clamp(0.0, 1.0);
                    if (l.opacity - clamped).abs() > f32::EPSILON {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::SetLayerOpacity {
                            layer_id: id,
                            before: l.opacity,
                            after: clamped,
                        });
                    }
                }
            }
            AppCommand::DuplicateLayer(id) => {
                if !self
                    .document
                    .can_add_layer_within(crita_engine::DEFAULT_MAX_DOCUMENT_BYTES)
                {
                    self.doc_io.status =
                        Some(crate::i18n::t("Memory limit reached for new layer (4 GiB)"));
                    return;
                }
                let Some(index) = self.document.layer_index(id) else {
                    return;
                };
                let new_id = self.document.allocate_layer_id();
                let prev_active = self.document.active;
                let dup = self.document.layer(id).map(|src| {
                    const SUFFIX: &str = " copy";
                    let prefix = crita_engine::clamp_utf8_bytes(
                        &src.name,
                        crita_engine::MAX_LAYER_NAME_BYTES.saturating_sub(SUFFIX.len()),
                    );
                    src.duplicated_with(new_id, format!("{prefix}{SUFFIX}"))
                });
                if let Some(dup) = dup {
                    self.apply_layer_edit(crita_engine::LayerTreeEdit::DuplicateLayer {
                        layer_id: new_id,
                        layer: Some(dup),
                        index: index + 1,
                        prev_active,
                    });
                }
            }
            AppCommand::MoveLayerUp(id) => {
                if let Some(index) = self.document.layer_index(id) {
                    if index + 1 < self.document.layers.len() {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::MoveLayer {
                            layer_id: id,
                            from_index: index,
                            to_index: index + 1,
                        });
                    }
                }
            }
            AppCommand::MoveLayerDown(id) => {
                if let Some(index) = self.document.layer_index(id) {
                    if index > 0 {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::MoveLayer {
                            layer_id: id,
                            from_index: index,
                            to_index: index - 1,
                        });
                    }
                }
            }
            AppCommand::SetLayerBlendMode(id, after) => {
                if let Some(l) = self.document.layer(id) {
                    if l.blend_mode != after {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::SetLayerBlendMode {
                            layer_id: id,
                            before: l.blend_mode,
                            after,
                        });
                    }
                }
            }
            AppCommand::SetLayerName(id, after) => {
                let trimmed = after.trim();
                if trimmed.is_empty() {
                    return;
                }
                let next =
                    crita_engine::clamp_utf8_bytes(trimmed, crita_engine::MAX_LAYER_NAME_BYTES);
                if next.is_empty() {
                    return;
                }
                if let Some(l) = self.document.layer(id) {
                    if l.name != next {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::SetLayerName {
                            layer_id: id,
                            before: l.name.clone(),
                            after: next.to_owned(),
                        });
                    }
                }
            }
            AppCommand::SetLayerLocked(id, after) => {
                if let Some(l) = self.document.layer(id) {
                    if l.locked != after {
                        self.apply_layer_edit(crita_engine::LayerTreeEdit::SetLayerLocked {
                            layer_id: id,
                            before: l.locked,
                            after,
                        });
                    }
                }
            }
            AppCommand::SetPaper(after) => {
                if self.document.paper != after {
                    self.apply_layer_edit(crita_engine::LayerTreeEdit::SetPaper {
                        before: self.document.paper,
                        after,
                    });
                }
            }
            AppCommand::MergeDown => {
                let source_id = self.document.active;
                let Some(source_index) = self.document.layer_index(source_id) else {
                    return;
                };
                if source_index == 0 {
                    return;
                }
                let source_ok = self
                    .document
                    .layer(source_id)
                    .is_some_and(|l| l.visible && !l.locked);
                let target_id = self.document.layers[source_index - 1].id;
                let target_ok = self.document.layer(target_id).is_some_and(|l| !l.locked);
                if !source_ok || !target_ok {
                    self.doc_io.status =
                        Some(crate::i18n::t("Cannot merge a locked or hidden layer"));
                    return;
                }
                let prev_active = self.document.active;
                self.apply_layer_edit(crita_engine::LayerTreeEdit::MergeDown {
                    target_id,
                    source_id,
                    target_patch: None,
                    source: None,
                    source_index,
                    prev_active,
                });
            }
            AppCommand::NewDocument => self.guard_discard_or(PendingDiscard::NewDocument),
            AppCommand::OpenDocument => self.guard_discard_or(PendingDiscard::OpenDialog),
            AppCommand::OpenDocumentPath(p) => self.guard_discard_or(PendingDiscard::OpenPath(p)),
            AppCommand::SetDocPreset(p) => {
                if p != self.doc {
                    self.guard_discard_or(PendingDiscard::SetPreset(p));
                }
            }
            AppCommand::ConfirmDiscard => {
                if let Some(action) = self.doc_io.pending_discard.take() {
                    self.run_discard_action(action);
                }
            }
            AppCommand::CancelDiscard => {
                self.doc_io.pending_discard = None;
            }
            AppCommand::SaveDocument => self.command_save_document(),
            AppCommand::SaveDocumentAs => self.command_save_as_dialog(),
            AppCommand::SaveDiagnosticDump => {
                // The canvas dump is immediate; the window screenshot needs the
                // egui context, so `dispatch` only flags it and `App::ui` flushes
                // it (keeping `dispatch` callable from unit tests, ADR-0026).
                self.sync_cpu_canvas_mirror();
                dump_canvas(self.canvas.as_ref().expect("synced above"));
                self.pending_window_dump = true;
            }
        }
    }

    /// Flushes a window screenshot requested by `AppCommand::SaveDiagnosticDump`.
    /// Called once per frame from `App::ui`, where the egui context exists.
    pub(crate) fn flush_pending_window_dump(&mut self, ctx: &eframe::egui::Context) {
        if self.pending_window_dump {
            self.pending_window_dump = false;
            request_window_dump(ctx);
        }
    }

    fn undo(&mut self) {
        if self.liquify_session.is_some() {
            self.commit_liquify_session();
        }
        self.live_stroke = None;
        self.stroke = None;
        self.stroke_recorder = None;
        self.stroke_band = None;
        if let Some(d) = self.history.undo(&mut self.document) {
            self.apply_history_dirty(d);
        }
    }

    fn redo(&mut self) {
        if self.liquify_session.is_some() {
            self.commit_liquify_session();
        }
        self.live_stroke = None;
        self.stroke = None;
        self.stroke_recorder = None;
        self.stroke_band = None;
        if let Some(d) = self.history.redo(&mut self.document) {
            self.apply_history_dirty(d);
        }
    }

    fn apply_history_dirty(&mut self, d: crita_engine::HistoryDirty) {
        if d.tree_changed {
            self.recompose_display_full();
        } else {
            self.recompose_display_rect(d.rect);
        }
        if let Some(lid) = d.layer_id {
            self.layers_ui.mark_thumb_dirty(lid);
        }
        self.doc_io.dirty = true;
    }

    fn clear_canvas(&mut self) {
        if self.document.active_layer().locked {
            self.doc_io.status = Some(crate::i18n::t("Layer is locked"));
            return;
        }
        self.cancel_liquify_session();
        self.stroke = None;
        self.live_stroke = None;
        self.stroke_recorder = None;
        self.stroke_band = None;
        let lid = self.document.active;
        let full = self.document.full_rect();
        if let Some(patch) =
            crita_engine::TilePatch::clear_patch_sparse(&self.document.active_layer().image)
        {
            self.history.record_paint(lid, std::sync::Arc::new(patch));
            self.document.active_layer_mut().image.clear();
            self.recompose_display_rect(full);
            self.layers_ui.mark_thumb_dirty(lid);
            self.doc_io.dirty = true;
        }
    }

    fn toggle_panel(&mut self, id: &str) {
        if id == panels::CANVAS {
            return; // protected: the canvas is never closable
        }
        let shown = self.dock.layout().contains(&id.to_string());
        let action = if shown {
            Action::close(id.to_string())
        } else {
            Action::open(id.to_string(), None)
        };
        if let Err(e) = panels::apply(&mut self.dock, vec![action]) {
            eprintln!("dock: {e}");
        }
    }
}
