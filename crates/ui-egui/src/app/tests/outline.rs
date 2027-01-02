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

mod dynamic {
    use super::*;
    use crate::app::outline::PositionHistory;
    use crita_brush_engine::{
        tip_outline, CurveOption, OutlineTransform, PenSample, SensorData, SensorId,
    };
    use std::f32::consts::{PI, TAU};

    fn segment_angle(seg: &[[f32; 2]; 2]) -> f32 {
        (seg[1][1] - seg[0][1]).atan2(seg[1][0] - seg[0][0])
    }

    fn angle_diff(a: f32, b: f32) -> f32 {
        ((a - b + PI).rem_euclid(TAU)) - PI
    }

    fn active_opt(id: &str, sid: SensorId) -> CurveOption {
        let mut s = SensorData::new(sid);
        s.is_active = true;
        CurveOption {
            is_checked: true,
            use_curve: true,
            sensors: vec![s],
            ..CurveOption::new(id)
        }
    }

    fn pen_at(x: f32, y: f32, pressure: f32) -> PenSample {
        PenSample {
            pos: (x, y),
            pressure,
            ..PenSample::mouse(x, y)
        }
    }

    #[test]
    fn position_history_threshold_staircase_and_angle_hold() {
        let mut ph = PositionHistory::default();
        assert_eq!(ph.push([0.0, 0.0], 1.0), [0.0, 0.0]);
        assert!(ph.initialized);
        // min(|dx|, |dy|) < 7/zoom does not swap second.
        assert_eq!(ph.push([6.0, 2.0], 1.0), [0.0, 0.0]);
        assert_eq!(ph.second, [0.0, 0.0]);
        assert_eq!(ph.push([8.0, 1.0], 1.0), [0.0, 0.0]);
        assert_eq!(ph.second, [0.0, 0.0]);

        // Diagonal above threshold updates first on next move and returns new first.
        assert_eq!(ph.push([8.0, 8.0], 1.0), [0.0, 0.0]);
        assert_eq!(ph.second, [8.0, 8.0]);
        assert_eq!(ph.push([16.0, 16.0], 1.0), [8.0, 8.0]);
        assert_eq!(ph.first, [8.0, 8.0]);
        assert_eq!(ph.second, [16.0, 16.0]);

        // zoom = 2 -> threshold = 3.5.
        let mut phz = PositionHistory::default();
        phz.push([0.0, 0.0], 2.0);
        phz.push([4.0, 4.0], 2.0);
        assert_eq!(phz.second, [4.0, 4.0]);

        // 1-px staircase along x+y keeps anchor first and monotonic angle (no oscillation).
        let mut st = PositionHistory::default();
        st.push([0.0, 0.0], 1.0);
        let pts = [
            [1.0, 0.0],
            [1.0, 1.0],
            [2.0, 1.0],
            [2.0, 2.0],
            [3.0, 2.0],
            [3.0, 3.0],
            [4.0, 3.0],
            [4.0, 4.0],
            [5.0, 4.0],
            [5.0, 5.0],
            [6.0, 5.0],
            [6.0, 6.0],
        ];
        let mut angles = Vec::new();
        for pt in pts {
            let prev = st.push(pt, 1.0);
            assert_eq!(
                prev,
                [0.0, 0.0],
                "anchor held during sub-threshold staircase"
            );
            angles.push(st.drawing_angle(prev, pt));
        }
        let deltas: Vec<f64> = angles.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        for (i, d) in deltas.iter().enumerate().skip(1) {
            assert!(
                *d <= deltas[i - 1] + 1e-12,
                "angle oscillation not damped: {deltas:?}"
            );
        }
        // Every exact diagonal point returns pi/4 with zero drift.
        let pi64 = std::f64::consts::PI;
        for idx in [1usize, 3, 5, 7, 9, 11] {
            assert!((angles[idx] - pi64 / 4.0).abs() < 1e-12);
        }
        let max_after_seed = deltas[1..].iter().cloned().fold(0.0f64, f64::max);
        eprintln!(
            "staircase 1px angles deg: {:?}, damped deltas deg max after seed={:.3}",
            angles
                .iter()
                .map(|a| (a.to_degrees() * 100.0).round() / 100.0)
                .collect::<Vec<_>>(),
            max_after_seed.to_degrees()
        );

        // Identical prev/pt keeps last_angle (< 1e-12 squared distance).
        st.last_angle = 0.9;
        let kept = st.drawing_angle([3.0, 3.0], [3.0, 3.0]);
        assert!((kept - 0.9).abs() < 1e-12);
    }

    #[test]
    fn plan_drawing_angle_rotates_right_down_diagonal_with_cache_fixed() {
        let mut app = make_app();
        app.tools.brush.size = 60.0;
        app.tools.brush.tip.shape = TipShape::Rectangle;
        app.tools.brush.tip.ratio = 0.3;
        app.tools.brush.tip.angle = 0.0;
        app.tools.brush.rotation_option = active_opt("Rotation", SensorId::DrawingAngle);

        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
        let view = view_for(view_rect, 1.0);
        let anchor = Pos2::new(150.0, 150.0);

        let cases = [
            ("right", Pos2::new(30.0, 0.0), 0.0f32),
            ("down", Pos2::new(0.0, 30.0), PI / 2.0),
            ("diagonal", Pos2::new(30.0, 30.0), PI / 4.0),
        ];
        let mut angles = Vec::new();
        for (name, delta, expected_screen) in cases {
            app.brush_outline_cache.pos_history = PositionHistory::default();
            let p0 = app
                .brush_outline_plan(&view, view_rect, anchor, 1.0)
                .unwrap();
            let count_after_prime = app.brush_outline_cache.compute_count();
            let target = Pos2::new(anchor.x + delta.x, anchor.y + delta.y);
            let p1 = app
                .brush_outline_plan(&view, view_rect, target, 1.0)
                .unwrap();
            let a = segment_angle(&p1.segments[0]);
            angles.push(a);
            eprintln!(
                "plan DrawingAngle {name}: segment_angle={a:.6} rad expected_screen={expected_screen:.6} first_p0_angle={:.4}",
                segment_angle(&p0.segments[0])
            );
            assert!(
                angle_diff(a, expected_screen).abs() < 2e-3,
                "{name}: segment angle {a} != expected {expected_screen}"
            );
            assert_eq!(app.brush_outline_cache.compute_count(), count_after_prime);
        }
        assert!((angles[0] - angles[1]).abs() > 1.0);
        assert_eq!(
            app.brush_outline_cache.compute_count(),
            1,
            "silhouette cache computed once"
        );
    }

    #[test]
    fn barrel_and_pressure_rotation_hover_vs_stroke() {
        let mut app = make_app();
        app.tools.brush.size = 60.0;
        app.tools.brush.tip.shape = TipShape::Rectangle;
        app.tools.brush.tip.ratio = 0.3;
        app.tools.brush.tip.angle = 0.0;

        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
        let view = view_for(view_rect, 1.0);
        let pt = Pos2::new(100.0, 100.0);

        // Barrel Rotation sensor rotates in hover.
        app.tools.brush.rotation_option = active_opt("Rotation", SensorId::Rotation);
        *app.tablet.lock().unwrap() = Some(crita_input::TabletSample {
            pressure: 1.0,
            rotation: 0.0,
            ..Default::default()
        });
        let b0 = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        *app.tablet.lock().unwrap() = Some(crita_input::TabletSample {
            pressure: 1.0,
            rotation: 0.6,
            ..Default::default()
        });
        let b1 = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let db = angle_diff(
            segment_angle(&b0.segments[0]),
            segment_angle(&b1.segments[0]),
        )
        .abs();
        eprintln!("hover barrel Rotation segment angle delta = {db:.6} rad");
        assert!(db > 0.2, "barrel Rotation must rotate outline in hover");

        // Pressure scaling sensor does NOT rotate in hover, DOES during active stroke.
        app.tools.brush.rotation_option = active_opt("Rotation", SensorId::Pressure);
        *app.tablet.lock().unwrap() = Some(crita_input::TabletSample {
            pressure: 0.2,
            rotation: 0.0,
            ..Default::default()
        });
        let h_low = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        *app.tablet.lock().unwrap() = Some(crita_input::TabletSample {
            pressure: 0.9,
            rotation: 0.0,
            ..Default::default()
        });
        let h_high = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let dh = angle_diff(
            segment_angle(&h_low.segments[0]),
            segment_angle(&h_high.segments[0]),
        )
        .abs();
        assert!(
            dh < 1e-5,
            "Pressure must not rotate outline in hover: delta={dh}"
        );

        app.begin_stroke((pt.x, pt.y), 0.0);
        assert!(app.stroke.is_some());
        let s_low_s = {
            let mut s = app.sample(pt.x, pt.y);
            s.pressure = 0.2;
            s
        };
        app.stroke_sample = Some(s_low_s);
        let s_low = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let mut s_high_s = app.sample(pt.x, pt.y);
        s_high_s.pressure = 0.9;
        app.stroke_sample = Some(s_high_s);
        let s_high = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let ds = angle_diff(
            segment_angle(&s_low.segments[0]),
            segment_angle(&s_high.segments[0]),
        )
        .abs();
        eprintln!(
            "hover Pressure rotation delta={dh:.6} rad vs active stroke Pressure rotation delta={ds:.6} rad"
        );
        assert!(
            ds > 0.05,
            "Pressure rotation sensor must rotate during active stroke: ds={ds}"
        );
    }

    #[test]
    fn size_pressure_hover_default_one_and_stroke_half_scale() {
        let mut app = make_app();
        app.tools.brush.size = 80.0;
        app.tools.brush.tip.shape = TipShape::Circle;
        app.tools.brush.tip.ratio = 1.0;
        app.tools.brush.size_option = active_opt("Size", SensorId::Pressure);

        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 500.0));
        let view = view_for(view_rect, 1.0);
        let pt = Pos2::new(200.0, 200.0);

        // Hover with tablet reporting pressure 0.0 -> hover overrides to PRESSURE_DEFAULT = 1.0.
        *app.tablet.lock().unwrap() = Some(crita_input::TabletSample {
            pressure: 0.0,
            ..Default::default()
        });
        let hover_plan = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let (hw, hh) = plan_bbox(&hover_plan.segments);
        let after_hover = app.brush_outline_cache.compute_count();
        eprintln!("hover size with tablet pressure 0.0 -> outline bbox {hw:.3} x {hh:.3} pt (base diameter 80)");

        app.begin_stroke((pt.x, pt.y), 0.0);
        assert!(app.stroke.is_some());
        app.stroke_sample = Some(pen_at(pt.x, pt.y, 1.0));
        let full = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let (fw, fh) = plan_bbox(&full.segments);
        app.stroke_sample = Some(pen_at(pt.x, pt.y, 0.5));
        let half = app.brush_outline_plan(&view, view_rect, pt, 1.0).unwrap();
        let (sw, sh) = plan_bbox(&half.segments);
        let ratio = sw / fw;
        eprintln!(
            "stroke Pressure size: p=1.0 bbox {fw:.3}x{fh:.3}, p=0.5 bbox {sw:.3}x{sh:.3}, ratio={ratio:.6}"
        );

        assert!(
            hw > 60.0 && hh > 60.0,
            "hover must keep full size (not collapse to 1 pt)"
        );
        assert!(
            (hw - fw).abs() < 1.0,
            "hover full size matches p=1.0 stroke size"
        );
        assert!(
            (ratio - 0.5).abs() < 0.02,
            "p=0.5 must scale radius to ~50%: ratio={ratio}"
        );
        assert_eq!(
            app.brush_outline_cache.compute_count(),
            after_hover,
            "size/pressure changes never invalidate silhouette cache"
        );
    }

    #[test]
    fn mirror_option_reflects_vertices_after_rotation() {
        let mut app = make_app();
        app.tools.brush.size = 50.0;
        app.tools.brush.tip.shape = TipShape::Rectangle;
        app.tools.brush.tip.ratio = 0.4;
        app.tools.brush.tip.angle = 0.35;
        app.tools.brush.rotation_option.is_checked = false;
        app.tools.brush.mirror_option.option.is_checked = true;
        app.tools.brush.mirror_option.enable_horizontal = true;
        app.tools.brush.mirror_option.enable_vertical = false;
        app.tools.brush.mirror_option.option.use_curve = false;
        app.tools.brush.mirror_option.option.strength = 1.0;

        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 500.0));
        let view = view_for(view_rect, 1.0);
        let center = Pos2::new(200.0, 210.0);
        let plan = app
            .brush_outline_plan(&view, view_rect, center, 1.0)
            .unwrap();

        let outline = tip_outline(&app.tools.brush, false);
        let mut expected = Vec::new();
        outline.write_line_segments_transformed(
            [center.x, center.y],
            app.physical_brush_size() * 0.5 * view.zoom as f32,
            OutlineTransform {
                size_scale: 1.0,
                rotation: 0.35,
                mirror_h: true,
                mirror_v: false,
            },
            &mut expected,
        );
        assert_eq!(plan.segments.len(), expected.len());
        for (got, exp) in plan.segments.iter().zip(&expected) {
            for k in 0..2 {
                assert!(
                    (got[k][0] - exp[k][0]).abs() < 1e-4 && (got[k][1] - exp[k][1]).abs() < 1e-4,
                    "mirror post-rotation mismatch: {got:?} vs {exp:?}"
                );
            }
        }

        // Also verify mirror-off differs from mirror-on.
        app.tools.brush.mirror_option.option.is_checked = false;
        let unmirrored = app
            .brush_outline_plan(&view, view_rect, center, 1.0)
            .unwrap();
        assert_ne!(plan.segments[0], unmirrored.segments[0]);
    }
}

mod pasteboard {
    use super::*;
    use crate::app::outline::krita_outline_color32;

    #[test]
    fn pointer_in_pasteboard_generates_plan_and_cpu_fallback_uses_pasteboard_rgb() {
        let mut app = make_app();
        app.tools.brush.size = 40.0;
        app.tools.brush.tip.shape = TipShape::Circle;
        app.tools.brush.tip.ratio = 1.0;

        // White opaque layer on white paper; body_rect larger than view.rect (pasteboard margin).
        app.document.active_layer_mut().image =
            crita_brush_engine::SparseImage::from_dense(&Image::new(64, 64, Rgba::WHITE));
        app.document.paper = Some(Rgba::WHITE);

        let body_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
        // view.rect narrower than body_rect: page left edge sits at screen x = 100.
        let inner_view_rect = Rect::from_min_size(Pos2::new(40.0, 0.0), Vec2::new(320.0, 400.0));
        let view = CanvasView::new(inner_view_rect, Point::new(32.0, 32.0), 3.0);
        // doc center (32,32) -> screen center (200,200), so doc x=0 maps to screen x = 200 - 96 = 104.
        let screen_page_x = view.to_screen(Point::new(0.0, 0.0)).x;
        let screen_page_right = view.to_screen(Point::new(64.0, 64.0)).x;
        assert!(
            (screen_page_x - 104.0).abs() < 0.5,
            "page left x={screen_page_x}"
        );

        // Pointer inside body_rect but outside view.rect (left pasteboard strip).
        let pb_ptr = Pos2::new(20.0, 200.0);
        assert!(body_rect.contains(pb_ptr) && !inner_view_rect.contains(pb_ptr));
        let pb_plan = app
            .brush_outline_plan(&view, body_rect, pb_ptr, 1.0)
            .expect("outline generated on pasteboard");
        assert!(!pb_plan.segments.is_empty());
        // Center of outline bbox matches pointer (circle symmetric around pointer).
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for seg in &pb_plan.segments {
            min_x = min_x.min(seg[0][0]).min(seg[1][0]);
            max_x = max_x.max(seg[0][0]).max(seg[1][0]);
        }
        let bbox_cx = (min_x + max_x) * 0.5;
        assert!(
            (bbox_cx - pb_ptr.x).abs() < 1e-3,
            "centered on pointer: cx={bbox_cx} ptr={}",
            pb_ptr.x
        );

        // Pure pasteboard plan (all segments at doc x < 0, screen x < screen_page_x).
        let pure_pb = crate::app::outline::BrushOutlinePlan {
            segments: vec![[[20.0, 200.0], [60.0, 200.0]]],
            color: BRUSH_CURSOR_RGB,
        };
        let pb_rgb = [0.25, 0.25, 0.25];
        let pb_strokes = app.cpu_outline_strokes(&pure_pb, &view, pb_rgb);
        assert!(!pb_strokes.is_empty());
        let expected_pb_col = krita_outline_color32(BRUSH_CURSOR_RGB, pb_rgb);
        assert!((expected_pb_col.r() as f32 - 191.25).abs() <= 1.0);
        for (_, _, col) in &pb_strokes {
            assert_eq!(
                *col, expected_pb_col,
                "pasteboard stroke uses pasteboard_rgb in Src*(1-Dst)"
            );
        }

        // Crossing plan from left pasteboard into the page (straddling page left edge).
        let cross_x0 = screen_page_x - 60.0;
        let cross_x1 = screen_page_x + 90.0;
        let cross_plan = crate::app::outline::BrushOutlinePlan {
            segments: vec![[[cross_x0, 200.0], [cross_x1, 200.0]]],
            color: BRUSH_CURSOR_RGB,
        };
        let cross_strokes = app.cpu_outline_strokes(&cross_plan, &view, pb_rgb);
        let mut pb_count = 0usize;
        let mut page_count = 0usize;
        for (a, b, col) in &cross_strokes {
            let mid_x = (a.x + b.x) * 0.5;
            let mid_y = (a.y + b.y) * 0.5;
            let dp = view.to_doc(Pos2::new(mid_x, mid_y));
            let inside_doc = dp.x >= 0.0 && dp.y >= 0.0 && dp.x < 64.0 && dp.y < 64.0;
            if inside_doc {
                page_count += 1;
                assert_eq!(
                    *col,
                    egui::Color32::from_rgb(0, 0, 0),
                    "white layer Dst gives black outline"
                );
            } else {
                pb_count += 1;
                assert_eq!(
                    *col, expected_pb_col,
                    "pasteboard Dst gives {expected_pb_col:?}"
                );
            }
        }
        eprintln!(
            "crossing page/pasteboard line (screen x {cross_x0:.1}..{cross_x1:.1}, page {screen_page_x:.1}..{screen_page_right:.1}): {pb_count} pasteboard pieces ({:?}), {page_count} page pieces ({:?})",
            expected_pb_col, egui::Color32::from_rgb(0, 0, 0)
        );
        assert!(
            pb_count > 0 && page_count > 0,
            "crossing outline must have pieces on both sides"
        );
        assert!(
            app.canvas.is_none(),
            "CPU fallback on pasteboard leaves self.canvas lazy"
        );
    }

    #[test]
    fn giant_cross_threshold_uses_body_rect_reference_rect() {
        let mut app = make_app();
        let body_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0)); // sum = 500
                                                                                  // Small view.rect inside body_rect (sum = 100*80 = 180 area, w+h = 180).
        let inner_view_rect = Rect::from_min_size(Pos2::new(100.0, 60.0), Vec2::new(100.0, 80.0));
        let view = CanvasView::new(inner_view_rect, Point::new(32.0, 32.0), 1.0);

        // Circle bbox ~100x100 -> w+h ~200: exceeds inner view sum (180) but not body sum (500).
        app.tools.brush.size = 100.0;
        let p_pb = app
            .brush_outline_plan(&view, body_rect, Pos2::new(40.0, 100.0), 1.0)
            .unwrap();
        assert!(
            !has_cross_segments(&p_pb.segments),
            "cross threshold uses body_rect sum (500), not inner view sum (180)"
        );
    }
}
