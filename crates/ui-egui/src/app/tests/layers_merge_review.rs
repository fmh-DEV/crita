mod layers_review_fix_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{
        BrushCompositeOp, ColorSmudgeParams, GrayTile, Image, Rgba, Stabilization,
    };
    use std::sync::Arc;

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
        app.brush_color = craft::theme::Srgba::rgb(0.0, 0.0, 1.0);
        let mut draft = app.tools.brush.clone();
        draft.size = 40.0;
        draft.spacing = 0.5;
        draft.opacity = 1.0;
        draft.composite_op = BrushCompositeOp::Normal;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app
    }

    fn paint_stroke(app: &mut CritaApp) {
        let ctx = eframe::egui::Context::default();
        app.begin_stroke((40.0, 80.0), 0.0);
        for i in 1..=10 {
            app.continue_stroke((40.0 + i as f32 * 8.0, 80.0), i as f64 * 0.016);
        }
        app.end_stroke(&ctx);
    }

    #[test]
    fn per_layer_thumb_revs_track_only_pixel_changes() {
        let mut app = small_app();
        let a = app.document.active;
        app.layers_ui.mark_thumb_dirty(a);
        let a_rev0 = app.layers_ui.thumb_rev(a);
        let b_id = app.document.allocate_layer_id();
        app.document.layers.push(crita_engine::Layer {
            locked: false,
            id: b_id,
            name: "B".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: crita_engine::LayerBlendMode::Normal,
            image: crita_brush_engine::SparseImage::from_dense(&Image::new(
                160,
                160,
                Rgba::TRANSPARENT,
            )),
        });
        let b_rev0 = app.layers_ui.thumb_rev(b_id);

        app.dispatch(AppCommand::SelectLayer(b_id));
        paint_stroke(&mut app);
        let b_rev1 = app.layers_ui.thumb_rev(b_id);
        assert!(b_rev1 > b_rev0, "painting on B bumps B thumb rev");
        assert_eq!(
            app.layers_ui.thumb_rev(a),
            a_rev0,
            "layer A thumb rev untouched"
        );

        app.dispatch(AppCommand::Undo);
        let b_rev2 = app.layers_ui.thumb_rev(b_id);
        assert!(b_rev2 > b_rev1, "undo of paint on B dirties B thumb");
        assert_eq!(app.layers_ui.thumb_rev(a), a_rev0);
        app.dispatch(AppCommand::Redo);
        let b_rev3 = app.layers_ui.thumb_rev(b_id);
        assert!(b_rev3 > b_rev2);
        assert_eq!(app.layers_ui.thumb_rev(a), a_rev0);

        // Layer metadata / stack order edits never touch raw pixels -> no thumb rev bump.
        app.dispatch(AppCommand::SetLayerOpacity(b_id, 0.5));
        app.dispatch(AppCommand::SetLayerBlendMode(
            b_id,
            crita_engine::LayerBlendMode::Multiply,
        ));
        app.dispatch(AppCommand::SetLayerVisibility(b_id, false));
        app.dispatch(AppCommand::SetLayerVisibility(b_id, true));
        app.dispatch(AppCommand::MoveLayerDown(b_id));
        app.dispatch(AppCommand::SetLayerName(b_id, "Renamed".into()));
        assert_eq!(app.layers_ui.thumb_rev(a), a_rev0);
        assert_eq!(app.layers_ui.thumb_rev(b_id), b_rev3);

        // clear_thumbs / document reset clears cache, revs and rename sync id.
        let dummy_tex = eframe::egui::Context::default().load_texture(
            "test-thumb",
            eframe::egui::ColorImage::new([1, 1], vec![eframe::egui::Color32::WHITE]),
            eframe::egui::TextureOptions::LINEAR,
        );
        app.layers_ui.thumb_cache.insert(b_id, (b_rev3, dummy_tex));
        app.layers_ui.rename_sync_id = Some(b_id);
        app.doc_io.dirty = false;
        app.dispatch(AppCommand::NewDocument);
        assert_eq!(app.layers_ui.thumb_cache.len(), 0);
        assert_eq!(app.layers_ui.thumb_revs.len(), 0);
        assert!(app.layers_ui.rename_sync_id.is_none());
    }

    #[test]
    fn can_add_layer_budget_and_utf8_name_cap_round_trip() {
        let mut app = small_app();
        app.document = crita_engine::Document::new(10, 10, 300);
        app.canvas = Some(Image::new(10, 10, Rgba::TRANSPARENT));
        let one = app.document.layer_pixel_bytes();
        assert_eq!(one, 10 * 10 * 16);
        assert_eq!(app.document.pixel_bytes(), 0, "empty sparse layer uses 0 B");
        assert!(app.document.can_add_layer_within(one));
        assert!(!app.document.can_add_layer_within(one - 1));
        app.document
            .active_layer_mut()
            .image
            .set_pixel(0, 0, Rgba::WHITE);
        let resident = app.document.pixel_bytes();
        assert_eq!(resident, 128 * 128 * 16);
        assert!(app.document.can_add_layer_within(resident + one));
        assert!(!app.document.can_add_layer_within(resident + one - 1));

        app.document = crita_engine::Document::new(160, 160, 300);
        let a = app.document.active;
        let long_name = "猫".repeat(30_000);
        assert!(long_name.len() > crita_engine::MAX_LAYER_NAME_BYTES);
        app.dispatch(AppCommand::SetLayerName(a, long_name));
        let saved_name = app.document.layer(a).unwrap().name.clone();
        assert!(std::str::from_utf8(saved_name.as_bytes()).is_ok());
        assert!(saved_name.len() <= crita_engine::MAX_LAYER_NAME_BYTES);
        assert!(saved_name.is_char_boundary(saved_name.len()));
        let expected_len = crita_engine::MAX_LAYER_NAME_BYTES / 3 * 3;
        assert_eq!(saved_name.len(), expected_len);
        assert_eq!(saved_name, "猫".repeat(expected_len / 3));

        let dir =
            std::env::temp_dir().join(format!("crita_name_cap_{}_{}", std::process::id(), line!()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cap.crita");
        app.save_document_to_path(&path);
        assert!(path.exists(), "save ok: {:?}", app.doc_io.status);
        app.dispatch(AppCommand::NewDocument);
        app.dispatch(AppCommand::OpenDocumentPath(path.clone()));
        assert_eq!(app.document.layer(a).unwrap().name, saved_name);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn mean_alpha_center(app: &CritaApp, id: crita_engine::LayerId) -> f32 {
        let img = &app.document.layer(id).unwrap().image;
        let mut sum = 0.0f32;
        let mut n = 0u32;
        for y in 74..=86 {
            for x in 70..=90 {
                sum += img.get(x, y).a;
                n += 1;
            }
        }
        sum / n as f32
    }

    #[test]
    fn eraser_removes_alpha_on_pixel_and_colorsmudge_new_and_legacy() {
        let cases: Vec<(&str, bool, f32)> = vec![
            ("defaultbrush", true, 1.0),
            ("colorsmudge", true, 0.2),
            ("colorsmudge", false, 0.2),
            ("colorsmudge", false, 0.0),
        ];
        for (engine, new_engine, sr) in cases {
            let mut app = small_app();
            let lid = app.document.active;
            app.document.layer_mut(lid).unwrap().image =
                crita_brush_engine::SparseImage::from_dense(&Image::new(
                    app.document.width,
                    app.document.height,
                    Rgba::rgb(1.0, 0.0, 0.0),
                ));
            app.recompose_display_full();
            app.tools.engine_id = engine.to_owned();
            if engine == "colorsmudge" {
                app.tools.colorsmudge = Some(ColorSmudgeParams {
                    krita_engine: true,
                    use_new_engine: new_engine,
                    smudge_rate: sr,
                    ..ColorSmudgeParams::default()
                });
            }
            let original_sr = app.tools.colorsmudge.map(|c| c.smudge_rate);

            app.dispatch(AppCommand::SelectTool(Tool::Eraser));
            paint_stroke(&mut app);
            let mean_a = mean_alpha_center(&app, lid);
            assert!(
                mean_a < 0.05,
                "Eraser should cleanly remove alpha for {engine} new_engine={new_engine} sr={sr}: got mean alpha {mean_a}"
            );
            assert_eq!(app.tools.colorsmudge.map(|c| c.smudge_rate), original_sr);
            assert!(!app.tools.transparent_erase);
            assert_eq!(app.tools.brush.composite_op, BrushCompositeOp::Normal);

            app.dispatch(AppCommand::Undo);
            assert!(
                (mean_alpha_center(&app, lid) - 1.0).abs() < 1e-3,
                "undo restores erased pixels for {engine}"
            );
        }
    }

    #[test]
    fn tool_state_clone_shares_bitmap_buffers_via_arc() {
        let mut app = small_app();
        let tip = GrayTile::from_fn(32, 32, |x, y| if x == y { 1.0 } else { 0.0 });
        app.tools.brush.sampled.bitmap = tip;
        app.tools.brush.texture.bitmap = Some(GrayTile::from_fn(16, 16, |_, _| 0.5));
        let cloned = app.tools.clone();
        assert!(Arc::ptr_eq(
            &cloned.brush.sampled.bitmap.data,
            &app.tools.brush.sampled.bitmap.data
        ));
        assert!(Arc::ptr_eq(
            &cloned.brush.texture.bitmap.as_ref().unwrap().data,
            &app.tools.brush.texture.bitmap.as_ref().unwrap().data
        ));
        let _ = app.current_brush();
        assert!(!Arc::ptr_eq(
            &app.tools.brush.sampled.bitmap.data,
            &app.tools.brush.texture.bitmap.as_ref().unwrap().data
        ));
    }
}

mod merge_and_lock_tests {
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
        app.document = crita_engine::Document::new(120, 120, 300);
        app.canvas = Some(Image::new(120, 120, Rgba::TRANSPARENT));
        app.history.clear();
        app.canvas_damage.mark_all([120, 120]);
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.tools.transparent_erase = false;
        app.color_ctx.set_no_color(false);
        app.brush_color = craft::theme::Srgba::rgb(0.0, 1.0, 0.0);
        let mut draft = app.tools.brush.clone();
        draft.size = 30.0;
        draft.spacing = 0.1;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app
    }

    fn stroke(app: &mut CritaApp, y: f32) {
        let ctx = egui::Context::default();
        app.begin_stroke((25.0, y), 0.0);
        for i in 1..=8 {
            app.continue_stroke((25.0 + i as f32 * 8.0, y), i as f64 * 0.016);
        }
        app.end_stroke(&ctx);
    }

    #[test]
    fn merge_down_dispatch_merges_pixels_and_undo_redo_restores_exactly() {
        let mut app = small_app();
        let a = app.document.active;
        app.document.layer_mut(a).unwrap().image =
            crita_brush_engine::SparseImage::from_dense(&Image::new(
                app.document.width,
                app.document.height,
                Rgba::rgb(1.0, 0.0, 0.0),
            ));
        app.recompose_display_full();
        app.dispatch(AppCommand::AddLayer);
        let b = app.document.active;
        app.document.layer_mut(b).unwrap().image =
            crita_brush_engine::SparseImage::from_dense(&Image::new(
                app.document.width,
                app.document.height,
                Rgba::rgb(0.0, 0.0, 1.0),
            ));
        app.recompose_display_full();

        app.dispatch(AppCommand::MergeDown);
        assert_eq!(app.document.layers.len(), 1);
        assert_eq!(app.document.layers[0].id, a);
        assert_eq!(app.document.active, a, "merged layer becomes active");
        let merged_px = app.document.layer(a).unwrap().image.get(60, 60);
        assert!(
            merged_px.b > 0.99 && merged_px.r < 0.01,
            "source blue baked into target"
        );
        assert!(app.canvas_ref().get(60, 60).b > 0.99);
        assert!(app.doc_io.dirty, "merge marks document dirty");
        assert_eq!(app.layers_ui.thumb_cache.get(&a).map(|(r, _)| *r), None);
        // Undo restores both layers, exact target red pixels and previous active id.
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.layers.len(), 2);
        assert_eq!(app.document.active, b);
        let restored_a = app.document.layer(a).unwrap().image.get(60, 60);
        assert!(
            restored_a.r > 0.99 && restored_a.b < 0.01,
            "original target pixels back"
        );
        assert!(app.document.layer(b).unwrap().image.get(60, 60).b > 0.99);

        app.dispatch(AppCommand::Redo);
        assert_eq!(app.document.layers.len(), 1);
        assert_eq!(app.document.active, a);
        assert!(app.document.layer(a).unwrap().image.get(60, 60).b > 0.99);
    }

    #[test]
    fn layer_lock_blocks_paint_clear_and_merge_and_undoable() {
        let mut app = small_app();
        let a = app.document.active;
        app.document.layer_mut(a).unwrap().image =
            crita_brush_engine::SparseImage::from_dense(&Image::new(
                app.document.width,
                app.document.height,
                Rgba::rgb(1.0, 0.0, 0.0),
            ));
        app.recompose_display_full();
        app.dispatch(AppCommand::AddLayer);
        let b = app.document.active;

        app.dispatch(AppCommand::SetLayerLocked(b, true));
        assert!(app.document.layer(b).unwrap().locked);
        app.dispatch(AppCommand::Undo);
        assert!(!app.document.layer(b).unwrap().locked, "unlock via Undo");
        app.dispatch(AppCommand::Redo);
        assert!(
            app.document.layer(b).unwrap().locked,
            "lock restored via Redo"
        );

        // Painting on locked layer is a no-op (no stroke, no history entry).
        let hist_before = app.history.applied_len();
        stroke(&mut app, 60.0);
        assert!(app.stroke.is_none(), "locked layer stroke refused");
        assert_eq!(app.history.applied_len(), hist_before);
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
            0,
            "locked layer B pixels untouched"
        );
        assert_eq!(
            app.doc_io.status.as_deref(),
            Some(crate::i18n::t("Layer is locked").as_str())
        );

        // ClearCanvas on locked layer refused.
        app.dispatch(AppCommand::ClearCanvas);
        assert_eq!(app.history.applied_len(), hist_before);

        // MergeDown with locked source refused (layer count unchanged).
        app.dispatch(AppCommand::MergeDown);
        assert_eq!(app.document.layers.len(), 2);

        // Unlock source, lock target -> still refused.
        app.dispatch(AppCommand::SetLayerLocked(b, false));
        app.dispatch(AppCommand::SetLayerLocked(a, true));
        app.dispatch(AppCommand::MergeDown);
        assert_eq!(app.document.layers.len(), 2);

        // Unlock target -> merge succeeds.
        app.dispatch(AppCommand::SetLayerLocked(a, false));
        app.dispatch(AppCommand::MergeDown);
        assert_eq!(app.document.layers.len(), 1);

        // Bottom layer cannot MergeDown (nothing below it).
        app.dispatch(AppCommand::MergeDown);
        assert_eq!(app.document.layers.len(), 1);
    }

    #[test]
    fn layers_panel_lock_and_merge_buttons_dispatch() {
        let mut app = small_app();
        let a = app.document.active;
        app.document.layer_mut(a).unwrap().image =
            crita_brush_engine::SparseImage::from_dense(&Image::new(
                app.document.width,
                app.document.height,
                Rgba::rgb(0.3, 0.5, 0.7),
            ));
        app.dispatch(AppCommand::AddLayer);
        app.recompose_display_full();
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(340.0, 760.0))
            .build_ui_state(|ui, app: &mut CritaApp| app.layers_panel(ui), app);
        h.run();

        assert_eq!(h.state().document.layers.len(), 2);
        h.query_all(By::new().label("Lock"))
            .next()
            .expect("Lock button visible")
            .click();
        h.run();
        assert!(h.state().document.active_layer().locked);
        assert!(
            h.query_all(By::new().label("Unlock")).count() >= 1,
            "button toggles to Unlock label when locked"
        );
        h.query_all(By::new().label("Unlock"))
            .next()
            .expect("Unlock button visible")
            .click();
        h.run();
        assert!(!h.state().document.active_layer().locked);

        h.query_all(By::new().label("Merge Down"))
            .next()
            .expect("Merge Down button visible")
            .click();
        h.run();
        assert_eq!(
            h.state().document.layers.len(),
            1,
            "Merge Down button merged active layer"
        );
    }
}

mod edge_case_review_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crate::app::tool::BrushTool;
    use craft::behavior::PointerButton;
    use craft::ui::canvas::{CanvasSpace, CanvasTool, ToolAction, ToolContext, ToolPointer};
    use crita_brush_engine::{Image, Rgba};
    use eframe::egui;

    fn small_app() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(120, 120, 300);
        app.canvas = Some(Image::new(120, 120, Rgba::TRANSPARENT));
        app.history.clear();
        app.canvas_damage.mark_all([120, 120]);
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.tools.transparent_erase = false;
        app.color_ctx.set_no_color(false);
        app
    }

    #[test]
    fn brush_tool_press_on_locked_layer_sets_status_and_preserves_pixels() {
        for tool in [Tool::Brush, Tool::Eraser] {
            let mut app = small_app();
            let lid = app.document.active;
            app.document.layer_mut(lid).unwrap().image =
                crita_brush_engine::SparseImage::from_dense(&Image::new(
                    app.document.width,
                    app.document.height,
                    Rgba::rgb(0.2, 0.6, 0.8),
                ));
            let before_pixels = app
                .document
                .layer(lid)
                .unwrap()
                .image
                .to_dense()
                .data
                .clone();
            app.dispatch(AppCommand::SetLayerLocked(lid, true));
            app.doc_io.status = None;
            app.tool = tool;

            let space = CanvasSpace::new(app.canvas_view, 1.0);
            let mut tc = ToolContext::new(
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 200.0)),
                Some(space),
            )
            .time(0.25);
            let pointer = ToolPointer::new(egui::pos2(30.0, 30.0), PointerButton::Primary, 0.25);
            let action = {
                let mut bt = BrushTool {
                    app: &mut app,
                    ctx: egui::Context::default(),
                };
                bt.press(&pointer, &mut tc)
            };

            assert_eq!(
                action,
                ToolAction::Ignored,
                "{tool:?} press on locked layer ignored"
            );
            assert!(app.stroke.is_none(), "{tool:?} did not start a stroke");
            assert_eq!(
                app.doc_io.status.as_deref(),
                Some(crate::i18n::t("Layer is locked").as_str()),
                "locked status shown for {tool:?} press via BrushTool::press"
            );
            assert_eq!(
                app.document.layer(lid).unwrap().image.to_dense().data,
                before_pixels
            );
        }
    }

    #[test]
    fn duplicate_layer_clamps_copy_name_to_max_utf8_and_saves_cleanly() {
        let mut app = small_app();
        let a = app.document.active;
        // 65_536 bytes exactly: "🎨" is 4 bytes -> 16_384 repeats = 65_536 bytes.
        let full_name = "🎨".repeat(crita_engine::MAX_LAYER_NAME_BYTES / 4);
        assert_eq!(full_name.len(), crita_engine::MAX_LAYER_NAME_BYTES);
        app.dispatch(AppCommand::SetLayerName(a, full_name.clone()));
        assert_eq!(app.document.layer(a).unwrap().name, full_name);

        app.dispatch(AppCommand::DuplicateLayer(a));
        assert_eq!(app.document.layers.len(), 2);
        let dup_id = app.document.active;
        let dup_name = app.document.layer(dup_id).unwrap().name.clone();
        assert!(
            dup_name.ends_with(" copy"),
            "suffix preserved: ends with copy"
        );
        assert!(std::str::from_utf8(dup_name.as_bytes()).is_ok());
        assert!(dup_name.len() <= crita_engine::MAX_LAYER_NAME_BYTES);
        assert!(
            dup_name.len() < full_name.len() + 5,
            "prefix truncated to fit suffix"
        );

        let dir = std::env::temp_dir().join(format!("crita_dup_utf8_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dup.crita");
        app.save_document_to_path(&path);
        assert!(path.exists(), "save succeeded: {:?}", app.doc_io.status);
        app.dispatch(AppCommand::NewDocument);
        app.dispatch(AppCommand::OpenDocumentPath(path.clone()));
        let loaded_names: Vec<&str> = app
            .document
            .layers
            .iter()
            .map(|l| l.name.as_str())
            .collect();
        assert!(
            loaded_names.contains(&dup_name.as_str()),
            "long dup name survives .crita round trip"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
