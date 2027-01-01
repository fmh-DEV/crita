//! Tests for the app shell.

// Shared imports for the test submodules.
mod prelude {
    pub(crate) use super::verify_ppm_header;
    pub(crate) use crate::app::diagnostics::{canvas_dump_stem, dump_dir, write_dumps};
    pub(crate) use crate::app::state::{CritaApp, DocPreset, Tool};
    pub(crate) use craft::theme::Srgba;
    pub(crate) use crita_brush_engine::Surface as _;
    pub(crate) use crita_brush_engine::{Image, Rgba, Stabilization, StrokeCommand};
    pub(crate) use eframe::egui;
    pub(crate) use std::time::{Duration, Instant};
}

#[cfg(test)]
pub(crate) fn verify_ppm_header(bytes: &[u8], width: usize, height: usize) -> Result<(), String> {
    // Parse the four header tokens, honoring `#` comments like netpbm.
    let mut pos = 0;
    let mut tokens: Vec<&[u8]> = Vec::new();
    let len = bytes.len();
    while tokens.len() < 4 {
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < len && bytes[pos] == b'#' {
            while pos < len && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let start = pos;
        while pos < len && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return Err("header truncado".into());
        }
        tokens.push(&bytes[start..pos]);
    }
    pos += 1; // single whitespace separating the header from the raster
    if tokens[0] != b"P6" {
        return Err(format!("magic não é P6: {:?}", tokens[0]));
    }
    let parse = |t: &[u8]| {
        std::str::from_utf8(t)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
    };
    if parse(tokens[1]) != Some(width) || parse(tokens[2]) != Some(height) {
        return Err(format!(
            "dimensões no header != {width}×{height}: {:?} {:?}",
            tokens[1], tokens[2]
        ));
    }
    if parse(tokens[3]) != Some(255) {
        return Err(format!("maxval != 255: {:?}", tokens[3]));
    }
    let expected = pos + width * height * 3;
    if bytes.len() != expected {
        return Err(format!(
            "tamanho {} != esperado {} (header {pos} + {}×{}×3)",
            bytes.len(),
            expected,
            width,
            height
        ));
    }
    Ok(())
}

#[cfg(test)]
mod dump_tests {
    use super::prelude::*;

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

#[cfg(test)]
mod doc_preset_tests {
    use super::prelude::*;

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

#[cfg(test)]
mod airbrush_app_tests {
    use super::prelude::*;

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

#[cfg(test)]
mod command_tests {
    //! ADR-0026 rule 3: every user action goes through `AppCommand` /
    //! `CritaApp::dispatch` (widgets only build the command).

    use super::prelude::*;
    use crate::app::commands::AppCommand;
    use crate::panels;
    use std::sync::Mutex;

    /// The two dump tests write/read/remove the same canvas dump file; serialize
    /// them so a parallel run never deletes the file another is reading.
    static DUMP_LOCK: Mutex<()> = Mutex::new(());

    fn make() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        CritaApp::with_decision(&cc, crate::window::decide())
    }

    #[test]
    fn set_brush_is_tool_state_and_never_enters_document_undo() {
        let mut app = make();
        assert!(app.history.is_empty());
        let mut draft = app.tools.brush.clone();
        draft.size = 77.0;
        app.tools.set_brush(draft);
        assert_eq!(app.tools.brush.size, 77.0);
        assert!(
            app.history.is_empty(),
            "brush slider changes must not enter Ctrl+Z"
        );

        // Ctrl+Z on an empty document history is a no-op and never reverts brush size.
        app.dispatch(AppCommand::Undo);
        assert_eq!(
            app.tools.brush.size, 77.0,
            "Ctrl+Z does not undo brush sliders"
        );
        app.dispatch(AppCommand::Redo);
        assert_eq!(app.tools.brush.size, 77.0);
    }

    #[test]
    fn clear_canvas_empties_the_doc_and_is_undoable_and_redoable() {
        let mut app = make();
        for y in 10..40 {
            for x in 10..60 {
                app.document
                    .active_layer_mut()
                    .image
                    .set_pixel(x, y, Rgba::rgb(0.0, 0.5, 0.0));
            }
        }
        app.recompose_display_full();
        let painted = app.canvas_ref().data.clone();
        app.dispatch(AppCommand::ClearCanvas);
        assert!(
            app.canvas_ref().data.iter().all(|p| p.a == 0.0),
            "Clear deixa o canvas transparente"
        );
        assert_eq!(
            app.history.applied_len(),
            1,
            "um passo de história para desfazer"
        );
        app.dispatch(AppCommand::Undo);
        assert_eq!(app.canvas_ref().data, painted, "Undo recupera o conteúdo");
        app.dispatch(AppCommand::Redo);
        assert!(
            app.canvas_ref().data.iter().all(|p| p.a == 0.0),
            "Redo volta a limpar o canvas"
        );
    }

    #[test]
    fn colorsmudge_undo_redo_via_commands_is_pixel_exact() {
        let mut app = make();
        app.tool = Tool::Brush;
        app.pressure_sim = 100.0;
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
            krita_engine: true,
            ..crita_brush_engine::ColorSmudgeParams::default()
        });
        app.sync_cpu_canvas_mirror();
        let pristine = app.canvas_ref().data.clone();
        let ctx = egui::Context::default();
        let h = app.canvas_ref().height as f32;
        let cx = app.canvas_ref().width as f32 / 2.0;
        app.begin_stroke((cx - 40.0, h / 2.0), 0.0);
        for i in 1..=5 {
            app.continue_stroke((cx - 40.0 + i as f32 * 15.0, h / 2.0), i as f64 * 16.0);
        }
        app.end_stroke(&ctx);
        let painted = app.canvas_ref().data.clone();
        assert_ne!(painted, pristine);
        assert_eq!(app.history.applied_len(), 1);

        app.dispatch(AppCommand::Undo);
        assert_eq!(
            app.canvas_ref().data,
            pristine,
            "undo smudge restores pre-stroke"
        );
        assert!(app.history.can_redo());

        app.dispatch(AppCommand::Redo);
        assert_eq!(
            app.canvas_ref().data,
            painted,
            "redo smudge restores exact post-stroke pixels without replay"
        );

        // Undo then paint a new stroke drops the redo branch.
        app.dispatch(AppCommand::Undo);
        app.begin_stroke((cx - 40.0, h / 2.0 - 120.0), 0.0);
        app.continue_stroke((cx, h / 2.0 - 120.0), 16.0);
        app.end_stroke(&ctx);
        assert!(!app.history.can_redo(), "new stroke cuts redo branch");
    }

    #[test]
    fn colorsmudge_sliders_reactivate_unchecked_color_rate_gate() {
        use crate::brush_editor::ColorSmudgeDirty;
        use crita_brush_engine::{
            ColorSmudgeCurves, ColorSmudgeParams, Image, PenSample, StrokeSample, StrokeSession,
        };

        let mut app = make();
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.foreground = Rgba::rgb(0.0, 0.0, 1.0);
        let cs = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            smudge_rate: 1.0,
            color_rate: 0.5,
            size: 40.0,
            spacing: 0.1,
            ..Default::default()
        };
        app.tools.colorsmudge = Some(cs);
        let mut curves = ColorSmudgeCurves::default();
        curves.color_rate.is_checked = false;
        app.tools.colorsmudge_curves = Some(Box::new(curves));

        let alpha_px = |app: &CritaApp| -> usize {
            let mut canvas = Image::new(300, 200, Rgba::TRANSPARENT);
            let mut session = StrokeSession::new(
                app.tools.build_paint_op(1.0),
                app.tools.physical_smoothing(1.0),
            );
            session.point(
                &mut canvas,
                StrokeSample::new(PenSample::mouse(60.0, 100.0), 0.0, 0.0),
            );
            session.point(
                &mut canvas,
                StrokeSample::new(PenSample::mouse(240.0, 100.0), 0.0, 200.0),
            );
            session.finish(&mut canvas);
            canvas.data.iter().filter(|p| p.a > 0.01).count()
        };

        assert_eq!(
            alpha_px(&app),
            0,
            "baseline: unchecked ColorRate curve zeroes deposit even with color_rate=0.5"
        );

        // 1) Compact Tool Settings slider commit re-checks the gate.
        let mut edited = cs;
        edited.color_rate = 1.0;
        app.commit_tool_colorsmudge(
            edited,
            ColorSmudgeDirty {
                color_rate: true,
                ..Default::default()
            },
        );
        assert!(
            app.tools
                .colorsmudge_curves
                .as_ref()
                .is_some_and(|c| c.color_rate.is_checked),
            "Tool Settings ColorRate slider must re-check curves.color_rate.is_checked"
        );
        assert!(alpha_px(&app) > 0, "stroke paints blue after gate re-check");

        // 2) Advanced Tool Settings (BrushEditor) slider dirty flags do the same.
        app.tools
            .colorsmudge_curves
            .as_mut()
            .unwrap()
            .color_rate
            .is_checked = false;
        assert_eq!(
            alpha_px(&app),
            0,
            "manual uncheck zeroes again before editor edit"
        );
        app.brush_editor.colorsmudge.color_rate = 1.0;
        app.brush_editor.colorsmudge_dirty = true;
        app.brush_editor.colorsmudge_dirty_flags.color_rate = true;
        app.flush_brush_editor_colorsmudge();
        assert!(
            app.tools
                .colorsmudge_curves
                .as_ref()
                .unwrap()
                .color_rate
                .is_checked
        );
        assert!(!app.brush_editor.colorsmudge_dirty_flags.color_rate);
        assert!(
            alpha_px(&app) > 0,
            "editor slider also paints after gate re-check"
        );

        // 3) Length and Radius flags re-check only their own curve gates.
        app.tools
            .colorsmudge_curves
            .as_mut()
            .unwrap()
            .smudge_rate
            .is_checked = false;
        app.tools
            .colorsmudge_curves
            .as_mut()
            .unwrap()
            .smudge_radius
            .is_checked = false;
        app.reactivate_colorsmudge_gates(ColorSmudgeDirty {
            length: true,
            radius: true,
            color_rate: false,
        });
        let c = app.tools.colorsmudge_curves.as_ref().unwrap();
        assert!(c.smudge_rate.is_checked && c.smudge_radius.is_checked);
    }

    #[test]
    fn colorsmudge_dirty_radius_covers_rotated_predefined_tip() {
        let mut app = make();
        app.tools.engine_id = "colorsmudge".to_owned();
        let mut b = app.tools.brush.clone();
        b.size = 196.0;
        b.brush_type = crita_brush_engine::BrushType::Predefined;
        b.sampled.bitmap = crita_brush_engine::GrayTile::from_u8(196, 124, vec![255u8; 196 * 124]);
        b.tip.angle = std::f32::consts::FRAC_PI_4;
        b.tip.ratio = 1.0;
        b.rotation_option.is_checked = false;
        app.tools.set_brush(b);
        let r = app.dirty_radius();
        // Half-extents (98, 62) at 45°: a*cos + b*sin = 113.14 px > 98 px radius.
        assert!(
            r >= 113.0,
            "rotated non-square tip must not be clipped by dirty radius: got {r}"
        );
    }

    #[test]
    fn tool_group_select_colorsmudge_initializes_paintable_brush_and_keeps_last() {
        use crita_brush_engine::{PenSample, StrokeSample, StrokeSession};
        let mut app = make();
        assert!(app.tools.colorsmudge.is_none());
        app.select_brush_engine("colorsmudge");
        assert_eq!(app.tools.engine_id, "colorsmudge");
        assert!(app.tools.colorsmudge.is_some());

        let paint_px = |app: &CritaApp| {
            let mut cv = Image::new(400, 200, Rgba::TRANSPARENT);
            let mut s = StrokeSession::new(
                app.tools.build_paint_op(1.0),
                app.tools.physical_smoothing(1.0),
            );
            s.point(
                &mut cv,
                StrokeSample::new(PenSample::mouse(60.0, 100.0), 0.0, 0.0),
            );
            s.point(
                &mut cv,
                StrokeSample::new(PenSample::mouse(320.0, 100.0), 0.0, 200.0),
            );
            s.finish(&mut cv);
            cv.data.iter().filter(|p| p.a > 0.01).count()
        };
        assert!(
            paint_px(&app) > 0,
            "initial ColorSmudge brush paints without Apply"
        );

        app.tools.colorsmudge.as_mut().unwrap().color_rate = 0.77;
        app.select_brush_engine("defaultbrush");
        app.select_brush_engine("colorsmudge");
        assert!((app.tools.colorsmudge.unwrap().color_rate - 0.77).abs() < 1e-6);
    }

    #[test]
    fn colorsmudge_strategy_fallback_notice_and_pure_blender_hint() {
        use super::super::tool_settings::{is_pure_blender, strategy_fallback_notice};
        let raw = vec![
            "colorsmudge strategy ColorImage/IMAGESTAMP (KisColorSmudgeStrategyStamp) not ported; using Mask/MaskLegacy fallback".to_owned(),
        ];
        let notice = strategy_fallback_notice(&raw).expect("fallback notice");
        assert!(notice.contains("ColorImage"), "{notice}");
        assert!(strategy_fallback_notice(&["MaskedBrush".to_owned()]).is_none());

        let mut app = make();
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            color_rate: 1.0,
            ..Default::default()
        });
        let mut curves = crita_brush_engine::ColorSmudgeCurves::default();
        curves.color_rate.is_checked = false;
        app.tools.colorsmudge_curves = Some(Box::new(curves));
        assert!(
            is_pure_blender(&app.tools),
            "unchecked ColorRate curve is a pure blender"
        );
        app.commit_tool_colorsmudge(
            app.tools.colorsmudge.unwrap(),
            crate::brush_editor::ColorSmudgeDirty {
                color_rate: true,
                ..Default::default()
            },
        );
        assert!(
            !is_pure_blender(&app.tools),
            "slider edit re-checks gate and clears hint"
        );
    }

    #[test]
    fn cross_engine_refusal_switches_engine_and_applies_preset() {
        let root = std::env::temp_dir().join(format!(
            "crita_cs_switch_test_{}_{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let presets_dir = root.join("paintoppresets");
        std::fs::create_dir_all(&presets_dir).unwrap();
        let xml = r#"<Preset name="CSDummy" paintopid="colorsmudge">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="auto_brush" spacing="0.1"><MaskGenerator type="circle" diameter="20" ratio="1" spikes="2"/></Brush>]]></param>
            <param name="ColorRateValue" type="string">0.6</param>
            <param name="PressureColorRate" type="string">true</param>
        </Preset>"#;
        {
            let file = std::fs::File::create(presets_dir.join("cs_dummy.kpp")).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 4, 4);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[128u8; 16]).unwrap();
        }
        let mut assets = crate::brush_assets::BrushAssets::with_data_dir(
            crita_assets::DataDir::at(root.join("data")),
        );
        assets.scan_external_dir(&presets_dir, "p");
        let entry = assets
            .list(crita_assets::AssetKind::BrushPreset, "", None)
            .into_iter()
            .find(|e| e.paintop_id.as_deref() == Some("colorsmudge"))
            .expect("cs preset indexed");

        let mut app = make();
        app.brush_editor.assets = assets;
        app.tools.engine_id = "defaultbrush".to_owned();
        let mut apply = crate::asset_manager::AssetApply::None;
        crate::asset_manager::apply_asset(
            &entry.id,
            &mut app.brush_editor.assets,
            &mut app.asset_manager,
            &mut apply,
            "defaultbrush",
        );
        assert!(
            app.asset_manager.preset_to_apply.is_none(),
            "cross-engine refused"
        );

        // Button path: request switch for the refused preset, then app consumes it.
        app.asset_manager.request_engine_switch_for_mismatch();
        app.take_pending_engine_switch();
        assert_eq!(
            app.tools.engine_id, "colorsmudge",
            "switched to preset engine"
        );
        assert!(
            app.asset_manager.preset_to_apply.is_some(),
            "preset now applied"
        );
        assert!(
            app.asset_manager.take_engine_switch_request().is_none(),
            "request consumed once"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn asset_manager_gradient_binds_to_brush_and_presets_stay_untouched() {
        let mut root = std::env::temp_dir();
        root.push(format!("crita_app_grad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let gdir = root.join("gradients");
        std::fs::create_dir_all(&gdir).unwrap();
        std::fs::write(
            gdir.join("grad_one.ggr"),
            b"GIMP Gradient\nName: One\n1\n0.0 0.3 1.0 0.1 0.2 0.9 1.0 0.8 0.1 0.3 1.0 0 0 0 0\n",
        )
        .unwrap();
        let mut assets = crate::brush_assets::BrushAssets::with_data_dir(
            crita_assets::DataDir::at(root.join("data")),
        );
        assets.scan_external_dir(&gdir, "g");
        let entry = assets
            .list(crita_assets::AssetKind::Gradient, "", None)
            .into_iter()
            .next()
            .expect("indexed gradient");

        let mut app = make();
        assert!(
            app.tools.brush.gradient.is_none(),
            "fresh brush has no gradient"
        );
        app.brush_editor.assets = assets;
        let mut apply = crate::asset_manager::AssetApply::None;
        crate::asset_manager::apply_asset(
            &entry.id,
            &mut app.brush_editor.assets,
            &mut app.asset_manager,
            &mut apply,
            "defaultbrush",
        );
        assert!(matches!(
            apply,
            crate::asset_manager::AssetApply::Applied { .. }
        ));
        app.apply_asset_to_brush(&entry.id);
        let grad = app
            .brush_editor
            .opts
            .gradient
            .clone()
            .expect("gradient bound on draft");
        assert!(grad.stops.len() == 3);
        // Dock end-of-frame commit (`set_brush`).
        app.tools.set_brush(app.brush_editor.opts.clone());
        assert_eq!(app.tools.brush.gradient.as_ref(), Some(&grad));
        assert!(app.tools.physical_brush_params(1.0).gradient.is_some());

        // Applying a preset (which carries `gradient: None` from `.kpp`) replaces
        // the draft gradient rather than leaking the previous selection.
        app.brush_editor.opts = crita_brush_engine::PixelBrushParams::default();
        app.tools.set_brush(app.brush_editor.opts.clone());
        assert!(app.tools.brush.gradient.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn current_brush_attaches_canvas_projection_only_when_overlay_mode_on() {
        use crate::app::commands::AppCommand;
        use crita_brush_engine::{Image, Rgba};
        let mut app = make();
        app.tools.engine_id = "colorsmudge".to_owned();
        let cs = crita_brush_engine::ColorSmudgeParams {
            krita_engine: true,
            overlay_mode: true,
            mode: crita_brush_engine::SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.9,
            color_rate: 0.0,
            opacity: 1.0,
            ..crita_brush_engine::ColorSmudgeParams::default()
        };
        app.tools.colorsmudge = Some(cs);

        // Bottom layer painted solid red; fresh top layer active and transparent.
        let bottom_id = app.document.layers[0].id;
        app.dispatch(AppCommand::AddLayer);
        let top_id = app.document.active;
        assert_ne!(bottom_id, top_id);
        let bidx = app.document.layer_index(bottom_id).unwrap();
        for y in 0..320 {
            for x in 0..320 {
                app.document.layers[bidx]
                    .image
                    .set_pixel(x, y, Rgba::rgb(0.9, 0.1, 0.05));
            }
        }
        let tidx = app.document.layer_index(top_id).unwrap();
        app.document.layers[tidx].image.clear();
        // Stale display mirror must not matter: provider snapshots layers directly.
        app.gpu_canvas.cpu_stale = true;

        assert!(app.overlay_projection_provider_for(&app.tools).is_some());
        let mut off_cs = cs;
        off_cs.overlay_mode = false;
        app.tools.colorsmudge = Some(off_cs);
        assert!(
            app.overlay_projection_provider_for(&app.tools).is_none(),
            "no projection provider when overlay_mode is false"
        );

        app.tools.colorsmudge = Some(cs);
        let mut op = app.current_brush();
        app.sync_cpu_canvas_mirror();
        let mut target = Image::new(
            app.canvas_ref().width,
            app.canvas_ref().height,
            Rgba::TRANSPARENT,
        );
        op.line_to(
            &mut target,
            &crita_brush_engine::PenSample::mouse(60.0, 60.0),
        );
        op.line_to(
            &mut target,
            &crita_brush_engine::PenSample::mouse(110.0, 60.0),
        );
        assert!(
            target.data.iter().any(|p| p.a > 0.01 && p.r > p.b * 1.5),
            "projection from bottom layer red reaches ColorSmudgeBrush"
        );
    }

    #[test]
    fn overlay_provider_matches_snapshot_and_is_frozen_against_layer_edits() {
        use crita_brush_engine::OverlayProjectionProvider;
        use crita_engine::LayerBlendMode;
        let mut app = make();
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
            krita_engine: true,
            overlay_mode: true,
            ..crita_brush_engine::ColorSmudgeParams::default()
        });

        for (i, layer) in app.document.layers.iter_mut().enumerate() {
            for y in 0..320usize {
                for x in 0..320usize {
                    if (x + y + i) % 3 != 0 {
                        layer.image.set_pixel(
                            x,
                            y,
                            Rgba::rgb(
                                ((x * 7 + i * 40) % 255) as f32 / 255.0,
                                ((y * 11 + i * 30) % 255) as f32 / 255.0,
                                0.45,
                            ),
                        );
                    }
                }
            }
        }
        let _ = app.tools.build_paint_op(1.0); // tools state only
        let _ = &app.tools;

        let blends = [
            LayerBlendMode::Normal,
            LayerBlendMode::Multiply,
            LayerBlendMode::Overlay,
            LayerBlendMode::Screen,
        ];
        let tints = [None, Some(Rgba::WHITE), Some(Rgba::rgb(0.85, 0.75, 0.55))];
        let rects = [
            (0usize, 0usize, 128usize, 128usize),
            (13usize, 29usize, 301usize, 277usize),
            (100usize, 120usize, 290usize, 310usize),
        ];
        let mut first_provider = None;
        for (bi, blend) in blends.iter().enumerate() {
            for (li, layer) in app.document.layers.iter_mut().enumerate() {
                layer.blend_mode = blends[(bi + li) % blends.len()];
            }
            for paper in tints {
                app.document.paper = paper;
                app.gpu_canvas.cpu_stale = true;
                let provider = app
                    .overlay_projection_provider_for(&app.tools)
                    .expect("overlay provider attached");
                let snap = app
                    .overlay_projection_snapshot_for(&app.tools)
                    .expect("snapshot oracle attached");
                for &(x0, y0, x1, y1) in &rects {
                    let mut dst = vec![Rgba::BLACK; (x1 - x0) * (y1 - y0)];
                    provider.render_rect(x0, y0, x1, y1, &mut dst);
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let got = dst[(y - y0) * (x1 - x0) + (x - x0)];
                            let want = snap.data[y * snap.width + x];
                            assert!(
                                got.r.to_bits() == want.r.to_bits()
                                    && got.g.to_bits() == want.g.to_bits()
                                    && got.b.to_bits() == want.b.to_bits()
                                    && got.a.to_bits() == want.a.to_bits(),
                                "provider vs snapshot mismatch at ({x},{y}) paper={paper:?} blend={blend:?}"
                            );
                        }
                    }
                }
                if first_provider.is_none() {
                    first_provider = Some(provider);
                }
            }
        }

        // Freeze check: editing layers/paper after provider creation never mutates
        // the pre-stroke projection seen by that provider.
        let provider = first_provider.unwrap();
        let (x0, y0, x1, y1) = rects[1];
        let mut frozen_before = vec![Rgba::BLACK; (x1 - x0) * (y1 - y0)];
        provider.render_rect(x0, y0, x1, y1, &mut frozen_before);

        for layer in app.document.layers.iter_mut() {
            layer.image.clear();
        }
        app.document.paper = None;
        for layer in app.document.layers.iter_mut() {
            layer.image.set_pixel(150, 150, Rgba::rgb(0.1, 0.2, 0.9));
        }
        let mut frozen_after = vec![Rgba::BLACK; (x1 - x0) * (y1 - y0)];
        provider.render_rect(x0, y0, x1, y1, &mut frozen_after);
        assert_eq!(
            frozen_before, frozen_after,
            "CoW provider must stay frozen against subsequent layer edits"
        );

        app.gpu_canvas.cpu_stale = true;
        let fresh_provider = app.overlay_projection_provider_for(&app.tools).unwrap();
        let mut fresh_rect = vec![Rgba::BLACK; (x1 - x0) * (y1 - y0)];
        fresh_provider.render_rect(x0, y0, x1, y1, &mut fresh_rect);
        assert_ne!(
            frozen_before, fresh_rect,
            "sanity: fresh provider reflects the post-edit cleared layers"
        );
        // Keep OverlayProjectionProvider import used via trait objects above.
        let _: &dyn OverlayProjectionProvider = provider.as_ref();
    }

    #[test]
    fn select_tool_sets_the_active_tool() {
        let mut app = make();
        assert_eq!(app.tool, Tool::Brush);
        for tool in [Tool::Eyedropper, Tool::Eraser, Tool::Brush] {
            app.dispatch(AppCommand::SelectTool(tool));
            assert_eq!(app.tool, tool, "{tool:?} selecionada");
        }
    }

    #[test]
    fn toggle_panel_opens_closes_and_never_touches_the_canvas() {
        let mut app = make();
        let has = |app: &CritaApp, id: &str| app.dock.layout().contains(&id.to_string());
        // The brush editor is part of the default layout: one toggle closes it.
        assert!(has(&app, panels::BRUSH_EDITOR));
        app.dispatch(AppCommand::TogglePanel(panels::BRUSH_EDITOR.to_string()));
        assert!(!has(&app, panels::BRUSH_EDITOR), "fecha ao alternar");
        app.dispatch(AppCommand::TogglePanel(panels::BRUSH_EDITOR.to_string()));
        assert!(has(&app, panels::BRUSH_EDITOR), "abre ao alternar de novo");
        // The canvas is protected: a toggle is a no-op.
        assert!(has(&app, panels::CANVAS));
        app.dispatch(AppCommand::TogglePanel(panels::CANVAS.to_string()));
        assert!(has(&app, panels::CANVAS), "canvas nunca fecha");
    }

    #[test]
    fn save_diagnostic_dump_writes_the_canvas_file() {
        let _guard = DUMP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = make();
        let stem = canvas_dump_stem();
        let path = dump_dir().join(format!("{stem}.ppm"));
        let _ = std::fs::remove_file(&path);
        app.dispatch(AppCommand::SaveDiagnosticDump);
        let bytes = std::fs::read(&path).expect("dump do canvas escrito");
        verify_ppm_header(&bytes, app.canvas_ref().width, app.canvas_ref().height)
            .expect("PPM válido");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(dump_dir().join(format!("{stem}.png")));
    }

    #[test]
    fn save_diagnostic_dump_flags_the_window_screenshot_and_flushes_once() {
        // The command writes the canvas at once and flags the window screenshot,
        // which only `App::ui` can take (it needs the egui context). The flag is
        // set by `dispatch` (no context) and cleared when the frame flushes it.
        let _guard = DUMP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = make();
        assert!(!app.pending_window_dump);
        app.dispatch(AppCommand::SaveDiagnosticDump);
        assert!(
            app.pending_window_dump,
            "o comando marca o screenshot da janela"
        );
        // Flushing clears it (the screenshot request goes to the context).
        let ctx = egui::Context::default();
        app.flush_pending_window_dump(&ctx);
        assert!(!app.pending_window_dump, "processado no frame e limpo");
        // A second flush is a no-op.
        app.flush_pending_window_dump(&ctx);
        assert!(!app.pending_window_dump);
        let stem = canvas_dump_stem();
        let _ = std::fs::remove_file(dump_dir().join(format!("{stem}.ppm")));
        let _ = std::fs::remove_file(dump_dir().join(format!("{stem}.png")));
    }

    fn overlay_tools(app: &mut CritaApp) {
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
            krita_engine: true,
            overlay_mode: true,
            mode: crita_brush_engine::SmudgeMode::Smearing,
            ..crita_brush_engine::ColorSmudgeParams::default()
        });
    }

    #[test]
    fn overlay_snapshot_parity_between_stale_and_warm_mirror() {
        use crita_engine::LayerBlendMode;
        let mut app = make();
        app.document = crita_engine::Document::new(8, 8, 72);
        app.canvas = Some(Image::new(8, 8, Rgba::TRANSPARENT));
        app.history.clear();
        app.dispatch(AppCommand::AddLayer);
        overlay_tools(&mut app);

        for ix in 0..8 {
            for iy in 0..8 {
                let p = if (ix + iy) % 2 == 0 {
                    Rgba {
                        r: 0.25,
                        g: 0.5,
                        b: 0.75,
                        a: 0.5,
                    }
                } else {
                    Rgba {
                        r: 0.5,
                        g: 0.25,
                        b: 1.0,
                        a: 1.0,
                    }
                };
                app.document.layers[0].image.set_pixel(ix, iy, p);
                if ix % 4 == 0 {
                    app.document.layers[1].image.set_pixel(
                        ix,
                        iy,
                        Rgba {
                            r: 0.125,
                            g: 0.5,
                            b: 0.25,
                            a: 1.0,
                        },
                    );
                }
            }
        }

        let tint = Rgba {
            r: 0.5,
            g: 0.75,
            b: 1.0,
            a: 1.0,
        };
        fn check_parity(app: &mut CritaApp, paper: Option<Rgba>, label: &str) {
            app.document.paper = paper;
            app.gpu_canvas.cpu_stale = true;
            app.gpu_canvas.cpu_stale_full = true;
            let stale = app
                .overlay_projection_snapshot_for(&app.tools)
                .expect("overlay mode snapshot");
            assert!(app.gpu_canvas.cpu_stale);
            app.sync_cpu_canvas_mirror();
            assert!(!app.gpu_canvas.cpu_stale);
            let warm = app
                .overlay_projection_snapshot_for(&app.tools)
                .expect("overlay mode snapshot");
            assert_eq!(
                stale.data, warm.data,
                "{label}: paper={paper:?} must match on stale and warm paths"
            );
        }

        for (paper, bottom_blend) in [
            (Some(Rgba::WHITE), LayerBlendMode::Normal),
            (Some(Rgba::WHITE), LayerBlendMode::Multiply),
            (None, LayerBlendMode::Normal),
            (Some(Rgba::WHITE), LayerBlendMode::Overlay),
            (Some(tint), LayerBlendMode::Multiply),
        ] {
            app.document.layers[0].blend_mode = bottom_blend;
            app.document.layers[1].blend_mode = LayerBlendMode::Normal;
            check_parity(&mut app, paper, "first pass");
        }

        for (paper, top_blend) in [
            (Some(Rgba::WHITE), LayerBlendMode::Overlay),
            (Some(Rgba::WHITE), LayerBlendMode::Screen),
            (Some(tint), LayerBlendMode::Multiply),
        ] {
            for ix in 0..8 {
                for iy in 0..8 {
                    app.document.layers[0].image.set_pixel(
                        ix,
                        iy,
                        match ix % 3 {
                            0 => Rgba::TRANSPARENT,
                            1 => Rgba {
                                r: 0.25,
                                g: 0.5,
                                b: 0.75,
                                a: 0.5,
                            },
                            _ => Rgba {
                                r: 0.75,
                                g: 0.25,
                                b: 0.5,
                                a: 0.75,
                            },
                        },
                    );
                    app.document.layers[1].image.set_pixel(
                        ix,
                        iy,
                        Rgba {
                            r: 0.5,
                            g: 0.75,
                            b: 0.25,
                            a: if iy % 2 == 0 { 0.5 } else { 1.0 },
                        },
                    );
                }
            }
            app.document.layers[0].blend_mode = LayerBlendMode::Normal;
            app.document.layers[1].blend_mode = top_blend;
            check_parity(
                &mut app,
                paper,
                &format!("bottom Normal + upper {top_blend:?} over paper"),
            );
        }
    }

    #[test]
    fn set_paper_command_is_undoable_and_redoable() {
        let mut app = make();
        app.document = crita_engine::Document::new(8, 8, 72);
        app.canvas = Some(Image::new(8, 8, Rgba::TRANSPARENT));
        app.history.clear();
        assert_eq!(app.document.paper, Some(Rgba::WHITE));
        app.doc_io.dirty = false;

        app.dispatch(AppCommand::SetPaper(None));
        assert_eq!(app.document.paper, None);
        assert!(app.doc_io.dirty);
        assert!(app.history.can_undo());

        app.dispatch(AppCommand::Undo);
        assert_eq!(app.document.paper, Some(Rgba::WHITE));
        app.dispatch(AppCommand::Redo);
        assert_eq!(app.document.paper, None);

        app.dispatch(AppCommand::SetPaper(None));
        app.dispatch(AppCommand::Undo);
        assert_eq!(
            app.document.paper,
            Some(Rgba::WHITE),
            "dispatching the current paper value is a no-op and adds no history entry"
        );

        let mut edit = crita_engine::LayerTreeEdit::SetPaper {
            before: None,
            after: Some(Rgba::WHITE),
        };
        let mut doc = crita_engine::Document::new(4, 4, 72);
        doc.paper = None;
        edit.apply(&mut doc);
        assert_eq!(doc.paper, Some(Rgba::WHITE));
        edit.revert(&mut doc);
        assert_eq!(doc.paper, None);
    }

    #[test]
    fn pick_at_transparent_paper_picks_pure_color_and_skips_clear_pixels() {
        let mut app = make();
        app.document = crita_engine::Document::new(8, 8, 72);
        app.canvas = Some(Image::new(8, 8, Rgba::TRANSPARENT));
        app.document.paper = None;
        let semi = Rgba {
            r: 0.2,
            g: 0.6,
            b: 0.4,
            a: 0.5,
        };
        app.document.active_layer_mut().image.set_pixel(5, 3, semi);

        for stale in [true, false] {
            app.gpu_canvas.cpu_stale = stale;
            app.gpu_canvas.cpu_stale_full = stale;
            if !stale {
                app.recompose_display_full();
                assert!(!app.gpu_canvas.cpu_stale);
            }
            let sentinel = Srgba {
                r: 0.11,
                g: 0.22,
                b: 0.33,
                a: 1.0,
            };
            app.brush_color = sentinel;
            app.pick_at((2.5, 3.5));
            assert_eq!(app.brush_color.r.to_bits(), sentinel.r.to_bits());
            assert_eq!(app.brush_color.g.to_bits(), sentinel.g.to_bits());
            assert_eq!(app.brush_color.b.to_bits(), sentinel.b.to_bits());

            app.pick_at((5.5, 3.5));
            assert_eq!(app.brush_color.r.to_bits(), semi.r.to_bits());
            assert_eq!(app.brush_color.g.to_bits(), semi.g.to_bits());
            assert_eq!(app.brush_color.b.to_bits(), semi.b.to_bits());
            assert_eq!(app.brush_color.a.to_bits(), 1.0f32.to_bits());
            if stale {
                assert!(app.gpu_canvas.cpu_stale, "pick_at must not clear cpu_stale");
            }
        }
    }
}

#[cfg(test)]
mod tool_palette_tests {
    //! `tools_panel` (ADR-0026 rule 1 press-time + rule 5 frame-responsive):
    //! named craft-icon tool controls, press-time tool switching through
    //! `AppCommand::SelectTool`, and tile geometry across panel shapes.

    use super::prelude::*;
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

#[cfg(test)]
mod incremental_undo_tests {
    use super::prelude::*;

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

mod craft_choice_tests {
    //! `tool_settings_panel` mirrors switched to `craft::ui::choice` (ADR-0018
    //! craft-first): the check boxes are craft components, so the harness
    //! installs the craft runtime and the real presses drive them.

    use super::prelude::*;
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
mod stroke_coalesce_tests {
    use super::prelude::*;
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

#[cfg(test)]
mod a4_pipeline_bench {
    use crate::app::state::CritaApp;
    use crate::canvas::CanvasSource;
    use craft::ui::canvas::{PixelRect as CraftPixelRect, RasterSource};
    use crita_brush_engine::{
        BrushApplication, BrushType, ColorMixMode, ColorSmudgeBrush, ColorSmudgeParams, GrayTile,
        Image, Rgba, RgbaTile, SampledTip, SmudgeMode, SparseImage, TipKind,
    };
    use crita_engine::{Document, LayerBlendMode, LayerMeta};
    use eframe::{egui, wgpu};
    use std::hint::black_box;
    use std::sync::Arc;
    use std::time::Instant;

    const W: usize = 2480;
    const H: usize = 3508;
    const TIMED_DABS: usize = 20;

    fn median3_of(mut run_once: impl FnMut() -> f64) -> f64 {
        let _ = run_once();
        let mut v = [run_once(), run_once(), run_once()];
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[1]
    }

    fn make_headless_app() -> CritaApp {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = CritaApp::with_decision(&cc, crate::window::decide());

        let mut doc = Document::new(W, H, 300);
        let blend_modes = [
            LayerBlendMode::Normal,
            LayerBlendMode::Multiply,
            LayerBlendMode::Screen,
            LayerBlendMode::Normal,
            LayerBlendMode::Normal,
        ];
        let opacities = [1.0f32, 0.85, 0.75, 0.9, 0.95];
        let fills = [
            Rgba {
                r: 0.96,
                g: 0.95,
                b: 0.92,
                a: 1.0,
            },
            Rgba {
                r: 0.72,
                g: 0.22,
                b: 0.18,
                a: 0.85,
            },
            Rgba {
                r: 0.16,
                g: 0.42,
                b: 0.78,
                a: 0.65,
            },
            Rgba {
                r: 0.88,
                g: 0.62,
                b: 0.14,
                a: 0.75,
            },
            Rgba {
                r: 0.55,
                g: 0.35,
                b: 0.62,
                a: 0.8,
            },
        ];
        for i in 1..5 {
            let id = doc.allocate_layer_id();
            let meta = LayerMeta {
                id,
                name: format!("Bench Layer {i}"),
                visible: true,
                opacity: opacities[i],
                blend_mode: blend_modes[i],
                locked: false,
            };
            let mut layer = meta.to_layer(W, H);
            fill_layer_varied(&mut layer.image, fills[i], i);
            doc.layers.push(layer);
        }
        doc.layers[0].opacity = opacities[0];
        doc.layers[0].blend_mode = blend_modes[0];
        fill_layer_varied(&mut doc.layers[0].image, fills[0], 0);
        let top_id = doc.layers[4].id;
        doc.active = top_id;
        app.document = doc;
        app.canvas = Some(Image::new(W, H, Rgba::TRANSPARENT));
        app.history.clear();
        app.recompose_display_full();
        app
    }

    fn fill_layer_varied(img: &mut SparseImage, base: Rgba, seed: usize) {
        let mut dense = Image::new(img.width(), img.height(), Rgba::TRANSPARENT);
        fill_layer_varied_dense(&mut dense, base, seed);
        *img = SparseImage::from_dense(&dense);
    }

    fn fill_layer_varied_dense(img: &mut Image, base: Rgba, seed: usize) {
        const PIGMENTS: [[f32; 3]; 8] = [
            [0.96, 0.80, 0.04],
            [0.04, 0.16, 0.86],
            [0.88, 0.08, 0.06],
            [0.05, 0.64, 0.24],
            [0.05, 0.72, 0.80],
            [0.78, 0.10, 0.62],
            [0.97, 0.97, 0.97],
            [0.95, 0.42, 0.05],
        ];
        let w = img.width;
        let h = img.height;
        for y in 0..h {
            for x in 0..w {
                let band = (x / 150 + y / 210 + seed * 3) % PIGMENTS.len();
                let c = PIGMENTS[band];
                let jitter = ((y * 31 + x * 17 + seed * 13) % 17) as f32 / 17.0 * 0.1 - 0.05;
                let alpha = (0.75 + 0.25 * ((x / 97 + y / 89) % 2) as f32)
                    * (0.85 + 0.03 * seed as f32).min(1.0);
                img.data[y * w + x] = Rgba {
                    r: (c[0] + jitter).clamp(0.0, 1.0),
                    g: (c[1] - jitter).clamp(0.0, 1.0),
                    b: (c[2] + jitter * 0.5).clamp(0.0, 1.0),
                    a: if seed == 0 { base.a } else { alpha.min(1.0) },
                };
            }
        }
    }

    fn bench_sampled(app_kind: BrushApplication, gray_rgb: bool) -> SampledTip {
        let (tw, th) = (128u32, 128u32);
        let cx = (tw as f32 - 1.0) * 0.5;
        let cy = (th as f32 - 1.0) * 0.5;
        let rad = tw.min(th) as f32 * 0.5;
        let alpha_at = |x: u32, y: u32| {
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt() / rad;
            (1.0 - (d * 1.05 - 0.85).max(0.0) / 0.25).clamp(0.0, 1.0)
        };
        let bitmap = GrayTile::from_fn(tw, th, alpha_at);
        let mut rgba = Vec::with_capacity((tw * th * 4) as usize);
        for y in 0..th {
            for x in 0..tw {
                let t = x as f32 / (tw - 1) as f32;
                let r = (0.15 + 0.8 * t) * 255.0;
                let g = (0.25 + 0.45 * (1.0 - t)) * 255.0;
                let b = (0.85 - 0.65 * t) * 255.0;
                let a = alpha_at(x, y) * 255.0;
                if gray_rgb {
                    let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) as u8;
                    rgba.extend_from_slice(&[lum, lum, lum, a as u8]);
                } else {
                    rgba.extend_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
                }
            }
        }
        SampledTip {
            bitmap,
            color_bitmap: Some(RgbaTile {
                width: tw,
                height: th,
                data: Arc::from(rgba),
            }),
            kind: TipKind::Image,
            application: app_kind,
            auto_midpoint: false,
            midpoint: 127,
            ..SampledTip::default()
        }
    }

    struct EngineCase {
        label: &'static str,
        app_kind: BrushApplication,
        mix: ColorMixMode,
        overlay: bool,
    }

    fn configure_case(app: &mut CritaApp, case: &EngineCase) {
        let mut cs = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.7,
            color_rate: 0.6,
            smudge_radius: 1.0,
            opacity: 1.0,
            color_mix_mode: case.mix,
            overlay_mode: case.overlay,
            color: Rgba::rgb(0.95, 0.42, 0.05),
            ..ColorSmudgeParams::default()
        };
        let mut brush = app.tools.brush.clone();
        brush.size = 240.0;
        brush.opacity = 1.0;
        brush.spacing = 0.25;
        brush.size_option.is_checked = false;
        brush.color_mix_mode = case.mix;
        brush.color = cs.color;
        brush.brush_type = BrushType::Predefined;
        brush.sampled = bench_sampled(
            case.app_kind,
            case.app_kind == BrushApplication::LightnessMap,
        );
        brush.sampled.application = case.app_kind;
        cs.size = brush.size;
        cs.opacity = brush.opacity;
        cs.spacing = brush.spacing;
        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.set_brush(brush);
        app.tools.colorsmudge = Some(cs);
        app.tools.transparent_erase = false;
        app.tool = crate::app::state::Tool::Brush;
    }

    struct TimedOverlayProvider {
        inner: Arc<dyn crita_brush_engine::OverlayProjectionProvider>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        sum_ns: Arc<std::sync::atomic::AtomicU64>,
    }

    impl crita_brush_engine::OverlayProjectionProvider for TimedOverlayProvider {
        fn width(&self) -> usize {
            self.inner.width()
        }
        fn height(&self) -> usize {
            self.inner.height()
        }
        fn render_rect(&self, x0: usize, y0: usize, x1: usize, y1: usize, dst: &mut [Rgba]) {
            use std::sync::atomic::Ordering;
            self.calls.fetch_add(1, Ordering::SeqCst);
            let t0 = Instant::now();
            self.inner.render_rect(x0, y0, x1, y1, dst);
            self.sum_ns
                .fetch_add(t0.elapsed().as_nanos() as u64, Ordering::SeqCst);
        }
    }

    fn build_timed_overlay_brush(
        app: &CritaApp,
        inner: Arc<dyn crita_brush_engine::OverlayProjectionProvider>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        sum_ns: Arc<std::sync::atomic::AtomicU64>,
    ) -> ColorSmudgeBrush {
        let phys = app.tools.physical_brush_params(1.0);
        let cs = app.tools.colorsmudge.unwrap_or_default();
        ColorSmudgeBrush::new(cs)
            .with_base(Box::new(phys))
            .with_overlay_provider(Arc::new(TimedOverlayProvider {
                inner,
                calls,
                sum_ns,
            }))
    }

    fn build_case_brush(app: &mut CritaApp) -> ColorSmudgeBrush {
        let phys = app.tools.physical_brush_params(1.0);
        let cs = app.tools.colorsmudge.unwrap_or_default();
        let mut b = ColorSmudgeBrush::new(cs).with_base(Box::new(phys));
        if cs.overlay_mode {
            if let Some(prov) = app.overlay_projection_provider_for(&app.tools) {
                b = b.with_overlay_provider(prov);
            }
        }
        b
    }

    struct TimedStroke {
        engine_ms: f64,
        writeback_ms: f64,
        changed: usize,
        bbox: String,
    }

    fn run_timed_stroke(app: &mut CritaApp, baseline_active: &SparseImage) -> TimedStroke {
        app.document.active_layer_mut().image = baseline_active.clone_cow();
        app.recompose_display_rect(crita_engine::Rect {
            min: [470, 770],
            max: [2820, 3120],
        });
        let mut brush = build_case_brush(app);
        let x0 = 600.0;
        let y0 = 900.0;
        let dx = 110.0;
        let dy = 110.0;
        // Native dense staging buffer, same materialize -> paint -> write_region
        // staging pattern used by `CritaApp::begin_stroke`/`continue_stroke`.
        let mut layer_img = app.document.active_layer().image.to_dense();
        brush.dab(&mut layer_img, x0 - dx, y0 - dy, 1.0);
        let t0 = Instant::now();
        for i in 0..TIMED_DABS {
            let x = x0 + i as f32 * dx;
            let y = y0 + i as f32 * dy;
            brush.dab(&mut layer_img, x, y, 1.0);
        }
        let engine_ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(&layer_img.data[0]);
        let t_wb = Instant::now();
        app.document.active_layer_mut().image.write_region(
            0,
            0,
            W as i32 - 1,
            H as i32 - 1,
            &layer_img,
        );
        let writeback_ms = t_wb.elapsed().as_secs_f64() * 1000.0;

        let baseline_dense = baseline_active.to_dense();
        let mut changed = 0usize;
        let (mut x0b, mut y0b, mut x1b, mut y1b) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for y in 700..3250 {
            for x in 400..2900 {
                let i = y * W + x;
                let a = layer_img.data[i];
                let b = baseline_dense.data[i];
                if (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs() > 1e-4 {
                    changed += 1;
                    x0b = x0b.min(x);
                    y0b = y0b.min(y);
                    x1b = x1b.max(x);
                    y1b = y1b.max(y);
                }
            }
        }
        let bbox = if changed > 0 {
            format!("{}x{}", x1b - x0b + 1, y1b - y0b + 1)
        } else {
            "0x0".to_owned()
        };
        TimedStroke {
            engine_ms,
            writeback_ms,
            changed,
            bbox,
        }
    }

    fn block_on_fut<F: std::future::Future>(fut: F) -> F::Output {
        struct ThreadWake(std::thread::Thread);
        impl std::task::Wake for ThreadWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::task::Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut cx = std::task::Context::from_waker(&waker);
        let mut fut = std::pin::pin!(fut);
        loop {
            match fut.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(v) => return v,
                std::task::Poll::Pending => std::thread::park(),
            }
        }
    }

    fn init_bench_gpu() -> Option<(eframe::wgpu::Device, eframe::wgpu::Queue)> {
        use eframe::wgpu;
        let instance = wgpu::Instance::default();
        let adapter = match block_on_fut(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })) {
            Ok(a) => a,
            Err(_) => return None,
        };
        let desc = wgpu::DeviceDescriptor {
            label: Some("crita-a4-bench-wgpu"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            ..Default::default()
        };
        block_on_fut(adapter.request_device(&desc)).ok()
    }

    #[test]
    #[ignore]
    fn a4_pipeline_bench() {
        let mut app = make_headless_app();
        let baseline_active = app.document.active_layer().image.clone_cow();

        println!(
            "=== A4 2480x3508 @300dpi headless pipeline bench (5 layers, warm-up + median of 3) ==="
        );
        println!(
            "Buffer: RGBA f32, {:.1} MiB per layer buffer | blend stack bottom->top: Normal(1.0) Multiply(0.85) Screen(0.75) Normal(0.9) Normal(0.95 active)",
            (W * H * 16) as f64 / (1024.0 * 1024.0)
        );

        let cases = [
            EngineCase {
                label: "CS Mask Smearing Spectral",
                app_kind: BrushApplication::AlphaMask,
                mix: ColorMixMode::Spectral,
                overlay: false,
            },
            EngineCase {
                label: "CS Mask Smearing Pbm",
                app_kind: BrushApplication::AlphaMask,
                mix: ColorMixMode::Pbm,
                overlay: false,
            },
            EngineCase {
                label: "CS LightnessMap Spectral (Smearing)",
                app_kind: BrushApplication::LightnessMap,
                mix: ColorMixMode::Spectral,
                overlay: false,
            },
            EngineCase {
                label: "CS Stamp ColorImage Spectral (Smearing)",
                app_kind: BrushApplication::ColorImage,
                mix: ColorMixMode::Spectral,
                overlay: false,
            },
            EngineCase {
                label: "CS Mask Smearing Spectral + OverlayMode ON",
                app_kind: BrushApplication::AlphaMask,
                mix: ColorMixMode::Spectral,
                overlay: true,
            },
        ];

        let fresh_doc = Document::new(W, H, 300);
        let dense_5_bytes = (5 * W * H * 16) as f64 / (1024.0 * 1024.0);
        let mut partial_a4 = SparseImage::new(W, H);
        for ty in (0..H.div_ceil(128)).step_by(3) {
            for tx in (0..W.div_ceil(128)).step_by(3) {
                partial_a4.set_pixel(tx * 128, ty * 128, Rgba::WHITE);
            }
        }
        println!(
            "Sparse RAM: fresh 1-layer A4 doc = {:.2} MiB (allocated {} B) vs 1 dense A4 layer = {:.2} MiB; ~12.5%-tile A4 layer = {:.2} MiB; dense 5-layer stack = {:.2} MiB vs fully-painted bench 5-layer sparse resident = {:.2} MiB (560 full 128x128 boxes/layer incl. edges)",
            fresh_doc.pixel_bytes() as f64 / (1024.0 * 1024.0),
            fresh_doc.pixel_bytes(),
            (W * H * 16) as f64 / (1024.0 * 1024.0),
            partial_a4.allocated_bytes() as f64 / (1024.0 * 1024.0),
            dense_5_bytes,
            app.document.pixel_bytes() as f64 / (1024.0 * 1024.0)
        );

        println!("\n--- 1. engine (one diagonal stroke of {TIMED_DABS} painting dabs, 240px dab, +1 anchor, on active layer, native dense scratch + SparseImage write-back) ---");
        let mut engine_dab_ms: Vec<f64> = Vec::new();
        let mut writeback_ms_all: Vec<f64> = Vec::new();
        for case in &cases {
            configure_case(&mut app, case);
            let _ = run_timed_stroke(&mut app, &baseline_active);
            let mut runs = [0.0f64; 3];
            let mut wb_runs = [0.0f64; 3];
            let mut last_changed = 0usize;
            let mut last_bbox = String::new();
            for r in &mut runs {
                let res = run_timed_stroke(&mut app, &baseline_active);
                *r = res.engine_ms;
                last_changed = res.changed;
                last_bbox = res.bbox;
            }
            for r in &mut wb_runs {
                let res = run_timed_stroke(&mut app, &baseline_active);
                *r = res.writeback_ms;
            }
            runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            wb_runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let total_ms = runs[1];
            let dab_ms = total_ms / TIMED_DABS as f64;
            let wb_ms = wb_runs[1];
            engine_dab_ms.push(dab_ms);
            writeback_ms_all.push(wb_ms);
            if case.overlay {
                let provider_ms = median3_of(|| {
                    let t0 = Instant::now();
                    let prov = app.overlay_projection_provider_for(&app.tools);
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    black_box(prov.is_some());
                    ms
                });
                println!(
                    "  {:<44} stroke_total_ms={:7.2}  ms/dab={:6.2}  changed_px={:7}  bbox={}  | provider={:6.4} ms (CoW lazy) | full-A4 write_region={wb_ms:.3} ms",
                    case.label, total_ms, dab_ms, last_changed, last_bbox, provider_ms
                );
            } else {
                println!(
                    "  {:<44} stroke_total_ms={:7.2}  ms/dab={:6.2}  changed_px={:7}  bbox={}  | full-A4 write_region={wb_ms:.3} ms",
                    case.label, total_ms, dab_ms, last_changed, last_bbox
                );
            }
        }

        // Restore canvas mirror to clean multi-layer composite for comp/read benches.
        app.recompose_display_full();

        println!(
            "\n--- 2. comp (recompose_display_rect / recompose_display_full over 5 layers) ---"
        );
        println!("  note: crita-render parallel threshold = 16,384 px (max 8 threads) -> 300x300, 800x400 and full A4 all run parallel bands when parallel feature is on.");
        let comp_300 = median3_of(|| {
            let t0 = Instant::now();
            app.recompose_display_rect(crita_engine::Rect {
                min: [1000, 1500],
                max: [1299, 1799],
            });
            t0.elapsed().as_secs_f64() * 1000.0
        });
        let comp_800x400 = median3_of(|| {
            let t0 = Instant::now();
            app.recompose_display_rect(crita_engine::Rect {
                min: [900, 1400],
                max: [1699, 1799],
            });
            t0.elapsed().as_secs_f64() * 1000.0
        });
        let comp_full = median3_of(|| {
            let t0 = Instant::now();
            app.recompose_display_full();
            t0.elapsed().as_secs_f64() * 1000.0
        });
        println!(
            "  comp dirty 300x300  (single dab)              ms={:7.3}",
            comp_300
        );
        println!(
            "  comp dirty 800x400  (fast stroke)              ms={:7.3}",
            comp_800x400
        );
        println!(
            "  comp full A4 2480x3508 (recompose_display_full) ms={:7.3}",
            comp_full
        );

        println!("\n--- 3. read (CanvasSource::new + RasterSource::read into reusable egui::ColorImage) ---");
        let mut out = egui::ColorImage::default();
        let read_300_f1 = median3_of(|| {
            let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 1);
            let t0 = Instant::now();
            src.read(CraftPixelRect::new(1000, 1500, 1300, 1800), 1, &mut out);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(out.size);
            ms
        });
        println!(
            "  read dirty 300x300 factor=1 prefilter=1   ms={:7.3}  out={}x{}",
            read_300_f1, out.size[0], out.size[1]
        );

        let read_300_f2 = median3_of(|| {
            let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 2);
            let t0 = Instant::now();
            src.read(CraftPixelRect::new(1000, 1500, 1300, 1800), 2, &mut out);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(out.size);
            ms
        });
        println!(
            "  read dirty 300x300 factor=2 prefilter=2   ms={:7.3}  out={}x{}",
            read_300_f2, out.size[0], out.size[1]
        );

        let read_800_f4 = median3_of(|| {
            let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 4);
            let t0 = Instant::now();
            src.read(CraftPixelRect::new(900, 1400, 1700, 1800), 4, &mut out);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(out.size);
            ms
        });
        println!(
            "  read dirty 800x400 factor=4 prefilter=4   ms={:7.3}  out={}x{}",
            read_800_f4, out.size[0], out.size[1]
        );

        let read_300_f4 = median3_of(|| {
            let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 4);
            let t0 = Instant::now();
            src.read(CraftPixelRect::new(1000, 1500, 1300, 1800), 4, &mut out);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(out.size);
            ms
        });
        println!("  read dirty 300x300 factor=4 prefilter=4   ms={:7.3}  out={}x{} (extra row for dab budget)", read_300_f4, out.size[0], out.size[1]);

        let read_full_f4 = median3_of(|| {
            let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 4);
            let t0 = Instant::now();
            src.read(CraftPixelRect::new(0, 0, W as i32, H as i32), 4, &mut out);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(out.size);
            ms
        });
        println!(
            "  read full A4 2480x3508 factor=4 prefilter=4 ms={:7.3}  out={}x{}",
            read_full_f4, out.size[0], out.size[1]
        );

        let read_full_f2 = median3_of(|| {
            let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 2);
            let t0 = Instant::now();
            src.read(CraftPixelRect::new(0, 0, W as i32, H as i32), 2, &mut out);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(out.size);
            ms
        });
        println!(
            "  read full A4 2480x3508 factor=2 prefilter=2 ms={:7.3}  out={}x{}",
            read_full_f2, out.size[0], out.size[1]
        );

        println!(
            "\n--- 4. DuplicateLayer & GPU wgpu sparse upload (SparseImage-backed Document) ---"
        );
        let top_id = app.document.layers[4].id;
        let cow_ms = median3_of(|| {
            let t0 = Instant::now();
            let dup = app
                .document
                .layer(top_id)
                .unwrap()
                .duplicated_with(crita_engine::LayerId(999_999), "dup".into());
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(dup.image.tile_count());
            ms
        });
        let cmd_ms = median3_of(|| {
            let before_n = app.document.layers.len();
            let t0 = Instant::now();
            app.dispatch(crate::app::commands::AppCommand::DuplicateLayer(top_id));
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let dup_id = app.document.active;
            if app.document.layers.len() != before_n + 1 {
                panic!("DuplicateLayer did not add a layer");
            }
            app.document.layers.retain(|l| l.id != dup_id);
            app.document.active = top_id;
            ms
        });
        println!("  DuplicateLayer CoW (duplicated_with only, 0 memcpy) ms = {cow_ms:.4}");
        println!("  DuplicateLayer AppCommand (incl. full display recompose)  ms = {cmd_ms:.3}");

        // BandScratch staging RAM vs full-canvas dense staging (ADR-0029 Phase 2.5).
        {
            use crita_brush_engine::BandScratch;
            let dense_layer_mib = (W * H * std::mem::size_of::<crita_brush_engine::Rgba>()) as f64
                / (1024.0 * 1024.0);
            let lidx_idx = 4usize;
            let mut band = BandScratch::new(W, H);
            let r = (120.0f32).ceil() as i32 + 5;
            band.prepare(&mut app.document.layers[lidx_idx].image, 1000 - r, 1000 + r);
            let dab_band_mib = band.allocated_bytes() as f64 / (1024.0 * 1024.0);
            let mut peak_bytes = band.allocated_bytes();
            let mut y = 100i32;
            while y < H as i32 - 100 {
                band.prepare(&mut app.document.layers[lidx_idx].image, y - r, y + r);
                peak_bytes = peak_bytes.max(band.allocated_bytes());
                y += 32;
            }
            let diag_peak_mib = peak_bytes as f64 / (1024.0 * 1024.0);
            println!(
                "  BandScratch RAM (240px dab band)                = {dab_band_mib:.2} MiB vs dense A4 {dense_layer_mib:.2} MiB"
            );
            println!(
                "  BandScratch RAM (A4 diagonal stroke peak)       = {diag_peak_mib:.2} MiB vs dense A4 {dense_layer_mib:.2} MiB"
            );
        }

        // Full-dirty vs single-128px-tile dirty GPU upload timing on SparseImage layers.
        if let Some((device, queue)) = init_bench_gpu() {
            use crita_render_wgpu::{GpuLayerCompositor, LayerPixels, LayerUpload};
            let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba8Unorm);
            fn mk_uploads(doc: &Document) -> Vec<LayerUpload<'_>> {
                doc.layers
                    .iter()
                    .map(|l| LayerUpload {
                        id: l.id.0,
                        image: LayerPixels::Sparse(&l.image),
                    })
                    .collect()
            }
            let t0 = Instant::now();
            {
                let uploads = mk_uploads(&app.document);
                for l in &app.document.layers {
                    comp.mark_layer_dirty(l.id.0, crita_render::PixelRect::of_size(W, H));
                }
                comp.upload_dirty_tiles(&device, &queue, &uploads);
            }
            let first_full_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let full_upload_ms = median3_of(|| {
                let t0 = Instant::now();
                {
                    let uploads = mk_uploads(&app.document);
                    for l in &app.document.layers {
                        comp.mark_layer_dirty(l.id.0, crita_render::PixelRect::of_size(W, H));
                    }
                    comp.upload_dirty_tiles(&device, &queue, &uploads);
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                ms
            });
            let small_upload_ms = median3_of(|| {
                let t0 = Instant::now();
                {
                    let uploads = mk_uploads(&app.document);
                    comp.mark_layer_dirty(
                        app.document.layers[4].id.0,
                        crita_render::PixelRect::new(1000, 1000, 1128, 1128),
                    );
                    comp.upload_dirty_tiles(&device, &queue, &uploads);
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                ms
            });
            println!("  wgpu first full sparse upload (5 layers)        ms = {first_full_ms:.3}");
            println!(
                "  wgpu warm full sparse upload (5 layers, incl. queue) ms = {full_upload_ms:.3}"
            );
            println!("  wgpu small dirty rect (128x128) upload         ms = {small_upload_ms:.4} (tiles_uploaded={})", comp.last_upload_stats().tiles_uploaded);
        } else {
            println!("  wgpu upload: adapter/device unavailable in this environment, skipped");
        }

        // Separate OverlayMode cold (new tiles along the diagonal) vs warm
        // (tiles already resident from a warm-up inside the same footprint).
        configure_case(&mut app, &cases[4]);
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
        let overlay_provider_ms = median3_of(|| {
            let t0 = Instant::now();
            let prov = app.overlay_projection_provider_for(&app.tools);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(prov.is_some());
            ms
        });
        let mut ov_cold_tiles = 0usize;
        let mut ov_cold_render_cpu_ms = 0.0f64;
        let ov_cold_dab_ms = median3_of(|| {
            let mut layer_img = app.document.active_layer().image.to_dense();
            let inner = app.overlay_projection_provider_for(&app.tools).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let sum_ns = Arc::new(AtomicU64::new(0));
            let mut brush =
                build_timed_overlay_brush(&app, inner, Arc::clone(&calls), Arc::clone(&sum_ns));
            brush.dab(&mut layer_img, 600.0 - 110.0, 900.0 - 110.0, 1.0);
            let t0 = Instant::now();
            for i in 0..TIMED_DABS {
                let x = 600.0 + i as f32 * 110.0;
                let y = 900.0 + i as f32 * 110.0;
                brush.dab(&mut layer_img, x, y, 1.0);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            ov_cold_tiles = calls.load(Ordering::SeqCst);
            ov_cold_render_cpu_ms = sum_ns.load(Ordering::SeqCst) as f64 / 1e6;
            black_box(&layer_img.data[0]);
            ms / TIMED_DABS as f64
        });

        let mut ov_warm_tiles = usize::MAX;
        let ov_warm_dab_ms = median3_of(|| {
            let mut layer_img = app.document.active_layer().image.to_dense();
            let inner = app.overlay_projection_provider_for(&app.tools).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let sum_ns = Arc::new(AtomicU64::new(0));
            let mut brush =
                build_timed_overlay_brush(&app, inner, Arc::clone(&calls), Arc::clone(&sum_ns));
            let wx = 600.0f32;
            let wy = 900.0f32;
            let last = (TIMED_DABS - 1) as f32 * 2.0;
            // Warm up covering the whole [start..end] footprint (ends + middle).
            for &(px, py) in &[
                (wx, wy),
                (wx + last, wy + last),
                (wx + last * 0.5, wy + last * 0.5),
            ] {
                brush.dab(&mut layer_img, px, py, 1.0);
            }
            calls.store(0, Ordering::SeqCst);
            sum_ns.store(0, Ordering::SeqCst);
            let t0 = Instant::now();
            for i in 0..TIMED_DABS {
                let x = wx + i as f32 * 2.0;
                let y = wy + i as f32 * 2.0;
                brush.dab(&mut layer_img, x, y, 1.0);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            ov_warm_tiles = calls.load(Ordering::SeqCst);
            assert_eq!(
                ov_warm_tiles, 0,
                "warm OverlayMode run must render zero new tiles"
            );
            black_box(&layer_img.data[0]);
            ms / TIMED_DABS as f64
        });
        let par_note = if cfg!(feature = "parallel") {
            "CPU-sum across rayon threads"
        } else {
            "wall=cpu serial"
        };
        println!(
            "  OverlayMode cold (dx=110,dy=110 new tiles)   : engine={ov_cold_dab_ms:.3} ms/dab, provider={overlay_provider_ms:.4} ms, tiles_rendered={ov_cold_tiles}, render_rect cpu={ov_cold_render_cpu_ms:.2} ms ({par_note})"
        );
        println!(
            "  OverlayMode warm (dx=2,dy=2 resident tiles) : engine={ov_warm_dab_ms:.3} ms/dab, tiles_rendered={ov_warm_tiles}, render_rect cpu=0.00 ms"
        );

        println!("\n=== Frame budget summary (60 fps frame budget = 16.60 ms) ===");
        let b_paint = engine_dab_ms[0] + comp_300 + read_300_f4;
        println!(
            "  Paint 1 dab (engine Mask Spectral {:.3} + comp 300x300 {:.3} + read 300x300 f=4 {:.3}) = {:.3} ms ({:.1}% of 16.6 ms)",
            engine_dab_ms[0], comp_300, read_300_f4, b_paint, b_paint / 16.6 * 100.0
        );
        let b_ov_warm = overlay_provider_ms + ov_warm_dab_ms + comp_300 + read_300_f4;
        println!(
            "  Paint 1 dab w/ OverlayMode (warm resident tiles) = {:.3} ms ({:.1}% of 16.6 ms) [provider {:.4} + engine {:.3} + comp {:.3} + read {:.3}]",
            b_ov_warm, b_ov_warm / 16.6 * 100.0, overlay_provider_ms, ov_warm_dab_ms, comp_300, read_300_f4
        );
        let b_ov_cold = overlay_provider_ms + ov_cold_dab_ms + comp_300 + read_300_f4;
        println!(
            "  Paint 1 dab w/ OverlayMode (cold new tiles) = {:.3} ms ({:.1}% of 16.6 ms) [provider {:.4} + engine {:.3} + comp {:.3} + read {:.3}]",
            b_ov_cold, b_ov_cold / 16.6 * 100.0, overlay_provider_ms, ov_cold_dab_ms, comp_300, read_300_f4
        );
        println!(
            "  OverlayMode lazy materialization wall-clock delta (cold - warm engine) = {:.3} ms/dab",
            ov_cold_dab_ms - ov_warm_dab_ms
        );
        let b_toggle = comp_full + read_full_f4;
        println!(
            "  Layer opacity/blend toggle (comp full {:.3} + read full factor=4 {:.3}) = {:.3} ms ({:.1}% of 16.6 ms)",
            comp_full, read_full_f4, b_toggle, b_toggle / 16.6 * 100.0
        );
        println!("=== end a4_pipeline_bench ===");
    }
}

#[cfg(test)]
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

#[cfg(test)]
mod lazy_canvas_mirror_tests {
    use super::prelude::*;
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
