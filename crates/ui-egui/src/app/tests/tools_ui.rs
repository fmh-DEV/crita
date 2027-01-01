mod tool_palette_tests {
    //! `tools_panel` (ADR-0026 rule 1 press-time + rule 5 frame-responsive):
    //! named craft-icon tool controls, press-time tool switching through
    //! `AppCommand::SelectTool`, and tile geometry across panel shapes.

    use super::super::prelude::*;
    use crate::app::commands::AppCommand;
    use crate::app::Tool;
    use crate::widgets::tool_palette::{layout, Arrangement, MAX_TILE, MIN_TILE};
    use eframe::egui::{self, Vec2};
    use egui_kittest::kittest::{By, NodeT as _, Queryable};
    use egui_kittest::Harness;

    /// The harness renders the tools panel inside a `ui` of a fixed panel rect.
    fn harness(size: Vec2, app: CritaApp) -> Harness<'static, CritaApp> {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(size)
            .build_ui_state(
                move |ui, app: &mut CritaApp| {
                    app.tools_panel(ui);
                },
                app,
            );
        h.run();
        h
    }

    const NAMES: [&str; 3] = ["Brush", "Eraser", "Eyedropper"];
    const HIDDEN_UNIMPLEMENTED: [&str; 2] = ["Fill", "Select"];

    #[test]
    fn tools_panel_exposes_a_named_control_per_tool() {
        let app = CritaApp::with_decision(
            &eframe::CreationContext::_new_kittest(egui::Context::default()),
            crate::window::decide(),
        );
        let h = harness(Vec2::new(56.0, 600.0), app);
        for name in NAMES {
            let count = h.query_all(By::new().label(name)).count();
            assert!(count >= 1, "{name}: controle acessível presente");
        }
        for name in HIDDEN_UNIMPLEMENTED {
            let count = h.query_all(By::new().label(name)).count();
            assert_eq!(
                count, 0,
                "{name}: ferramenta sem ação no canvas não deve aparecer na barra"
            );
        }
        // The tile is a radio button (one active tool at a time).
        let brush = h
            .query_all(By::new().label("Brush"))
            .next()
            .expect("tile Brush");
        assert_eq!(
            brush.accesskit_node().role(),
            egui::accesskit::Role::RadioButton
        );
    }

    #[test]
    fn pressing_a_tool_tile_switches_the_tool_through_the_command() {
        let app = CritaApp::with_decision(
            &eframe::CreationContext::_new_kittest(egui::Context::default()),
            crate::window::decide(),
        );
        let mut h = harness(Vec2::new(56.0, 600.0), app);
        assert_eq!(h.state().tool, Tool::Brush);
        // A plain click (press + release) on the "Eyedropper" tile selects it.
        h.query_all(By::new().label("Eyedropper"))
            .next()
            .expect("tile Eyedropper")
            .click();
        h.run();
        assert_eq!(
            h.state().tool,
            Tool::Eyedropper,
            "clique seleciona a ferramenta"
        );
        // Clicking the already-active tile is a no-op (no drift).
        h.query_all(By::new().label("Eyedropper"))
            .next()
            .expect("tile Eyedropper")
            .click();
        h.run();
        assert_eq!(h.state().tool, Tool::Eyedropper);
        // And the command path is the only mutation: dispatch keeps it in sync.
        h.state_mut().dispatch(AppCommand::SelectTool(Tool::Brush));
        assert_eq!(h.state().tool, Tool::Brush);
    }

    #[test]
    fn a_press_without_release_already_selects_the_tool() {
        // ADR-0026 rule 1: a pen/touch contact must switch the tool on press,
        // not on release. Send only the primary press (no release): a 1-2 px
        // tremor before the lift must never cancel the selection.
        let app = CritaApp::with_decision(
            &eframe::CreationContext::_new_kittest(egui::Context::default()),
            crate::window::decide(),
        );
        let mut h = harness(Vec2::new(56.0, 600.0), app);
        assert_eq!(h.state().tool, Tool::Brush);
        let fade = h
            .query_all(By::new().label("Eyedropper"))
            .next()
            .expect("tile Eyedropper");
        let center = fade.rect().center();
        // Hover, then press the primary button and stop (no release).
        h.event(egui::Event::PointerMoved(center));
        h.run();
        h.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        h.run();
        // The press pass itself dispatches: the tool changes with no release.
        assert_eq!(
            h.state().tool,
            Tool::Eyedropper,
            "a ferramenta muda no contato, sem esperar soltar"
        );
    }

    #[test]
    fn layout_adapts_to_narrow_grid_and_wide_short_panels() {
        // Narrow vertical rail (the default 56 px tools panel): one column.
        let narrow = layout(Vec2::new(56.0, 600.0), 5);
        assert_eq!(narrow.arrangement, Arrangement::Column);
        assert_eq!(narrow.columns, 1);

        // Wider panel: wraps into columns, never a tile past the cap.
        let wide = layout(Vec2::new(160.0, 600.0), 5);
        assert!(wide.columns >= 2, "grade em 160 px: {}", wide.columns);
        assert_eq!(wide.arrangement, Arrangement::Grid);
        assert!(wide.tile <= MAX_TILE);

        // Wide and short: a single horizontal row that fits the height.
        let bar = layout(Vec2::new(320.0, 56.0), 5);
        assert_eq!(bar.arrangement, Arrangement::Row);
        assert_eq!(bar.columns, 5);
        assert!(bar.size.y <= 56.0, "altura {}", bar.size.y);

        // Unrealistically small: the hit target never drops below the minimum.
        assert!(layout(Vec2::new(20.0, 20.0), 5).tile >= MIN_TILE);
    }
}

mod craft_choice_tests {
    //! `tool_settings_panel` mirrors switched to `craft::ui::choice` (ADR-0018
    //! craft-first): the check boxes are craft components, so the harness
    //! installs the craft runtime and the real presses drive them.

    use super::super::prelude::*;
    use crate::app::Tool;
    use crate::brush_editor::ToolSettingId;
    use eframe::egui::{self, Vec2};
    use egui_kittest::kittest::{By, NodeT as _, Queryable};
    use egui_kittest::Harness;

    fn install_runtime(ctx: &egui::Context) {
        use craft::host::target::{Backend, ShellInfo};
        use craft::ui::fonts::{I18nScripts, UiFonts};
        use craft::ui::runtime::{InstallError, InstallSpec};
        use craft::window::system::SystemWindows;
        use std::sync::Arc;
        let spec = InstallSpec::new(
            ShellInfo::default().backend(Backend::from_env()),
            Arc::new(SystemWindows),
        );
        match craft::ui::shell::embed::install(ctx, spec, &UiFonts::new(&I18nScripts)) {
            Ok(_) | Err(InstallError::AlreadyInstalled) => {}
            Err(e) => panic!("craft runtime: {e}"),
        }
    }

    /// The app with the mirrored settings the test needs exposed.
    fn app_with(expose: &[ToolSettingId]) -> CritaApp {
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.tool = Tool::Brush;
        for id in expose {
            app.brush_editor.exposed.set_exposed(*id, true);
        }
        app
    }

    fn harness(app: CritaApp) -> Harness<'static, CritaApp> {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(Vec2::new(360.0, 1600.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                move |ui, app: &mut CritaApp| {
                    app.tool_settings_panel(ui);
                },
                app,
            );
        h.run();
        h
    }

    fn checkbox_named<'a>(
        h: &'a Harness<'static, CritaApp>,
        name: &'a str,
    ) -> impl Iterator<Item = egui_kittest::Node<'a>> + 'a {
        h.query_all(By::new().role(egui::accesskit::Role::CheckBox).label(name))
    }

    #[test]
    fn masked_brush_mirror_is_a_craft_checkbox_that_toggles_the_option() {
        let h = harness(app_with(&[ToolSettingId::MaskedEnabled]));
        assert!(!h.state().brush_editor.opts.masked_brush.enabled);
        let mut h = h;
        checkbox_named(&h, "Masked Brush")
            .next()
            .expect("checkbox Masked Brush no Tool Settings")
            .click();
        h.run();
        assert!(
            h.state().brush_editor.opts.masked_brush.enabled,
            "o mirror alterna o Masked Brush"
        );
    }

    #[test]
    fn texture_mirror_is_a_craft_checkbox_that_toggles_the_texture() {
        let mut h = harness(app_with(&[ToolSettingId::Texture]));
        assert!(!h.state().brush_editor.opts.texture.enabled);
        checkbox_named(&h, "Texture")
            .next()
            .expect("checkbox Texture no Tool Settings")
            .click();
        h.run();
        assert!(
            h.state().brush_editor.opts.texture.enabled,
            "o mirror alterna a textura"
        );
    }

    /// Tool Settings -> Opacity % and Advanced Tool Settings -> General ->
    /// Opacity must edit the SAME `opts.opacity` (not `opacity_option.strength`,
    /// which stays 1.0 to avoid double attenuation). Both panels share one
    /// `CritaApp`, so a value written through one is read by the other.
    #[test]
    fn opacity_mirror_and_general_panel_round_trip_through_opts_opacity() {
        // One app: Tool Settings on the left, the General -> Opacity panel on
        // the right, both mutating the same `app.brush_editor.opts`.
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.tool = Tool::Brush;
        app.brush_editor.exposed.set_exposed(
            ToolSettingId::General(crate::brush_editor::OptionId::Opacity),
            true,
        );
        // Show the General -> Opacity panel too (its sliders only render when selected).
        app.brush_editor.selected = crate::brush_editor::OptionId::Opacity;
        // Sentinel: strength must stay 1.0 the whole time (never attenuated here).
        assert_eq!(app.brush_editor.opts.opacity_option.strength, 1.0);

        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(Vec2::new(700.0, 1600.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                move |ui, app: &mut CritaApp| {
                    // Stacked (not side-by-side) so both panels get the full
                    // width and lay out all their sliders.
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label("Tool Settings");
                        app.tool_settings_panel(ui);
                        ui.separator();
                        ui.label("General -> Opacity");
                        app.brush_editor.option_panel(ui);
                    });
                },
                app,
            );
        h.run();

        let opacity_sliders = |h: &Harness<'static, CritaApp>| -> Vec<f64> {
            h.query_all(
                By::new()
                    .role(egui::accesskit::Role::Slider)
                    .label_contains("Opacity %"),
            )
            .map(|n| {
                n.accesskit_node()
                    .numeric_value()
                    .expect("Opacity % tem valor")
            })
            .collect()
        };
        // Two "Opacity %" sliders: Tool Settings and the General panel.
        let vals = opacity_sliders(&h);
        assert_eq!(vals.len(), 2, "Tool Settings + General -> Opacity");

        // 1) Drive the Tool Settings slider (the first in render order) to 35%:
        //    opts.opacity follows and the General panel shows the same.
        h.query_all(
            By::new()
                .role(egui::accesskit::Role::Slider)
                .label_contains("Opacity %"),
        )
        .next()
        .unwrap()
        .set_value_accesskit(35.0);
        h.run();
        assert!(
            (h.state().brush_editor.opts.opacity - 0.35).abs() < 1e-6,
            "Tool Settings escreve opts.opacity: {}",
            h.state().brush_editor.opts.opacity
        );
        assert_eq!(
            h.state().brush_editor.opts.opacity_option.strength,
            1.0,
            "strength permanece 1.0 (sem atenuação dupla)"
        );
        for v in opacity_sliders(&h) {
            assert!((v - 35.0).abs() < 0.5, "ambos mostram 35%: {v}");
        }

        // 2) Drive the General panel slider (the second) to 70%: Tool Settings'
        //    Opacity % reflects it immediately through opts.opacity.
        h.query_all(
            By::new()
                .role(egui::accesskit::Role::Slider)
                .label_contains("Opacity %"),
        )
        .nth(1)
        .unwrap()
        .set_value_accesskit(70.0);
        h.run();
        assert!(
            (h.state().brush_editor.opts.opacity - 0.70).abs() < 1e-6,
            "General escreve opts.opacity: {}",
            h.state().brush_editor.opts.opacity
        );
        assert_eq!(
            h.state().brush_editor.opts.opacity_option.strength,
            1.0,
            "strength permanece 1.0 após edição no General"
        );
        for v in opacity_sliders(&h) {
            assert!((v - 70.0).abs() < 0.5, "ambos mostram 70%: {v}");
        }
    }
}

mod hardening_ui_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, DocPreset, Tool};
    use crita_brush_engine::{Image, Rgba};

    fn app_small() -> CritaApp {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(180, 160, 300);
        app.canvas = Some(Image::new(180, 160, Rgba::TRANSPARENT));
        app.history.clear();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app
    }

    #[test]
    fn layer_opacity_slider_through_dispatch_coalesces_to_one_undo() {
        let mut app = app_small();
        let lid = app.document.active;
        // Paint one stroke so a paint undo entry precedes slider drag.
        app.begin_stroke((30.0, 60.0), 0.0);
        app.continue_stroke((140.0, 60.0), 50.0);
        app.end_stroke(&eframe::egui::Context::default());
        let entries_before = app.history.applied_len();
        assert_eq!(entries_before, 1);

        for i in 1..=60u32 {
            app.dispatch(AppCommand::SetLayerOpacity(lid, 1.0 - i as f32 / 100.0));
        }
        assert_eq!(
            app.history.applied_len(),
            entries_before + 1,
            "60 dispatches coalesce into 1 undo step"
        );
        app.dispatch(AppCommand::Undo);
        assert!((app.document.layer(lid).unwrap().opacity - 1.0).abs() < 1e-5);
    }

    #[test]
    fn dirty_document_guards_new_open_and_preset_until_confirmed_or_cancelled() {
        let mut app = app_small();
        app.begin_stroke((20.0, 30.0), 0.0);
        app.continue_stroke((120.0, 30.0), 50.0);
        app.end_stroke(&eframe::egui::Context::default());
        assert!(app.doc_io.dirty);
        let layers_before = app.document.layers.len();
        let canvas_before = app.canvas_ref().data.clone();
        let hist_before = app.history.applied_len();

        // NewDocument while dirty -> pending confirmation, nothing discarded.
        app.dispatch(AppCommand::NewDocument);
        assert!(app.doc_io.pending_discard.is_some());
        assert_eq!(app.document.layers.len(), layers_before);
        assert_eq!(app.canvas_ref().data, canvas_before);
        assert_eq!(app.history.applied_len(), hist_before);

        // Cancel leaves document untouched and clears pending.
        app.dispatch(AppCommand::CancelDiscard);
        assert!(app.doc_io.pending_discard.is_none());
        assert_eq!(app.canvas_ref().data, canvas_before);

        // SetDocPreset while dirty also guards.
        app.dispatch(AppCommand::SetDocPreset(DocPreset::A4_450));
        assert!(app.doc_io.pending_discard.is_some());
        assert_eq!(app.document.width, 180);

        // Confirm executes the pending SetPreset and clears dirty.
        app.dispatch(AppCommand::ConfirmDiscard);
        assert!(app.doc_io.pending_discard.is_none());
        assert_eq!(app.document.width, DocPreset::A4_450.size().0);
        assert!(!app.doc_io.dirty);
        assert_eq!(app.document.layers.len(), 1);

        // Clean state NewDocument now runs immediately without prompt.
        app.document = crita_engine::Document::new(180, 160, 300);
        app.canvas = Some(Image::new(180, 160, Rgba::TRANSPARENT));
        app.doc_io.dirty = false;
        app.dispatch(AppCommand::NewDocument);
        assert!(app.doc_io.pending_discard.is_none());
    }
}

mod net_zero_ui_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{Image, Rgba};

    #[test]
    fn layer_opacity_round_trip_to_initial_value_then_undo_does_not_panic() {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(180, 160, 300);
        app.canvas = Some(Image::new(180, 160, Rgba::TRANSPARENT));
        app.history.clear();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let lid = app.document.active;

        app.begin_stroke((30.0, 60.0), 0.0);
        app.continue_stroke((140.0, 60.0), 50.0);
        app.end_stroke(&eframe::egui::Context::default());
        assert_eq!(app.history.applied_len(), 1);
        let after_stroke = app.canvas_ref().data.clone();

        app.dispatch(AppCommand::SetLayerOpacity(lid, 0.5));
        app.dispatch(AppCommand::SetLayerOpacity(lid, 1.0));
        assert_eq!(
            app.history.applied_len(),
            1,
            "net-zero opacity edit popped cleanly"
        );

        app.dispatch(AppCommand::Undo); // must not panic and must undo the paint stroke
        assert!(
            app.canvas_ref().data.iter().all(|p| p.a == 0.0),
            "stroke undone after net-zero pop"
        );
        assert_ne!(app.canvas_ref().data, after_stroke);
        app.dispatch(AppCommand::Redo);
        assert_eq!(app.canvas_ref().data, after_stroke);
    }
}

mod pending_discard_lifecycle_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{Image, Rgba};

    fn dirty_app_with_stroke() -> CritaApp {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(160, 160, 300);
        app.canvas = Some(Image::new(160, 160, Rgba::TRANSPARENT));
        app.history.clear();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.begin_stroke((20.0, 40.0), 0.0);
        app.continue_stroke((120.0, 40.0), 50.0);
        app.end_stroke(&eframe::egui::Context::default());
        app
    }

    #[test]
    fn save_clears_pending_discard_banner_and_add_layer_leaves_pixels_untouched() {
        let path =
            std::env::temp_dir().join(format!("crita_pending_clear_{}.crita", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut app = dirty_app_with_stroke();
        assert!(app.doc_io.dirty);

        // Click New (creates pending prompt), then Save resolves dirty state:
        app.dispatch(AppCommand::NewDocument);
        assert!(app.doc_io.pending_discard.is_some());
        app.doc_io.path = Some(path.clone());
        app.dispatch(AppCommand::SaveDocument);
        assert!(
            app.doc_io.pending_discard.is_none(),
            "successful Save clears stale pending_discard prompt"
        );
        assert!(!app.doc_io.dirty);
        assert!(
            app.history.can_undo(),
            "pending prompt was not executed by Save"
        );

        // New pending prompt is cancelled when user starts drawing a new stroke.
        app.doc_io.dirty = true; // simulate unsaved edit made after Save
        app.dispatch(AppCommand::NewDocument);
        assert!(app.doc_io.pending_discard.is_some());
        app.begin_stroke((30.0, 90.0), 0.0);
        app.end_stroke(&eframe::egui::Context::default());
        assert!(
            app.doc_io.pending_discard.is_none(),
            "new stroke cancels stale pending discard prompt"
        );

        // AddLayer is transparent: mirror pixels unchanged and comp recomposition skipped.
        let pixels_before_add = app.canvas_ref().data.clone();
        app.dispatch(AppCommand::AddLayer);
        assert_eq!(app.document.layers.len(), 2);
        assert_eq!(
            app.canvas_ref().data,
            pixels_before_add,
            "transparent AddLayer leaves display pixels unchanged"
        );

        let _ = std::fs::remove_file(&path);
    }
}
