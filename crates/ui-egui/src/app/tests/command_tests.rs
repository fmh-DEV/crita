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
    let mut assets = crate::brush_assets::BrushAssets::with_data_dir(crita_assets::DataDir::at(
        root.join("data"),
    ));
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
    let mut assets = crate::brush_assets::BrushAssets::with_data_dir(crita_assets::DataDir::at(
        root.join("data"),
    ));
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
    verify_ppm_header(&bytes, app.canvas_ref().width, app.canvas_ref().height).expect("PPM válido");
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
