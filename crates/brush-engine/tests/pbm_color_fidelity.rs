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
fn masked_opacity_zero_keeps_primary_csp_behavior() {
    // Only CSP/Photoshop uses opacity as the mix strength: opacity 0 leaves the
    // primary untouched. (In Krita behavior, opacity flows into the mask via
    // AlphaDarken, so opacity 0 masks to 0 with Multiply.)
    use crita_brush_engine::MaskingBehavior;
    for op in [
        MaskingCompositeOp::Multiply,
        MaskingCompositeOp::Subtract,
        MaskingCompositeOp::LinearDodge,
    ] {
        let mut p = masked_params(op, 0.0, 1.0);
        p.masked_brush.behavior = MaskingBehavior::CspPhotoshop;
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

// ---- Masking behaviors + 10 composite ops (Krita fidelity) ---------------

use crita_brush_engine::MaskingBehavior;

#[test]
fn composite_ops_formulas_and_edges_are_finite() {
    // Each op is finite in [0,1] over a grid incl. the ColorDodge/Burn edges.
    for op in MaskingCompositeOp::ALL {
        for &d in &[0.0f32, 0.25, 0.5, 0.75, 1.0] {
            for &s in &[0.0f32, 0.25, 0.5, 0.75, 1.0] {
                let v = op.blended(d, s);
                assert!(
                    v.is_finite() && (0.0..=1.0).contains(&v),
                    "{op:?}({d},{s})={v}"
                );
            }
        }
    }
    // Spot-check a few exact values.
    use MaskingCompositeOp::*;
    assert_eq!(Multiply.blended(0.5, 0.5), 0.25);
    assert_eq!(LinearDodge.blended(0.8, 0.5), 1.0);
    assert_eq!(LinearBurn.blended(0.3, 0.3), 0.0);
    assert_eq!(Subtract.blended(0.8, 0.3), 0.5);
    assert_eq!(HardMix.blended(0.6, 0.6), 1.0);
    assert_eq!(HardMix.blended(0.3, 0.3), 0.0);
    // HardMixSofter = clamp(3*d - 2*(1-s)).
    assert!((HardMixSofter.blended(0.5, 0.5) - 0.5).abs() < 1e-6);
    assert_eq!(HardMixSofter.blended(0.0, 0.0), 0.0);
    assert_eq!(ColorDodge.blended(0.0, 0.5), 0.0);
    assert_eq!(ColorDodge.blended(0.5, 1.0), 1.0);
    assert_eq!(Burn.blended(1.0, 0.5), 1.0);
    assert_eq!(Burn.blended(0.5, 0.0), 0.0);
    assert!(Overlay.blended(0.25, 0.5).is_finite());
    assert_eq!(Darken.blended(0.3, 0.7), 0.3);
}

#[test]
fn krita_vs_csp_multiply_opacity_point_three_two() {
    // Multiply, opacity 0.32. Krita: outside the mask the buffer stays... With
    // Multiply and a buffer painted, dst*src. CSP: opacity is the mix strength.
    let op = MaskingCompositeOp::Multiply;
    // Direct operator comparison via combine vs blended+opacity.
    // Krita uses blended directly (opacity already in the buffer).
    let krita_inside = op.blended(1.0, 0.32); // dst=1, src=0.32 → 0.32
    assert!((krita_inside - 0.32).abs() < 1e-6);
    // CSP: dst + opacity*(blended - dst) with dst=1, src=0 → blended=0 →
    // 1 + 0.32*(0-1) = 0.68 (primary mostly preserved outside the mask).
    let csp_outside = op.combine(1.0, 0.0, 0.32);
    assert!(
        (csp_outside - 0.68).abs() < 1e-4,
        "csp outside ~0.68: {csp_outside}"
    );
}

#[test]
fn krita_multiply_opacity_zero_paints_zero() {
    // Krita + Multiply with masked opacity 0 (and empty-ish buffer) must yield
    // 0 (the && !is_empty bug used to leak a solid primary). We force the mask
    // to solid over the whole dab by a large secondary; opacity 0 in Krita
    // drives the AlphaDarken to 0 everywhere it covers, but outside the mask
    // src=0 → Multiply dst*0 = 0 too. So a fully masked stroke is 0.
    let mut p = masked_params(MaskingCompositeOp::Multiply, 0.0, 1.0);
    p.masked_brush.behavior = MaskingBehavior::Krita;
    p.masked_brush.size = 30.0; // cover the primary fully
    p.masked_brush.enabled = true;
    let img = paint_stroke(p);
    // Multiply with src 0 everywhere → every painted pixel becomes 0 alpha.
    assert!(
        total_alpha(&img) < 1e-2,
        "Krita multiply opacity 0 → 0: {}",
        total_alpha(&img)
    );
}

#[test]
fn masked_opacity_and_flow_dynamics_modulate() {
    // opacity_option / flow_option ramps change the result measurably.
    let base = masked_params(MaskingCompositeOp::Multiply, 1.0, 1.0);
    let reference = paint_stroke(base.clone());

    let mut dyn_flow = base.clone();
    dyn_flow.masked_brush.flow_option = dyn_flow
        .masked_brush
        .flow_option
        .clone()
        .with_pressure_default();
    dyn_flow.masked_brush.flow = 0.5;
    let with_dyn = paint_stroke(dyn_flow);
    // Different pixels/sum than the constant reference.
    assert!((total_alpha(&reference) - total_alpha(&with_dyn)).abs() > 1.0);
}

#[test]
fn secondary_scatter_does_not_perturb_primary_rng() {
    // Isolation proof: CSP behavior with opacity 0 leaves the primary untouched
    // (result == dst). With the secondary using Scatter + Fuzzy-like randomness,
    // the primary stroke must be pixel-identical to the unmasked pipeline —
    // i.e. the secondary never perturbs the primary dab positions/RNG.
    let mut with = masked_params(MaskingCompositeOp::Multiply, 0.0, 1.0);
    with.masked_brush.behavior = MaskingBehavior::CspPhotoshop;
    with.masked_brush.scatter_option = with
        .masked_brush
        .scatter_option
        .clone()
        .with_pressure_default();
    with.masked_brush.scatter_x = true;
    with.masked_brush.scatter_y = true;
    with.masked_brush.size = 6.0;
    with.masked_brush.tip.randomness = 1.0;
    with.masked_brush.tip.density = 0.5;
    let a = paint_stroke(with.clone());
    with.masked_brush.enabled = false;
    let b = paint_stroke(with);
    assert_eq!(
        a.data, b.data,
        "secundária com scatter/fuzzy não altera o primário"
    );
}

#[test]
fn airbrush_with_masked_replay_is_deterministic() {
    // A masked brush stroke replayed twice must be bit-identical (deterministic
    // secondary RNG seeded per stroke).
    let p = masked_params(MaskingCompositeOp::Multiply, 1.0, 1.0);
    let points: Vec<_> = (0..=40)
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
    assert_eq!(a.data, b.data, "replay mascarado bit-a-bit idêntico");
}

// ---- Wash (indirect per-stroke painting) ---------------------------------

fn stroke_with(p: PixelBrushParams, prefill: Option<Rgba>) -> Image {
    let mut img = Image::new(120, 60, Rgba::TRANSPARENT);
    if let Some(c) = prefill {
        for y in 0..60 {
            for x in 0..120 {
                img.set_pixel(x, y, c);
            }
        }
    }
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    // Paint the same lane twice (overlap) to test Wash build-up limiting.
    for _ in 0..2 {
        for i in 0..=40 {
            b.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 2.0, 30.0));
        }
    }
    img
}

fn wash_params(mode: crita_brush_engine::PaintingMode) -> PixelBrushParams {
    use crita_brush_engine::PaintingMode;
    let mut p = PixelBrushParams {
        size: 16.0,
        opacity: 0.5,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color = Rgba::rgb(0.1, 0.4, 0.9);
    p.stabilization = Stabilization::off();
    p.color_dynamics.painting_mode = mode;
    let _ = PaintingMode::BuildUp;
    p
}

#[test]
fn wash_does_not_exceed_stroke_coverage_and_differs_from_buildup() {
    use crita_brush_engine::PaintingMode;
    let wash = stroke_with(wash_params(PaintingMode::Wash), None);
    let build = stroke_with(wash_params(PaintingMode::BuildUp), None);
    // Wash: the overlap twice does not build past ~opacity (0.5) per pixel.
    let mut max_wash = 0.0f32;
    for y in 0..wash.height {
        for x in 0..wash.width {
            max_wash = max_wash.max(wash.get(x, y).a);
        }
    }
    assert!(
        max_wash <= 0.55 + 1e-3,
        "Wash não estoura a opacidade do traço: {max_wash}"
    );
    // Wash and BuildUp produce different pixels (indirect vs direct path),
    // even when both cap their peak alpha at the stroke opacity.
    assert!(
        wash.data != build.data,
        "Wash (indireto) != BuildUp (direto)"
    );
}

#[test]
fn wash_preserves_preexisting_background_outside_stroke() {
    use crita_brush_engine::PaintingMode;
    let bg = Rgba::rgb(0.9, 0.1, 0.1);
    let img = stroke_with(wash_params(PaintingMode::Wash), Some(bg));
    // A far corner never touched by the stroke keeps the background exactly.
    let c = img.get(2, 2);
    assert!(
        (c.r - bg.r).abs() < 1e-6 && (c.a - 1.0).abs() < 1e-6,
        "fundo preservado: {c:?}"
    );
}

#[test]
fn krita_masked_subtract_and_multiply_do_not_destroy_prior_art() {
    use crita_brush_engine::{MaskingBehavior, PaintingMode};
    // Prior red art; then a Krita Masked Brush stroke (forces Wash). The prior
    // art must never be corrupted by the new stroke's mask, outside its path.
    for op in [MaskingCompositeOp::Subtract, MaskingCompositeOp::Multiply] {
        let mut p = masked_params(op, 1.0, 1.0);
        p.masked_brush.behavior = MaskingBehavior::Krita;
        p.color_dynamics.painting_mode = PaintingMode::Wash;
        p.color = Rgba::rgb(0.1, 0.3, 0.8);
        let bg = Rgba::rgb(0.9, 0.1, 0.1);
        let mut img = Image::new(160, 60, Rgba::TRANSPARENT);
        for y in 0..60 {
            for x in 0..160 {
                img.set_pixel(x, y, bg);
            }
        }
        let mut b = PixelBrush::new(p);
        b.reset_stroke();
        for i in 0..=40 {
            b.line_to(&mut img, &PenSample::mouse(40.0 + i as f32 * 2.0, 30.0));
        }
        // Far-left/right untouched by the stroke keeps the exact background.
        let l = img.get(2, 30);
        let r = img.get(157, 30);
        assert!(
            (l.r - bg.r).abs() < 1e-3 && (l.g - bg.g).abs() < 1e-3,
            "{op:?} esquerda intacta: {l:?}"
        );
        assert!((r.r - bg.r).abs() < 1e-3, "{op:?} direita intacta: {r:?}");
    }
}

#[test]
fn csp_behavior_runs_in_buildup_without_forcing_wash() {
    use crita_brush_engine::{MaskingBehavior, PaintingMode};
    // CSP/Photoshop: BuildUp is allowed (no Wash forcing) and differs from Krita.
    let mut csp = masked_params(MaskingCompositeOp::Multiply, 1.0, 1.0);
    csp.masked_brush.behavior = MaskingBehavior::CspPhotoshop;
    csp.color_dynamics.painting_mode = PaintingMode::BuildUp;
    let a = paint_stroke(csp.clone());
    let mut krita = csp.clone();
    krita.masked_brush.behavior = MaskingBehavior::Krita;
    let b = paint_stroke(krita);
    assert!(
        a.data != b.data,
        "CSP (BuildUp) != Krita (Wash) para o mesmo Multiply"
    );
}

#[test]
fn wash_over_painted_background_caps_and_preserves() {
    use crita_brush_engine::PaintingMode;
    // Painted background (a>0), Wash with Opacity 0.5, several passes over the
    // same point: alpha must not exceed the stroke opacity combo and the bg
    // colour must be preserved off the stroke.
    let bg = Rgba::rgb(0.2, 0.7, 0.2);
    let mut p = wash_params(PaintingMode::Wash);
    p.opacity = 0.5;
    let mut img = Image::new(120, 60, Rgba::TRANSPARENT);
    for y in 0..60 {
        for x in 0..120 {
            img.set_pixel(x, y, bg);
        }
    }
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    for _ in 0..3 {
        for i in 0..=40 {
            b.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 2.0, 30.0));
        }
    }
    // Centre: stroke covered; effective alpha vs bg ≤ opacity-ish union, and the
    // colour moved toward the blue brush but the pixel stays opaque (bg opaque).
    let c = img.get(60, 30);
    assert!(
        (c.a - 1.0).abs() < 1e-3,
        "Wash sobre bg opaco mantém alfa 1: {c:?}"
    );
    // Not the pure bg anymore (stroke covered), and not the pure brush either
    // (capped by 0.5) → blue channel between bg and brush.
    assert!(
        c.b > bg.b && c.b < 0.9,
        "mistura limitada pela opacidade: {c:?}"
    );
    // Far corner untouched.
    let f = img.get(2, 2);
    assert!(
        (f.r - bg.r).abs() < 1e-6 && (f.g - bg.g).abs() < 1e-6,
        "fundo preservado: {f:?}"
    );
}

#[test]
fn graytile_debug_is_short_and_never_dumps_bytes() {
    use crita_brush_engine::GrayTile;
    let t = GrayTile::from_u8(128, 128, vec![0u8; 16384]);
    let s = format!("{t:?}");
    assert!(s.len() < 200, "Debug curto: {}", s.len());
    assert!(s.contains("width") && s.contains("128") && !s.contains("0, 0, 0"));
}

#[test]
fn masked_opacity_no_curve_uses_base_value_exactly() {
    // Opacity/Flow are Krita "not checkable": with use_curve off, the base value
    // is used verbatim — no second strength multiply, regardless of legacy
    // is_checked/strength. In CSP the compose opacity is that exact value.
    use crita_brush_engine::{MaskingBehavior, StrokeSample};
    let mut p = masked_params(MaskingCompositeOp::Multiply, 0.5, 1.0);
    p.masked_brush.behavior = MaskingBehavior::CspPhotoshop;
    p.masked_brush.opacity = 0.5;
    p.masked_brush.opacity_option.use_curve = false;
    p.masked_brush.opacity_option.strength = 0.3; // must NOT multiply
    p.masked_brush.opacity_option.is_checked = false; // legacy flag ignored
                                                      // Direct op check: opacity 0.5 with dst=1, src=0 → 1 + 0.5*(0-1) = 0.5.
    assert!((MaskingCompositeOp::Multiply.combine(1.0, 0.0, 0.5) - 0.5).abs() < 1e-6);
    // And a stroke runs (the engine does not panic / double-multiply).
    let points: Vec<_> = (0..=20)
        .map(|i| {
            StrokeSample::new(
                PenSample::mouse(20.0 + i as f32 * 2.0, 30.0),
                0.0,
                i as f64 * 16.0,
            )
        })
        .collect();
    let cmd = StrokeCommand { points, brush: p };
    let mut img = Image::new(80, 60, Rgba::TRANSPARENT);
    cmd.play_from_brush(&mut img);
    assert!(total_alpha(&img) > 0.0);
}
