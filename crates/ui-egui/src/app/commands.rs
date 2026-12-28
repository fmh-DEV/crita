//! Command catalog and dispatcher (ADR-0026, rule 3: commands decoupled from
//! the widgets).
//!
//! Every user action goes through [`AppCommand`] and [`CritaApp::dispatch`].
//! The dock buttons, a future floating bar, a keyboard shortcut or a thumb HUD
//! only build a command; the behavior lives here, in one place. This keeps the
//! pen/touch surfaces additive and the behavior identical everywhere.

use craft::behavior::dock::Action;

use super::diagnostics::{dump_canvas, request_window_dump};
use super::state::{CritaApp, Tool};
use crate::panels;

/// One user-level action. Deliberately small: these are the direct actions
/// the shell already had. Parameter edits stay in `ToolState` (ADR-0019) and
/// are mirrored by `ExposedSettings`, not encoded here.
#[derive(Clone, Debug, PartialEq, Eq)]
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
}

impl CritaApp {
    /// Runs one command. Single mutation path for these actions.
    pub(crate) fn dispatch(&mut self, cmd: AppCommand) {
        match cmd {
            AppCommand::Undo => self.undo(),
            AppCommand::Redo => self.redo(),
            AppCommand::ClearCanvas => self.clear_canvas(),
            AppCommand::SelectTool(tool) => self.tool = tool,
            AppCommand::TogglePanel(id) => self.toggle_panel(&id),
            AppCommand::SaveDiagnosticDump => {
                // The canvas dump is immediate; the window screenshot needs the
                // egui context, so `dispatch` only flags it and `App::ui` flushes
                // it (keeping `dispatch` callable from unit tests, ADR-0026).
                dump_canvas(&self.canvas);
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
        self.live_stroke = None;
        if let Some(bounds) = self.history.undo(&mut self.canvas) {
            self.mark_engine_rect(bounds);
        }
    }

    fn redo(&mut self) {
        self.live_stroke = None;
        if let Some(bounds) = self.history.redo(&mut self.canvas) {
            self.mark_engine_rect(bounds);
        }
    }

    fn clear_canvas(&mut self) {
        self.stroke = None;
        self.live_stroke = None;
        self.stroke_recorder = None;
        if let Some(patch) = crita_engine::TilePatch::clear_patch(&self.canvas) {
            self.history.record_paint(std::sync::Arc::new(patch));
        }
        self.canvas.data.fill(crita_brush_engine::Rgba::TRANSPARENT);
        self.canvas_damage.mark_all(self.physical_size());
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
