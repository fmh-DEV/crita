mod layer_stack_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{Image, Rgba};

    fn small_app() -> CritaApp {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(160, 160, 300);
        app.canvas = Some(Image::new(160, 160, Rgba::TRANSPARENT));
        app.history.clear();
        app.canvas_damage.mark_all([160, 160]);
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.tools.transparent_erase = false;
        app.color_ctx.set_no_color(false);
        app
    }

    #[test]
    fn layer_add_select_paint_undo_targets_owner_layer_and_mirror_updates() {
        let mut app = small_app();
        let a = app.document.active;
        app.document.active_layer_mut().image =
            crita_brush_engine::SparseImage::from_dense(&Image::new(
                app.document.width,
                app.document.height,
                Rgba {
                    r: 0.8,
                    g: 0.1,
                    b: 0.1,
                    a: 1.0,
                },
            ));
        app.recompose_display_full();
        let a_only = app.canvas_ref().data.clone();

        // Add B above active A.
        app.dispatch(AppCommand::AddLayer);
        assert_eq!(app.document.layers.len(), 2);
        let b = app.document.active;
        assert_ne!(b, a);
        assert_eq!(app.document.layers[1].id, b, "layers[0] stays bottom");

        // Paint blue stroke on B.
        app.brush_color = craft::theme::Srgba::rgb(0.0, 0.0, 1.0);
        let mut draft = app.tools.brush.clone();
        draft.size = 20.0;
        draft.stabilization = crita_brush_engine::Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();
        let ctx = eframe::egui::Context::default();
        app.begin_stroke((30.0, 80.0), 0.0);
        for i in 1..=8 {
            app.continue_stroke((30.0 + i as f32 * 12.0, 80.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(
            app.document
                .layer(a)
                .unwrap()
                .image
                .to_dense()
                .data
                .iter()
                .all(|p| (p.r - 0.8).abs() < 1e-6),
            "layer A untouched by stroke on B"
        );
        let b_painted = app.document.layer(b).unwrap().image.to_dense().data.clone();
        assert!(b_painted.iter().any(|p| p.b > 0.5 && p.a > 0.5));
        assert_ne!(
            app.canvas_ref().data,
            a_only,
            "mirror shows composited stroke on B"
        );

        // Switch active to A and undo: must undo stroke on B, leaving A untouched.
        app.dispatch(AppCommand::SelectLayer(a));
        app.dispatch(AppCommand::Undo);
        assert_eq!(
            app.document
                .layer(b)
                .unwrap()
                .image
                .to_dense()
                .data
                .iter()
                .filter(|p| p.a > 0.0)
                .count(),
            0
        );
        assert_eq!(
            app.canvas_ref().data,
            a_only,
            "display mirror recomposited after undo"
        );
        app.dispatch(AppCommand::Redo);
        assert_eq!(
            app.document.layer(b).unwrap().image.to_dense().data,
            b_painted
        );

        // Opacity and visibility are invertible tree commands in History.
        let h_before = app.history.applied_len();
        app.dispatch(AppCommand::SetLayerOpacity(b, 0.5));
        assert!((app.document.layer(b).unwrap().opacity - 0.5).abs() < 1e-6);
        app.dispatch(AppCommand::Undo);
        assert!((app.document.layer(b).unwrap().opacity - 1.0).abs() < 1e-6);
        assert_eq!(app.history.applied_len(), h_before);

        app.dispatch(AppCommand::SetLayerVisibility(b, false));
        assert_eq!(
            app.canvas_ref().data,
            a_only,
            "hidden B removed from mirror"
        );
        app.dispatch(AppCommand::Undo);
        assert!(app.document.layer(b).unwrap().visible);
        assert_eq!(
            app.document.layer(b).unwrap().image.to_dense().data,
            b_painted
        );

        // Remove B then undo restores B content + active id; redo removes it again.
        app.dispatch(AppCommand::SelectLayer(b));
        app.dispatch(AppCommand::RemoveLayer(b));
        assert_eq!(app.document.layers.len(), 1);
        assert!(app.document.layer(b).is_none());
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layers.len(), 2);
        assert_eq!(app.document.active, b);
        assert_eq!(
            app.document.layer(b).unwrap().image.to_dense().data,
            b_painted
        );
        app.dispatch(AppCommand::Redo);
        assert_eq!(app.document.layers.len(), 1);
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layers.len(), 2);
        assert_eq!(
            app.document.layer(b).unwrap().image.to_dense().data,
            b_painted
        );
        // Last remaining layer cannot be removed.
        app.dispatch(AppCommand::RemoveLayer(b));
        app.dispatch(AppCommand::RemoveLayer(a));
        assert!(!app.document.layers.is_empty());
    }
}

mod layers_ux_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{Image, Rgba, Stabilization, Surface};
    use eframe::egui;
    use egui_kittest::kittest::{By, Queryable};
    use egui_kittest::Harness;

    fn small_app() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(160, 160, 300);
        app.canvas = Some(Image::new(160, 160, Rgba::TRANSPARENT));
        app.history.clear();
        app.canvas_damage.mark_all([160, 160]);
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.tools.transparent_erase = false;
        app.color_ctx.set_no_color(false);
        app.brush_color = craft::theme::Srgba::rgb(0.0, 0.0, 1.0);
        let mut draft = app.tools.brush.clone();
        draft.size = 40.0;
        draft.spacing = 0.05;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app
    }

    fn fill_layer(app: &mut CritaApp, id: crita_engine::LayerId, color: Rgba) {
        app.document.layer_mut(id).unwrap().image = crita_brush_engine::SparseImage::from_dense(
            &Image::new(app.document.width, app.document.height, color),
        );
        app.recompose_display_full();
    }

    #[test]
    fn move_layer_up_down_reorders_mirror_and_undoes() {
        let mut app = small_app();
        let a = app.document.active;
        fill_layer(&mut app, a, Rgba::rgb(1.0, 0.0, 0.0));
        app.dispatch(AppCommand::AddLayer);
        let b = app.document.active;
        fill_layer(&mut app, b, Rgba::rgb(0.0, 0.0, 1.0));
        assert_eq!(app.document.layers[0].id, a);
        assert_eq!(app.document.layers[1].id, b);
        assert!(
            app.canvas_ref().get(80, 80).b > 0.9,
            "B blue on top initially"
        );

        // Move A visually up -> A goes above B (index 1).
        app.dispatch(AppCommand::MoveLayerUp(a));
        assert_eq!(app.document.layers[0].id, b);
        assert_eq!(app.document.layers[1].id, a);
        assert_eq!(app.document.active, b, "active layer id unchanged by move");
        assert!(
            app.canvas_ref().get(80, 80).r > 0.9,
            "A red now on top in mirror"
        );

        // Undo restores [A, B] and blue mirror.
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layers[0].id, a);
        assert_eq!(app.document.layers[1].id, b);
        assert!(app.canvas_ref().get(80, 80).b > 0.9);
        assert!(app.history.can_redo());
        app.dispatch(AppCommand::Redo);
        assert_eq!(app.document.layers[0].id, b);

        // Stack is now [B (index 0), A (index 1)]. Boundary no-op + net-zero
        // coalesced move leave History length and cursor intact.
        let before_moves_applied = app.history.applied_len();
        app.dispatch(AppCommand::MoveLayerDown(b)); // index 0 -> cannot go down
        assert_eq!(app.history.applied_len(), before_moves_applied);
        app.dispatch(AppCommand::MoveLayerDown(a)); // A 1 -> 0
        app.dispatch(AppCommand::MoveLayerUp(a)); // A 0 -> 1 (cancels out)
        assert_eq!(app.history.applied_len(), before_moves_applied);
        assert_eq!(app.document.layers[0].id, b);
        assert_eq!(app.document.layers[1].id, a);
        // Next Undo cleanly undoes the earlier MoveLayerUp(a), no OOB panic.
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layers[0].id, a);
        assert_eq!(app.document.layers[1].id, b);
    }

    #[test]
    fn duplicate_layer_copies_pixels_and_undo_redo_preserves_active() {
        let mut app = small_app();
        let a = app.document.active;
        fill_layer(&mut app, a, Rgba::rgb(0.2, 0.4, 0.6));

        app.dispatch(AppCommand::DuplicateLayer(a));
        assert_eq!(app.document.layers.len(), 2);
        let dup_id = app.document.active;
        assert_ne!(dup_id, a);
        assert_eq!(app.document.layer_index(dup_id), Some(1));
        assert_eq!(app.document.layer(dup_id).unwrap().name, "Layer 1 copy");
        assert_eq!(
            app.document.layer(dup_id).unwrap().image.to_dense().data,
            app.document.layer(a).unwrap().image.to_dense().data
        );

        // Independent pixels.
        app.document
            .layer_mut(dup_id)
            .unwrap()
            .image
            .set_pixel(0, 0, Rgba::rgb(1.0, 1.0, 0.0));
        assert_eq!(
            app.document.layer(a).unwrap().image.get(0, 0),
            Rgba::rgb(0.2, 0.4, 0.6)
        );

        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layers.len(), 1);
        assert_eq!(app.document.active, a);
        app.dispatch(AppCommand::Redo);
        assert_eq!(app.document.layers.len(), 2);
        assert_eq!(app.document.active, dup_id);
        assert_eq!(
            app.document.layer(dup_id).unwrap().image.get(0, 0),
            Rgba::rgb(1.0, 1.0, 0.0)
        );
    }

    #[test]
    fn rename_blend_mode_and_save_open_preserve_all_modes() {
        let mut app = small_app();
        let a = app.document.active;
        fill_layer(&mut app, a, Rgba::rgb(0.2, 0.4, 0.8));

        app.dispatch(AppCommand::SetLayerName(a, "  Inks  ".into()));
        assert_eq!(app.document.layer(a).unwrap().name, "Inks");
        app.dispatch(AppCommand::SetLayerName(a, "   ".into()));
        assert_eq!(app.document.layer(a).unwrap().name, "Inks");
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layer(a).unwrap().name, "Layer 1");

        // Screen blend over opaque red bottom: result is lighter in G/B.
        fill_layer(&mut app, a, Rgba::rgb(1.0, 0.0, 0.0));
        app.dispatch(AppCommand::AddLayer);
        let b = app.document.active;
        fill_layer(&mut app, b, Rgba::rgb(0.2, 0.4, 0.8));
        app.dispatch(AppCommand::SetLayerBlendMode(
            b,
            crita_engine::LayerBlendMode::Screen,
        ));
        assert!(
            app.canvas_ref().get(80, 80).r > 0.99,
            "Screen blend brightens red channel"
        );
        app.dispatch(AppCommand::Undo);
        assert_eq!(
            app.document.layer(b).unwrap().blend_mode,
            crita_engine::LayerBlendMode::Normal
        );
        assert!(
            app.canvas_ref().get(80, 80).r < 0.3,
            "Normal opaque blue covers red base"
        );

        // Round-trip all 23 layer blend modes via .crita save/open through app.
        let modes = crita_engine::LayerBlendMode::ALL;
        app.document.layer_mut(a).unwrap().blend_mode = modes[0];
        for &m in &modes[1..] {
            let id = app.document.allocate_layer_id();
            app.document.layers.push(crita_engine::Layer {
                locked: false,
                id,
                name: format!("M{}", m.label()),
                visible: true,
                opacity: 1.0,
                blend_mode: m,
                image: crita_brush_engine::SparseImage::from_dense(&Image::new(
                    160,
                    160,
                    Rgba::rgb(0.3, 0.3, 0.3),
                )),
            });
        }
        let expected_modes: Vec<_> = app.document.layers.iter().map(|l| l.blend_mode).collect();
        assert_eq!(expected_modes.len(), modes.len() + 1);
        let dir = std::env::temp_dir().join(format!("crita_layers_ux_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("modes.crita");
        app.save_document_to_path(&path);
        assert!(path.exists(), "save succeeded: {:?}", app.doc_io.status);

        app.dispatch(AppCommand::NewDocument);
        assert_eq!(app.document.layers.len(), 1);
        assert!(
            app.doc_io.pending_discard.is_none(),
            "clean saved doc discards without prompt"
        );
        app.dispatch(AppCommand::OpenDocumentPath(path.clone()));
        let got_modes: Vec<_> = app.document.layers.iter().map(|l| l.blend_mode).collect();
        assert_eq!(got_modes, expected_modes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn eraser_tool_erases_alpha_with_undo_and_leaves_brush_state_clean() {
        let mut app = small_app();
        let a = app.document.active;
        fill_layer(&mut app, a, Rgba::rgb(0.0, 0.0, 1.0));

        app.dispatch(AppCommand::SelectTool(Tool::Eraser));
        let ctx = egui::Context::default();
        app.begin_stroke((40.0, 80.0), 0.0);
        for i in 1..=10 {
            app.continue_stroke((40.0 + i as f32 * 8.0, 80.0), i as f64 * 0.016);
        }
        app.end_stroke(&ctx);

        let center = app.document.layer(a).unwrap().image.get(80, 80);
        assert!(center.a < 0.05, "eraser removed alpha on layer: {center:?}");
        assert!(
            app.canvas_ref().get(80, 80).a < 0.05,
            "mirror reflects erased alpha"
        );
        assert!(
            !app.tools.transparent_erase,
            "ToolState erase flag untouched"
        );
        assert!(app.tools.brush.composite_op == crita_brush_engine::BrushCompositeOp::Normal);

        app.dispatch(AppCommand::Undo);
        assert!(app.document.layer(a).unwrap().image.get(80, 80).a > 0.99);
        assert!(app.canvas_ref().get(80, 80).a > 0.99);

        // Switching back to Brush paints again (does not erase).
        app.dispatch(AppCommand::SelectTool(Tool::Brush));
        app.brush_color = craft::theme::Srgba::rgb(1.0, 0.0, 0.0);
        app.begin_stroke((30.0, 40.0), 0.0);
        app.continue_stroke((60.0, 40.0), 0.016);
        app.end_stroke(&ctx);
        let painted = app.document.layer(a).unwrap().image.get(45, 40);
        assert!(
            painted.r > 0.5 && painted.a > 0.5,
            "brush paints after eraser"
        );
    }

    #[test]
    fn layers_panel_renders_and_buttons_dispatch_commands() {
        let mut app = small_app();
        app.document.layers[0].image = crita_brush_engine::SparseImage::from_dense(&Image::new(
            160,
            160,
            Rgba::rgb(0.5, 0.2, 0.2),
        ));
        app.recompose_display_full();
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(300.0, 700.0))
            .build_ui_state(|ui, app: &mut CritaApp| app.layers_panel(ui), app);
        h.run();

        let initial_count = h.state().document.layers.len();
        h.query_all(By::new().label("Duplicate"))
            .next()
            .expect("Duplicate button visible")
            .click();
        h.run();
        assert_eq!(h.state().document.layers.len(), initial_count + 1);

        h.query_all(By::new().label("Down"))
            .next()
            .expect("Down button visible")
            .click();
        h.run();
        assert_eq!(
            h.state().document.layer_index(h.state().document.active),
            Some(0),
            "Down moved the duplicated top layer from index 1 to bottom index 0"
        );

        h.query_all(By::new().label("Add"))
            .next()
            .expect("Add button visible")
            .click();
        h.run();
        assert_eq!(h.state().document.layers.len(), initial_count + 2);

        h.query_all(By::new().label("Remove"))
            .next()
            .expect("Remove button visible")
            .click();
        h.run();
        assert_eq!(h.state().document.layers.len(), initial_count + 1);
    }
}

mod layers_footer_layout_tests {
    use crate::app::commands::AppCommand;
    use crate::app::CritaApp;
    use crita_brush_engine::{Image, Rgba};
    use eframe::egui;
    use egui_kittest::kittest::{By, Queryable};
    use egui_kittest::Harness;

    #[test]
    fn paper_row_and_action_buttons_stay_inside_panel_clip() {
        for (width, height, count) in [
            (250.0f32, 220.0f32, 1usize),
            (250.0, 220.0, 10),
            (250.0, 320.0, 10),
            (300.0, 600.0, 10),
        ] {
            let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
            let mut app = CritaApp::with_decision(&cc, crate::window::decide());
            app.document = crita_engine::Document::new(64, 64, 300);
            app.canvas = Some(Image::new(64, 64, Rgba::TRANSPARENT));
            for _ in 1..count {
                app.dispatch(AppCommand::AddLayer);
            }
            let clip = std::sync::Arc::new(std::sync::Mutex::new(egui::Rect::NOTHING));
            let clip_out = clip.clone();
            let mut h = Harness::builder()
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .with_size(egui::vec2(width, height))
                .build_ui_state(
                    move |ui, app: &mut CritaApp| {
                        *clip_out.lock().unwrap() = ui.clip_rect();
                        app.layers_panel(ui);
                    },
                    app,
                );
            h.run();
            h.run();
            let clip = *clip.lock().unwrap();
            for label in ["Paper", "Add", "Remove"] {
                let rect = h
                    .query_all(By::new().label(label))
                    .next()
                    .unwrap_or_else(|| panic!("missing {label} node for {width}x{height} x{count}"))
                    .rect();
                assert!(
                    rect.bottom() <= clip.bottom() + 0.5
                        && rect.top() >= clip.top()
                        && rect.left() >= clip.left()
                        && rect.right() <= clip.right() + 0.5,
                    "{label} rect {rect:?} outside panel clip {clip:?} at {width}x{height} with {count} layers"
                );
            }
        }
    }
}
