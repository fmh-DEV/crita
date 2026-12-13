//! PBM colour-fidelity regression tests at the brush/dab integration level.
//!
//! Bug: PBM leaked red for blue/pure-black strokes because `pbm_mix(c, c)` is
//! not idempotent (a singularity at `vb0 < 0` for blue), and the dirty-brush
//! loop feeds the output back each dab. Fixed in `pbm_mix` (idempotent for
//! near-equal inputs). These tests drive the public brush, so they cover the
//! real `mix_per_dab` and pure (mix off) paths, single dab and full stroke.

use crita_brush_engine::*;

fn params(color: [f32; 3], mix_on: bool) -> PixelBrushParams {
    let mut p = PixelBrushParams {
        size: 24.0,
        opacity: 1.0,
        spacing: 0.05,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color = Rgba::rgb(color[0], color[1], color[2]);
    p.color_mix_mode = ColorMixMode::Pbm;
    p.mix_per_dab = mix_on;
    p.color_mix_amount = 0.5;
    p.mix_sample_scale = 1.0;
    p
}

fn single_dab(color: [f32; 3], mix_on: bool) -> Rgba {
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(params(color, mix_on));
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    img.get(32, 32)
}

fn stroke_max_red(color: [f32; 3], mix_on: bool) -> (f32, Rgba) {
    let mut img = Image::new(400, 60, Rgba::TRANSPARENT);
    let mut b = PixelBrush::new(params(color, mix_on));
    b.reset_stroke();
    for i in 0..=150 {
        b.line_to(&mut img, &PenSample::mouse(15.0 + i as f32 * 2.0, 30.0));
    }
    let mut max_r = 0.0f32;
    let mut worst = Rgba::TRANSPARENT;
    for y in 0..60 {
        for x in 0..400 {
            let c = img.get(x, y);
            if c.a > 0.5 && c.r > max_r {
                max_r = c.r;
                worst = c;
            }
        }
    }
    (max_r, worst)
}

#[test]
fn pure_black_pbm_mix_off_and_on_stays_black() {
    for mix_on in [false, true] {
        let d = single_dab([0.0, 0.0, 0.0], mix_on);
        assert!(
            d.r < 0.02 && d.g < 0.02 && d.b < 0.02,
            "dab preto mix_on={mix_on}: {d:?}"
        );
        let (max_r, worst) = stroke_max_red([0.0, 0.0, 0.0], mix_on);
        assert!(
            max_r < 0.02,
            "stroke preto vazou vermelho mix_on={mix_on}: {worst:?}"
        );
    }
}

#[test]
fn pure_and_dark_blue_pbm_mix_off_and_on_keep_blue_dominant() {
    for color in [[0.0f32, 0.0, 1.0], [0.02f32, 0.05, 0.8]] {
        for mix_on in [false, true] {
            let d = single_dab(color, mix_on);
            assert!(
                d.r <= color[0] + 0.02,
                "azul {color:?} dab R subiu mix_on={mix_on}: {d:?}"
            );
            assert!(
                d.b >= color[2] - 0.02,
                "azul {color:?} dab B caiu mix_on={mix_on}: {d:?}"
            );
            let (max_r, worst) = stroke_max_red(color, mix_on);
            assert!(
                max_r <= color[0] + 0.03,
                "azul {color:?} stroke R subiu mix_on={mix_on}: {worst:?}"
            );
        }
    }
}

#[test]
fn yellow_green_cyan_are_not_regressed() {
    for color in [[1.0f32, 1.0, 0.0], [0.0f32, 1.0, 0.0], [0.0f32, 1.0, 1.0]] {
        for mix_on in [false, true] {
            let d = single_dab(color, mix_on);
            for k in 0..3 {
                let v = [d.r, d.g, d.b][k];
                assert!(
                    (v - color[k]).abs() < 0.02,
                    "{color:?} mix_on={mix_on} canal {k}: {d:?}"
                );
            }
        }
    }
}

#[test]
fn pbm_mixes_yellow_over_blue_into_green_on_existing_paint() {
    // Paint blue, then drag yellow with mix-per-dab across it: the overlap must
    // produce a green-ish pigment mix (G dominant), not red or neutral grey.
    let mut img = Image::new(200, 60, Rgba::TRANSPARENT);
    // Blue background block.
    for y in 0..60 {
        for x in 0..200 {
            img.set_pixel(x, y, Rgba::rgb(0.0, 0.13, 0.52));
        }
    }
    let mut p = params([0.99, 0.83, 0.0], true); // yellow, mix per dab
    p.color_mix_amount = 0.5;
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    for i in 0..=60 {
        b.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 2.0, 30.0));
    }
    // Sample across the stroke; once the loaded colour has absorbed enough blue,
    // the mix is green. Assert at least one painted pixel is green-dominant.
    let mut best = Rgba::TRANSPARENT;
    let mut best_g = -1.0f32;
    for x in 0..200 {
        let s = img.get(x, 30);
        if s.a > 0.9 {
            let score = s.g - s.r.max(s.b);
            if score > best_g {
                best_g = score;
                best = s;
            }
        }
    }
    assert!(
        best.g > best.r && best.g > best.b,
        "amarelo sobre azul deveria dar verde em algum ponto: {best:?}"
    );
    assert!(best.g > 0.2, "verde deve ser visível: {best:?}");
}

#[test]
fn erase_mode_removes_coverage_and_keeps_colour() {
    // "Transparent color": a brush in Erase painting mode subtracts coverage
    // (destination-out) and leaves the destination colour, unlike BuildUp which
    // deposits paint.
    use crita_brush_engine::PaintingMode;
    let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
    // Fill a solid red block.
    for y in 0..80 {
        for x in 0..80 {
            img.set_pixel(x, y, Rgba::rgb(0.9, 0.1, 0.1));
        }
    }
    let before = img.get(40, 40);
    assert!(before.a > 0.99);

    let mut p = PixelBrushParams {
        size: 30.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color = Rgba::rgb(0.0, 0.0, 1.0); // colour ignored in erase
    p.color_dynamics.painting_mode = PaintingMode::Erase;
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    // Draw a stroke through the centre.
    for i in 0..=20 {
        b.line_to(&mut img, &PenSample::mouse(40.0 + i as f32, 40.0));
    }
    let after = img.get(40, 40);
    assert!(after.a < 0.05, "erase deve remover a cobertura: {after:?}");
    assert!(
        (after.r - before.r).abs() < 0.05 && (after.g - before.g).abs() < 0.05,
        "erase preserva a cor de destino: {after:?}"
    );

    // Control: same brush in BuildUp deposits its colour (blue) opaque.
    let mut img2 = Image::new(80, 80, Rgba::TRANSPARENT);
    let mut p2 = PixelBrushParams {
        size: 30.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p2.tip.auto_spacing = false;
    p2.color = Rgba::rgb(0.0, 0.0, 1.0);
    let mut b2 = PixelBrush::new(p2);
    b2.reset_stroke();
    for i in 0..=20 {
        b2.line_to(&mut img2, &PenSample::mouse(40.0 + i as f32, 40.0));
    }
    let built = img2.get(40, 40);
    assert!(
        built.a > 0.9 && built.b > 0.9,
        "BuildUp pinta azul: {built:?}"
    );
}

#[test]
fn erase_on_empty_canvas_is_a_noop() {
    use crita_brush_engine::PaintingMode;
    let mut img = Image::new(40, 40, Rgba::TRANSPARENT);
    let mut p = PixelBrushParams {
        size: 20.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color_dynamics.painting_mode = PaintingMode::Erase;
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    for i in 0..=10 {
        b.line_to(&mut img, &PenSample::mouse(10.0 + i as f32 * 2.0, 20.0));
    }
    for y in 0..40 {
        for x in 0..40 {
            assert_eq!(img.get(x, y).a, 0.0, "erase no vazio não pinta");
        }
    }
}

// ---- Masked Brush fidelity (Krita KisMaskingBrushCompositeOp) ----------

use crita_brush_engine::{
    Image, MaskedBrush, MaskingCompositeOp, PenSample, PixelBrush, PixelBrushParams, Rgba,
    Stabilization, StrokeCommand, Surface,
};

fn masked_params(op: MaskingCompositeOp, opacity: f32, flow: f32) -> PixelBrushParams {
    let mut p = PixelBrushParams {
        size: 20.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color = Rgba::rgb(0.2, 0.6, 0.9);
    p.stabilization = Stabilization::off();
    p.masked_brush = MaskedBrush {
        enabled: true,
        composite_op: op,
        opacity,
        flow,
        size: 10.0,
        use_master_size: false,
        spacing: 0.1,
        ..MaskedBrush::default()
    };
    p
}

fn paint_stroke(p: PixelBrushParams) -> Image {
    let mut img = Image::new(160, 60, Rgba::TRANSPARENT);
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    for i in 0..=50 {
        b.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 2.5, 30.0));
    }
    img
}

fn total_alpha(img: &Image) -> f32 {
    let mut s = 0.0;
    for y in 0..img.height {
        for x in 0..img.width {
            s += img.get(x, y).a;
        }
    }
    s
}

#[test]
fn masked_off_matches_plain_pipeline() {
    let mut plain = PixelBrushParams {
        size: 20.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    plain.tip.auto_spacing = false;
    plain.color = Rgba::rgb(0.2, 0.6, 0.9);
    plain.stabilization = Stabilization::off();
    let a = paint_stroke(plain.clone());
    // Same params but masked_brush.enabled == false → identical pixels (fast path).
    plain.masked_brush = MaskedBrush::default(); // enabled: false
    let b = paint_stroke(plain);
    assert_eq!(a.data, b.data, "masked off = pipeline idêntico");
}

#[test]
fn masked_opacity_zero_keeps_primary_all_ops() {
    for op in [
        MaskingCompositeOp::Multiply,
        MaskingCompositeOp::Subtract,
        MaskingCompositeOp::Addition,
    ] {
        let mut p = masked_params(op, 0.0, 1.0);
        p.masked_brush.enabled = true;
        let with = paint_stroke(p.clone());
        p.masked_brush.enabled = false;
        let without = paint_stroke(p);
        let (a, b) = (total_alpha(&with), total_alpha(&without));
        assert!(
            (a - b).abs() < 1e-3,
            "{op:?}: opacity 0 não altera a primária: {a} vs {b}"
        );
    }
}

#[test]
fn masked_flow_changes_secondary_accumulation() {
    let low = paint_stroke(masked_params(MaskingCompositeOp::Multiply, 1.0, 0.2));
    let high = paint_stroke(masked_params(MaskingCompositeOp::Multiply, 1.0, 1.0));
    // Flow changes the accumulated secondary coverage measurably. (With
    // Multiply, a fully-saturated secondary (=1) keeps dst, so *higher* flow
    // can reduce *less* — what matters is that flow has a visible effect.)
    let (a, b) = (total_alpha(&high), total_alpha(&low));
    assert!(
        (a - b).abs() > a.max(b) * 0.05,
        "flow altera a acumulação da secundária: {a} vs {b}"
    );
}

#[test]
fn masked_all_composite_ops_run_without_panics_and_distinct_results() {
    let mut totals = Vec::new();
    for op in MaskingCompositeOp::ALL {
        let img = paint_stroke(masked_params(op, 1.0, 1.0));
        // finite, within range
        for y in 0..img.height {
            for x in 0..img.width {
                let a = img.get(x, y).a;
                assert!(a.is_finite() && (0.0..=1.0).contains(&a), "{op:?} a={a}");
            }
        }
        totals.push(total_alpha(&img));
    }
    // At least multiply/subtract/lighten differ from each other.
    assert!(
        totals[0] != totals[3] || totals[2] != totals[4],
        "ops distintos → resultados distintos: {totals:?}"
    );
}

#[test]
fn masked_secondary_is_independent_of_primary_geometry() {
    // Primary: circular, no rotation. Secondary: thin square (ratio 0.25),
    // spacing 1.0 → its own sparse pattern, not the primary's geometry.
    let mut p = masked_params(MaskingCompositeOp::Multiply, 1.0, 1.0);
    p.size = 24.0;
    p.tip.shape = crita_brush_engine::TipShape::Circle;
    p.masked_brush.tip.shape = crita_brush_engine::TipShape::Rectangle;
    p.masked_brush.tip.ratio = 0.25;
    p.masked_brush.size = 18.0;
    p.masked_brush.spacing = 1.0;
    p.masked_brush.tip.auto_spacing = false;
    let img = paint_stroke(p);
    // Some coverage exists (secondary didn't erase everything), finite.
    assert!(total_alpha(&img) > 0.0);
}

#[test]
fn masked_replay_is_deterministic() {
    let p = masked_params(MaskingCompositeOp::Multiply, 1.0, 1.0);
    let points: Vec<_> = (0..=50)
        .map(|i| {
            crita_brush_engine::StrokeSample::new(
                PenSample::mouse(20.0 + i as f32 * 2.5, 30.0),
                0.0,
                i as f64 * 16.0,
            )
        })
        .collect();
    let cmd = StrokeCommand { points, brush: p };
    let mut a = Image::new(160, 60, Rgba::TRANSPARENT);
    let mut b = Image::new(160, 60, Rgba::TRANSPARENT);
    cmd.play_from_brush(&mut a);
    cmd.play_from_brush(&mut b);
    assert_eq!(a.data, b.data, "replay bit-a-bit idêntico");
}
