//! Curve/sensor widgets and the spacing bar helpers shared by the brush editor
//! and the Tool Settings: the sensor enable/disable helpers, the editable
//! response curve, and the non-linear spacing slider mapping.

use crita_brush_engine::{CubicCurve, CurveMode, CurveOption, CurvePoint, SensorData, SensorId};
use eframe::egui::{self, Pos2, Sense, Stroke, Vec2};

/// Ensures the sensor exists in the option so it can carry its own curve,
/// without changing its activation state (Krita keeps a curve per sensor even
/// when the checkbox is empty).
pub(crate) fn ensure_sensor(opt: &mut CurveOption, id: SensorId) {
    if !opt.sensors.iter().any(|s| s.id == id) {
        opt.sensors.push(SensorData::new(id));
    }
}

pub(crate) fn set_sensor(opt: &mut CurveOption, id: SensorId, active: bool) {
    if let Some(s) = opt.sensors.iter_mut().find(|s| s.id == id) {
        s.is_active = active;
    } else if active {
        let mut s = SensorData::new(id);
        s.is_active = true;
        opt.sensors.push(s);
    }
}

pub(crate) fn curve_mode_label(mode: CurveMode) -> &'static str {
    match mode {
        CurveMode::Multiply => "multiply",
        CurveMode::Add => "add",
        CurveMode::Max => "max",
        CurveMode::Min => "min",
        CurveMode::Difference => "difference",
    }
}

/// Interactive cubic curve editor: drag points, double-click to add,
/// right-click to remove an interior point.
pub(crate) fn curve_editor(ui: &mut egui::Ui, curve: &mut CubicCurve, drag: &mut Option<usize>) {
    // Responsivo: cresce até 210 px em painéis largos e encolhe até a largura
    // disponível em painéis estreitos. O `.min(avail)` garante que o quadrado
    // NUNCA ultrapasse a coluna (era isso que o empurrava para baixo da barra
    // de rolagem).
    let avail = ui.available_width().max(0.0);
    let side = avail.clamp(60.0, 210.0).min(avail);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    let to_screen = |x: f32, y: f32| {
        Pos2::new(
            rect.left() + x * rect.width(),
            rect.bottom() - y * rect.height(),
        )
    };
    let from_screen = |p: Pos2| {
        (
            ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0),
            ((rect.bottom() - p.y) / rect.height().max(1.0)).clamp(0.0, 1.0),
        )
    };
    let nearest = |points: &[CurvePoint], p: Pos2| -> Option<usize> {
        points
            .iter()
            .enumerate()
            .map(|(i, q)| (i, to_screen(q.x as f32, q.y as f32).distance(p)))
            .filter(|(_, d)| *d < 9.0)
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .map(|(i, _)| i)
    };

    if response.drag_started() {
        *drag = response
            .interact_pointer_pos()
            .and_then(|p| nearest(curve.points(), p));
    }
    if response.dragged() {
        if let (Some(i), Some(p)) = (*drag, response.interact_pointer_pos()) {
            let mut pts = curve.points().to_vec();
            let (mut x, y) = from_screen(p);
            if i == 0 {
                x = 0.0;
            } else if i == pts.len() - 1 {
                x = 1.0;
            } else {
                let lo = (pts[i - 1].x as f32 + 0.01).min(0.99);
                let hi = (pts[i + 1].x as f32 - 0.01).max(0.01);
                x = x.clamp(lo, hi);
            }
            pts[i].x = x as f64;
            pts[i].y = y as f64;
            *curve = CubicCurve::from_points(&pts);
        }
    }
    if response.drag_stopped() {
        *drag = None;
    }
    if response.secondary_clicked() {
        if let Some(p) = response.interact_pointer_pos() {
            if let Some(i) = nearest(curve.points(), p) {
                if i > 0 && i < curve.points().len() - 1 {
                    let mut v = curve.points().to_vec();
                    v.remove(i);
                    *curve = CubicCurve::from_points(&v);
                }
            }
        }
    }
    if response.double_clicked() {
        if let Some(p) = response.interact_pointer_pos() {
            let (x, y) = from_screen(p);
            let mut pts = curve.points().to_vec();
            if x > 0.01 && x < 0.99 && pts.iter().all(|q| (q.x as f32 - x).abs() > 0.02) {
                pts.push(CurvePoint {
                    x: x as f64,
                    y: y as f64,
                    is_corner: false,
                });
                *curve = CubicCurve::from_points(&pts);
            }
        }
    }

    // Theme-driven curve editor: the canvas uses the theme's sunken background,
    // the grid the weak text colour, the curve the primary text colour — so it
    // reads on the light craft theme instead of a hardcoded dark box.
    let visuals = ui.visuals();
    let bg = visuals.extreme_bg_color;
    let grid = visuals.weak_text_color().gamma_multiply(0.5);
    let curve_ink = visuals.text_color();
    let accent = visuals.selection.bg_fill;
    painter.rect_filled(rect, egui::CornerRadius::ZERO, bg);
    for i in 1..4 {
        let f = i as f32 / 4.0;
        painter.line_segment(
            [to_screen(f, 0.0), to_screen(f, 1.0)],
            Stroke::new(1.0, grid),
        );
        painter.line_segment(
            [to_screen(0.0, f), to_screen(1.0, f)],
            Stroke::new(1.0, grid),
        );
    }
    painter.line_segment(
        [to_screen(0.0, 0.0), to_screen(1.0, 1.0)],
        Stroke::new(1.0, grid),
    );

    let mut prev = to_screen(0.0, curve.value(0.0) as f32);
    for i in 1..=64 {
        let x = i as f64 / 64.0;
        let p = to_screen(x as f32, curve.value(x) as f32);
        painter.line_segment([prev, p], Stroke::new(2.0, curve_ink));
        prev = p;
    }
    for (i, q) in curve.points().iter().enumerate() {
        let p = to_screen(q.x as f32, q.y as f32);
        let r = if *drag == Some(i) { 5.5 } else { 4.0 };
        painter.circle_filled(p, r, accent);
        painter.circle_stroke(p, r, Stroke::new(1.5, curve_ink));
    }
    ui.label("drag points · double-click adds · right-click removes");
}

/// The brush tip as an RGBA image for the Picture preview (Krita:
/// `KisAutoBrush::image()`): the mask is generated at a fixed radius with the
/// tip's ratio and angle, so the preview shows shape, fade, spikes and
/// randomness. Black with alpha, over the Picture's checker.
/// Spacing slider bounds and curve. The real value stays the decimal fraction
/// (0.02..=10.00, the engine/preset unit); only the bar POSITION is remapped
/// through a power curve so the low range gets most of the travel: with
/// `SPACING_POW = 0.30`, 1.00 sits at ~50 % of the bar, 5.00 at ~81 % and 10.00
/// at the end — the Krita-like non-linear feel. Because the value is derived
/// from the fraction and the fraction from the value, drag and typed input
/// agree and the number applied to the brush is exact.
const SPACING_MIN: f64 = 0.02;
const SPACING_MAX: f64 = 10.0;
const SPACING_POW: f64 = 0.30;

/// Bar fraction (0..=1) for a spacing value (the inverse mapping).
pub(crate) fn spacing_curve_frac(value: f64) -> f64 {
    let norm = ((value.clamp(SPACING_MIN, SPACING_MAX) - SPACING_MIN)
        / (SPACING_MAX - SPACING_MIN))
        .clamp(0.0, 1.0);
    norm.powf(SPACING_POW)
}

/// Spacing value for a bar fraction (0..=1).
pub(crate) fn spacing_from_frac(frac: f64) -> f64 {
    let frac = frac.clamp(0.0, 1.0);
    SPACING_MIN + frac.powf(1.0 / SPACING_POW) * (SPACING_MAX - SPACING_MIN)
}

/// Non-linear Spacing slider. Maps the value over the bar fraction through the
/// same `spacing_curve_frac` curve (a `SliderField` with a `Custom` scale), so
/// `Spacing` shows and accepts a typed value beside the `Auto` checkbox and
/// drags live. Reads the live value (`out.value().is_some()`), not
/// `response.changed()`, so a drag updates every frame. Returns `true` when the
/// value changed this pass.
pub(crate) fn spacing_slider(ui: &mut egui::Ui, value: &mut f32, label: &str) -> bool {
    use craft::ui::contract::{Bind, Show as _};
    use craft::ui::form::SliderField;
    use craft::ui::value_drag::SliderScale;
    // Track position (0..1) <-> spacing value, through the shared curve.
    let position = |v: f64, _min: f64, _max: f64| spacing_curve_frac(v);
    let value_at = |t: f64, _min: f64, _max: f64| spacing_from_frac(t);
    let mut v = f64::from(*value);
    let live = ui
        .vertical(|ui| {
            SliderField::new(
                label.to_owned(),
                Bind::bound(&mut v),
                SPACING_MIN..=SPACING_MAX,
            )
            .scale(SliderScale::custom(position, value_at))
            .typed_decimals(2)
            .show(ui)
            .value()
            .copied()
        })
        .inner;
    if live.is_some() {
        *value = v as f32;
    }
    live.is_some()
}
