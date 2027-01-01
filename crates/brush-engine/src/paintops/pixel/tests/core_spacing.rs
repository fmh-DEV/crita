mod core_tests {
    use super::super::super::*;

    fn auto(params: &mut PixelBrushParams, size: f32, ratio: f32, ds: f32) {
        params.size = size;
        params.device_scale = ds;
        params.tip.auto_spacing = true;
        params.tip.auto_spacing_coeff = 1.0;
        params.tip.spikes = 2;
        params.tip.ratio = ratio;
    }

    #[test]
    fn auto_spacing_is_per_axis_with_low_ratio() {
        let mut p = PixelBrushParams::default();
        auto(&mut p, 170.0, 0.19, 2.0);
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        // doc: largura 85, altura 85·0.19 = 16.15; √ → 9.22 / 4.02; ×ds=2.
        assert!((sx - 2.0 * 85.0f32.sqrt()).abs() < 1e-3, "sx={sx}");
        assert!((sy - 2.0 * 16.15f32.sqrt()).abs() < 1e-3, "sy={sy}");
        assert!(sy < sx, "eixo curto anda menos: {sx} vs {sy}");
    }

    #[test]
    fn auto_spacing_is_isotropic_for_a_square_tip() {
        let mut p = PixelBrushParams::default();
        auto(&mut p, 80.0, 1.0, 1.0);
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        assert!(
            (sx - sy).abs() < 1e-5,
            "ratio 1 → espaçamento igual: {sx} vs {sy}"
        );
        assert!((sx - 80.0f32.sqrt()).abs() < 1e-4);
    }

    #[test]
    fn auto_spacing_squares_the_metric_above_two_spikes() {
        let mut p = PixelBrushParams::default();
        auto(&mut p, 80.0, 0.2, 1.0);
        p.tip.spikes = 3;
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        // lieAboutDabShape: spikes > 2 usa a métrica quadrada (max axis).
        assert!((sx - sy).abs() < 1e-5, "spikes>2 quadrado: {sx} vs {sy}");
        assert!((sx - 80.0f32.sqrt()).abs() < 1e-4);
    }

    #[test]
    fn manual_spacing_uses_the_ratio_on_the_short_axis() {
        let mut p = PixelBrushParams {
            size: 100.0,
            device_scale: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.tip.spikes = 2;
        p.tip.ratio = 0.25;
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        assert!((sx - 10.0).abs() < 1e-4, "sx={sx}");
        assert!((sy - 2.5).abs() < 1e-4, "sy={sy}");
    }

    /// The per-dab (dynamic) Ratio must drive the spacing: a `tip.ratio` of 1.0
    /// with a Ratio option that thins `dyn_.geometry.ratio` to 0.2 must shrink
    /// the short-axis step to ~0.2 of the full-circle step (not stay at the tip
    /// value). This is the `SK2-06` bug (tip ratio 1.0, thinning via a tilt
    /// Ratio curve → thin strokes were dotted/spaced for a 200 px circle).
    #[test]
    fn spacing_for_uses_dynamic_ratio() {
        use crate::curve::{CubicCurve, CurvePoint};
        use crate::sensors::{CurveOption, SensorData, SensorId, SensorInput, StrokeMetrics};
        // A curve that maps every input to 0.2 (flat) → dynamic ratio 0.2.
        let flat_low = CubicCurve::from_points(&[
            CurvePoint {
                x: 0.0,
                y: 0.2,
                is_corner: false,
            },
            CurvePoint {
                x: 1.0,
                y: 0.2,
                is_corner: false,
            },
        ]);
        let mut pressure = SensorData::new(SensorId::Pressure);
        pressure.is_active = true;

        let mut p = PixelBrushParams {
            size: 200.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.tip.ratio = 1.0; // full circle on the tip itself
        p.tip.spikes = 2;
        let mut ratio_option = CurveOption::new("Ratio");
        ratio_option.is_checked = true;
        ratio_option.use_curve = true;
        ratio_option.use_same_curve = true;
        ratio_option.common_curve = flat_low;
        ratio_option.strength = 1.0;
        ratio_option.strength_max = 1.0;
        ratio_option.sensors = vec![pressure];
        p.ratio_option = ratio_option;

        let mut metrics = StrokeMetrics::new(1);
        let input: SensorInput = metrics.register_dab(&crate::PenSample::mouse(0.0, 0.0));
        let dyn_ = dynamics(&p, &input, &mut metrics);
        // Sanity: the dynamic ratio actually collapsed to 0.2.
        assert!(
            (dyn_.geometry.ratio - 0.2).abs() < 1e-4,
            "dynamic ratio 0.2 (veio {})",
            dyn_.geometry.ratio
        );

        let (_sx, sy) = spacing_for(&p, &dyn_, &input, &metrics);
        // Full-circle step on the short axis: size 200 · 0.1 = 20 px. With the
        // dynamic ratio 0.2 it must be ~4 px, NOT 20 px (tip.ratio == 1.0).
        assert!(
            (sy - 4.0).abs() < 0.2,
            "step_y usa o ratio dinâmico (~4 px), não o do tip (20 px): {sy}"
        );
        // The long axis is unaffected by ratio: 200 · 0.1 = 20 px.
        assert!((_sx - 20.0).abs() < 0.2, "step_x ~20 px ({_sx})");
    }

    /// `Spacing/Isotropic = true` must give the SAME step on both axes (the
    /// larger one) even with `ratio < 1.0`; `false` keeps the anisotropic pair.
    #[test]
    fn isotropic_spacing_uses_the_larger_axis_and_anisotropic_defaults_off() {
        let mut p = PixelBrushParams {
            size: 100.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.tip.spikes = 2;
        // ratio 0.5 → anisotropic (10.0, 5.0).
        let aniso = effective_spacing_px_ratio(&p, 1.0, 1.0, 0.5);
        assert!((aniso.0 - 10.0).abs() < 1e-3, "sx {}", aniso.0);
        assert!((aniso.1 - 5.0).abs() < 1e-3, "sy {}", aniso.1);
        assert!(!p.isotropic_spacing, "default anisotropic");

        p.isotropic_spacing = true;
        let iso = effective_spacing_px_ratio(&p, 1.0, 1.0, 0.5);
        assert!(
            (iso.0 - 10.0).abs() < 1e-3 && (iso.1 - 10.0).abs() < 1e-3,
            "iso {iso:?}"
        );
        assert_eq!(iso.0, iso.1, "eixos iguais quando isotrópico");
    }

    /// The `.kpp` TexturingMode integer indices must match Krita 5's
    /// `KisTextureOptionData::TexturingMode` exactly.
    #[test]
    fn texturing_mode_indices_match_krita_5() {
        use crate::paintops::pixel::params::TexturingMode;
        let expect = [
            (0, TexturingMode::Multiply),
            (1, TexturingMode::Subtract),
            (2, TexturingMode::Lightness),
            (3, TexturingMode::Gradient),
            (4, TexturingMode::Darken),
            (5, TexturingMode::Overlay),
            (6, TexturingMode::ColorDodge),
            (7, TexturingMode::ColorBurn),
            (8, TexturingMode::LinearDodge),
            (9, TexturingMode::LinearBurn),
            (10, TexturingMode::HardMixPhotoshop),
            (11, TexturingMode::HardMixSofterPhotoshop),
            (12, TexturingMode::Height),
            (13, TexturingMode::LinearHeight),
            (14, TexturingMode::HeightPhotoshop),
            (15, TexturingMode::LinearHeightPhotoshop),
        ];
        for (idx, mode) in expect {
            assert_eq!(TexturingMode::from_index(idx), mode, "índice {idx}");
            assert_eq!(
                TexturingMode::from_str_or_index(&idx.to_string()),
                mode,
                "from_str_or_index {idx}"
            );
        }
        // ALL is in the same order.
        assert_eq!(TexturingMode::ALL.len(), 16);
        for (idx, mode) in expect {
            assert_eq!(TexturingMode::ALL[idx as usize], mode);
        }
        // Unknown falls back to Multiply.
        assert_eq!(TexturingMode::from_index(999), TexturingMode::Multiply);
        // Every mode `apply_texture` implements is supported: SUBTRACT (SK2-06),
        // the height family, ColorBurn, the two Photoshop hard-mix modes
        // (`memileo 01` uses Hard Mix Softer), ColorDodge, LinearDodge/Burn and
        // the two colour-only modes (Lightness/Gradient leave the alpha alone).
        assert!(TexturingMode::Lightness.is_supported());
        assert!(TexturingMode::Gradient.is_supported());
        assert!(TexturingMode::ColorDodge.is_supported());
        assert!(TexturingMode::LinearDodge.is_supported());
        assert!(TexturingMode::LinearBurn.is_supported());
        assert!(TexturingMode::HardMixPhotoshop.is_supported());
        assert!(TexturingMode::HardMixSofterPhotoshop.is_supported());
        assert!(TexturingMode::Subtract.is_supported());
        assert!(TexturingMode::Height.is_supported());
        assert!(TexturingMode::ColorBurn.is_supported());
        assert!(TexturingMode::LinearHeight.is_supported());
        assert!(TexturingMode::LinearHeightPhotoshop.is_supported());
    }

    #[test]
    fn auto_spacing_multiplies_extra_scale_from_spacing_option() {
        // kis_paintop_utils.cpp:23-24,42 — calcAutoSpacing is computed first and
        // `spacing *= extraScale` multiplies it afterwards (also in auto mode).
        let mut p = PixelBrushParams::default();
        auto(&mut p, 64.0, 1.0, 1.0);
        assert_eq!(effective_spacing_px(&p, 1.0, 1.0), (8.0, 8.0));
        assert_eq!(effective_spacing_px(&p, 1.0, 4.0), (32.0, 32.0));
    }

    #[test]
    fn spacing_for_applies_spacing_option_extra_scale_on_auto_spacing() {
        use crate::sensors::{CurveOption, SensorInput, StrokeMetrics};
        let mut p = PixelBrushParams {
            size: 100.0,
            spacing: 0.1,
            ..PixelBrushParams::default()
        };
        auto(&mut p, 100.0, 0.32, 1.0);
        p.tip.auto_spacing_coeff = 0.63;
        p.spacing_option = CurveOption::new("Spacing");
        p.spacing_option.is_checked = true;
        p.spacing_option.use_curve = false;
        p.spacing_option.strength = 0.5;
        p.spacing_option.strength_min = 0.5;
        p.spacing_option.strength_max = 0.5;
        let mut metrics = StrokeMetrics::new(1);
        let input: SensorInput = metrics.register_dab(&crate::PenSample::mouse(0.0, 0.0));
        let dyn_ = dynamics(&p, &input, &mut metrics);
        let extra = option_scale(&p.spacing_option, &input, &metrics);
        let (sx, sy) = spacing_for(&p, &dyn_, &input, &metrics);
        let base_x = auto_spacing_coeff(100.0, 0.63);
        let base_y = auto_spacing_coeff(100.0 * dyn_.geometry.ratio, 0.63);
        assert!(
            (sx - base_x * extra).abs() < 1e-4,
            "sx={sx} vs {}",
            base_x * extra
        );
        assert!(
            (sy - base_y * extra).abs() < 1e-4,
            "sy={sy} vs {}",
            base_y * extra
        );
        // With spacing_option unchecked, extraScale = 1.0 (kis_paintop_plugin_utils.h:59).
        p.spacing_option.is_checked = false;
        let (sx_off, sy_off) = spacing_for(&p, &dyn_, &input, &metrics);
        assert!((sx_off - base_x).abs() < 1e-4 && (sy_off - base_y).abs() < 1e-4);
    }

    // ---- A/B/C coverage: composição em espaçamento denso e realocação ----

    #[test]
    fn dense_spacing_does_not_overshoot_opacity_or_darken() {
        use crate::{Image, TipShape};
        // Red brush, opacity 1: a single dab vs a dense short stroke through the
        // same center. Alpha must stay a soft ramp (no >1), and every painted
        // pixel must keep the brush colour (no artificial darkening).
        let mut p = PixelBrushParams {
            size: 60.0,
            opacity: 1.0,
            spacing: 0.05,
            device_scale: 1.0,
            color: Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            ..Default::default()
        };
        p.tip.shape = TipShape::Circle;
        p.tip.auto_spacing = false;

        let mut one = Image::new(160, 160, Rgba::TRANSPARENT);
        PixelBrush::new(p.clone()).dab(&mut one, 80.0, 80.0, 1.0);

        let mut many = Image::new(160, 160, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        for i in 0..=80 {
            b.line_to(&mut many, &PenSample::mouse(80.0, 76.0 + i as f32 * 0.1));
        }

        let mut soft_edge = 0;
        for y in 0..160 {
            for x in 0..160 {
                let c = many.get(x, y);
                assert!(c.a <= 1.0 + 1e-5, "alfa não pode passar de 1 em ({x},{y})");
                if c.a > 0.02 {
                    // Colour stays the brush red — dense overlaps never darken it.
                    assert!(
                        (c.r - 1.0).abs() < 1e-3 && c.g.abs() < 1e-3,
                        "cor contaminada em ({x},{y}): {c:?}"
                    );
                }
                if c.a > 0.05 && c.a < 0.95 {
                    soft_edge += 1;
                }
            }
        }
        assert!(
            soft_edge > 0,
            "a borda densa continua suave (há pixels de alfa parcial)"
        );
        // The centre reaches the opacity and never exceeds it: the Creamy
        // alpha-darken unions overlapping dabs toward `opacity` without
        // overshoot.
        assert!((many.get(80, 80).a - one.get(80, 80).a).abs() < 1e-4);
    }

    // ---- item 1: composição AlphaDarken Creamy (união) ----

    #[test]
    fn alpha_darken_union_of_two_edge_dabs() {
        // Dois dabs de borda com msk·opacity = 0.5 sobrepostos, opacidade 1,
        // averageOpacity == opacity (opacidade constante). Antes (máx) ficava
        // 0.5; o Krita une para 0.5 + 0.5·(1−0.5) = 0.75.
        let first = alpha_darken_alpha(1.0, 1.0, 1.0, 0.5, 0.0, 0.5);
        let second = alpha_darken_alpha(1.0, 1.0, 1.0, 0.5, first, 0.5);
        assert!((first - 0.5).abs() < 1e-4, "primeiro dab: {first}");
        assert!(
            (second - 0.75).abs() < 1e-4,
            "união do segundo dab: {second}"
        );
    }

    #[test]
    fn alpha_darken_never_exceeds_opacity_and_zero_flow_keeps_dst() {
        // Krita: dst já acima da opacidade (averageOpacity == opacity) fica
        // inalterado — o alpha-darken nunca reduz o alfa existente.
        let kept = alpha_darken_alpha(1.0, 0.6, 0.6, 1.0, 0.95, 1.0);
        assert!(
            (kept - 0.95).abs() < 1e-6,
            "dst acima da opacidade é preservado: {kept}"
        );
        // Dab que aumenta vai no máximo até a opacidade.
        let a = alpha_darken_alpha(1.0, 0.6, 0.6, 1.0, 0.2, 1.0);
        assert!(a <= 0.6 + 1e-4, "não passa da opacidade: {a}");
        let z = alpha_darken_alpha(0.0, 1.0, 1.0, 1.0, 0.3, 1.0);
        assert!((z - 0.3).abs() < 1e-6, "flow 0 mantém o destino: {z}");
    }

    #[test]
    fn average_opacity_jumps_up_then_eases_down() {
        let mut avg = 0.0f32;
        // Sobe para a opacidade atual quando é maior.
        assert!((update_average_opacity(&mut avg, 0.8) - 0.8).abs() < 1e-6);
        // Já está acima do próximo valor → converge geometricamente (0.1).
        let v = update_average_opacity(&mut avg, 0.2);
        assert!(
            (v - (0.1 * 0.2 + 0.9 * 0.8)).abs() < 1e-6,
            "média móvel: {v}"
        );
    }
}

mod predefined_spacing_tests {
    use super::super::super::*;

    #[test]
    fn predefined_nonsquare_spacing_uses_bitmap_aspect() {
        use crate::tip::{GrayTile, SampledTip};
        // 117x512 tip at size 240 (max dimension), manual spacing 0.83 (auto off).
        // Krita characteristicSize: 54.9 x 240.4 → step_x = 54.9*0.83 ≈ 45.6,
        // step_y = 240.4*0.83 ≈ 199.5. Crita must match, NOT (199.5, 199.5).
        let mut p = PixelBrushParams {
            size: 240.0,
            spacing: 0.83,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.brush_type = crate::tip::BrushType::Predefined;
        p.sampled = SampledTip {
            bitmap: GrayTile::from_fn(117, 512, |_, _| 1.0),
            ..SampledTip::default()
        };
        let (sx, sy) = effective_spacing_px_ratio(&p, 1.0, 1.0, 1.0);
        let width_doc = 240.0f32;
        let short = 117.0f32 / 512.0;
        let want_x = width_doc * short * 0.83;
        let want_y = width_doc * 0.83;
        assert!((sx - want_x).abs() < 0.5, "step_x ~{want_x} (got {sx})");
        assert!((sy - want_y).abs() < 0.5, "step_y ~{want_y} (got {sy})");
        assert!(
            sx < sy * 0.5,
            "narrow axis steps much tighter ({sx} vs {sy})"
        );

        // Auto tip is unchanged (square diameter).
        let mut a = p.clone();
        a.brush_type = crate::tip::BrushType::Auto;
        a.sampled = SampledTip::default();
        let (ax, ay) = effective_spacing_px_ratio(&a, 1.0, 1.0, 1.0);
        assert!((ax - 240.0 * 0.83).abs() < 0.5 && (ay - 240.0 * 0.83).abs() < 0.5);
    }
}

mod post_rotation_aabb_tests {
    use super::super::super::*;
    use crate::tip::{BrushType, GrayTile, SampledTip};

    fn books_params() -> PixelBrushParams {
        // 117x512 tip, size such that H0 = 284.4 (size*512/512) and W0 = 65.0
        // (size*117/512); spacing 0.41; ratio 1.
        let mut p = PixelBrushParams {
            size: 284.4,
            spacing: 0.41,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.tip.ratio = 1.0;
        p.tip.spikes = 2;
        p.brush_type = BrushType::Predefined;
        p.sampled = SampledTip {
            bitmap: GrayTile::from_fn(117, 512, |_, _| 1.0),
            ..SampledTip::default()
        };
        p
    }

    #[test]
    fn predefined_bitmap_step_uses_post_rotation_aabb() {
        let p = books_params();
        let close = |a: f32, b: f32| (a - b).abs() < 0.6;

        // 0° → identical to the pre-rotation step (W0=65, H0=284.4).
        let (sx0, sy0) = effective_spacing_px_ratio_rot(&p, 1.0, 1.0, 1.0, 0.0);
        assert!(close(sx0, 26.65), "0°: sx~26.65 (got {sx0})");
        assert!(close(sy0, 116.60), "0°: sy~116.60 (got {sy0})");

        // 15° → AABB widens X to ~136.4 → sx ~55.93; sy ~119.55.
        let (sx15, sy15) = effective_spacing_px_ratio_rot(&p, 1.0, 1.0, 1.0, 15f32.to_radians());
        assert!(close(sx15, 55.93), "15°: sx~55.93 (got {sx15})");
        assert!(close(sy15, 119.55), "15°: sy~119.55 (got {sy15})");

        // 90° → axes swapped.
        let (sx90, sy90) =
            effective_spacing_px_ratio_rot(&p, 1.0, 1.0, 1.0, std::f32::consts::FRAC_PI_2);
        assert!(close(sx90, 116.60), "90°: sx~116.60 (got {sx90})");
        assert!(close(sy90, 26.65), "90°: sy~26.65 (got {sy90})");
    }

    #[test]
    fn auto_circular_tip_does_not_inflate_at_45deg() {
        // Auto/spikes<=2 (circle) must NOT get the rectangular AABB (which would
        // inflate a circle by sqrt(2) at 45°); the plain ratio behaviour stays.
        let mut p = PixelBrushParams {
            size: 100.0,
            spacing: 0.5,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.tip.spikes = 2;
        p.tip.ratio = 1.0;
        p.brush_type = BrushType::Auto;
        let a = effective_spacing_px_ratio_rot(&p, 1.0, 1.0, 1.0, 0.0);
        let b = effective_spacing_px_ratio_rot(&p, 1.0, 1.0, 1.0, std::f32::consts::FRAC_PI_4);
        assert_eq!(
            a, b,
            "auto circle: 45° == 0° (no sqrt2 inflation): {a:?} vs {b:?}"
        );
        assert!((a.0 - 50.0).abs() < 0.5 && (a.1 - 50.0).abs() < 0.5);
    }
}
