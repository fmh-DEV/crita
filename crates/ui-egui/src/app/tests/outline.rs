//! Headless tests for the cached Krita-style brush tip outline and CPU fallback.

use super::prelude::*;
use crate::app::commands::AppCommand;
use crate::app::outline::{
    krita_outline_color32, krita_outline_rgb, BrushOutlineKey, BRUSH_CURSOR_RGB, ERASER_CURSOR_RGB,
};
use crate::app::Tool;
use craft::behavior::kurbo::Point;
use craft::behavior::CanvasView;
use crita_brush_engine::{BrushCompositeOp, BrushType, GrayTile, SampledTip, TipShape};
use eframe::egui::{self, Pos2, Rect, Vec2};

fn make_app() -> CritaApp {
    let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut app = CritaApp::with_decision(&cc, crate::window::decide());
    app.document = crita_engine::Document::new(64, 64, 72);
    app.document.paper = Some(Rgba::WHITE);
    app.canvas = None;
    app.tool = Tool::Brush;
    app
}

fn plan_bbox(segs: &[[[f32; 2]; 2]]) -> (f32, f32) {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for seg in segs {
        for p in seg {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
    }
    (max_x - min_x, max_y - min_y)
}

fn has_cross_segments(segs: &[[[f32; 2]; 2]]) -> bool {
    if segs.len() < 2 {
        return false;
    }
    segs[segs.len() - 2..].iter().all(|cs| {
        let l = ((cs[0][0] - cs[1][0]).powi(2) + (cs[0][1] - cs[1][1]).powi(2)).sqrt();
        (l - 14.0).abs() < 1e-4
    })
}

fn view_for(rect: Rect, zoom: f64) -> CanvasView {
    CanvasView::new(rect, Point::new(32.0, 32.0), zoom)
}

#[test]
fn cache_key_ignores_size_angle_zoom_position_and_invalidates_silhouette_inputs() {
    let mut app = make_app();
    let rect = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(400.0, 300.0));
    let view = view_for(rect, 3.0);
    let view2 = view_for(rect, 4.0); // both force_precise = true at ppp=1

    let p0 = Pos2::new(200.0, 180.0);
    let p1 = Pos2::new(260.0, 210.0);
    assert!(app.brush_outline_plan(&view, rect, p0, 1.0).is_some());
    let after_first = app.brush_outline_cache.compute_count();

    // Size, tip angle, mouse position and non-threshold-crossing zoom must not invalidate.
    app.tools.brush.size = 150.0;
    app.tools.brush.tip.angle = 1.25;
    assert!(app.brush_outline_plan(&view2, rect, p1, 1.0).is_some());
    assert_eq!(app.brush_outline_cache.compute_count(), after_first);
    assert_eq!(
        app.brush_outline_key(false),
        app.brush_outline_key(false),
        "keys remain structurally equal"
    );

    // Changing ratio / shape / spikes invalidates the Auto cache key.
    app.tools.brush.tip.ratio = 0.5;
    assert!(app.brush_outline_plan(&view2, rect, p1, 1.0).is_some());
    let after_ratio = app.brush_outline_cache.compute_count();
    assert_eq!(after_ratio, after_first + 1);

    app.tools.brush.tip.shape = TipShape::Rectangle;
    assert!(app.brush_outline_plan(&view2, rect, p1, 1.0).is_some());
    let after_shape = app.brush_outline_cache.compute_count();
    assert_eq!(after_shape, after_ratio + 1);

    app.tools.brush.tip.spikes = 5;
    assert!(app.brush_outline_plan(&view2, rect, p1, 1.0).is_some());
    let after_spikes = app.brush_outline_cache.compute_count();
    assert_eq!(after_spikes, after_shape + 1);

    // Sampled bitmap: size/angle/zoom/position do NOT invalidate; new bitmap Arc DOES.
    let bmp_a = GrayTile::from_fn(16, 8, |x, _| if (2..14).contains(&x) { 1.0 } else { 0.0 });
    let bmp_b = GrayTile::from_u8(16, 8, vec![255u8; 16 * 8]);
    app.tools.brush.brush_type = BrushType::Predefined;
    app.tools.brush.sampled.bitmap = bmp_a;
    assert!(app.brush_outline_plan(&view, rect, p0, 1.0).is_some());
    let after_bmp_a = app.brush_outline_cache.compute_count();

    app.tools.brush.size = 300.0;
    app.tools.brush.tip.angle = -0.9;
    assert!(app.brush_outline_plan(&view2, rect, p1, 1.0).is_some());
    assert_eq!(app.brush_outline_cache.compute_count(), after_bmp_a);
    assert!(matches!(
        app.brush_outline_key(true),
        BrushOutlineKey::Sampled {
            width: 16,
            height: 8,
            ..
        }
    ));

    app.tools.brush.sampled.bitmap = bmp_b;
    assert!(app.brush_outline_plan(&view, rect, p0, 1.0).is_some());
    assert_eq!(app.brush_outline_cache.compute_count(), after_bmp_a + 1);
}

#[test]
fn sampled_cache_weak_guard_prevents_stale_hit_after_drop() {
    let mut app = make_app();
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 200.0));
    let view = view_for(rect, 1.0);
    let tile_a = GrayTile::from_u8(8, 8, vec![255u8; 64]);
    app.tools.brush.brush_type = BrushType::Predefined;
    app.tools.brush.sampled.bitmap = tile_a.clone();
    assert!(app
        .brush_outline_plan(&view, rect, Pos2::new(20.0, 20.0), 1.0)
        .is_some());
    let c1 = app.brush_outline_cache.compute_count();

    // Drop every strong reference to tile_a (app switched + local dropped).
    app.tools.brush.sampled.bitmap = SampledTip::default().bitmap;
    drop(tile_a);
    let tile_b = GrayTile::from_u8(8, 8, vec![255u8; 64]);
    app.tools.brush.sampled.bitmap = tile_b;
    assert!(app
        .brush_outline_plan(&view, rect, Pos2::new(20.0, 20.0), 1.0)
        .is_some());
    assert_eq!(app.brush_outline_cache.compute_count(), c1 + 1);
}

#[test]
fn force_precise_threshold_and_force_circle_or_liquify_cache_key() {
    let mut app = make_app();
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
    let v_low = view_for(rect, 1.5); // 1.5 * 1 < 2 -> force_precise false
    let v_hi = view_for(rect, 3.0); // >= 2 -> force_precise true
    assert!(app
        .brush_outline_plan(&v_low, rect, Pos2::new(30.0, 30.0), 1.0)
        .is_some());
    let c1 = app.brush_outline_cache.compute_count();
    assert!(app
        .brush_outline_plan(&v_hi, rect, Pos2::new(30.0, 30.0), 1.0)
        .is_some());
    assert_eq!(app.brush_outline_cache.compute_count(), c1 + 1);

    // Liquify always simple circle with Liquify key regardless of brush tip.
    app.tools.brush.tip.shape = TipShape::Rectangle;
    app.tools.brush.tip.angle = 0.8;
    app.select_brush_engine("deformbrush");
    assert_eq!(app.brush_outline_key(true), BrushOutlineKey::Liquify);
    let plan = app
        .brush_outline_plan(&v_low, rect, Pos2::new(40.0, 40.0), 1.0)
        .unwrap();
    assert_eq!(
        plan.segments.len(),
        64,
        "unit circle polygon -> 64 segments"
    );
}

#[test]
fn deformbrush_plan_circle_ignores_rectangle_tip() {
    let mut app = make_app();
    app.tools.brush.tip.shape = TipShape::Rectangle;
    app.tools.brush.tip.ratio = 0.3;
    app.tools.brush.brush_type = BrushType::Predefined;
    app.select_brush_engine("deformbrush");
    let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(400.0, 400.0));
    let view = view_for(rect, 1.0);
    let center = Pos2::new(150.0, 160.0);
    let plan = app.brush_outline_plan(&view, rect, center, 1.0).unwrap();
    assert_eq!(plan.segments.len(), 64);
    // All segment endpoints stay at the circle radius (no elongated ratio 0.3).
    let expected_r = app.physical_brush_size() * 0.5 * view.zoom as f32;
    for seg in &plan.segments {
        for p in seg {
            let d = ((p[0] - center.x).powi(2) + (p[1] - center.y).powi(2)).sqrt();
            assert!((d - expected_r).abs() < 0.5, "radius {d} != {expected_r}");
        }
    }
}

#[test]
fn outline_minimum_and_giant_cross_limits() {
    let mut app = make_app();
    let view_rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(100.0, 80.0));
    let view = CanvasView::new(view_rect, Point::new(32.0, 32.0), 1.0);

    // Giant brush (diameter 300 pt -> w+h ~600 > 180 view sum): cross added, outline kept.
    app.tools.brush.size = 300.0;
    let plan = app
        .brush_outline_plan(&view, view_rect, Pos2::new(60.0, 50.0), 1.0)
        .unwrap();
    assert!(has_cross_segments(&plan.segments), "giant cross present");
    let (bw, bh) = plan_bbox(&plan.segments);
    assert!(bw + bh > view_rect.width() + view_rect.height());

    // Tiny brush: 2 * radius_pts < 2.0 -> replaced by minimum 1 pt diameter circle.
    app.tools.brush.size = 1.0;
    let tiny = app
        .brush_outline_plan(&view, view_rect, Pos2::new(60.0, 50.0), 1.0)
        .unwrap();
    assert!(!has_cross_segments(&tiny.segments));
    let (tw, th) = plan_bbox(&tiny.segments);
    assert!(
        tw <= 1.01 && th <= 1.01,
        "minimum circle ~1 pt bbox: {tw}x{th}"
    );
}

#[test]
fn cpu_fallback_formula_white_black_eraser_pasteboard_and_lazy_canvas_none() {
    assert_eq!(
        krita_outline_rgb([1.0, 0.0, 1.0, 1.0], [1.0, 1.0, 1.0]),
        [0.0, 0.0, 0.0]
    );
    assert_eq!(
        krita_outline_rgb([1.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0]),
        [1.0, 0.0, 1.0]
    );
    assert_eq!(
        krita_outline_color32(ERASER_CURSOR_RGB, [0.0, 0.0, 0.0]),
        egui::Color32::from_rgb(128, 255, 128)
    );

    let mut app = make_app();
    let view_rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(64.0, 64.0));
    let view = view_for(view_rect, 1.0);

    let plan = |color| crate::app::outline::BrushOutlinePlan {
        segments: vec![[[4.0, 32.0], [60.0, 32.0]]],
        color,
    };

    // White layer -> outline color is black (0,0,0), segments subdivided <= 6 pt, canvas stays None.
    app.document.active_layer_mut().image =
        crita_brush_engine::SparseImage::from_dense(&Image::new(64, 64, Rgba::WHITE));
    let strokes_white = app.cpu_outline_strokes(&plan(BRUSH_CURSOR_RGB), &view, [0.5, 0.5, 0.5]);
    assert!(
        strokes_white.len() >= 10,
        "56 pt segment subdivided at <= 6 pt: {}",
        strokes_white.len()
    );
    for (a, b, col) in &strokes_white {
        let l = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        assert!(l <= 6.001, "sub-segment too long: {l}");
        assert_eq!(*col, egui::Color32::from_rgb(0, 0, 0));
    }
    assert!(
        app.canvas.is_none(),
        "CPU outline must not allocate self.canvas"
    );

    // Black layer -> magenta (255, 0, 255); eraser -> #80FF80.
    app.document.active_layer_mut().image =
        crita_brush_engine::SparseImage::from_dense(&Image::new(64, 64, Rgba::rgb(0.0, 0.0, 0.0)));
    let strokes_black = app.cpu_outline_strokes(&plan(BRUSH_CURSOR_RGB), &view, [0.5, 0.5, 0.5]);
    for (_, _, col) in &strokes_black {
        assert_eq!(*col, egui::Color32::from_rgb(255, 0, 255));
    }

    // Eraser via Tool::Eraser, transparent_erase and composite_op == Erase.
    app.tool = Tool::Eraser;
    let ep = app
        .brush_outline_plan(&view, view_rect, Pos2::new(32.0, 32.0), 1.0)
        .unwrap();
    assert_eq!(ep.color, ERASER_CURSOR_RGB);
    app.tool = Tool::Brush;
    app.tools.transparent_erase = true;
    assert_eq!(
        app.brush_outline_plan(&view, view_rect, Pos2::new(32.0, 32.0), 1.0)
            .unwrap()
            .color,
        ERASER_CURSOR_RGB
    );
    app.tools.transparent_erase = false;
    app.tools.brush.composite_op = BrushCompositeOp::Erase;
    assert_eq!(
        app.brush_outline_plan(&view, view_rect, Pos2::new(32.0, 32.0), 1.0)
            .unwrap()
            .color,
        ERASER_CURSOR_RGB
    );

    let strokes_eraser = app.cpu_outline_strokes(&plan(ERASER_CURSOR_RGB), &view, [0.5, 0.5, 0.5]);
    for (_, _, col) in &strokes_eraser {
        assert_eq!(*col, egui::Color32::from_rgb(128, 255, 128));
    }

    // Outside document bounds uses pasteboard color as Dst.
    let pb = [0.25, 0.25, 0.25];
    let outside_plan = crate::app::outline::BrushOutlinePlan {
        segments: vec![[[10.0, -20.0], [40.0, -20.0]]],
        color: BRUSH_CURSOR_RGB,
    };
    let out_strokes = app.cpu_outline_strokes(&outside_plan, &view, pb);
    assert!(!out_strokes.is_empty());
    for (_, _, col) in &out_strokes {
        assert_eq!(*col, krita_outline_color32(BRUSH_CURSOR_RGB, pb));
    }
    assert!(app.canvas.is_none());
}

fn install_craft_runtime(ctx: &egui::Context) {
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

#[test]
fn canvas_body_paints_contrast_outline_without_legacy_circles_and_sets_cursor_icon() {
    use egui_kittest::Harness;

    let app = make_app();
    let mut h = Harness::builder()
        .with_size(Vec2::new(800.0, 600.0))
        .with_context_setup(install_craft_runtime)
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.canvas_body(ui);
            },
            app,
        );
    h.run();
    let canvas_rect = h.state().canvas_view.rect;
    let center = canvas_rect.center();
    h.hover_at(center);
    h.run();
    h.run();

    assert_eq!(
        h.output().platform_output.cursor_icon,
        egui::CursorIcon::None,
        "OS cursor hidden over canvas with brush tool"
    );

    let mut legacy_circles = 0usize;
    let mut black_outline_lines = 0usize;
    for cs in &h.output().shapes {
        match &cs.shape {
            egui::Shape::Circle(c)
                if c.stroke.color == egui::Color32::from_rgba_unmultiplied(255, 255, 255, 170)
                    || c.stroke.color == egui::Color32::from_rgba_unmultiplied(0, 0, 0, 120) =>
            {
                legacy_circles += 1;
            }
            egui::Shape::LineSegment { stroke, .. }
                if stroke.color == egui::Color32::from_rgb(0, 0, 0) =>
            {
                black_outline_lines += 1;
            }
            _ => {}
        }
    }
    assert_eq!(
        legacy_circles, 0,
        "old white+black cursor circles must not be painted"
    );
    assert!(
        black_outline_lines >= 8,
        "CPU contrast outline segments must be painted on top of canvas ({black_outline_lines})"
    );

    // Locked layer -> NotAllowed over canvas.
    let active = h.state().document.active;
    h.state_mut()
        .dispatch(AppCommand::SetLayerLocked(active, true));
    h.hover_at(center);
    h.run();
    h.run();
    assert_eq!(
        h.output().platform_output.cursor_icon,
        egui::CursorIcon::NotAllowed
    );

    // Outside the canvas (top bar) -> cursor icon not forced to None.
    h.state_mut()
        .dispatch(AppCommand::SetLayerLocked(active, false));
    h.hover_at(Pos2::new(4.0, 2.0));
    h.run();
    h.run();
    assert_ne!(
        h.output().platform_output.cursor_icon,
        egui::CursorIcon::None
    );
}
