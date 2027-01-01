//! Dock wiring: the per-panel bodies and the eframe app entry points.

use std::sync::Arc;

use eframe::egui;

use craft::ui::contract::{Bind, BodyCx};
use craft::ui::docking::{DockConfig, DockPanels};
use craft::ui::patterns::dock::DockArea;
use craft::ui::runtime::egui::style::EguiStyle;
use craft::ui::runtime::env::RootEnv;
use craft::ui::runtime::frame::FrameInput;
use craft::ui::shell::embed::{self, CloseDecision};

use crate::app::diagnostics::request_window_dump;
use crate::app::CritaApp;
use crate::panels::{
    self, ASSET_MANAGER, BRUSH_EDITOR, CANVAS, COLOR, LAYERS, TOOLS, TOOL_GROUP, TOOL_SETTINGS,
};

/// Draws each panel's body inside the dock (the dock itself is a pure
/// view; it never touches `CritaApp` state directly).
struct Bodies<'a> {
    app: &'a mut CritaApp,
}

impl DockPanels<String> for Bodies<'_> {
    fn body(&mut self, panel: &String, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>) {
        match panel.as_str() {
            TOOLS => self.app.tools_panel(ui),
            TOOL_GROUP => self.app.tool_group_panel(ui),
            TOOL_SETTINGS => self.app.tool_settings_panel(ui),
            BRUSH_EDITOR => self.app.brush_editor_panel(ui),
            COLOR => self.app.color_panel(ui),
            ASSET_MANAGER => self.app.asset_manager_panel(ui),
            LAYERS => self.app.layers_panel(ui),
            CANVAS => self.app.canvas_body(ui),
            _ => {}
        }
    }
}

fn crita_root_env() -> RootEnv {
    let mut root = RootEnv::new();
    root.values.set(EguiStyle::Theme);
    root
}

impl eframe::App for CritaApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Pen tablet first (ADR-0003): craft-tablet adds the pen to this frame's
        // input — native Wayland pointer events, WinTab polling and Windows touch
        // filtering all run here before the dock sees the input.
        if let Some(tablet) = self.tablet_driver.as_mut() {
            tablet.raw_input_hook(ctx, raw_input);
        }
        let host = Arc::clone(&self.host);
        embed::before_input(ctx, move |_| FrameInput::new(crita_root_env()).host(host));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        embed::logic(ctx, || CloseDecision::Close);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Keep the canvas buffer at the live display resolution (handles the
        // real scale factor arriving after CreationContext, and monitor moves).
        self.sync_canvas_scale(ui.ctx());
        // CRITA_SHOT takes one window screenshot after the first frames (a
        // headless check of the layout); F12 does it on demand.
        if !self.shot_done
            && std::env::var_os("CRITA_SHOT").is_some()
            && ui.ctx().input(|i| i.time) > 1.5
        {
            self.shot_done = true;
            request_window_dump(ui.ctx());
        }
        // F12 dumps the canvas + window pixels, through the same command as the
        // "Save diagnostic dump" button (ADR-0026: one path for every surface).
        if ui.ctx().input(|i| i.key_pressed(egui::Key::F12)) {
            self.dispatch(crate::app::commands::AppCommand::SaveDiagnosticDump);
        }
        // Undo / Redo keyboard shortcuts (Cmd on macOS, Ctrl elsewhere).
        let (undo_key, redo_key) = ui.ctx().input_mut(|i| {
            let redo_z = i.consume_key(
                egui::Modifiers {
                    command: true,
                    shift: true,
                    ..Default::default()
                },
                egui::Key::Z,
            );
            let redo_y = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
            let undo_z = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
            (undo_z, redo_z || redo_y)
        });
        let (save_key, save_as_key, open_key) = ui.ctx().input_mut(|i| {
            let save_as = i.consume_key(
                egui::Modifiers {
                    command: true,
                    shift: true,
                    ..Default::default()
                },
                egui::Key::S,
            );
            let save = i.consume_key(egui::Modifiers::COMMAND, egui::Key::S);
            let open = i.consume_key(egui::Modifiers::COMMAND, egui::Key::O);
            (save, save_as, open)
        });
        if save_as_key {
            self.dispatch(crate::app::commands::AppCommand::SaveDocumentAs);
        } else if save_key {
            self.dispatch(crate::app::commands::AppCommand::SaveDocument);
        } else if open_key {
            self.dispatch(crate::app::commands::AppCommand::OpenDocument);
        }
        if undo_key {
            self.dispatch(crate::app::commands::AppCommand::Undo);
        } else if redo_key {
            self.dispatch(crate::app::commands::AppCommand::Redo);
        }
        self.liquify_session_shortcuts(ui);
        // Layer shortcuts (Cmd/Ctrl+J duplicate, Cmd/Ctrl+E merge down,
        // Cmd/Ctrl+[ move down, Cmd/Ctrl+] move up). Skipped while typing in a
        // text field so '[' / ']' in names never reorder layers.
        if !ui.ctx().text_edit_focused() {
            use crate::app::commands::AppCommand;
            let active = self.document.active;
            let (dup, merge, down, up) = ui.ctx().input_mut(|i| {
                let dup = i.consume_key(egui::Modifiers::COMMAND, egui::Key::J);
                let merge = i.consume_key(egui::Modifiers::COMMAND, egui::Key::E);
                let down = i.consume_key(egui::Modifiers::COMMAND, egui::Key::OpenBracket);
                let up = i.consume_key(egui::Modifiers::COMMAND, egui::Key::CloseBracket);
                (dup, merge, down, up)
            });
            if dup {
                self.dispatch(AppCommand::DuplicateLayer(active));
            } else if merge {
                self.dispatch(AppCommand::MergeDown);
            } else if down {
                self.dispatch(AppCommand::MoveLayerDown(active));
            } else if up {
                self.dispatch(AppCommand::MoveLayerUp(active));
            }
        }
        // Flush a pending window screenshot: the dump command cannot request it
        // (no `egui::Context` at dispatch time), so `App::ui` does, once.
        self.flush_pending_window_dump(ui.ctx());
        // Interface language: resolve the preference, apply it (no restart) and
        // rebuild the framework host so its widgets follow.
        let lang = crate::i18n::lang_from_pref(&self.language);
        if lang != self.lang {
            self.lang = lang;
            self.host = crate::i18n::build_host(lang);
        }
        crate::i18n::sync_context(ui.ctx(), self.lang);
        #[cfg(target_os = "macos")]
        if let Some(menu) = self.native_menu.as_mut() {
            crate::window::poll_menu(menu, ui.ctx());
        }
        embed::before_ui(ui.ctx(), frame);
        self.top_bar(ui);
        self.status_bar(ui);
        let output = {
            let dock = self.dock.clone();
            let specs = self.specs.clone();
            let mut bodies = Bodies { app: self };
            DockArea::new(
                "panels",
                Bind::given(dock),
                &specs,
                &mut bodies,
                DockConfig::default(),
            )
            .show(ui)
        };
        let actions: Vec<_> = output.actions.into_iter().chain(output.requested).collect();
        if let Err(e) = panels::apply(&mut self.dock, actions) {
            eprintln!("dock: {e}");
        }
        // UI edits the draft and commits `tools.setBrush` (tool state, NOT a
        // document Ctrl/Cmd+Z entry — Krita/CSP convention, ADR-0028 §3).
        //
        // Idle-frame fast path: if the editor's draft already equals the tool's
        // brush (the common case when nothing was edited), `set_brush` would be
        // a no-op — skip the clones/compare/copy-back entirely. The pointer-down
        // check keeps mid-gesture updates flowing (an edit is only committed
        // once it differs, which the equality check catches next frame).
        let mut brush_changed = false;
        if self.brush_editor.opts != self.tools.brush {
            let brush_before = self.tools.brush.clone();
            self.tools.set_brush(self.brush_editor.opts.clone());
            brush_changed = self.tools.brush != brush_before;
            // Adopt the validated/normalized brush back into the draft.
            self.brush_editor.opts = self.tools.brush.clone();
        }
        // Live preview: re-render the last stroke when a brush parameter changed
        // OR the paint colour changed (the colour lives in `brush_color`, outside
        // `tools.brush`, so it needs its own check). Only if the user enabled it.
        let color_changed = self
            .live_render_for_color
            .is_some_and(|c| c != self.brush_color);
        if brush_changed || color_changed {
            self.maybe_rerender_live_stroke();
        }
        // Native asset import (craft::dialogs): queue any request the editor
        // raised, pump the panels with the window as parent, then index the
        // answered files and select them — never a blocking dialog in a handler.
        self.service_import_requests();
        crate::app::file_import::pump(&mut self.file_panels, frame);
        self.collect_import_answers();
        self.collect_document_pick_answers();
        self.tick_stats(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel_luminance(c: egui::Color32) -> f32 {
        let lin = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let (la, lb) = (rel_luminance(a), rel_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn root_env_enables_egui_theme_style_matching_light_chrome() {
        let root = crita_root_env();
        assert!(!root.values.is_empty());

        let v = egui::Visuals::light();
        assert!(contrast(v.text_color(), v.panel_fill) >= 4.5);
        assert!(contrast(v.widgets.noninteractive.text_color(), v.panel_fill) >= 4.5);
    }
}
