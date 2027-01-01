mod dump_tests {
    use super::super::prelude::*;

    fn sample_pixels() -> Vec<[u8; 3]> {
        // 3×2 RGB image with distinct colors.
        vec![
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [10, 20, 30],
            [40, 50, 60],
            [70, 80, 90],
        ]
    }

    #[test]
    fn dumps_round_trip_ppm_and_png() {
        let pixels = sample_pixels();
        let (w, h) = (3usize, 2usize);
        let stem = "crita-test-verify";
        write_dumps(stem, w, h, pixels.iter().copied());

        let dir = dump_dir();
        let ppm = dir.join(format!("{stem}.ppm"));
        let png_path = dir.join(format!("{stem}.png"));

        // PPM: header + exact byte count.
        let bytes = std::fs::read(&ppm).expect("ppm escrito");
        verify_ppm_header(&bytes, w, h).expect("PPM válido");
        // Pixels after the header match the input exactly.
        let offset = bytes.len() - w * h * 3;
        assert_eq!(&bytes[offset..], pixels.concat().as_slice());

        // PNG: decodes back to the same size and pixels.
        let file = std::fs::File::open(&png_path).expect("png escrito");
        let decoder = png::Decoder::new(file);
        let mut reader = decoder.read_info().expect("png info");
        let info = reader.info();
        assert_eq!((info.width as usize, info.height as usize), (w, h));
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buf).expect("png frame");
        assert_eq!(&buf[..frame.buffer_size()], pixels.concat().as_slice());

        let _ = std::fs::remove_file(&ppm);
        let _ = std::fs::remove_file(&png_path);
    }

    #[test]
    fn verify_rejects_truncated_and_wrong_dims() {
        let pixels = sample_pixels();
        let mut bytes = b"P6\n3 2\n255\n".to_vec();
        for p in &pixels {
            bytes.extend_from_slice(p);
        }
        verify_ppm_header(&bytes, 3, 2).expect("válido");

        let mut truncated = bytes.clone();
        truncated.truncate(bytes.len() - 1);
        assert!(
            verify_ppm_header(&truncated, 3, 2).is_err(),
            "truncado deve falhar"
        );
        assert!(
            verify_ppm_header(&bytes, 4, 2).is_err(),
            "dimensão errada deve falhar"
        );
    }
}

mod doc_preset_tests {
    use super::super::prelude::*;

    #[test]
    fn a4_presets_have_the_right_physical_sizes() {
        // A4 = 210×297 mm. px = round(mm / 25.4 * dpi).
        let expect = |dpi: u32| {
            let w = (210.0 / 25.4 * dpi as f64).round() as usize;
            let h = (297.0 / 25.4 * dpi as f64).round() as usize;
            (w, h)
        };
        for p in DocPreset::ALL {
            let (w, h) = p.size();
            let (ew, eh) = expect(p.dpi());
            assert!(
                (w as i64 - ew as i64).abs() <= 1,
                "{} w: {w} vs {ew}",
                p.label()
            );
            assert!(
                (h as i64 - eh as i64).abs() <= 1,
                "{} h: {h} vs {eh}",
                p.label()
            );
            assert!(w < h, "A4 é retrato (w<h): {w}x{h}");
        }
        assert_eq!(DocPreset::A4_300.size(), (2480, 3508));
        assert_eq!(DocPreset::A4_600.size(), (4961, 7016));
    }
}

mod airbrush_app_tests {
    use super::super::prelude::*;

    fn make() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        CritaApp::with_decision(&cc, crate::window::decide())
    }

    /// The exact user scenario: Airbrush on, Override Spacing on, pointer held
    /// still. Drives the real per-frame step (`airbrush_step`) with a forced
    /// dt and asserts the centre accumulates paint from time-based dabs.
    #[test]
    fn airbrush_override_still_pointer_paints_through_app_step() {
        let mut app = make();
        let mut draft = app.tools.brush.clone();
        draft.airbrush.enabled = true;
        draft.airbrush.rate = 50.0;
        draft.airbrush.override_spacing = true;
        // Low flow so the alpha builds up per dab (default opacity 1 saturates
        // on the first dab, which would mask the count).
        draft.opacity = 1.0;
        draft.flow_option.use_curve = false;
        draft.flow_option.strength = 0.1;
        app.tools.set_brush(draft.clone());
        app.brush_editor.opts = app.tools.brush.clone();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;

        app.sync_cpu_canvas_mirror();
        let (cx, cy) = (
            app.canvas_ref().width as f32 / 2.0,
            app.canvas_ref().height as f32 / 2.0,
        );
        app.begin_stroke((cx, cy), 0.0);
        assert!(app.stroke.is_some(), "stroke started");
        let (px, py) = (app.canvas_ref().width / 2, app.canvas_ref().height / 2);
        let a0 = app.canvas_ref().get(px, py).a;

        // ~2 s at 120 Hz, forcing dt = 8 ms per step.
        let ctx = egui::Context::default();
        for _ in 0..240 {
            app.airbrush_clock = Some(Instant::now() - Duration::from_millis(8));
            app.airbrush_step(&ctx);
        }
        let a1 = app.canvas_ref().get(px, py).a;
        assert!(
            a1 > a0 + 0.1,
            "Override + ponteiro parado deve pintar por tempo (a {a0} -> {a1})"
        );
        app.end_stroke(&ctx);
    }

    /// Fast path: with Airbrush off, driving `airbrush_step` never paints.
    #[test]
    fn airbrush_step_is_noop_when_disabled() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.sync_cpu_canvas_mirror();
        let (cx, cy) = (
            app.canvas_ref().width as f32 / 2.0,
            app.canvas_ref().height as f32 / 2.0,
        );
        app.begin_stroke((cx, cy), 0.0);
        let (px, py) = (app.canvas_ref().width / 2, app.canvas_ref().height / 2);
        let a0 = app.canvas_ref().get(px, py).a;
        let ctx = egui::Context::default();
        for _ in 0..120 {
            app.airbrush_clock = Some(Instant::now() - Duration::from_millis(8));
            app.airbrush_step(&ctx);
        }
        assert_eq!(
            app.canvas_ref().get(px, py).a,
            a0,
            "Airbrush off não pinta por tempo"
        );
        app.end_stroke(&ctx);
    }

    /// Live preview: after a stroke is finished, changing the brush re-renders
    /// that same stroke in place with the new parameters — and the result must
    /// equal painting the identical path with the new brush from a clean canvas.
    #[test]
    fn editing_the_brush_rerenders_the_last_stroke_in_place() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        // A wide-ish brush so the size change is obvious, and no stabilization
        // (so replay is a straight `line_to` sequence, deterministic).
        let mut draft = app.tools.brush.clone();
        draft.size = 20.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();

        let ctx = egui::Context::default();
        app.sync_cpu_canvas_mirror();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        // Paint a short horizontal stroke through the centre.
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(app.live_stroke.is_some(), "o traço fica live após terminar");

        // The recorded points, for an independent replay.
        let points = app.live_stroke.as_ref().unwrap().points.clone();

        // Change the brush size and re-render.
        let mut draft = app.tools.brush.clone();
        draft.size = 44.0;
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();
        app.rerender_live_stroke();

        // Reference: paint the same path with the new brush on a clean canvas.
        let mut reference = Image::new(
            app.canvas_ref().width,
            app.canvas_ref().height,
            Rgba::TRANSPARENT,
        );
        let command = StrokeCommand {
            points,
            brush: app.physical_brush_params(),
        };
        command.play_from_brush(&mut reference);

        assert_eq!(
            app.canvas_ref().data,
            reference.data,
            "o live preview deve ser idêntico a repintar o traço com o brush novo"
        );
    }

    /// Regression: live preview after a ColorSmudge stroke must replay through
    /// ColorSmudge (ToolState::build_paint_op), never a hardcoded PixelBrush.
    #[test]
    fn color_smudge_live_preview_replays_with_color_smudge_engine() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 24.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
            krita_engine: true,
            ..crita_brush_engine::ColorSmudgeParams::default()
        });

        app.sync_cpu_canvas_mirror();
        let mut baseline = Image::new(
            app.canvas_ref().width,
            app.canvas_ref().height,
            Rgba::TRANSPARENT,
        );
        baseline.data.clone_from(&app.canvas_ref().data);
        let ctx = egui::Context::default();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(app.live_stroke.is_some());
        let before_recolor = app.canvas_ref().data.clone();

        // Recolour the last stroke via live preview.
        app.brush_color = Srgba::rgb(0.95, 0.15, 0.1);
        app.rerender_live_stroke();
        assert_ne!(
            app.canvas_ref().data,
            before_recolor,
            "recolour deve alterar o traço smudge"
        );

        // Exact expected result: pre-stroke baseline + fresh ColorSmudge op.
        let points = app.live_stroke.as_ref().unwrap().points.clone();
        let mut expected = baseline;
        let cs_op = app.tools.build_paint_op(1.0);
        let cs_cmd = StrokeCommand {
            points: points.clone(),
            brush: app.physical_brush_params(),
        };
        cs_cmd.play(cs_op, &mut expected);
        assert_eq!(
            app.canvas_ref().data,
            expected.data,
            "live preview ColorSmudge deve ser idêntico a repintar com o op ColorSmudge"
        );

        // Sanity: a Pixel replay differs, so the test discriminates the engine.
        let mut pixel_ref = Image::new(
            app.canvas_ref().width,
            app.canvas_ref().height,
            Rgba::TRANSPARENT,
        );
        cs_cmd.play_from_brush(&mut pixel_ref);
        assert_ne!(
            app.canvas_ref().data,
            pixel_ref.data,
            "referência ColorSmudge deve diferir de um replay PixelBrush"
        );
    }

    /// With the "Live Preview" checkbox OFF, changing the brush must leave the
    /// canvas untouched (edits only change the current brush).
    #[test]
    fn live_preview_off_leaves_the_canvas_untouched() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 20.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();

        let ctx = egui::Context::default();
        app.sync_cpu_canvas_mirror();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(app.live_stroke.is_some());
        let painted = app.canvas_ref().data.clone();

        // Disable live preview, change the brush, run the gated step.
        app.brush_editor.live_preview = false;
        let mut draft = app.tools.brush.clone();
        draft.size = 44.0;
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();
        app.maybe_rerender_live_stroke();

        assert_eq!(
            app.canvas_ref().data,
            painted,
            "live preview off não altera o canvas"
        );

        // Turning it back on and running the step re-renders the last stroke.
        app.brush_editor.live_preview = true;
        app.maybe_rerender_live_stroke();
        assert_ne!(
            app.canvas_ref().data,
            painted,
            "live preview on volta a alterar o traço"
        );
    }

    /// Changing the paint colour (colour wheel) re-renders the last stroke with
    /// the new colour — the colour lives in `brush_color`, not `tools.brush`, so
    /// it needs its own change check.
    #[test]
    fn changing_the_color_recolors_the_last_stroke() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 24.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();
        app.brush_editor.live_preview = true; // default is off; this test needs it
        app.brush_color = Srgba::rgb(1.0, 0.0, 0.0); // red stroke

        let ctx = egui::Context::default();
        app.sync_cpu_canvas_mirror();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        app.begin_stroke((cx - 30.0, h / 2.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((cx - 30.0 + i as f32 * 10.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert_eq!(app.live_render_for_color, Some(app.brush_color));

        // Sample a pixel on the stroke: it should be red-dominated.
        let (px, py) = ((cx) as usize, (h / 2.0) as usize);
        let before = app.canvas_ref().get(px, py);

        // Change the colour to blue and run the same per-frame computation the
        // UI hook does (colour_changed ⇒ maybe_rerender).
        app.brush_color = Srgba::rgb(0.0, 0.0, 1.0);
        let color_changed = app
            .live_render_for_color
            .is_some_and(|c| c != app.brush_color);
        assert!(color_changed, "mudança de cor detectada");
        app.maybe_rerender_live_stroke();

        let after = app.canvas_ref().get(px, py);
        assert!(
            before.r > before.b,
            "traço original era vermelho ({before:?})"
        );
        assert!(
            after.b > after.r,
            "após a cor azul, o traço fica azul ({after:?})"
        );
        assert_eq!(app.live_render_for_color, Some(app.brush_color));
    }

    /// A new stroke freezes the previous one: it stays baked into the canvas and
    /// the new stroke becomes the live one.
    #[test]
    fn a_new_stroke_takes_over_the_live_preview() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();

        let ctx = egui::Context::default();
        app.sync_cpu_canvas_mirror();
        let (w, h) = (
            app.canvas_ref().width as f32,
            app.canvas_ref().height as f32,
        );

        app.begin_stroke((w * 0.3, h * 0.3), 0.0);
        app.continue_stroke((w * 0.4, h * 0.4), 16.0);
        app.end_stroke(&ctx);
        let first_points = app.live_stroke.as_ref().unwrap().points.clone();

        app.begin_stroke((w * 0.6, h * 0.6), 32.0);
        app.continue_stroke((w * 0.7, h * 0.7), 48.0);
        app.end_stroke(&ctx);
        let second_points = app.live_stroke.as_ref().unwrap().points.clone();

        assert_ne!(
            first_points, second_points,
            "o novo traço assumiu o papel live"
        );
        // The first stroke is still on the canvas (frozen), so its region is
        // not transparent.
        let fx = (w * 0.3) as usize;
        let fy = (h * 0.3) as usize;
        assert!(
            app.canvas_ref().get(fx, fy).a > 0.0,
            "o traço anterior permanece congelado na canvas"
        );
    }

    /// "Transparent color": with the color panel's no-color toggle on, the brush
    /// erases (destination-out) instead of painting, even though the active
    /// colour is opaque. It must drop the canvas alpha where it passes.
    #[test]
    fn no_color_mode_erases_instead_of_painting() {
        use crita_brush_engine::{Image, Rgba, Surface};
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        let mut draft = app.tools.brush.clone();
        draft.size = 30.0;
        draft.stabilization = Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();

        // Fill the whole active layer opaque red (mirror recomposed below).
        app.sync_cpu_canvas_mirror();
        let (w, h) = (app.canvas_ref().width, app.canvas_ref().height);
        app.document.active_layer_mut().image = crita_brush_engine::SparseImage::from_dense(
            &Image::new(w, h, Rgba::rgb(0.9, 0.1, 0.1)),
        );
        app.recompose_display_full();
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        assert!(app.canvas_ref().get(cx as usize, cy as usize).a > 0.99);

        // Enable transparent color and draw a stroke through the centre.
        app.color_ctx.set_no_color(true);
        app.sync_tools_color();
        assert!(app
            .physical_brush_params()
            .color_dynamics
            .painting_mode
            .is_erase());
        let ctx = egui::Context::default();
        app.begin_stroke((cx - 40.0, cy), 0.0);
        for i in 1..=8 {
            app.continue_stroke((cx - 40.0 + i as f32 * 10.0, cy), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);

        let after = app.canvas_ref().get(cx as usize, cy as usize);
        assert!(
            after.a < 0.05,
            "no-color deve apagar a cobertura: {after:?}"
        );

        // With the toggle back off, the same brush paints again.
        app.color_ctx.set_no_color(false);
        app.sync_tools_color();
        assert!(!app
            .physical_brush_params()
            .color_dynamics
            .painting_mode
            .is_erase());
        app.begin_stroke((cx - 40.0, cy), 100.0);
        for i in 1..=8 {
            app.continue_stroke((cx - 40.0 + i as f32 * 10.0, cy), 100.0 + i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        assert!(
            app.canvas_ref().get(cx as usize, cy as usize).a > 0.5,
            "cor normal volta a pintar"
        );
    }
}

mod doc_command_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{Image, Rgba};

    fn app_small() -> CritaApp {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(220, 180, 300);
        app.canvas = Some(Image::new(220, 180, Rgba::TRANSPARENT));
        app.history.clear();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app
    }

    fn draw_stroke(app: &mut CritaApp, y: f32, color: craft::theme::Srgba) {
        app.brush_color = color;
        let mut draft = app.tools.brush.clone();
        draft.size = 24.0;
        draft.stabilization = crita_brush_engine::Stabilization::off();
        app.tools.set_brush(draft);
        app.brush_editor.opts = app.tools.brush.clone();
        let ctx = eframe::egui::Context::default();
        app.begin_stroke((30.0, y), 0.0);
        for i in 1..=6 {
            app.continue_stroke((30.0 + i as f32 * 20.0, y), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
    }

    #[test]
    fn app_command_save_open_new_round_trip_and_corrupt_open_non_mutating() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("crita_s3_cmd_{}.crita", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut app = app_small();

        draw_stroke(&mut app, 50.0, craft::theme::Srgba::rgb(1.0, 0.0, 0.0));
        app.dispatch(AppCommand::AddLayer);
        draw_stroke(&mut app, 120.0, craft::theme::Srgba::rgb(0.0, 0.2, 1.0));
        assert!(app.doc_io.dirty, "painting marks document dirty");

        // Save via AppCommand::SaveDocument using remembered path (no OS dialog in tests).
        app.doc_io.path = Some(path.clone());
        app.dispatch(AppCommand::SaveDocument);
        assert!(path.exists(), "SaveDocument wrote file via AppCommand");
        assert!(!app.doc_io.dirty, "Save clears dirty flag");
        assert!(app.doc_io.status.is_some());

        let expected_canvas = app.canvas_ref().data.clone();
        let expected_layers = app.document.layers.len();
        let expected_active = app.document.active;

        // Mutate doc further then open saved file via loader path.
        draw_stroke(&mut app, 150.0, craft::theme::Srgba::rgb(0.0, 1.0, 0.0));
        assert!(app.doc_io.dirty);
        app.open_document_from_path(&path);
        assert_eq!(app.document.layers.len(), expected_layers);
        assert_eq!(app.document.active, expected_active);
        assert!(!app.doc_io.dirty);
        assert!(app.history.is_empty(), "open clears undo/redo history");
        assert!(!app.history.can_redo());
        assert_eq!(
            app.canvas_ref().data,
            expected_canvas,
            "display mirror matches reopened document composite"
        );

        // Corrupt file fails without mutating current document or canvas.
        let bad = dir.join(format!("crita_s3_corrupt_{}.crita", std::process::id()));
        std::fs::write(&bad, b"corrupt bytes not a zip").unwrap();
        let before_canvas = app.canvas_ref().data.clone();
        let before_layers = app.document.layers.len();
        app.open_document_from_path(&bad);
        assert_eq!(
            app.canvas_ref().data,
            before_canvas,
            "corrupt open leaves current canvas untouched"
        );
        assert_eq!(app.document.layers.len(), before_layers);
        assert_eq!(app.doc_io.path.as_deref(), Some(path.as_path()));

        // NewDocument clears layers/history/path/dirty and resets canvas to transparent.
        app.dispatch(AppCommand::NewDocument);
        assert_eq!(app.document.layers.len(), 1);
        assert_eq!(app.document.width, app.doc.size().0);
        assert!(app.history.is_empty());
        assert!(app.doc_io.path.is_none());
        assert!(!app.doc_io.dirty);
        assert!(app.canvas_ref().data.iter().all(|p| p.a == 0.0));
        assert_eq!(app.canvas_ref().width, app.document.width);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&bad);
    }
}

mod s4_smoke_tests {
    use crate::app::commands::AppCommand;
    use crate::app::state::{CritaApp, Tool};
    use crita_brush_engine::{Image, Rgba};

    #[test]
    fn s4_headless_paint_save_new_open_round_trip_via_appcommand() {
        let path =
            std::env::temp_dir().join(format!("crita_s4_smoke_{}.crita", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());
        app.document = crita_engine::Document::new(240, 200, 300);
        app.canvas = Some(Image::new(240, 200, Rgba::TRANSPARENT));
        app.history.clear();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;

        // Paint on two layers.
        app.brush_color = craft::theme::Srgba::rgb(0.9, 0.1, 0.1);
        let ctx2 = eframe::egui::Context::default();
        app.begin_stroke((40.0, 60.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((40.0 + i as f32 * 22.0, 60.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx2);
        app.dispatch(AppCommand::AddLayer);
        app.brush_color = craft::theme::Srgba::rgb(0.1, 0.3, 0.95);
        app.begin_stroke((40.0, 140.0), 0.0);
        for i in 1..=6 {
            app.continue_stroke((40.0 + i as f32 * 22.0, 140.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx2);

        app.doc_io.path = Some(path.clone());
        app.dispatch(AppCommand::SaveDocument);
        let expected_pixels = app.canvas_ref().data.clone();
        assert!(app.document.layers.len() == 2);

        // New via AppCommand then Open via AppCommand (explicit path, headless).
        app.dispatch(AppCommand::NewDocument);
        assert_eq!(app.document.layers.len(), 1);
        assert!(app.doc_io.path.is_none());
        app.dispatch(AppCommand::OpenDocumentPath(path.clone()));
        assert_eq!(app.document.layers.len(), 2);
        assert_eq!(app.doc_io.path.as_deref(), Some(path.as_path()));
        assert!(!app.doc_io.dirty);
        assert_eq!(
            app.canvas_ref().data,
            expected_pixels,
            "composite identical after AppCommand round trip"
        );

        let _ = std::fs::remove_file(&path);
    }
}
