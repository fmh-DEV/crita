mod incremental_undo_tests {
    use super::super::prelude::*;

    fn make() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        CritaApp::with_decision(&cc, crate::window::decide())
    }

    fn paint_line(app: &mut CritaApp, ctx: &egui::Context) {
        app.sync_cpu_canvas_mirror();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(ctx);
    }

    fn assert_same_canvas(a: &[Rgba], b: &[Rgba], msg: &str) {
        assert_eq!(a.len(), b.len(), "{msg}: length");
        let diffs = a.iter().zip(b).filter(|(x, y)| x != y).count();
        assert_eq!(diffs, 0, "{msg}: {diffs} pixels differem");
    }

    #[test]
    fn high_scatter_stroke_undo_via_app_leaves_zero_residual() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 24.0;
        draft.stabilization = Stabilization::off();
        draft.scatter_option.is_checked = true;
        draft.scatter_option.strength = 2.5;
        draft.scatter_option.strength_max = 2.5;
        draft.scatter_x = true;
        draft.scatter_y = true;
        app.tools.set_brush(draft.clone());
        app.brush_editor.opts = draft;

        app.sync_cpu_canvas_mirror();
        let pristine = app.canvas_ref().data.clone();
        let ctx = egui::Context::default();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        app.begin_stroke((cx - 50.0, h / 2.0), 0.0);
        for i in 1..=15 {
            app.continue_stroke((cx - 50.0 + i as f32 * 8.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert_ne!(app.canvas_ref().data, pristine);
        assert_eq!(app.history.applied_len(), 1);

        app.dispatch(crate::app::commands::AppCommand::Undo);
        assert_same_canvas(
            &pristine,
            &app.canvas_ref().data,
            "undo com Scatter alto deve limpar 100% dos dabs",
        );
        app.dispatch(crate::app::commands::AppCommand::Redo);
        assert_ne!(
            app.canvas_ref().data,
            pristine,
            "redo repoe traco com scatter"
        );
    }

    /// A finished stroke pushes a *tile* undo entry (not a full-buffer copy), and
    /// undo restores exactly the pre-stroke pixels.
    #[test]
    fn a_stroke_pushes_a_tile_patch_and_undo_restores_it() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 18.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();

        app.sync_cpu_canvas_mirror();
        let pristine = app.canvas_ref().data.clone();
        let ctx = egui::Context::default();
        paint_line(&mut app, &ctx);

        assert_ne!(app.canvas_ref().data, pristine, "o traço pintou");
        assert_eq!(
            app.history.applied_len(),
            1,
            "um passo de undo por traço (SetBrush fora)"
        );
        let painted_state = app.canvas_ref().data.clone();

        app.dispatch(crate::app::commands::AppCommand::Undo);
        assert_same_canvas(&pristine, &app.canvas_ref().data, "undo restaura original");
        assert!(!app.history.can_undo());
        assert!(app.history.can_redo());
        assert!(app.live_stroke.is_none(), "undo invalida o live stroke");

        app.dispatch(crate::app::commands::AppCommand::Redo);
        assert_same_canvas(
            &painted_state,
            &app.canvas_ref().data,
            "redo restaura pixels exatos",
        );
    }

    /// A stroke far from where the document was painted leaves untouched
    /// regions byte-identical after undo (the tile patch does not touch them).
    #[test]
    fn undo_only_touches_the_stroke_tiles() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 12.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();

        // Pre-fill a corner the stroke will never touch.
        app.sync_cpu_canvas_mirror();
        let (w, h) = (app.canvas_ref().width, app.canvas_ref().height);
        app.document
            .active_layer_mut()
            .image
            .set_pixel(w - 3, h - 3, Rgba::rgb(1.0, 0.0, 1.0));
        app.recompose_display_full();
        let corner = app.canvas_ref().get(w - 3, h - 3);
        let pristine = app.canvas_ref().data.clone();

        let ctx = egui::Context::default();
        paint_line(&mut app, &ctx);
        app.dispatch(crate::app::commands::AppCommand::Undo); // Paint (SetBrush is not in History)

        assert_eq!(app.canvas_ref().data, pristine, "undo restaura tudo");
        assert_eq!(app.canvas_ref().get(w - 3, h - 3), corner, "canto intacto");
    }

    #[test]
    fn undo_redo_select_layer_and_clear_clear_stroke_band() {
        use crate::app::commands::AppCommand;

        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 18.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);

        let ctx = egui::Context::default();
        paint_line(&mut app, &ctx);
        assert!(app.stroke_band.is_none());

        app.sync_cpu_canvas_mirror();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;

        app.begin_stroke((cx - 20.0, h / 2.0), 10.0);
        assert!(app.stroke_band.is_some());
        app.dispatch(AppCommand::Undo);
        assert!(
            app.stroke_band.is_none(),
            "undo during an active stroke clears stroke_band"
        );

        assert!(app.history.can_redo());
        app.begin_stroke((cx - 20.0, h / 2.0 + 20.0), 20.0);
        assert!(app.stroke_band.is_some());
        app.dispatch(AppCommand::Redo);
        assert!(
            app.stroke_band.is_none(),
            "redo during an active stroke clears stroke_band"
        );

        let first_id = app.document.active;
        app.dispatch(AppCommand::AddLayer);
        let second_id = app.document.active;
        assert_ne!(first_id, second_id);
        app.dispatch(AppCommand::SelectLayer(first_id));

        app.begin_stroke((cx - 20.0, h / 2.0 - 20.0), 30.0);
        assert_eq!(app.stroke_band.as_ref().map(|(id, _)| *id), Some(first_id));
        app.dispatch(AppCommand::SelectLayer(first_id));
        assert!(
            app.stroke_band.is_some(),
            "re-selecting the active layer is a no-op and keeps the band"
        );
        app.dispatch(AppCommand::SelectLayer(second_id));
        assert!(
            app.stroke_band.is_none(),
            "SelectLayer to another layer clears stroke_band"
        );
        assert_eq!(app.document.active, second_id);

        app.begin_stroke((cx - 20.0, h / 2.0 + 40.0), 40.0);
        assert!(app.stroke_band.is_some());
        app.dispatch(AppCommand::ClearCanvas);
        assert!(
            app.stroke_band.is_none(),
            "ClearCanvas during an active stroke clears stroke_band"
        );
    }

    #[test]
    fn interactive_band_stroke_matches_dense_session_across_bands_and_undo_redo() {
        use crate::app::commands::AppCommand;
        use crita_brush_engine::ColorSmudgeParams;

        for engine in ["defaultbrush", "colorsmudge"] {
            let mut app = make();
            app.tool = Tool::Brush;
            app.pressure_sim = 100.0;
            if engine == "colorsmudge" {
                app.tools.engine_id = "colorsmudge".to_owned();
                app.tools.colorsmudge = Some(ColorSmudgeParams {
                    krita_engine: true,
                    use_new_engine: true,
                    color: Rgba::rgb(0.2, 0.75, 0.3),
                    ..ColorSmudgeParams::default()
                });
            }
            let mut draft = app.tools.brush.clone();
            draft.size = 40.0;
            draft.stabilization = Stabilization::off();
            app.tools.set_brush(draft);
            app.brush_editor.opts = app.tools.brush.clone();
            app.sync_tools_color();

            let lidx = app.document.active_index();
            let base_layer = app.document.layers[lidx].image.to_dense();
            let mut ref_dense = Image::new(base_layer.width, base_layer.height, Rgba::TRANSPARENT);
            ref_dense.data.copy_from_slice(&base_layer.data);

            let op = app.current_brush();
            let smoothing = app.physical_smoothing();
            let ctx = egui::Context::default();
            let (x0, y0) = (70.0f32, 60.0f32);
            let (x1, y1) = (x0 + 520.0, y0 + 780.0);
            app.begin_stroke((x0, y0), 0.0);
            for i in 1..=32 {
                let t = i as f32 / 32.0;
                let wobble = ((i % 3) as f32 - 1.0) * 12.0;
                app.continue_stroke(
                    (x0 + (x1 - x0) * t + wobble, y0 + (y1 - y0) * t),
                    i as f64 * 16.0,
                );
            }
            app.end_stroke(&ctx);
            assert!(app.stroke_band.is_none());

            let points = app
                .live_stroke
                .as_ref()
                .expect("finished stroke becomes live stroke")
                .points
                .clone();
            let mut session = crita_brush_engine::StrokeSession::new(op, smoothing);
            for &p in &points {
                session.point(&mut ref_dense, p);
            }
            session.finish(&mut ref_dense);

            let painted_layer = app.document.layers[lidx].image.to_dense();
            for (i, (got, want)) in painted_layer.data.iter().zip(&ref_dense.data).enumerate() {
                assert!(
                    got.r.to_bits() == want.r.to_bits()
                        && got.g.to_bits() == want.g.to_bits()
                        && got.b.to_bits() == want.b.to_bits()
                        && got.a.to_bits() == want.a.to_bits(),
                    "{engine} band stroke differs from dense session at pixel {i}: {got:?} vs {want:?}"
                );
            }
            assert!(
                painted_layer.data != base_layer.data,
                "{engine} painted pixels"
            );

            app.dispatch(AppCommand::Undo);
            let after_undo = app.document.layers[lidx].image.to_dense();
            assert_eq!(
                after_undo.data, base_layer.data,
                "{engine} undo across band tiles restores exact pixels"
            );
            app.dispatch(AppCommand::Redo);
            let after_redo = app.document.layers[lidx].image.to_dense();
            assert_eq!(
                after_redo.data, painted_layer.data,
                "{engine} redo restores exact pixels"
            );
        }
    }
}

mod stroke_coalesce_tests {
    use super::super::prelude::*;
    use crate::app::state::CritaApp;

    fn make() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        CritaApp::with_decision(&cc, crate::window::decide())
    }

    fn draft(size: f32) -> crita_brush_engine::PixelBrushParams {
        let mut d = crita_brush_engine::PixelBrushParams {
            size,
            spacing: 0.25,
            opacity: 0.85,
            stabilization: Stabilization::off(),
            ..crita_brush_engine::PixelBrushParams::default()
        };
        d.size_option.is_checked = false;
        d.flow_option.is_checked = false;
        d.flow_option.strength = 0.9;
        d
    }

    fn assert_canvas_bits_eq(a: &Image, b: &Image, label: &str) {
        assert_eq!(a.data.len(), b.data.len(), "{label} len");
        for (i, (x, y)) in a.data.iter().zip(b.data.iter()).enumerate() {
            assert_eq!(
                (x.r.to_bits(), x.g.to_bits(), x.b.to_bits(), x.a.to_bits()),
                (y.r.to_bits(), y.g.to_bits(), y.b.to_bits(), y.a.to_bits()),
                "{label} pixel {i} differs"
            );
        }
    }

    fn full_reference(app: &CritaApp) -> Image {
        let views: Vec<crita_render::LayerViewSrc<'_>> = app
            .document
            .layers
            .iter()
            .map(|l| crita_render::LayerViewSrc {
                image: crita_render::LayerSource::Sparse(&l.image),
                opacity: l.opacity,
                visible: l.visible,
                blend: match l.blend_mode {
                    crita_engine::LayerBlendMode::Normal => crita_render::LayerBlend::Normal,
                    crita_engine::LayerBlendMode::Erase => crita_render::LayerBlend::Erase,
                    crita_engine::LayerBlendMode::Multiply => crita_render::LayerBlend::Multiply,
                    crita_engine::LayerBlendMode::Screen => crita_render::LayerBlend::Screen,
                    crita_engine::LayerBlendMode::Overlay => crita_render::LayerBlend::Overlay,
                    crita_engine::LayerBlendMode::Darken => crita_render::LayerBlend::Darken,
                    crita_engine::LayerBlendMode::Lighten => crita_render::LayerBlend::Lighten,
                    crita_engine::LayerBlendMode::ColorDodge => {
                        crita_render::LayerBlend::ColorDodge
                    }
                    crita_engine::LayerBlendMode::Burn => crita_render::LayerBlend::Burn,
                    crita_engine::LayerBlendMode::Addition => crita_render::LayerBlend::Addition,
                    crita_engine::LayerBlendMode::Divide => crita_render::LayerBlend::Divide,
                    crita_engine::LayerBlendMode::Color => crita_render::LayerBlend::Color,
                    crita_engine::LayerBlendMode::Luminosity => {
                        crita_render::LayerBlend::Luminosity
                    }
                    crita_engine::LayerBlendMode::Hue => crita_render::LayerBlend::Hue,
                    crita_engine::LayerBlendMode::Saturation => {
                        crita_render::LayerBlend::Saturation
                    }
                    crita_engine::LayerBlendMode::SoftLightSvg => {
                        crita_render::LayerBlend::SoftLightSvg
                    }
                    crita_engine::LayerBlendMode::LinearBurn => {
                        crita_render::LayerBlend::LinearBurn
                    }
                    crita_engine::LayerBlendMode::LinearDodge => {
                        crita_render::LayerBlend::LinearDodge
                    }
                    crita_engine::LayerBlendMode::HardLight => crita_render::LayerBlend::HardLight,
                    crita_engine::LayerBlendMode::Subtract => crita_render::LayerBlend::Subtract,
                    crita_engine::LayerBlendMode::Difference => {
                        crita_render::LayerBlend::Difference
                    }
                    crita_engine::LayerBlendMode::Exclusion => crita_render::LayerBlend::Exclusion,
                    crita_engine::LayerBlendMode::Parallel => crita_render::LayerBlend::Parallel,
                },
            })
            .collect();
        let (w, h) = (app.canvas_ref().width, app.canvas_ref().height);
        let mut ref_img = Image::new(w, h, Rgba::TRANSPARENT);
        crita_render::composite_layers_rect_src(
            &views,
            &mut ref_img,
            crita_render::PixelRect::new(0, 0, w as i32, h as i32),
        );
        ref_img
    }

    #[test]
    fn deferred_stroke_recompose_coalesces_per_frame_and_matches_immediate() {
        let mut imm = make();
        let mut def = make();
        let d = draft(100.0);
        imm.tools.set_brush(d.clone());
        imm.brush_editor.opts = d.clone();
        def.tools.set_brush(d.clone());
        def.brush_editor.opts = d;

        imm.begin_stroke((200.0, 200.0), 0.0);
        def.begin_stroke((200.0, 200.0), 0.0);
        def.defer_stroke_recompose = true;

        for frame in 0..3u32 {
            let rev_before = def.canvas_damage.revision();
            for k in 0..4u32 {
                let i = (frame * 4 + k + 1) as f32;
                let pos = (200.0 + i * 45.0, 200.0 + i * 33.0);
                imm.continue_stroke(pos, 0.016 * i as f64);
                def.continue_stroke(pos, 0.016 * i as f64);
            }
            assert_eq!(
                def.canvas_damage.revision(),
                rev_before,
                "no intermediate recomposition inside frame {frame} (defer active)"
            );
            assert!(
                def.pending_stroke_dirty.is_some(),
                "dirty union accumulated"
            );
            assert!(
                def.pending_stroke_dirty.unwrap().min[0] < def.pending_stroke_dirty.unwrap().max[0]
            );

            def.flush_stroke_dirty();
            assert_eq!(
                def.canvas_damage.revision(),
                rev_before + 1,
                "exactly one recomposition/damage revision per flushed frame"
            );
            assert!(def.pending_stroke_dirty.is_none());
        }

        // Also test end_stroke under defer + final flush.
        def.end_stroke(&egui::Context::default());
        imm.end_stroke(&egui::Context::default());
        def.flush_stroke_dirty();
        assert!(def.pending_stroke_dirty.is_none());
        assert_canvas_bits_eq(
            def.canvas_ref(),
            imm.canvas_ref(),
            "deferred union vs immediate",
        );
        assert_canvas_bits_eq(
            def.canvas_ref(),
            &full_reference(&def),
            "deferred vs full doc",
        );
    }

    #[test]
    fn end_stroke_without_bounds_recompose_is_full_doc_exact_with_rotation_and_scatter() {
        for mode in 0..2u32 {
            let mut app = make();
            let mut d = draft(96.0);
            d.tip.ratio = 0.45;
            d.tip.angle = if mode == 0 { 0.85 } else { 1.3 };
            if mode == 1 {
                d.scatter_option.is_checked = true;
                d.scatter_option.strength = 1.2;
                d.scatter_x = true;
                d.scatter_y = true;
            }
            app.tools.set_brush(d.clone());
            app.brush_editor.opts = d;
            let ctx = egui::Context::default();
            let pts = [
                (180.0f32, 220.0f32),
                (350.0, 420.0),
                (560.0, 610.0),
                (780.0, 420.0),
                (1020.0, 260.0),
            ];
            app.begin_stroke(pts[0], 0.0);
            let mut t = 0.016f64;
            for seg in 0..pts.len() - 1 {
                for step in 1..=7u32 {
                    let u = step as f32 / 7.0;
                    let x = pts[seg].0 + (pts[seg + 1].0 - pts[seg].0) * u;
                    let y = pts[seg].1 + (pts[seg + 1].1 - pts[seg].1) * u;
                    app.continue_stroke((x, y), t);
                    t += 0.016;
                }
            }
            app.end_stroke(&ctx);
            let ref_full = full_reference(&app);
            assert_canvas_bits_eq(
                app.canvas_ref(),
                &ref_full,
                &format!("end_stroke mode={mode}"),
            );
        }
    }
}

mod lazy_canvas_mirror_tests {
    use super::super::prelude::*;
    use crate::app::state::DocPreset;
    use crate::canvas::DirtyRect;

    fn bits_eq(a: &Image, b: &Image) -> bool {
        a.width == b.width
            && a.height == b.height
            && a.data.len() == b.data.len()
            && a.data.iter().zip(&b.data).all(|(x, y)| {
                x.r.to_bits() == y.r.to_bits()
                    && x.g.to_bits() == y.g.to_bits()
                    && x.b.to_bits() == y.b.to_bits()
                    && x.a.to_bits() == y.a.to_bits()
            })
    }

    #[test]
    fn lazy_canvas_stays_none_on_startup_and_set_document() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        assert!(app.canvas.is_none(), "startup must not allocate CPU canvas");

        app.gpu_canvas.set_force_gpu_for_test(true);
        let (w, h) = DocPreset::A4_300.size();
        app.set_document(DocPreset::A4_300);
        assert!(
            app.canvas.is_none(),
            "set_document in GPU mode leaves canvas None"
        );
        assert_eq!(app.physical_size(), [w.max(1), h.max(1)]);

        app.recompose_display_rect(crita_engine::Rect::new([10, 10], [60, 60]));
        app.recompose_display_full();
        assert!(
            app.canvas.is_none(),
            "GPU recompose_display_rect/full must keep canvas None"
        );

        app.reset_canvas_and_history_for_new_doc(w.max(1), h.max(1));
        assert!(
            app.canvas.is_none(),
            "reset_canvas_and_history_for_new_doc in GPU mode leaves canvas None"
        );
        assert_eq!(app.physical_size(), [w.max(1), h.max(1)]);
    }

    #[test]
    fn pick_at_reads_composited_layers_without_allocating_canvas() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.gpu_canvas.set_force_gpu_for_test(true);
        app.document.paper = Some(Rgba::rgb(0.2, 0.4, 0.6));
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        app.document.active_layer_mut().image.set_pixel(10, 10, red);
        app.canvas = None;

        app.pick_at((10.5, 10.5));
        assert_eq!(
            (
                app.brush_color.r.to_bits(),
                app.brush_color.g.to_bits(),
                app.brush_color.b.to_bits()
            ),
            (1.0f32.to_bits(), 0.0f32.to_bits(), 0.0f32.to_bits()),
            "painted opaque red pixel picked exactly"
        );
        assert!(app.canvas.is_none(), "pick_at must not allocate CPU canvas");

        // Unpainted spot picks exact paper color.
        app.pick_at((200.5, 200.5));
        assert_eq!(
            (
                app.brush_color.r.to_bits(),
                app.brush_color.g.to_bits(),
                app.brush_color.b.to_bits(),
            ),
            (0.2f32.to_bits(), 0.4f32.to_bits(), 0.6f32.to_bits()),
            "unpainted spot picks paper color"
        );
        assert!(app.canvas.is_none());

        // Out of bounds leaves color untouched and canvas still None.
        app.pick_at((app.document.width as f32 + 10.0, 5.0));
        app.pick_at((-1.0, 5.0));
        assert_eq!(
            (
                app.brush_color.r.to_bits(),
                app.brush_color.g.to_bits(),
                app.brush_color.b.to_bits(),
            ),
            (0.2f32.to_bits(), 0.4f32.to_bits(), 0.6f32.to_bits()),
            "out-of-bounds pick_at is a no-op"
        );
        assert!(app.canvas.is_none());
    }

    #[test]
    fn sync_cpu_canvas_mirror_forces_full_recompose_on_first_alloc() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document.paper = None;
        let (w, h) = (app.document.width, app.document.height);
        app.document
            .active_layer_mut()
            .image
            .set_pixel(20, 20, Rgba::rgb(0.9, 0.1, 0.1));
        app.document
            .active_layer_mut()
            .image
            .set_pixel(w - 30, h - 30, Rgba::rgb(0.1, 0.2, 0.9));
        app.canvas = None;
        app.gpu_canvas.cpu_stale = false;
        app.gpu_canvas.cpu_stale_full = false;
        app.gpu_canvas.cpu_stale_rect = None;

        // Mark ONLY a small rect around the first region dirty.
        app.gpu_canvas.mark_rect(DirtyRect {
            min: [18, 18],
            max: [22, 22],
        });
        assert!(app.gpu_canvas.cpu_stale);
        assert!(!app.gpu_canvas.cpu_stale_full);

        app.sync_cpu_canvas_mirror();
        assert!(app.canvas.is_some(), "sync allocates the mirror");
        assert!(!app.gpu_canvas.cpu_stale);
        let expected = app.compute_cpu_projection();
        let got = app.canvas_ref();
        assert!(
            bits_eq(got, &expected),
            "full doc mirror matches projection bit-exact"
        );
        assert_eq!(
            got.get(w - 30, h - 30),
            Rgba::rgb(0.1, 0.2, 0.9),
            "second region recomposited too"
        );
    }

    #[test]
    fn recompose_cpu_mirror_rect_allocates_full_when_none() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document.paper = None;
        let (w, h) = (app.document.width, app.document.height);
        app.document
            .active_layer_mut()
            .image
            .set_pixel(15, 15, Rgba::rgb(0.8, 0.2, 0.3));
        app.document
            .active_layer_mut()
            .image
            .set_pixel(w - 25, h - 40, Rgba::rgb(0.2, 0.8, 0.4));
        app.canvas = None;

        // CPU mode (headless kittest has no GPU compositor enabled).
        assert!(!app.gpu_canvas.is_gpu_enabled());
        app.recompose_display_rect(crita_engine::Rect::new([10, 10], [20, 20]));
        assert!(
            app.canvas.is_some(),
            "recompose_display_rect in CPU mode allocates"
        );
        assert_eq!(
            (app.canvas_ref().width, app.canvas_ref().height),
            (w.max(1), h.max(1))
        );
        let expected = app.compute_cpu_projection();
        assert!(
            bits_eq(app.canvas_ref(), &expected),
            "full document bit-exact after partial request"
        );
    }
}
