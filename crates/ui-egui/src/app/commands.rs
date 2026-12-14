//! Command catalog and dispatcher (ADR-0026, rule 3: commands decoupled from
//! the widgets).
//!
//! Every user action goes through [`AppCommand`] and [`CritaApp::dispatch`].
//! The dock buttons, a future floating bar, a keyboard shortcut or a thumb HUD
//! only build a command; the behavior lives here, in one place. This keeps the
//! pen/touch surfaces additive and the behavior identical everywhere.

use craft::behavior::dock::Action;

use super::diagnostics::dump_canvas;
use super::state::{CritaApp, Tool};
use crate::panels;

/// One user-level action. Deliberately small: these are the direct actions
/// the shell already had. Parameter edits stay in `ToolState` (ADR-0019) and
/// are mirrored by `ExposedSettings`, not encoded here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppCommand {
    /// Restore the last undo snapshot.
    Undo,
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
            AppCommand::ClearCanvas => self.clear_canvas(),
            AppCommand::SelectTool(tool) => self.tool = tool,
            AppCommand::TogglePanel(id) => self.toggle_panel(&id),
            AppCommand::SaveDiagnosticDump => dump_canvas(&self.canvas),
        }
    }

    fn undo(&mut self) {
        if let Some(snap) = self.undo_stack.pop() {
            self.canvas.data.clone_from(&snap);
            // The live stroke's baseline may be the snapshot we just consumed
            // or an older one; either way it is no longer valid.
            self.live_stroke = None;
            self.canvas_damage.mark_all(self.physical_size());
        }
    }

    fn clear_canvas(&mut self) {
        self.snapshot();
        let (w, h) = self.doc.size();
        self.canvas = crita_brush_engine::Image::new(w, h, crita_brush_engine::Rgba::TRANSPARENT);
        self.stroke = None;
        self.live_stroke = None;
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
