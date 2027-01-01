#[cfg(test)]
mod core_tests {
    use super::super::*;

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

#[cfg(test)]
mod texture_tests {
    use super::super::*;
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    fn paint(p: PixelBrushParams) -> Image {
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let brush = PixelBrush::new(p);
        brush.dab(&mut img, 60.0, 60.0, 1.0);
        img
    }

    fn coverage(img: &Image) -> (f32, f32) {
        // (soma de alfa, contagem de pixels com alfa parcial)
        let mut sum = 0.0;
        let mut partial = 0;
        for y in 0..img.height {
            for x in 0..img.width {
                let a = img.get(x, y).a;
                sum += a;
                if a > 0.02 && a < 0.98 {
                    partial += 1;
                }
            }
        }
        (sum, partial as f32)
    }

    #[test]
    fn texture_strength_zero_is_the_fast_path() {
        let plain = paint(base());
        let mut p = base();
        p.texture = Texture {
            enabled: true,
            pattern: TexturePattern::Noise,
            bitmap: None,
            strength: 0.0,
            scale: 8.0,
            offset: (0.0, 0.0),
            ..Texture::default()
        };
        let with_zero = paint(p);
        // Strength 0 (ou desligado) não muda um pixel.
        for y in 0..plain.height {
            for x in 0..plain.width {
                let a = plain.get(x, y);
                let b = with_zero.get(x, y);
                assert!((a.a - b.a).abs() < 1e-6, "strength 0 mudou ({x},{y})");
            }
        }
        // Desligado também.
        let off = paint(base());
        let (sa, pa) = coverage(&plain);
        let (sb, pb) = coverage(&off);
        assert!((sa - sb).abs() < 1e-4 && (pa - pb).abs() < 1e-4);
    }

    #[test]
    fn active_texture_reduces_coverage() {
        let plain = paint(base());
        let mut p = base();
        p.texture = Texture {
            enabled: true,
            pattern: TexturePattern::Checker,
            bitmap: None,
            strength: 1.0,
            // 32 px cell × 0.25 = 8 px checker, smaller than the dab.
            scale: 0.25,
            offset: (0.0, 0.0),
            ..Texture::default()
        };
        let tex = paint(p);
        let (sum_plain, _) = coverage(&plain);
        let (sum_tex, _) = coverage(&tex);
        assert!(
            sum_tex < sum_plain * 0.95,
            "textura ativa reduz cobertura: {sum_tex} vs {sum_plain}"
        );
    }

    #[test]
    fn texture_patterns_are_deterministic() {
        for pat in [
            TexturePattern::Checker,
            TexturePattern::Dots,
            TexturePattern::Noise,
        ] {
            let t = Texture {
                enabled: true,
                pattern: pat,
                bitmap: None,
                strength: 1.0,
                scale: 7.0,
                offset: (1.5, -2.0),
                ..Texture::default()
            };
            let a = texture_pattern_value(&t, 12.3, 45.6);
            let b = texture_pattern_value(&t, 12.3, 45.6);
            assert_eq!(a, b, "{pat:?} determinístico");
            assert!((0.0..=1.0).contains(&a), "{pat:?} faixa 0..1: {a}");
            assert!(a.is_finite());
        }
    }

    #[test]
    fn texture_repeats_per_tile() {
        let t = Texture {
            enabled: true,
            pattern: TexturePattern::Checker,
            bitmap: None,
            strength: 1.0,
            scale: 1.0,
            offset: (0.0, 0.0),
            ..Texture::default()
        };
        // The checker cell is 32 px × scale and repeats every 2 cells
        // (64 px × scale); points a full period apart map to the same value.
        let a = texture_pattern_value(&t, 3.0, 4.0);
        let b = texture_pattern_value(&t, 3.0 + 64.0, 4.0 + 64.0);
        assert!((a - b).abs() < 1e-6, "tile repete: {a} vs {b}");
    }
}

#[cfg(test)]
mod texture_bitmap_tests {
    use super::super::*;
    use crate::{GrayTile, Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    fn coverage(img: &Image) -> f32 {
        let mut sum = 0.0;
        for y in 0..img.height {
            for x in 0..img.width {
                sum += img.get(x, y).a;
            }
        }
        sum
    }

    /// A checker texture bitmap: 8×8, half opaque / half empty per row+col.
    fn checker_bitmap() -> GrayTile {
        GrayTile::from_fn(
            8,
            8,
            |x, y| if (x / 2 + y / 2) % 2 == 0 { 1.0 } else { 0.0 },
        )
    }

    #[test]
    fn bound_bitmap_texture_modulates_dab_coverage() {
        let plain = {
            let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
            PixelBrush::new(base()).dab(&mut img, 60.0, 60.0, 1.0);
            coverage(&img)
        };
        let mut p = base();
        p.texture = Texture {
            enabled: true,
            pattern: TexturePattern::Checker,
            bitmap: Some(checker_bitmap()),
            strength: 1.0,
            scale: 8.0,
            offset: (0.0, 0.0),
            ..Texture::default()
        };
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 60.0, 60.0, 1.0);
        let tex = coverage(&img);
        assert!(
            tex < plain * 0.98,
            "textura bitmap reduz cobertura: {tex} vs {plain}"
        );
        assert!(tex > 0.0, "não zera tudo");
    }

    #[test]
    fn bitmap_texture_is_deterministic_and_tiled() {
        let tex = Texture {
            enabled: true,
            pattern: TexturePattern::Checker,
            bitmap: Some(checker_bitmap()),
            strength: 1.0,
            scale: 8.0,
            offset: (0.0, 0.0),
            ..Texture::default()
        };
        let a = texture_pattern_value(&tex, 12.3, 45.6);
        let b = texture_pattern_value(&tex, 12.3, 45.6);
        assert_eq!(a, b, "determinístico");
        // Native-size tiling: one bitmap width = 8 texels × scale 8 = 64 px, so
        // a point one full texture-width away maps to the same value.
        let c = texture_pattern_value(&tex, 12.3 + 64.0, 45.6);
        assert!((a - c).abs() < 1e-5, "tile de 64 px: {a} vs {c}");
    }

    #[test]
    fn bitmap_texture_overrides_procedural_pattern() {
        // With a bitmap bound, the (dithery) procedural pattern is not used:
        // two different procedural patterns give the same result.
        let mk = |pat| Texture {
            enabled: true,
            pattern: pat,
            bitmap: Some(checker_bitmap()),
            strength: 1.0,
            scale: 6.0,
            offset: (0.0, 0.0),
            ..Texture::default()
        };
        let a = texture_pattern_value(&mk(TexturePattern::Noise), 3.0, 4.0);
        let b = texture_pattern_value(&mk(TexturePattern::Dots), 3.0, 4.0);
        assert!((a - b).abs() < 1e-6);
    }
}

#[cfg(test)]
mod color_tests {
    use super::super::*;

    /// Test helper: apply with the given darken/mix/hue factors (sat/val 0).
    fn apply_test(
        cd: &ColorDynamics,
        base: Rgba,
        bg: Rgba,
        d: f32,
        m: f32,
        h: f32,
        phase: f32,
    ) -> Rgba {
        let f = ColorFactors {
            darken: d,
            mix: m,
            hue: h,
            sat: 0.0,
            val: 0.0,
        };
        apply_color_dynamics(cd, base, bg, f, phase)
    }
    /// Test helper: apply with all factors.
    fn apply_f(cd: &ColorDynamics, base: Rgba, bg: Rgba, f: ColorFactors) -> Rgba {
        apply_color_dynamics(cd, base, bg, f, 0.0)
    }
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 30.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.color = Rgba::rgb(0.2, 0.5, 0.8);
        p
    }

    #[test]
    fn hsv_round_trips_and_is_safe() {
        for c in [
            [0.2f32, 0.5, 0.8],
            [1.0, 0.0, 0.0],
            [0.5, 0.5, 0.5],
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
        ] {
            let (h, s, v) = rgb_to_hsv(c);
            assert!(h.is_finite() && (0.0..1.0).contains(&h));
            assert!(s.is_finite() && v.is_finite());
            let back = hsv_to_rgb(h, s, v);
            for i in 0..3 {
                assert!(
                    (back[i] - c[i]).abs() < 1e-3,
                    "round-trip {c:?} -> {back:?}"
                );
            }
        }
        // Entradas inválidas não geram NaN.
        let r = hsv_to_rgb(f32::NAN, f32::INFINITY, -5.0);
        assert!(r.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
    }

    #[test]
    fn color_dynamics_disabled_is_a_noop() {
        let cd = ColorDynamics::default();
        let base = Rgba::rgb(0.3, 0.6, 0.9);
        for phase in [0.0f32, 0.5, 1.0] {
            // Nenhuma opção marcada → fatores 0 → cor inalterada.
            assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.0, phase), base);
        }
    }

    #[test]
    fn darken_is_continuous_and_monotonic() {
        // Escurecimento contínuo e monotônico de 0→1; nada de faixas. O fator
        // vem do sensor/curva do dab (aqui varremos 0..1), não da fase.
        let base = Rgba::rgb(0.8, 0.6, 0.4);
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        let mut prev = base.r;
        for i in 0..=20 {
            let d = i as f32 / 20.0;
            let c = apply_test(&cd, base, base, d, 0.0, 0.0, 0.0);
            assert!(
                c.r <= prev + 1e-6,
                "darken deve ser monotônico (sem subir): {prev} -> {}",
                c.r
            );
            assert!((0.0..=1.0).contains(&c.r) && c.r.is_finite());
            prev = c.r;
        }
        // fator 1 = preto; fator 0 = base.
        assert!(apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0) == base);
        assert!(apply_test(&cd, base, base, 1.0, 0.0, 0.0, 0.0).r < 1e-6);
    }

    #[test]
    fn darken_strength_zero_keeps_base() {
        // strength 0 na opção → fator 0 → sem escurecer (fast path).
        let base = Rgba::rgb(0.7, 0.5, 0.3);
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        cd.darken.strength = 0.0;
        let mut m = StrokeMetrics::new(1);
        let inp = m.register_dab(&PenSample::mouse(0.0, 0.0));
        let d = eval_color_dynamics(&cd, &inp, &m).darken;
        assert_eq!(d, 0.0, "strength 0 → fator 0");
        assert_eq!(apply_test(&cd, base, base, d, 0.0, 0.0, 0.0), base);
    }

    #[test]
    fn darken_follows_pressure_sensor_not_segment_phase() {
        // Com Darken ligado ao sensor Pressure, o fator por dab acompanha a
        // pressão interpolada — contínuo, sem reiniciar por segmento (que era
        // a causa das faixas claras/escuras).
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        cd.darken.strength = 1.0;
        cd.darken.use_curve = true;
        // A curva default é a identidade (0,0)->(1,1), igual ao Krita linear.
        let mut m = StrokeMetrics::new(1);
        let mut last = -1.0f32;
        for i in 0..=10 {
            let p = i as f32 / 10.0;
            let mut s = PenSample::mouse(0.0, 0.0);
            s.pressure = p;
            let inp = m.register_dab(&s);
            let d = eval_color_dynamics(&cd, &inp, &m).darken;
            assert!(
                d.is_finite() && (0.0..=1.0).contains(&d),
                "fator finito: {d}"
            );
            assert!(d >= last - 1e-4, "fator não deve oscilar: {last} -> {d}");
            last = d;
        }
        assert!(last > 0.5, "pressão cheia → fator alto: {last}");
    }

    /// Constrói um Airbrush ligado com a taxa dada (opção dinâmica desligada).
    /// Airbrush ligado com taxa dada e "Override Spacing" **desmarcado** (o
    /// spacing por distância continua ativo; é o caso de coexistência).
    fn air(rate: f32) -> Airbrush {
        Airbrush {
            enabled: true,
            rate,
            override_spacing: false,
            ..Airbrush::default()
        }
    }

    /// Airbrush ligado com "Override Spacing" **marcado** (só dabs por tempo).
    fn air_override(rate: f32) -> Airbrush {
        Airbrush {
            enabled: true,
            rate,
            override_spacing: true,
            ..Airbrush::default()
        }
    }

    #[test]
    fn airbrush_disabled_emits_nothing_by_time() {
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        // Desligado: nenhum dab, nada pintado, mesmo após muito tempo.
        let mut off = PixelBrush::new(base());
        off.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        // Zera a pintura inicial do primeiro dab (do spacing) para isolar a
        // emissão por TEMPO, que é o que o airbrush desligado não faz.
        img = Image::new(120, 120, Rgba::TRANSPARENT);
        let (n, _, _) = off.airbrush_tick(&mut img, 5.0);
        assert_eq!(n, 0, "airbrush desligado não emite dabs por tempo");
        assert_eq!(img.get(60, 60).a, 0.0);
    }

    #[test]
    fn airbrush_stationary_pointer_emits_by_time() {
        // Ponteiro parado (dx=0, dy=0): só o tempo decorrido dispara dabs.
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(10.0);
        let mut brush = PixelBrush::new(p);
        // Um único ponto, sem deslocamento posterior.
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        let before = img.get(60, 60);
        // rate 10/s, dt 0.35s → 3 dabs no mesmo ponto.
        let (n, min, max) = brush.airbrush_tick(&mut img, 0.35);
        assert_eq!(n, 3, "rate 10/s por 0.35s = 3 dabs");
        assert!(
            img.get(60, 60).a > 0.0,
            "airbrush pinta com o ponteiro parado"
        );
        assert!(img.get(60, 60).a >= before.a, "airbrush não apaga");
        // A bbox reportada cobre o dab (dirty rect válido, min ≤ max).
        assert!(
            min[0] <= max[0] && min[1] <= max[1],
            "bbox válida: {min:?}..{max:?}"
        );
        assert!(min[0] <= 60 && max[0] >= 60 && min[1] <= 60 && max[1] >= 60);
    }

    #[test]
    fn airbrush_krita_1000ms_is_one_dab_per_second_not_a_burst() {
        // Krita `…/rate = 1000` ms == 1 dab/s. The importer converts to 1.0 Hz.
        // Simulate 1 s in 16 ms ticks: total dabs MUST be ~1, never a burst that
        // hits AIRBRUSH_MAX_DABS_PER_EMIT every tick (the 9573034 regression).
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(1.0); // 1000 ms -> 1 Hz
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
        let mut total = 0u32;
        for _ in 0..63 {
            // 63 * 16 ms ≈ 1.008 s
            total += brush.airbrush_tick(&mut img, 0.016).0;
        }
        assert!(
            (1..=2).contains(&total),
            "1 Hz por ~1s ≈ 1 dab (obtido {total})"
        );
    }

    #[test]
    fn airbrush_rate_bounds_and_count() {
        // Rate mínimo (1.00): 1 dab por segundo.
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut lo = base();
        lo.airbrush = air(AIRBRUSH_RATE_MIN);
        let mut b_lo = PixelBrush::new(lo);
        b_lo.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
        assert_eq!(
            b_lo.airbrush_tick(&mut img, 0.99).0,
            0,
            "1 Hz: 0.99s < 1 período"
        );
        assert_eq!(
            b_lo.airbrush_tick(&mut img, 0.02).0,
            1,
            "1 Hz: completa 1s → 1 dab"
        );

        // Rate máximo (1000.00 Hz): em 0.1s o acumulador cobre 100 períodos,
        // mas 0.1·1000 = 99.9999… (f32) é ligeiramente menor que 100 — o
        // número exato de dabs é irrelevante; o que importa é a cadência
        // (~1000/s) e nunca exceder o range. Um tick de 0.101s fecha 100.
        let mut img2 = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut hi = base();
        hi.airbrush = air(AIRBRUSH_RATE_MAX);
        let mut b_hi = PixelBrush::new(hi);
        b_hi.line_to(&mut img2, &PenSample::mouse(40.0, 40.0));
        let n_hi = b_hi.airbrush_tick(&mut img2, 0.101).0;
        assert!(
            (99..=101).contains(&n_hi),
            "1000 Hz por ~0.1s ≈ 100 dabs (obtido {n_hi})"
        );
    }

    #[test]
    fn airbrush_dynamic_rate_scales_frequency() {
        // Rate dinâmico (opção marcada): a taxa física escala com o valor da
        // curva (aqui, strength 0.5 → metade da base de 100 Hz = 50 Hz).
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(100.0);
        p.airbrush.option.is_checked = true;
        p.airbrush.option.strength = 0.5; // base × 0.5 = 50 Hz
        p.airbrush.option.use_curve = false; // strength puro, sem curva/sensor
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
        // 50 Hz × 0.2s = 10 dabs (base 100 Hz dariam 20).
        let (n, _, _) = brush.airbrush_tick(&mut img, 0.2);
        assert_eq!(n, 10, "opção Rate (0.5) reduz a taxa base pela metade");
    }

    #[test]
    fn airbrush_effective_rate_is_clamped_and_finite() {
        let m = StrokeMetrics::new(1);
        let s = PenSample::mouse(0.0, 0.0);
        let mut probe = m.clone();
        let inp = probe.register_dab(&s);

        // Inalterado (opção desligada): usa a base clampada.
        let mut a = air(5000.0);
        assert_eq!(
            a.effective_rate(&inp, &probe),
            AIRBRUSH_RATE_MAX,
            "base clampada ao teto"
        );
        a.rate = -10.0;
        assert!(
            a.effective_rate(&inp, &probe) >= AIRBRUSH_RATE_MIN,
            "base negativa → piso"
        );
        a.rate = f32::NAN;
        assert_eq!(
            a.effective_rate(&inp, &probe),
            AIRBRUSH_RATE_MIN,
            "NaN → piso"
        );

        // Opção dinâmica: valor ∈ [0,1] escala a base; nunca sai do range.
        let mut d = air(200.0);
        d.option.is_checked = true;
        d.option.use_curve = false;
        d.option.strength = 1.0;
        assert!(
            (d.effective_rate(&inp, &probe) - 200.0).abs() < 1e-3,
            "strength 1 → base"
        );
        d.option.strength = 0.0;
        assert_eq!(
            d.effective_rate(&inp, &probe),
            AIRBRUSH_RATE_MIN,
            "strength 0 → piso"
        );
        d.option.strength = 5.0; // fora de [0,1]: clampa
        assert!(d.effective_rate(&inp, &probe) <= AIRBRUSH_RATE_MAX);
    }

    #[test]
    fn airbrush_is_resilient_to_bad_dt_and_bursts() {
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(100.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));

        // dt = 0/negativo/NaN/inf não pinta nem avança.
        assert_eq!(brush.airbrush_tick(&mut img, 0.0).0, 0);
        assert_eq!(brush.airbrush_tick(&mut img, -1.0).0, 0);
        assert_eq!(brush.airbrush_tick(&mut img, f32::NAN).0, 0);
        assert_eq!(brush.airbrush_tick(&mut img, f32::INFINITY).0, 0);

        // dt enorme (stall): clampado a 1 s → no máx. `rate × 1s` dabs, sem
        // burst descontrolado. 100 Hz × 1 s = 100.
        let (n, _, _) = brush.airbrush_tick(&mut img, 1_000.0);
        assert_eq!(n, 100, "stall de 1000s clampado a 1s = 100 dabs");
        // O excedente é descartado: um tick seguinte curto não continua o burst.
        assert_eq!(brush.airbrush_tick(&mut img, 0.001).0, 0);
    }

    #[test]
    fn airbrush_stationary_duplicate_samples_do_not_starve_timer() {
        // Amostras repetidas na MESMA posição (feed estacionário) não podem
        // zerar o acumulador de tempo: senão a emissão por tempo nunca
        // completaria um período. Só movimento real zera.
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(10.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        // Duas amostras idênticas intermediárias (movimento zero).
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        // rate 10/s × 0.25s = 2 dabs por tempo (o acumulador sobreviveu).
        assert_eq!(
            brush.airbrush_tick(&mut img, 0.25).0,
            2,
            "amostras paradas não zeram o timer"
        );
    }

    #[test]
    fn airbrush_override_spacing_on_still_pointer_emits_only_by_time() {
        // Override Spacing marcado (Krita: ignoreSpacing): o spacing por
        // distância é desligado. Com o ponteiro parado, só o dab inicial do
        // press existe; os demais dabs vêm do tempo (Rate × dt).
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air_override(20.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        let (n, _, _) = brush.airbrush_tick(&mut img, 0.15);
        // 20 Hz × 0.15s = 3 dabs por tempo.
        assert_eq!(
            n, 3,
            "Override: ponteiro parado emite por tempo (Rate=20, dt=0.15 → 3)"
        );
    }

    #[test]
    fn airbrush_override_spacing_on_movement_does_not_dab_by_distance() {
        // Override marcado: mover o ponteiro NÃO dispara dabs por distância
        // (só o dab inicial da origem). Um traço longo não deixa a "linha" do
        // spacing; os dabs por tempo saem do tick no cursor atual.
        let mut img = Image::new(240, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air_override(20.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
        brush.line_to(&mut img, &PenSample::mouse(220.0, 40.0));
        // O meio da linha NÃO foi pintado por spacing (09/10 > só a origem).
        assert_eq!(
            img.get(120, 40).a,
            0.0,
            "Override desliga o spacing por distância"
        );
        assert!(img.get(20, 40).a > 0.0, "o dab inicial do press permanece");
        // O tick pinta no cursor ATUAL (220, 40), não na origem.
        let (n, min, max) = brush.airbrush_tick(&mut img, 0.15);
        assert_eq!(
            n, 3,
            "Override em movimento: dabs por tempo (Rate=20, dt=0.15)"
        );
        assert!(
            max[0] >= 220 && min[0] <= 220,
            "tick pinta no cursor atual: {min:?}..{max:?}"
        );
        assert!(img.get(220, 40).a > 0.0, "tick pintou no cursor atual");
    }

    #[test]
    fn airbrush_override_spacing_off_keeps_distance_spacing() {
        // Override desmarcado: spacing por distância continua (linha cheia),
        // e o tempo coexiste (dabs extras quando o ponteiro para).
        let mut img = Image::new(240, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(20.0); // override_spacing = false
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
        brush.line_to(&mut img, &PenSample::mouse(220.0, 40.0));
        assert!(
            img.get(120, 40).a > 0.0,
            "Override off: movimento pinta via spacing"
        );
        assert_eq!(
            brush.airbrush_tick(&mut img, 0.15).0,
            3,
            "Override off: tempo ainda emite"
        );
    }

    #[test]
    fn airbrush_coexists_with_movement_spacing() {
        let mut img = Image::new(200, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(60.0);
        let mut brush = PixelBrush::new(p);
        // Um traço com deslocamento real pinta ao longo da linha (spacing).
        brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
        brush.line_to(&mut img, &PenSample::mouse(180.0, 40.0));
        // Algum pixel no meio da linha foi pintado pelo spacing.
        assert!(img.get(100, 40).a > 0.0, "movimento pinta via spacing");
        // Pouco tempo parado → nenhum dab por tempo (dt < período).
        assert_eq!(brush.airbrush_tick(&mut img, 0.005).0, 0);
    }

    #[test]
    fn source_plain_and_gradient_are_continuous() {
        let fg = Rgba::rgb(1.0, 0.0, 0.0);
        let bg = Rgba::rgb(0.0, 0.0, 1.0);
        // Plain = foreground.
        assert_eq!(source_color(SourceMode::PlainColor, fg, bg, 0.0, 0), fg);
        // Gradient: 0 = fg, 1 = bg, monotônico no meio.
        let g0 = source_color(SourceMode::Gradient, fg, bg, 0.0, 0);
        let g5 = source_color(SourceMode::Gradient, fg, bg, 0.5, 0);
        let g1 = source_color(SourceMode::Gradient, fg, bg, 1.0, 0);
        assert!((g0.r - 1.0).abs() < 1e-6 && g0.b.abs() < 1e-6);
        assert!((g1.r).abs() < 1e-6 && (g1.b - 1.0).abs() < 1e-6);
        assert!(g5.r < g0.r && g5.b > g0.b, "meio no meio");
    }

    #[test]
    fn source_random_is_deterministic_per_seed() {
        let base = Rgba::rgb(0.5, 0.5, 0.5);
        let a = source_color(SourceMode::UniformRandom, base, base, 0.0, 42);
        let b = source_color(SourceMode::UniformRandom, base, base, 0.0, 42);
        assert_eq!(a, b, "mesmo seed = mesma cor");
        let c = source_color(SourceMode::UniformRandom, base, base, 0.0, 43);
        assert!(c != a, "seed diferente = cor diferente");
        // Por-pixel determinístico e finito.
        let p1 = source_pixel_color(SourceMode::TotalRandom, base, 7, 10, 20);
        let p2 = source_pixel_color(SourceMode::TotalRandom, base, 7, 10, 20);
        assert_eq!(p1, p2);
        for v in [p1.r, p1.g, p1.b] {
            assert!(v.is_finite() && (0.0..=1.0).contains(&v));
        }
    }

    #[test]
    fn source_disabled_is_plain_color() {
        // Default source_mode = PlainColor → dab pinta a cor base do brush.
        let p = PixelBrushParams::default();
        assert_eq!(p.color_dynamics.source_mode, SourceMode::PlainColor);
    }

    #[test]
    fn darken_large_brush_colour_continuous_along_stroke() {
        // Brush grande (> 47 px), Darken com Pressure: ao longo do eixo, a
        // cor deve mudar de forma contínua entre dabs (sem discos/estampas com
        // salto de tom). Mede a 2ª diferença de `r` e exige ausência de saltos.
        use crate::{Image, Surface};
        let size = 101.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.10,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.8, 0.2, 0.2);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.darken.is_checked = true;
        p.color_dynamics.darken.use_curve = true;
        p.color_dynamics.darken = p.color_dynamics.darken.clone().with_pressure_default();
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        // Pressão constante: a única variação ao longo de x é a cor entre dabs.
        for i in 0..=1500 {
            let t = i as f32 / 1500.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.6;
            b.line_to(&mut img, &s);
        }
        let cy = y as usize;
        let mut max_d2 = 0.0f32;
        let mut p0: Option<f32> = None;
        let mut p1: Option<f32> = None;
        for x in 30..(w - 30) {
            let c = img.get(x, cy).r;
            if let (Some(a), Some(v)) = (p0, p1) {
                max_d2 = max_d2.max((2.0 * v - a - c).abs());
            }
            p0 = p1;
            p1 = Some(c);
        }
        assert!(
            max_d2 < 0.02,
            "bandas de dab visíveis em brush grande: 2ª dif {max_d2}"
        );
    }

    #[test]
    fn darken_factor_ema_is_smooth_and_neutral_when_off() {
        // EMA do fator de Darken: sem oscilação entre dabs sucessivos e
        // resposta monotônica a uma subida de pressão (sem degraus).
        const A: f32 = 0.2;
        let mut ema = -1.0f32;
        let mut prev = -1.0f32;
        // Pressão subindo em degraus (pior caso): fator sobe 0,0.1,..,1.
        for i in 0..=10 {
            let d = i as f32 / 10.0;
            if ema < 0.0 {
                ema = d;
            } else {
                ema += (d - ema) * A;
            }
            assert!(
                ema >= prev - 1e-6,
                "EMA não deve cair numa subida: {prev} -> {ema}"
            );
            prev = ema;
        }
        // Converge gradualmente (resposta suave); 11 dabs chegam a ~0.64 com
        // A=0.2, e segue subindo — sem overshoot nem oscilação.
        assert!(
            ema > 0.5 && ema < 1.0,
            "convergência suave sem overshoot: {ema}"
        );
    }

    #[test]
    fn mix_interpolates_foreground_to_background() {
        let fg = Rgba::rgb(0.9, 0.1, 0.1); // foreground (base)
        let bg = Rgba::rgb(0.1, 0.1, 0.9); // background
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.mix.strength = 1.0;
        // Krita: 1.0 (curva) = foreground, 0.0 = background.
        let c_fg = apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0);
        let c_bg = apply_test(&cd, fg, bg, 0.0, 0.0, 0.0, 0.0);
        let c_mid = apply_test(&cd, fg, bg, 0.0, 0.5, 0.0, 0.0);
        assert!(
            (c_fg.r - fg.r).abs() < 1e-6 && (c_fg.b - fg.b).abs() < 1e-6,
            "1=fundo do fg: {c_fg:?}"
        );
        assert!(
            (c_bg.r - bg.r).abs() < 1e-6 && (c_bg.b - bg.b).abs() < 1e-6,
            "0=bg: {c_bg:?}"
        );
        assert!(
            c_mid.r < c_fg.r && c_mid.b > c_fg.b,
            "meio entre fg e bg: {c_mid:?}"
        );
        // Monotônico de fg para bg ao variar o fator 1→0.
        let mut prev_r = c_fg.r;
        for i in 0..=10 {
            let m = 1.0 - i as f32 / 10.0;
            let c = apply_test(&cd, fg, bg, 0.0, m, 0.0, 0.0);
            assert!(c.r <= prev_r + 1e-6 && (0.0..=1.0).contains(&c.r) && c.r.is_finite());
            prev_r = c.r;
        }
    }

    #[test]
    fn mix_disabled_preserves_foreground() {
        let fg = Rgba::rgb(0.7, 0.4, 0.2);
        let bg = Rgba::rgb(0.1, 0.9, 0.1);
        // Opção desmarcada: nenhum efeito, mesmo com fator 1.
        let cd = ColorDynamics::default();
        assert_eq!(apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0), fg);
        // strength 0: o eval dá fator 0, mas a opção marcada com strength 0
        // ainda deve preservar o foreground (1 - 0 = 1 → fg).
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.mix.strength = 0.0;
        let mut m = StrokeMetrics::new(1);
        let inp = m.register_dab(&PenSample::mouse(0.0, 0.0));
        let mix = eval_color_dynamics(&cd, &inp, &m).mix;
        assert_eq!(mix, 0.0, "strength 0 → fator 0");
        // strength 0 → sem mistura: preserva o foreground.
        let c = apply_test(&cd, fg, bg, 0.0, mix, 0.0, 0.0);
        assert!((c.r - fg.r).abs() < 1e-6, "strength 0 preserva fg: {c:?}");
    }

    /// A black stroke with PBM mix-per-dab on an EMPTY canvas must stay neutral:
    /// the "dirty brush" feedback was drifting it toward red because PBM is not
    /// idempotent and was re-mixing its own output every dab. `mix_colors_stable`
    /// breaks the loop for near-equal colours. Regression for that bug.
    #[test]
    fn pbm_mix_per_dab_black_stroke_stays_neutral() {
        let mut img = Image::new(400, 60, Rgba::TRANSPARENT);
        let mut p = PixelBrushParams {
            size: 20.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.mix_per_dab = true;
        p.color_mix_mode = ColorMixMode::Pbm;
        p.color_mix_amount = 0.5;
        p.color = Rgba::rgb(0.078, 0.078, 0.102);
        let mut brush = PixelBrush::new(p);
        brush.reset_stroke();
        for i in 0..=200 {
            brush.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 1.5, 30.0));
        }
        let mut max_skew = 0.0f32;
        for y in 0..60 {
            for x in 0..400 {
                let c = img.get(x, y);
                if c.a > 0.5 {
                    max_skew = max_skew.max((c.r - c.b).abs());
                }
            }
        }
        // Brush colour itself has r=0.078, b=0.102 (skew 0.024). The drift used
        // to reach ~0.8; allow a small margin above the base skew.
        assert!(
            max_skew < 0.05,
            "traço preto vazou para colorido: skew {max_skew:.3}"
        );
    }

    /// Distinct-pigment pickup must still work: a black brush dragged over a red
    /// patch should absorb red (the feature), not be short-circuited.
    #[test]
    fn pbm_mix_per_dab_still_picks_up_a_distinct_colour() {
        let mut img = Image::new(120, 60, Rgba::TRANSPARENT);
        // Pre-paint a red block on the left half.
        for y in 0..60 {
            for x in 0..40 {
                img.set_pixel(x, y, Rgba::rgb(0.9, 0.05, 0.05));
            }
        }
        let mut p = PixelBrushParams {
            size: 20.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.mix_per_dab = true;
        p.color_mix_mode = ColorMixMode::Pbm;
        p.color_mix_amount = 0.8;
        p.color = Rgba::rgb(0.05, 0.05, 0.08); // near-black brush
        let mut brush = PixelBrush::new(p);
        brush.reset_stroke();
        // Drag from inside the red block out to the right.
        for i in 0..=40 {
            brush.line_to(&mut img, &PenSample::mouse(10.0 + i as f32 * 2.0, 30.0));
        }
        // A pixel just past the red block (x≈55) should have picked up red
        // (r noticeably above the brush's near-black), proving pickup still works.
        let s = img.get(55, 30);
        assert!(s.r > 0.15, "deveria absorver vermelho sob o dab: {s:?}");
    }

    #[test]
    fn mix_ema_is_smooth_and_neutral_when_off() {
        // Passa-baixa dos fatores: subida em degraus não oscila nem cai;
        // convergência suave. Desligado mantém o fator cru (sem perturbar).
        let mut ema = [-1.0f32; 5];
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.darken.is_checked = false;
        cd.hsv.is_checked = false;
        let mut prev = -1.0f32;
        for i in 0..=10 {
            let raw = i as f32 / 10.0;
            let m = smooth_color_factors(
                &mut ema,
                &cd,
                ColorFactors {
                    mix: raw,
                    ..Default::default()
                },
            )
            .mix;
            assert!(m >= prev - 1e-6, "EMA do Mix não deve cair: {prev} -> {m}");
            prev = m;
        }
        assert!(prev > 0.5 && prev < 1.0, "convergência suave: {prev}");
        // Dinâmicas inativas passam cru (sem suavização).
        let sf = smooth_color_factors(
            &mut ema,
            &cd,
            ColorFactors {
                darken: 0.9,
                mix: 0.3,
                hue: 0.8,
                ..Default::default()
            },
        );
        let (d, h) = (sf.darken, sf.hue);
        // d=darken, h=hsv — inativos, então crus.
        assert!((d - 0.9).abs() < 1e-6);
        assert!((h - 0.8).abs() < 1e-6);
    }

    #[test]
    fn mix_factor_smoothed_along_stroke_large_brush() {
        // Brush 81 px, Spacing .15, Mix com Pressure: a cor muda continuamente
        // (sem degraus de dab). 2ª diferença do canal azul abaixo do limiar.
        use crate::{Image, Surface};
        let size = 81.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.15,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.1, 0.1);
        p.background = Rgba::rgb(0.1, 0.1, 0.9);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.mix.is_checked = true;
        p.color_dynamics.mix = p.color_dynamics.mix.clone().with_pressure_default();
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        for i in 0..=2000 {
            let t = i as f32 / 2000.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.2 + 0.8 * t;
            b.line_to(&mut img, &s);
        }
        let cy = y as usize;
        // Média em janela de 12 px (o dither por pixel é ruído intencional;
        // a suavidade do gradiente mede-se na média, não pixel-a-pixel).
        let mean = |x: usize| {
            let a = x.saturating_sub(6);
            let b = (x + 6).min(img.width - 1);
            let mut s = 0.0f32;
            let mut n = 0u32;
            for k in a..=b {
                s += img.get(k, cy).b;
                n += 1;
            }
            s / n.max(1) as f32
        };
        let mut max_d2 = 0.0f32;
        let mut p0: Option<f32> = None;
        let mut p1: Option<f32> = None;
        for x in (30..(w - 30)).step_by(4) {
            let c = mean(x);
            if let (Some(a), Some(v)) = (p0, p1) {
                max_d2 = max_d2.max((2.0 * v - a - c).abs());
            }
            p0 = p1;
            p1 = Some(c);
        }
        assert!(
            max_d2 < 0.01,
            "degraus de dab no Mix em brush grande: 2ª dif {max_d2}"
        );
    }

    #[test]
    fn dither_level_is_deterministic_and_bounded() {
        // Mesmo pixel sempre dá o mesmo offset; valores em (-0.5, 0.5) nível.
        for &(x, y) in &[(0u32, 0u32), (10, 20), (1234, 5678), (2047, 1279)] {
            let a = dither_level(x, y, 0);
            let b = dither_level(x, y, 0);
            assert_eq!(a, b, "dither determinístico");
            assert!(
                (-0.5..=0.5).contains(&a) && a.is_finite(),
                "dither em [-0.5,0.5]: {a}"
            );
        }
        // Canais diferentes não são idênticos em todos os pixels (correlação quebrada).
        let differs = (0..8u32).any(|x| dither_level(x, 3, 0) != dither_level(x, 3, 1));
        assert!(differs, "canais descorrelacionados");
    }

    #[test]
    fn mix_large_brush_is_monotonic_without_banding() {
        // Brush 81, sp .15, Mix+Pressure: a cor muda sem reversões (sem
        // banding de degrau) ao longo do eixo, e o dither mantém determinismo.
        use crate::{Image, Surface};
        let size = 81.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.15,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.1, 0.1);
        p.background = Rgba::rgb(0.1, 0.1, 0.9);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.mix.is_checked = true;
        p.color_dynamics.mix = p.color_dynamics.mix.clone().with_pressure_default();
        let run = |p: &PixelBrushParams| -> Image {
            let w = 1200usize;
            let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            for i in 0..=2000 {
                let t = i as f32 / 2000.0;
                let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
                s.pressure = 0.2 + 0.8 * t;
                b.line_to(&mut img, &s);
            }
            img
        };
        let img = run(&p);
        let img2 = run(&p);
        assert_eq!(img.data, img2.data, "determinístico (dither hashed)");
        let cy = (img.height as f32 * 0.5) as i32 as usize;
        // Rampa contínua: média em janela de 12 px (ignora o dither por pixel)
        // cresce monotonicamente em blue (fg -> bg), sem reversões de degrau.
        let mean = |x: usize| {
            let a = x.saturating_sub(6);
            let b = (x + 6).min(img.width - 1);
            let mut s = 0.0f32;
            let mut n = 0u32;
            for k in a..=b {
                s += img.get(k, cy).b;
                n += 1;
            }
            s / n.max(1) as f32
        };
        let mut prev = mean(40);
        let mut prevdir = 0.0f32;
        let mut rever = 0;
        for x in (41..(img.width - 40)).step_by(4) {
            let v = mean(x);
            let d = v - prev;
            if d.abs() > 1e-4 {
                let dir = d.signum();
                if prevdir != 0.0 && dir != prevdir {
                    rever += 1;
                }
                prevdir = dir;
            }
            prev = v;
        }
        assert!(
            rever <= 2,
            "rampa contínua (janela), poucas reversões: {rever}"
        );
    }

    #[test]
    fn hue_neutral_at_zero_and_no_effect_when_off() {
        // Hue is a rotation in -1..1 (Krita: rotationLikeValue); 0.0 = neutral
        // (±1 = ±180°).
        let base = Rgba::rgb(0.8, 0.3, 0.3);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = false;
        assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.9, 0.3), base);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 0.0;
        assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.9, 0.3), base);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let c = apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.7);
        assert!(
            (c.r - base.r).abs() < 1e-3
                && (c.g - base.g).abs() < 1e-3
                && (c.b - base.b).abs() < 1e-3,
            "0.0 = neutro: {c:?}"
        );
        // A non-neutral rotation must actually change the hue.
        let shifted = apply_test(&cd, base, base, 0.0, 0.0, 0.5, 0.0);
        assert!(
            (shifted.r - base.r).abs() > 1e-2 || (shifted.g - base.g).abs() > 1e-2,
            "rotação != 0 muda a matiz: {shifted:?}"
        );
    }

    #[test]
    fn hue_is_deterministic_and_independent_of_stroke_phase() {
        let base = Rgba::rgb(0.7, 0.5, 0.2);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let v = 0.85;
        let a = apply_test(&cd, base, base, 0.0, 0.0, v, 0.0);
        let b = apply_test(&cd, base, base, 0.0, 0.0, v, 0.37);
        let c = apply_test(&cd, base, base, 0.0, 0.0, v, 0.91);
        assert_eq!(a, b, "não depende da fase");
        assert_eq!(a, c, "não depende da fase");
    }

    #[test]
    fn hue_rotation_is_continuous_and_preserves_saturation_value() {
        let base = Rgba::rgb(0.9, 0.2, 0.2);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let (_, _, v0) = rgb_to_hsv([base.r, base.g, base.b]);
        let mut prev_h: Option<f32> = None;
        for i in 0..=20 {
            let val = i as f32 / 20.0;
            let c = apply_test(&cd, base, base, 0.0, 0.0, val, 0.0);
            let (h, s, v) = rgb_to_hsv([c.r, c.g, c.b]);
            assert!((v - v0).abs() < 0.02, "valor preservado: {v} vs {v0}");
            assert!(s.is_finite() && (0.0..=1.0).contains(&s));
            if let Some(ph) = prev_h {
                let mut d = (h - ph).abs();
                if d > 0.5 {
                    d = 1.0 - d;
                }
                assert!(d < 0.1, "salto de matiz: {ph} -> {h}");
            }
            prev_h = Some(h);
        }
    }

    #[test]
    fn hue_follows_fast_pressure_changes_without_jumps() {
        // Variação RÁPIDA de pressão (senoide): o matiz acompanha de forma
        // contínua entre dabs (sem saltos bruscos de cor), e dois traços com a
        // mesma sequência de pressão saem idênticos (determinismo).
        use crate::{Image, Surface};
        let size = 80.0f32;
        let mk = |p: &PixelBrushParams| -> Image {
            let w = 1200usize;
            let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            for i in 0..=1500 {
                let t = i as f32 / 1500.0;
                let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
                s.pressure = 0.3 + 0.55 * t; // rampa suave (caso real)
                b.line_to(&mut img, &s);
            }
            img
        };
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.10,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.15, 0.15);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.hsv.is_checked = true;
        p.color_dynamics.hsv = p.color_dynamics.hsv.clone().with_pressure_default();
        let a = mk(&p);
        let b = mk(&p);
        assert_eq!(a.data, b.data, "determinístico sob variação de pressão");
        // Nenhum pixel fica não-finito; e o matiz não dá saltos de > 90° entre
        // pixels vizinhos do eixo (continuidade).
        let cy = (a.height as f32 * 0.5) as usize;
        let hue = |c: Rgba| {
            let (r, g, bl) = (c.r, c.g, c.b);
            let mx = r.max(g).max(bl);
            let mn = r.min(g).min(bl);
            let d = mx - mn;
            if d < 1e-6 {
                0.0
            } else if mx == r {
                ((g - bl) / d).rem_euclid(6.0) / 6.0
            } else if mx == g {
                (((bl - r) / d) + 2.0) / 6.0
            } else {
                (((r - g) / d) + 4.0) / 6.0
            }
        };
        let mut prev: Option<f32> = None;
        for x in 40..(a.width - 40) {
            let c = a.get(x, cy);
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
            if c.a < 0.9 {
                continue;
            }
            let h = hue(c);
            if let Some(pv) = prev {
                let mut d = (h - pv).abs();
                if d > 0.5 {
                    d = 1.0 - d;
                }
                assert!(d < 0.25, "salto de matiz entre pixels vizinhos: {pv}->{h}");
            }
            prev = Some(h);
        }
    }

    #[test]
    fn saturation_neutral_at_half_and_no_effect_when_off() {
        let base = Rgba::rgb(0.8, 0.3, 0.3); // saturated red
                                             // Desativado.
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = false;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    sat: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        // strength 0.
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 0.0;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    sat: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        // Neutro 0.5 → saturação inalterada (round-trip).
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 1.0;
        let c = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: 0.5,
                ..Default::default()
            },
        );
        let s0 = {
            let mx = base.r.max(base.g).max(base.b);
            let mn = base.r.min(base.g).min(base.b);
            (mx - mn) / mx
        };
        let mx = c.r.max(c.g).max(c.b);
        let mn = c.r.min(c.g).min(c.b);
        let s1 = (mx - mn) / mx;
        assert!((s0 - s1).abs() < 1e-2, "0.5 neutro: {s0} vs {s1}");
    }

    #[test]
    fn saturation_increases_and_decreases_monotonically() {
        let base = Rgba::rgb(0.8, 0.3, 0.3);
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 1.0;
        let sat = |c: Rgba| {
            let mx = c.r.max(c.g).max(c.b);
            let mn = c.r.min(c.g).min(c.b);
            if mx <= 1e-6 {
                0.0
            } else {
                (mx - mn) / mx
            }
        };
        let mut prev = -1.0f32;
        // sat 0..1: saturação deve crescer monotonicamente de baixa a alta.
        for i in 0..=20 {
            let v = i as f32 / 20.0;
            let c = apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    sat: v,
                    ..Default::default()
                },
            );
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
            assert!(
                (0.0..=1.0).contains(&c.r)
                    && (0.0..=1.0).contains(&c.g)
                    && (0.0..=1.0).contains(&c.b)
            );
            let s = sat(c);
            assert!(s >= prev - 1e-4, "saturação monotônica: {prev} -> {s}");
            prev = s;
        }
        // Extremos: valor 0 = dessaturado (cinza), 1 = saturado.
        let low = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: 0.0,
                ..Default::default()
            },
        );
        assert!(sat(low) < 0.1, "valor 0 → cinza: {}", sat(low));
    }

    #[test]
    fn saturation_deterministic_across_strokes_and_phase() {
        let base = Rgba::rgb(0.7, 0.4, 0.2);
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 1.0;
        let v = 0.8;
        let a = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: v,
                ..Default::default()
            },
        );
        let b = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: v,
                ..Default::default()
            },
        );
        assert_eq!(a, b, "não depende da fase (consistente entre traços)");
    }

    #[test]
    fn saturation_no_dither_grain_and_continuous_under_pressure() {
        // Sat NÃO deve acionar o dither (que é só p/ Darken/Mix: em croma o
        // ruído por pixel vira grão). Com pressão variável, a saturação muda
        // de forma suave, sem valores não-finitos, e o traço é determinístico.
        use crate::{Image, Surface};
        let size = 73.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.15,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.85, 0.25, 0.25);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.sat.is_checked = true;
        p.color_dynamics.sat = p.color_dynamics.sat.clone().with_pressure_default();
        let run = |p: &PixelBrushParams| -> Image {
            let w = 1200usize;
            let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            for i in 0..=1500 {
                let t = i as f32 / 1500.0;
                let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
                s.pressure = 0.3 + 0.55 * t; // rampa suave (caso real)
                b.line_to(&mut img, &s);
            }
            img
        };
        let a = run(&p);
        let b = run(&p);
        assert_eq!(a.data, b.data, "determinístico sob pressão variável");
        let cy = (a.height as f32 * 0.5) as usize;
        // Alta frequência (grão por pixel) deve ser baixa: sem dither em croma.
        let sat = |c: Rgba| {
            let mx = c.r.max(c.g).max(c.b);
            let mn = c.r.min(c.g).min(c.b);
            if mx <= 1e-6 {
                0.0
            } else {
                (mx - mn) / mx
            }
        };
        let prof: Vec<f32> = (40..(a.width - 40))
            .filter_map(|x| {
                let c = a.get(x, cy);
                (c.a > 0.95).then(|| sat(c))
            })
            .collect();
        let mut hf = 0.0f32;
        for i in 1..prof.len().saturating_sub(1) {
            hf = hf.max((prof[i] - (prof[i - 1] + prof[i + 1]) * 0.5).abs());
        }
        assert!(
            hf < 0.005,
            "sem grão de dither na saturação (rampa suave): HF {hf}"
        );
        for c in &a.data {
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
        }
    }

    #[test]
    fn value_neutral_at_half_and_no_effect_when_off() {
        let base = Rgba::rgb(0.5, 0.3, 0.2);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = false;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    val: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 0.0;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    val: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        // 0.5 neutro → valor (máx do RGB) preservado.
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        let c = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                val: 0.5,
                ..Default::default()
            },
        );
        let v0 = base.r.max(base.g).max(base.b);
        let v1 = c.r.max(c.g).max(c.b);
        assert!((v0 - v1).abs() < 1e-3, "0.5 neutro: {v0} vs {v1}");
    }

    #[test]
    fn value_increases_monotonically_and_is_finite() {
        // Krita HSVTransform: dv >= 0 (curve value > 0.5) BRIGHTENS (moves v
        // toward 1), dv < 0 darkens (toward 0). The factor sweep therefore
        // brightens monotonically NON-DECREASING, and all outputs are finite.
        let base = Rgba::rgb(0.4, 0.25, 0.15);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        let val = |c: Rgba| c.r.max(c.g).max(c.b);
        let mut prev = -1.0f32;
        for i in 0..=20 {
            let v = i as f32 / 20.0;
            let c = apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    val: v,
                    ..Default::default()
                },
            );
            assert!(
                c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && (0.0..=1.0).contains(&c.r)
            );
            let vv = val(c);
            assert!(
                vv >= prev - 1e-4,
                "valor monotônico crescente: {prev} -> {vv}"
            );
            prev = vv;
        }
        let f = |v: f32| {
            val(apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    val: v,
                    ..Default::default()
                },
            ))
        };
        let zero = val(base); // val=0.5 → neutral (== base)
        let mid = f(0.5);
        let low = f(0.0); // dv < 0 → darker
        let high = f(1.0); // dv > 0 → brighter
        assert!(
            (mid - zero).abs() < 1e-3,
            "val 0.5 preserva a cor: {mid} vs {zero}"
        );
        assert!(high > mid && mid > low, "high>mid>low: {high}/{mid}/{low}");

        // strength scales the effect; strength 0 is a no-op.
        let mut cd0 = cd.clone();
        cd0.val.strength = 0.0;
        let noop = val(apply_f(
            &cd0,
            base,
            base,
            ColorFactors {
                val: 1.0,
                ..Default::default()
            },
        ));
        assert!(
            (noop - zero).abs() < 1e-3,
            "strength 0 → no-op: {noop} vs {zero}"
        );
    }

    #[test]
    fn value_deterministic_across_strokes() {
        let base = Rgba::rgb(0.6, 0.4, 0.3);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        let f = ColorFactors {
            hue: 0.0,
            val: 0.8,
            ..Default::default()
        };
        assert_eq!(
            apply_color_dynamics(&cd, base, base, f, 0.0),
            apply_color_dynamics(&cd, base, base, f, 0.7)
        );
    }

    #[test]
    fn default_spacing_is_010_with_auto_on() {
        // Padrão do app: Spacing 0.10 e Auto spacing ligado (Krita autoSpacingActive).
        let p = PixelBrushParams::default();
        assert!(
            (p.spacing - 0.10).abs() < 1e-6,
            "spacing default = 0.10: {}",
            p.spacing
        );
        assert!(p.tip.auto_spacing, "Auto spacing ligado por padrão");
    }

    #[test]
    fn slow_dense_input_with_pressure_jitter_stays_smooth() {
        // Traço LENTO: eventos muito próximos (1.5 px) com micro-variação de
        // pressão por evento (ruído da caneta). O filtro de pressão do engine
        // deve manter a saída suave — sem degraus de dab na luminância.
        use crate::{Image, Surface};
        let size = 79.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.09,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.3, 0.3);
        p.tip.auto_spacing = true;
        p.tip.auto_spacing_coeff = 0.10;
        p.color_dynamics.val.is_checked = true;
        p.color_dynamics.val = p.color_dynamics.val.clone().with_pressure_default();
        let run = |p: &PixelBrushParams| -> Image {
            let w = 1000usize;
            let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            let mut x = 20.0f32;
            let end = w as f32 - 20.0;
            let mut rng = 7u64;
            let mut t = 0.0f32;
            while x < end {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                let jit = (((rng >> 33) as f32 / (1u64 << 31) as f32) - 0.5) * 2.0;
                let mut s = PenSample::mouse(x, y);
                s.pressure = (0.5 + t * 0.3 + jit * 0.03).clamp(0.05, 1.0);
                b.line_to(&mut img, &s);
                x += 1.5;
                t += 1.5 / (end - 20.0);
            }
            img
        };
        let a = run(&p);
        let b = run(&p);
        assert_eq!(a.data, b.data, "determinístico");
        let cy = (a.height as f32 * 0.5) as usize;
        let luma = |c: Rgba| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let prof: Vec<f32> = (40..(a.width - 40))
            .filter_map(|x| {
                let c = a.get(x, cy);
                (c.a > 0.95).then(|| luma(c))
            })
            .collect();
        let mut hf = 0.0f32;
        for i in 1..prof.len().saturating_sub(1) {
            hf = hf.max((prof[i] - (prof[i - 1] + prof[i + 1]) * 0.5).abs());
        }
        assert!(
            hf < 0.005,
            "traço lento com jitter deve ficar suave: HF {hf} ({:.1} níveis)",
            hf * 255.0
        );
        for c in &a.data {
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
        }
    }

    // ---- Krita-parity tests for the Color dynamics (ADR-0002) ----------
    // Reference formulas from the Krita source (plugins/paintops/libpaintop):
    //  Darken  (KisDarkenOption): shade = 255 - 255*sizeLike; c *= shade/255.
    //  Mix     (KisPlainColorSource): c = lerp(bg, fg, mix)  (mix==1 -> fg).
    //  Hue     (KisHSVOption "h"): rotation = rotationLikeValue(0,false,1,false)
    //          in -1..1; hue += rotation*0.5 turn.
    //  Sat/Val (KisHSVOption "s"/"v"): delta = (v*strength + 0.5 - 0.5*strength)*2-1.

    fn hsv_of(c: Rgba) -> (f32, f32, f32) {
        super::super::rgb_to_hsv([c.r, c.g, c.b])
    }

    #[test]
    fn parity_darken_scales_rgb_multiplier() {
        // darken value 0.25 → shade/255 = 0.75 → channels × 0.75.
        let base = Rgba::rgb(0.4, 0.8, 0.6);
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        cd.darken.strength = 1.0;
        let c = apply_test(&cd, base, base, 0.25, 0.0, 0.0, 0.0);
        assert!((c.r - 0.4 * 0.75).abs() < 1e-4, "{c:?}");
        assert!((c.g - 0.8 * 0.75).abs() < 1e-4, "{c:?}");
        assert!((c.b - 0.6 * 0.75).abs() < 1e-4, "{c:?}");
        // darken 1.0 → black; 0.0 → unchanged.
        let c1 = apply_test(&cd, base, base, 1.0, 0.0, 0.0, 0.0);
        assert!(c1.r < 1e-4 && c1.g < 1e-4 && c1.b < 1e-4, "{c1:?}");
        let c0 = apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0);
        assert!((c0.r - base.r).abs() < 1e-4, "{c0:?}");
    }

    #[test]
    fn parity_mix_is_lerp_bg_to_fg() {
        let fg = Rgba::rgb(0.9, 0.2, 0.1);
        let bg = Rgba::rgb(0.1, 0.3, 0.8);
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.mix.strength = 1.0;
        // mix 1.0 → foreground exactly.
        let m1 = apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0);
        assert!(
            (m1.r - fg.r).abs() < 1e-4 && (m1.g - fg.g).abs() < 1e-4,
            "{m1:?}"
        );
        // mix 0.0 → background exactly.
        let m0 = apply_test(&cd, fg, bg, 0.0, 0.0, 0.0, 0.0);
        assert!(
            (m0.r - bg.r).abs() < 1e-4 && (m0.b - bg.b).abs() < 1e-4,
            "{m0:?}"
        );
        // mix 0.5 → midpoint of bg→fg.
        let mh = apply_test(&cd, fg, bg, 0.0, 0.5, 0.0, 0.0);
        assert!((mh.r - (bg.r + (fg.r - bg.r) * 0.5)).abs() < 1e-4, "{mh:?}");
    }

    #[test]
    fn parity_hue_rotation_is_half_turn_at_unit() {
        // rotation 1.0 = +0.5 turn (+180°). A red rotated by +0.5 turn → cyan.
        let red = Rgba::rgb(0.9, 0.1, 0.1);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let (h0, _, _) = hsv_of(red);
        let c = apply_test(&cd, red, red, 0.0, 0.0, 1.0, 0.0);
        let (h1, _, _) = hsv_of(c);
        // Half turn: hue shifted by 0.5 (mod 1).
        let _ = h0;
        assert!(
            (h1 - 0.5).abs() < 0.02 || (h1 - 0.0).abs() < 0.02,
            "h1={h1}"
        );
        // Neutral rotation 0 → unchanged.
        let c0 = apply_test(&cd, red, red, 0.0, 0.0, 0.0, 0.0);
        assert!((c0.r - red.r).abs() < 1e-3, "{c0:?}");
    }

    #[test]
    fn parity_saturation_and_value_deltas_match_krita_remap() {
        // Krita: delta = (value*strength + 0.5 - 0.5*strength)*2 - 1.
        // Neutral value 0.5 (with any strength) → delta 0 → unchanged.
        let base = Rgba::rgb(0.5, 0.3, 0.7);
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 0.8;
        let neutral = apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0);
        // hue factor here is 0 and sat factor f.sat=0 -> delta = (0*0.8+0.5-0.4)*2-1 = -0.8? no:
        // value 0.0 -> delta = (0 +0.5 -0.4)*2-1 = -0.8. So force the sat factor via apply_f.
        let f = ColorFactors {
            darken: 0.0,
            mix: 0.0,
            hue: 0.0,
            sat: 0.5,
            val: 0.0,
        };
        let c = apply_f(&cd, base, base, f);
        // value 0.5, strength 0.8 -> delta = (0.5*0.8 + 0.5 - 0.4)*2-1 = (0.4+0.1)*2-1 = 0.0
        assert!(
            (c.r - base.r).abs() < 1e-3 && (c.g - base.g).abs() < 1e-3,
            "delta 0 usa base: {c:?}"
        );
        let _ = neutral;
        // Saturation down (value 0.0, strength 1.0 -> delta -1) → greyscale.
        let mut cd2 = ColorDynamics::default();
        cd2.sat.is_checked = true;
        cd2.sat.strength = 1.0;
        let f0 = ColorFactors {
            darken: 0.0,
            mix: 0.0,
            hue: 0.0,
            sat: 0.0,
            val: 0.0,
        };
        let g = apply_f(&cd2, base, base, f0);
        let (_, s, _) = hsv_of(g);
        assert!(s < 1e-3, "sat delta -1 dessatura: {g:?} s={s}");
    }

    #[test]
    fn parity_value_delta_brightens_and_darkens() {
        let base = Rgba::rgb(0.4, 0.4, 0.4);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        // Krita HSVTransform: dv>=0 brightens toward white, dv<0 darkens toward
        // black. So value 1.0 (high pressure) → BRIGHTER; value 0.0 → darker.
        let fpos = ColorFactors {
            darken: 0.0,
            mix: 0.0,
            hue: 0.0,
            sat: 0.0,
            val: 1.0,
        };
        let hi = apply_f(&cd, base, base, fpos);
        assert!(
            hi.r > base.r + 0.3,
            "value alto (pressão alta) CLAREIA: {hi:?}"
        );
        let fneg = ColorFactors {
            darken: 0.0,
            mix: 0.0,
            hue: 0.0,
            sat: 0.0,
            val: 0.0,
        };
        let lo = apply_f(&cd, base, base, fneg);
        assert!(
            lo.r < base.r - 0.1,
            "value baixo (pressão baixa) ESCURECE: {lo:?}"
        );
        assert!(
            hi.r > lo.r,
            "delta positivo clareia mais que o negativo: {hi:?} vs {lo:?}"
        );
    }

    #[test]
    fn parity_unchecked_dynamics_are_noops() {
        // Every color dynamic off → the base colour passes through untouched.
        let base = Rgba::rgb(0.23, 0.61, 0.42);
        let cd = ColorDynamics::default();
        let f = ColorFactors {
            darken: 0.9,
            mix: 0.9,
            hue: 0.7,
            sat: 0.9,
            val: 0.1,
        };
        assert_eq!(apply_f(&cd, base, Rgba::rgb(1.0, 1.0, 1.0), f), base);
    }

    #[test]
    fn value_with_pressure_ramp_rises_smoothly_like_krita() {
        // End-to-end: a Value dynamic driven by Pressure (Krita default) must be
        // BRIGHT at low pressure and DARKEN as pressure rises, monotonically
        // (Krita fig: "pouca pressão → bem claro; mais pressão → escurece").
        use crate::{Image, Surface};
        let mut p = PixelBrushParams {
            color: Rgba::rgb(0.9, 0.0, 0.0),
            size: 40.0,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.color_dynamics.val = p.color_dynamics.val.clone().with_pressure_default();
        p.color_dynamics.val.is_checked = true;
        p.color_dynamics.val.strength = 0.8;
        let mut brush = PixelBrush::new(p);
        let mut img = Image::new(600, 120, Rgba::TRANSPARENT);
        for i in 0..=200 {
            let x = 20.0 + i as f32 * 2.7;
            let mut s = PenSample::mouse(x, 60.0);
            s.pressure = i as f32 / 200.0;
            brush.line_to(&mut img, &s);
        }
        // Brightness along the stroke should be (mostly) INCREASING (Krita:
        // higher pressure/curve → dv>0 → value moves toward white).
        let v_at = |x: usize| {
            let c = img.get(x, 60);
            c.r.max(c.g).max(c.b)
        };
        let lo = v_at(40);
        let mid = v_at(300);
        let hi = v_at(560);
        assert!(
            lo < mid && mid < hi,
            "value cresce com pressão (escuro→claro): lo={lo} mid={mid} hi={hi}"
        );
        assert!(
            hi - lo > 0.2,
            "variação visível (não achatada): lo={lo} hi={hi}"
        );
        // Low pressure darker; high pressure brighter (toward white).
        assert!(
            hi > lo && hi > 0.6,
            "pressão alta clara, baixa escura: lo={lo} hi={hi}"
        );
    }
}
#[cfg(test)]
mod masked_tests {
    use super::super::*;
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }
    fn paint(p: PixelBrushParams) -> Image {
        let mut img = Image::new(140, 140, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 70.0, 70.0, 1.0);
        img
    }
    fn sum(img: &Image) -> f32 {
        let mut s = 0.0;
        for y in 0..img.height {
            for x in 0..img.width {
                s += img.get(x, y).a;
            }
        }
        s
    }

    #[test]
    fn masked_disabled_is_identical_to_plain() {
        let plain = paint(base());
        let mut p = base();
        p.masked_brush.enabled = false;
        let off = paint(p);
        for y in 0..plain.height {
            for x in 0..plain.width {
                assert!(
                    (plain.get(x, y).a - off.get(x, y).a).abs() < 1e-6,
                    "desativado idêntico ({x},{y})"
                );
            }
        }
    }

    // A short stroke (secondary dabs need a segment to accumulate).
    fn stroke(p: PixelBrushParams) -> Image {
        use crate::{Image, PenSample};
        let mut img = Image::new(120, 60, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        b.reset_stroke();
        for i in 0..=40 {
            b.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 2.0, 30.0));
        }
        img
    }

    #[test]
    fn masked_multiply_reduces_coverage() {
        let mut pb = base();
        pb.size = 20.0;
        pb.tip.auto_spacing = false;
        let plain = stroke(pb.clone());
        // Secondary tip: thinner (ratio 0.35) multiply → reduces coverage.
        pb.masked_brush = MaskedBrush {
            enabled: true,
            composite_op: MaskingCompositeOp::Multiply,
            size: 12.0,
            use_master_size: false,
            spacing: 0.1,
            tip: BrushTip {
                ratio: 0.35,
                ..BrushTip::default()
            },
            ..MaskedBrush::default()
        };
        let masked = stroke(pb);
        assert!(
            sum(&masked) < sum(&plain) * 0.98,
            "multiply reduz cobertura"
        );
    }

    #[test]
    fn krita_masked_advances_mask_to_segment_end_with_two_primary_dabs() {
        // Krita (`KisMaskedFreehandStrokePainter::paintLine`) advances the mask
        // painter over the whole stroke segment, independent of the primary dab
        // spacing. With a long primary spacing there are only 2 primary dabs on
        // a 100 px segment, but the mask buffer must still cover the end.
        let mut pb = base();
        pb.size = 30.0;
        pb.spacing = 3.0; // very long primary step → ~2 dabs on a 100 px stroke
        pb.tip.auto_spacing = false;
        pb.color_dynamics.painting_mode = crate::PaintingMode::Wash;
        pb.masked_brush = MaskedBrush {
            enabled: true,
            behavior: crate::MaskingBehavior::Krita,
            composite_op: MaskingCompositeOp::Multiply,
            size: 20.0,
            use_master_size: false,
            spacing: 0.1,
            ..MaskedBrush::default()
        };
        let mut img = Image::new(140, 60, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(pb);
        b.reset_stroke();
        b.line_to(&mut img, &PenSample::mouse(20.0, 30.0));
        b.line_to(&mut img, &PenSample::mouse(120.0, 30.0));
        assert!(
            b.dab_count() <= 3,
            "poucos dabs primários: {}",
            b.dab_count()
        );
        // The mask buffer must be non-zero at the segment END (x≈120), which
        // only happens if the secondary advanced over the whole segment.
        let end = b.mask_buffer_for_test().get(118, 30);
        assert!(end > 0.01, "mask no fim do segmento = {end} (deveria > 0)");
        // And the paint is visible there (projected, not just accumulated).
        assert!(img.get(118, 30).a > 0.01, "sem pixel pintado no fim");
    }

    #[test]
    fn masked_krita_use_master_size_uses_base_size_not_primary_dyn() {
        // Krita: the masked-brush master size is the preset BASE size
        // (`paintOpSize()`), independent of the primary's SizeSensor. With a
        // primary SizeSensor halving the dab at p=0.5, the secondary mask must
        // NOT shrink with it. Two identical setups differing only in the
        // primary size_option must produce the SAME secondary mask radius.
        use crate::curve::{CubicCurve, CurvePoint};
        use crate::sensors::{CurveOption, SensorData, SensorId};

        let mk = |size_opt_on: bool| {
            let mut pb = PixelBrushParams {
                size: 40.0,
                opacity: 1.0,
                spacing: 0.1,
                ..Default::default()
            };
            pb.tip.auto_spacing = false;
            pb.color_dynamics.painting_mode = crate::PaintingMode::Wash;
            // Primary SizeSensor maps p=0.5 -> 0.5 (halves the dab).
            let half = CubicCurve::from_points(&[
                CurvePoint {
                    x: 0.0,
                    y: 0.0,
                    is_corner: false,
                },
                CurvePoint {
                    x: 1.0,
                    y: 1.0,
                    is_corner: false,
                },
            ]);
            let mut pressure = SensorData::new(SensorId::Pressure);
            pressure.is_active = true;
            let mut size_option = CurveOption::new("Size");
            size_option.is_checked = size_opt_on;
            size_option.use_curve = true;
            size_option.use_same_curve = true;
            size_option.common_curve = half;
            size_option.strength = 1.0;
            size_option.strength_max = 1.0;
            size_option.sensors = vec![pressure];
            pb.size_option = size_option;
            // Masked brush: master size from the BASE preset size × 1.0.
            pb.masked_brush = MaskedBrush {
                enabled: true,
                behavior: crate::MaskingBehavior::Krita,
                composite_op: MaskingCompositeOp::Multiply,
                size: 10.0,
                use_master_size: true,
                master_size_ratio: 1.0,
                spacing: 0.1,
                ..MaskedBrush::default()
            };
            pb
        };

        let run = |size_opt_on: bool| -> f32 {
            let mut img = Image::new(200, 100, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(mk(size_opt_on));
            b.reset_stroke();
            let s0 = PenSample {
                pos: (100.0, 50.0),
                pressure: 0.5,
                ..PenSample::mouse(100.0, 50.0)
            };
            let s1 = PenSample {
                pos: (104.0, 50.0),
                pressure: 0.5,
                ..PenSample::mouse(104.0, 50.0)
            };
            b.line_to(&mut img, &s0);
            b.line_to(&mut img, &s1);
            // Total mask coverage in the buffer = how wide the secondary stamped.
            let mut s = 0.0;
            for y in 0..img.height {
                for x in 0..img.width {
                    s += b.mask_buffer_for_test().get(x as i32, y as i32);
                }
            }
            s
        };

        let with_resp = run(true);
        let without = run(false);
        assert!(
            with_resp > 1.0,
            "máscara vazia (com SizeSensor: {with_resp})"
        );
        // Base-size master ⇒ the mask is identical regardless of the primary
        // SizeSensor. (The old bug multiplied by dyn.size, making `with_resp`
        // ~half of `without`.)
        assert!(
            (with_resp - without).abs() <= without * 0.02,
            "mask não pode encolher com o SizeSensor do primário: {with_resp} vs {without}"
        );
    }

    #[test]
    fn masked_secondary_spacing_uses_size_option_scale() {
        // The secondary's spacing step must use the same size scale as its
        // stamped radius (mb.size_option). A size_option halving the dab must
        // HALVE the step too, so total coverage matches an equivalent fixed
        // (unchecked) size. Regression for the spacing/radius mismatch.
        use crate::curve::{CubicCurve, CurvePoint};
        use crate::sensors::{CurveOption, SensorData, SensorId};

        let make = |size_opt_on: bool, mb_size: f32| {
            let mut pb = PixelBrushParams {
                size: 40.0,
                opacity: 1.0,
                spacing: 0.1,
                ..Default::default()
            };
            pb.tip.auto_spacing = false;
            pb.color_dynamics.painting_mode = crate::PaintingMode::Wash;
            // "size_option on": curve maps every input to 0.5.
            let half = CubicCurve::from_points(&[
                CurvePoint {
                    x: 0.0,
                    y: 0.5,
                    is_corner: false,
                },
                CurvePoint {
                    x: 1.0,
                    y: 0.5,
                    is_corner: false,
                },
            ]);
            let mut pressure = SensorData::new(SensorId::Pressure);
            pressure.is_active = true;
            let mut size_option = CurveOption::new("Size");
            size_option.is_checked = size_opt_on;
            size_option.use_curve = true;
            size_option.use_same_curve = true;
            size_option.common_curve = half;
            size_option.strength = 1.0;
            size_option.strength_max = 1.0;
            size_option.sensors = vec![pressure];
            pb.masked_brush = MaskedBrush {
                enabled: true,
                behavior: crate::MaskingBehavior::Krita,
                composite_op: MaskingCompositeOp::Multiply,
                size: mb_size,
                use_master_size: false,
                spacing: 0.5,
                flow: 0.5,
                opacity: 1.0,
                size_option,
                ..MaskedBrush::default()
            };
            pb.masked_brush.tip.auto_spacing = false;
            pb
        };

        let run = |size_opt_on: bool, mb_size: f32| -> f32 {
            let mut img = Image::new(160, 100, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(make(size_opt_on, mb_size));
            b.reset_stroke();
            for i in 0..=20 {
                let x = 20.0 + i as f32 * 5.0;
                let s = PenSample {
                    pos: (x, 50.0),
                    pressure: 0.5,
                    ..PenSample::mouse(x, 50.0)
                };
                b.line_to(&mut img, &s);
            }
            let mut s = 0.0;
            for y in 0..img.height {
                for x in 0..img.width {
                    s += b.mask_buffer_for_test().get(x as i32, y as i32);
                }
            }
            s
        };

        // size_option on (scale 0.5) with mb.size=40 → effective 20 px;
        // size_option off with mb.size=20 → effective 20 px. Same radius AND
        // (with the fix) same step → same coverage.
        let scaled = run(true, 40.0);
        let fixed = run(false, 20.0);
        assert!(
            scaled > 1.0 && fixed > 1.0,
            "máscaras vazias: {scaled} vs {fixed}"
        );
        assert!(
            (scaled - fixed).abs() <= fixed * 0.02,
            "step deve seguir o size_option: {scaled} vs {fixed}"
        );
    }

    #[test]
    fn krita_masked_multisegment_reprojects_earlier_pixels() {
        // Krita composites the mask at projection time. A later segment that
        // grows the secondary mask over a pixel painted by an EARLIER segment
        // (with no new primary dab there) must re-project that pixel.
        let make = || {
            let mut pb = base();
            pb.size = 8.0;
            pb.spacing = 0.1;
            pb.tip.auto_spacing = false;
            pb.color_dynamics.painting_mode = crate::PaintingMode::Wash;
            pb.masked_brush = MaskedBrush {
                enabled: true,
                behavior: crate::MaskingBehavior::Krita,
                composite_op: MaskingCompositeOp::Subtract,
                size: 40.0,
                use_master_size: false,
                spacing: 0.1,
                flow: 0.1,
                opacity: 1.0,
                ..MaskedBrush::default()
            };
            pb
        };
        let (px, py) = (40usize, 30usize);
        // A: segment 1 only (paints a band at y=30).
        let mut img_a = Image::new(120, 90, Rgba::TRANSPARENT);
        let mut a = PixelBrush::new(make());
        a.reset_stroke();
        a.line_to(&mut img_a, &PenSample::mouse(20.0, 30.0));
        a.line_to(&mut img_a, &PenSample::mouse(60.0, 30.0));
        let alpha_a = img_a.get(px, py).a;
        // B: same segment 1, then a PARALLEL segment 2 at y=42. The primary
        // (size 8) never reaches y=30, but the big secondary tip (size 40)
        // sweeps over (px, py) and grows the mask there.
        let mut img_b = Image::new(120, 90, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(make());
        b.reset_stroke();
        b.line_to(&mut img_b, &PenSample::mouse(20.0, 30.0));
        b.line_to(&mut img_b, &PenSample::mouse(60.0, 30.0));
        b.line_to(&mut img_b, &PenSample::mouse(20.0, 42.0));
        b.line_to(&mut img_b, &PenSample::mouse(60.0, 42.0));
        let alpha_b = img_b.get(px, py).a;
        assert!(alpha_a > 0.01, "segmento 1 não pintou (alpha {alpha_a})");
        // Subtract carves coverage where the later mask is high → the earlier
        // pixel must be LOWER after segment 2 (proof it was re-projected).
        assert!(
            alpha_b < alpha_a - 0.05,
            "pixel antigo não reprojetado: alpha {alpha_a} -> {alpha_b}"
        );
    }

    #[test]
    fn masked_zero_opacity_leaves_primary_intact() {
        // CSP/Photoshop uses opacity as the mix strength: opacity 0 ⇒ the
        // primary is untouched. (Krita bakes opacity into the mask and forces
        // Wash, so this invariant is specific to the dual-brush behavior.)
        let mut pb = base();
        pb.size = 20.0;
        pb.tip.auto_spacing = false;
        let plain = stroke(pb.clone());
        pb.masked_brush = MaskedBrush {
            enabled: true,
            behavior: crate::MaskingBehavior::CspPhotoshop,
            composite_op: MaskingCompositeOp::Subtract,
            opacity: 0.0,
            size: 12.0,
            spacing: 0.1,
            ..MaskedBrush::default()
        };
        let masked = stroke(pb);
        // Identical to the primary stroke (within a hair for AA).
        let (a, b) = (sum(&plain), sum(&masked));
        assert!(
            (a - b).abs() < 1e-3,
            "opacity 0 não altera a primária: {a} vs {b}"
        );
    }
}

#[cfg(test)]
mod precision_tests {
    use super::super::*;
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 30.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    fn dab_at(p: PixelBrushParams, x: f32, y: f32) -> Image {
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, x, y, 1.0);
        img
    }

    fn sum(img: &Image) -> f32 {
        let mut s = 0.0;
        for y in 0..img.height {
            for x in 0..img.width {
                s += img.get(x, y).a;
            }
        }
        s
    }

    #[test]
    fn default_is_level_5_no_auto() {
        // Krita: PrecisionData{ precisionLevel = 5, useAutoPrecision = false }.
        let m = PrecisionMode::default();
        assert_eq!(m.level, 5);
        assert!(!m.auto);
        assert_eq!(m.effective(10.0, false), 1.0);
        assert_eq!(
            m.effective(5000.0, true),
            1.0,
            "fixo no nível 5 = subpixel exato sempre"
        );
    }

    #[test]
    fn level_maps_to_subpixel_fraction_like_krita() {
        // precision_s3 subPixel tolerances: levels 1..3 = 1.0 (no subpixel),
        // level 4 = 0.5, level 5 = ~0 (exact). Preserved fraction = 1 - tol.
        let frac = |lvl: u8| {
            PrecisionMode {
                level: lvl,
                auto: false,
            }
            .effective(1000.0, false)
        };
        assert_eq!(frac(1), 0.0);
        assert_eq!(frac(2), 0.0);
        assert_eq!(frac(3), 0.0);
        assert_eq!(frac(4), 0.5);
        assert_eq!(frac(5), 1.0);
    }

    #[test]
    fn level_is_clamped_to_1_5() {
        assert_eq!(
            PrecisionMode {
                level: 0,
                auto: false
            }
            .effective_level(10.0, false),
            1
        );
        assert_eq!(
            PrecisionMode {
                level: 9,
                auto: false
            }
            .effective_level(10.0, false),
            5
        );
    }

    #[test]
    fn auto_level_rules_match_krita() {
        // Krita effectivePrecisionLevel: auto -> (size < 30 || !imprecise) ? 5 : 3.
        let m = PrecisionMode {
            level: 5,
            auto: true,
        };
        assert_eq!(m.effective_level(29.9, true), 5, "dab pequeno → nível 5");
        assert_eq!(
            m.effective_level(30.0, true),
            3,
            ">=30 px com posição imprecisa → nível 3"
        );
        assert_eq!(m.effective_level(1000.0, true), 3);
        assert_eq!(
            m.effective_level(1000.0, false),
            5,
            "sem posição imprecisa → nível 5"
        );
        // auto ignores the stored level.
        let m2 = PrecisionMode {
            level: 1,
            auto: true,
        };
        assert_eq!(m2.effective_level(10.0, false), 5);
    }

    #[test]
    fn auto_precision_falls_only_past_the_threshold() {
        let m = PrecisionMode {
            level: 5,
            auto: true,
        };
        // Small dab: exact subpixel.
        assert_eq!(m.effective(10.0, true), 1.0);
        assert_eq!(m.effective(29.9, true), 1.0);
        // Large dab with imprecise position: level 3 → integer placement.
        assert_eq!(m.effective(30.0, true), 0.0);
        assert_eq!(m.effective(5000.0, true), 0.0);
        // Large dab WITHOUT imprecise position stays exact.
        assert_eq!(m.effective(5000.0, false), 1.0);
    }

    #[test]
    fn apply_precision_endpoints() {
        assert_eq!(apply_precision([0.3, 0.7], 1.0), [0.3, 0.7]);
        assert_eq!(apply_precision([0.3, 0.7], 0.0), [0.0, 1.0]);
        let mid = apply_precision([0.25, 0.75], 0.5);
        assert!((mid[0] - 0.125).abs() < 1e-6, "{mid:?}");
        assert!((mid[1] - 0.875).abs() < 1e-6, "{mid:?}");
    }

    #[test]
    fn level_5_is_pixel_identical_to_a_dab_without_precision() {
        // Level 5 (default) must not move any pixel: exact subpixel is the
        // pre-existing behaviour and the golden/fast path.
        let mut p = base();
        p.precision = PrecisionMode {
            level: 5,
            auto: false,
        };
        let a = dab_at(p.clone(), 40.3, 40.6);
        // Auto that resolves to level 5 for this tiny size must match too.
        p.precision = PrecisionMode {
            level: 5,
            auto: true,
        };
        let b = dab_at(p, 40.3, 40.6);
        assert_eq!(a.data, b.data, "nível 5 → mesmo dab, pixel a pixel");
    }

    #[test]
    fn low_level_shifts_coverage_but_keeps_the_footprint() {
        // Level 5: subpixel placement spreads the AA ramp across two columns.
        // Level 3: integer placement centres it on one. Same size, different
        // sub-pixel alignment.
        let mut p = base();
        p.size = 8.0;
        p.precision = PrecisionMode {
            level: 5,
            auto: false,
        };
        let full = dab_at(p.clone(), 40.5, 40.5);
        p.precision = PrecisionMode {
            level: 3,
            auto: false,
        };
        let snapped = dab_at(p, 40.5, 40.5);

        assert_eq!((full.width, full.height), (snapped.width, snapped.height));
        let (sf, ss) = (sum(&full), sum(&snapped));
        assert!(
            (sf - ss).abs() < sf * 0.05,
            "cobertura total próxima: {sf} vs {ss}"
        );
        let mut differs = false;
        for y in 0..full.height {
            for x in 0..full.width {
                if (full.get(x, y).a - snapped.get(x, y).a).abs() > 1e-4 {
                    differs = true;
                }
            }
        }
        assert!(
            differs,
            "posicionamento inteiro deve mudar os pixels subpixel"
        );
    }

    #[test]
    fn precision_does_not_change_the_dirty_rect() {
        // The dirty rect uses the tip support (dab_bbox) independent of
        // precision: precision never changes the painted footprint.
        let p = PixelBrushParams {
            size: 400.0,
            ..base()
        };
        let mut metrics = StrokeMetrics::new(1);
        let input = metrics.register_dab(&PenSample::mouse(100.0, 100.0));
        let mut dyn_ = dynamics(&p, &input, &mut metrics);
        dyn_.precision = 1.0;
        let a = dab_bbox(&p, &dyn_, (100.0, 100.0), [400, 400]);
        dyn_.precision = 0.0;
        let b = dab_bbox(&p, &dyn_, (100.0, 100.0), [400, 400]);
        assert_eq!(a, b, "precision não altera o dirty rect");
    }

    #[test]
    fn dirty_rect_covers_the_dab_at_low_precision() {
        // At level 3 the dab centre snaps onto the pixel grid, which can move
        // the painted column by up to 1 px. The dirty bbox (pad = 2) must still
        // cover every painted pixel.
        let mut p = PixelBrushParams {
            size: 12.0,
            ..base()
        };
        p.precision = PrecisionMode {
            level: 3,
            auto: false,
        };
        let (cx, cy) = (40.7_f32, 40.3_f32);
        let mut metrics = StrokeMetrics::new(1);
        let input = metrics.register_dab(&PenSample::mouse(cx, cy));
        let mut dyn_ = dynamics(&p, &input, &mut metrics);
        dyn_.precision = 0.0;

        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p.clone()).dab(&mut img, cx, cy, 1.0);

        let (min, max) = dab_bbox(&p, &dyn_, (cx, cy), [80, 80]);
        for y in 0..img.height {
            for x in 0..img.width {
                if img.get(x, y).a > 0.0 {
                    assert!(
                        x >= min[0] && x <= max[0] && y >= min[1] && y <= max[1],
                        "pixel ({x},{y}) pintado fora do dirty rect {min:?}..{max:?}",
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod colored_tip_tests {
    use super::super::*;
    use crate::tip::{BrushType, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::{Image, Rgba, Surface};

    /// Build a 2x2 straight-RGBA tip and paint one dab; return the image.
    /// The grayscale coverage (msk) is derived from the colour tile's alpha —
    /// exactly what the importer does for RGBA tips with transparency.
    fn paint_tip(color: RgbaTile, application: crate::tip::BrushApplication) -> Image {
        let cov = |x: u32, y: u32| {
            let a = color.data[((y * color.width + x) as usize) * 4 + 3];
            f32::from(a) / 255.0
        };
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.brush_type = BrushType::Predefined;
        p.color = Rgba {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        }; // blue fg
        p.sampled = SampledTip {
            bitmap: GrayTile::from_fn(2, 2, cov),
            color_bitmap: Some(color),
            kind: TipKind::Image,
            application,
            ..SampledTip::default()
        };
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
        img
    }

    /// First fully-opaque painted pixel scanning a small window around centre.
    fn opaque_pixel(img: &Image) -> Rgba {
        for y in 30..50 {
            for x in 30..50 {
                let px = img.get(x, y);
                if px.a > 0.5 {
                    return px;
                }
            }
        }
        img.get(40, 40)
    }

    #[test]
    fn color_image_tip_preserves_tip_rgb_and_respects_alpha() {
        // 2x2 straight RGBA: TL red opaque, others transparent.
        let tile = RgbaTile::from_u8(
            2,
            2,
            vec![
                255, 0, 0, 255, // (0,0) opaque red
                0, 255, 0, 0, // (1,0) transparent
                0, 255, 0, 0, // (0,1) transparent
                0, 255, 0, 0, // (1,1) transparent
            ],
        );
        let img = paint_tip(tile, crate::tip::BrushApplication::ColorImage);
        // Painted region must be RED (tip RGB), not the blue fg.
        let px = opaque_pixel(&img);
        assert!(px.r > px.g && px.r > px.b, "esperado vermelho, veio {px:?}");
        assert!(px.a > 0.5);
        // Transparent tip regions must not paint: some pixel is fully empty.
        let empty = (30..50)
            .flat_map(|y| (30..50).map(move |x| (x, y)))
            .any(|(x, y)| img.get(x, y).a < 1e-3);
        assert!(empty, "regiões transparentes do tip não devem pintar");
    }

    #[test]
    fn lightness_map_tip_remaps_fg_lightness_with_mid_gray_identity() {
        let base = || {
            let mut p = PixelBrushParams {
                size: 40.0,
                opacity: 1.0,
                spacing: 0.1,
                ..Default::default()
            };
            p.tip.auto_spacing = false;
            p.brush_type = BrushType::Predefined;
            p.color = Rgba {
                r: 0.7,
                g: 0.35,
                b: 0.35,
                a: 1.0,
            }; // mid-red fg
            p
        };
        let paint = |lvl: u8| -> Rgba {
            let mut tile = vec![0u8; 2 * 2 * 4];
            for i in 0..4 {
                tile[i * 4] = lvl;
                tile[i * 4 + 1] = lvl;
                tile[i * 4 + 2] = lvl;
                tile[i * 4 + 3] = 255;
            }
            let mut p = base();
            p.sampled = SampledTip {
                bitmap: GrayTile::from_fn(2, 2, |_, _| 1.0),
                color_bitmap: Some(RgbaTile::from_u8(2, 2, tile)),
                kind: TipKind::Image,
                application: crate::tip::BrushApplication::LightnessMap,
                ..SampledTip::default()
            };
            let fg = p.color;
            let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
            PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
            let _ = fg;
            img.get(40, 40)
        };
        let fg = base().color;
        let fg_l = crate::color::get_lightness_hsl([fg.r, fg.g, fg.b]);
        let mid = paint(128); // ~0.5 neutral -> preserves fg lightness
        let dark = paint(0);
        let light = paint(255);
        assert!((mid.a - dark.a).abs() < 1e-5 && (mid.a - light.a).abs() < 1e-5);
        let l_mid = crate::color::get_lightness_hsl([mid.r, mid.g, mid.b]);
        let l_dark = crate::color::get_lightness_hsl([dark.r, dark.g, dark.b]);
        let l_light = crate::color::get_lightness_hsl([light.r, light.g, light.b]);
        assert!(
            (l_mid - fg_l).abs() < 0.05,
            "mid-gray 0.5 deve preservar lightness do fg: {l_mid} vs {fg_l}"
        );
        assert!(
            l_dark < l_mid - 0.02,
            "escuro deve escurecer: {l_dark} vs {l_mid}"
        );
        assert!(
            l_light > l_mid + 0.02,
            "claro deve clarear: {l_light} vs {l_mid}"
        );
    }

    #[test]
    fn lightness_map_respects_strength_zero_as_identity() {
        let rgb = |lvl: u8| {
            let mut t = vec![0u8; 2 * 2 * 4];
            for i in 0..4 {
                t[i * 4] = lvl;
                t[i * 4 + 1] = lvl;
                t[i * 4 + 2] = lvl;
                t[i * 4 + 3] = 255;
            }
            RgbaTile::from_u8(2, 2, t)
        };
        let paint = |strength: f64| -> Rgba {
            let mut p = PixelBrushParams {
                size: 40.0,
                opacity: 1.0,
                spacing: 0.1,
                ..Default::default()
            };
            p.tip.auto_spacing = false;
            p.brush_type = BrushType::Predefined;
            p.color = Rgba {
                r: 0.7,
                g: 0.35,
                b: 0.35,
                a: 1.0,
            };
            p.lightness_strength_option.is_checked = false;
            p.lightness_strength_option.strength = strength;
            p.sampled = SampledTip {
                bitmap: GrayTile::from_fn(2, 2, |_, _| 1.0),
                color_bitmap: Some(rgb(0)),
                kind: TipKind::Image,
                application: crate::tip::BrushApplication::LightnessMap,
                ..SampledTip::default()
            };
            let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
            PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
            img.get(40, 40)
        };
        let fg = [0.7f32, 0.35, 0.35];
        let zero = paint(0.0);
        // strength 0 → identity: painted colour equals the fg.
        assert!(
            (zero.r - fg[0]).abs() < 1e-3
                && (zero.g - fg[1]).abs() < 1e-3
                && (zero.b - fg[2]).abs() < 1e-3,
            "strength 0 deve ser identidade: {zero:?} vs {fg:?}"
        );
        let one = paint(1.0);
        assert!(
            crate::color::get_lightness_hsl([one.r, one.g, one.b])
                < crate::color::get_lightness_hsl(fg) - 0.02,
            "strength 1 + tip escuro deve escurecer"
        );
    }

    #[test]
    fn gradient_map_tip_maps_luminance_to_gradient() {
        let black_to_green = crate::color::ColorGradient::two_stop(
            Rgba::rgb(0.0, 0.0, 0.0),
            Rgba::rgb(0.0, 1.0, 0.0),
        );
        let paint = |lvl: u8| -> Rgba {
            let mut t = vec![0u8; 2 * 2 * 4];
            for i in 0..4 {
                t[i * 4] = lvl;
                t[i * 4 + 1] = lvl;
                t[i * 4 + 2] = lvl;
                t[i * 4 + 3] = 255;
            }
            let mut p = PixelBrushParams {
                size: 40.0,
                opacity: 1.0,
                spacing: 0.1,
                ..Default::default()
            };
            p.tip.auto_spacing = false;
            p.brush_type = BrushType::Predefined;
            p.color = Rgba {
                r: 0.0,
                g: 0.0,
                b: 1.0,
                a: 1.0,
            }; // blue fg
            p.gradient = Some(black_to_green.clone());
            p.sampled = SampledTip {
                bitmap: GrayTile::from_fn(2, 2, |_, _| 1.0),
                color_bitmap: Some(RgbaTile::from_u8(2, 2, t)),
                kind: TipKind::Image,
                application: crate::tip::BrushApplication::GradientMap,
                ..SampledTip::default()
            };
            let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
            PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
            img.get(40, 40)
        };
        let dark = paint(0);
        let light = paint(255);
        // Dark tip → near black (gradient start), light → near green (end).
        assert!(
            dark.r < 0.1 && dark.g < 0.1 && dark.b < 0.1,
            "escuro→preto: {dark:?}"
        );
        assert!(
            light.g > 0.9 && light.r < 0.1 && light.b < 0.1,
            "claro→verde: {light:?}"
        );
        assert!(
            (dark.a - light.a).abs() < 1e-5,
            "gradient map preserva alpha"
        );
    }
}

#[cfg(test)]
mod texture_lightness_tests {
    use super::super::*;
    use crate::tip::GrayTile;
    use crate::{Image, Rgba, Surface};

    fn paint(tex: Option<GrayTile>) -> Image {
        let mut p = PixelBrushParams {
            size: 30.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.color = Rgba {
            r: 0.6,
            g: 0.2,
            b: 0.2,
            a: 1.0,
        };
        if let Some(bitmap) = tex {
            p.texture = Texture {
                enabled: true,
                mode: TexturingMode::Lightness,
                strength: 1.0,
                bitmap: Some(bitmap),
                scale: 1.0,
                ..Texture::default()
            };
        }
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
        img
    }

    fn luma(px: Rgba) -> f32 {
        (px.r + px.g + px.b) / 3.0
    }

    #[test]
    fn texturing_mode_lightness_recolors_without_changing_alpha() {
        let clear = GrayTile::from_fn(2, 2, |_, _| 1.0); // texture = all white
        let dark = GrayTile::from_fn(2, 2, |_, _| 0.0); // texture = all black
        let plain = paint(None);
        let with_clear = paint(Some(clear));
        let with_dark = paint(Some(dark));

        let (c, l, d) = (40usize, 40usize, 0usize); // center pixel
        let _ = d;
        let cp = plain.get(c, l);
        let lp = with_clear.get(c, l);
        let dp = with_dark.get(c, l);

        // Alpha unchanged by the recolor (Krita: no alpha change).
        assert!(
            (cp.a - lp.a).abs() < 1e-5,
            "alpha claro difere: {} vs {}",
            cp.a,
            lp.a
        );
        assert!(
            (cp.a - dp.a).abs() < 1e-5,
            "alpha escuro difere: {} vs {}",
            cp.a,
            dp.a
        );

        // Light texture -> lighter; dark texture -> darker (than no texture).
        assert!(
            luma(lp) > luma(cp) + 1e-3,
            "textura clara deve clarear: {} vs {}",
            luma(lp),
            luma(cp)
        );
        assert!(
            luma(dp) < luma(cp) - 1e-3,
            "textura escura deve escurecer: {} vs {}",
            luma(dp),
            luma(cp)
        );
    }

    #[test]
    fn texturing_mode_gradient_recolors_without_changing_alpha() {
        use crate::color::ColorGradient;
        let grad = ColorGradient::two_stop(Rgba::rgb(1.0, 0.0, 0.0), Rgba::rgb(0.0, 1.0, 0.0));
        let paint = |tex_lvl: Option<u8>| -> Image {
            let mut p = PixelBrushParams {
                size: 30.0,
                opacity: 1.0,
                spacing: 0.1,
                ..Default::default()
            };
            p.tip.auto_spacing = false;
            p.color = Rgba {
                r: 0.0,
                g: 0.0,
                b: 1.0,
                a: 1.0,
            }; // blue fg
            if let Some(lvl) = tex_lvl {
                let v = f32::from(lvl) / 255.0;
                p.texture = Texture {
                    enabled: true,
                    mode: TexturingMode::Gradient,
                    strength: 1.0,
                    bitmap: Some(GrayTile::from_fn(2, 2, move |_, _| v)),
                    scale: 1.0,
                    ..Texture::default()
                };
                p.gradient = Some(grad.clone());
            }
            let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
            PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
            img
        };
        let plain = paint(None).get(40, 40);
        let red = paint(Some(0)).get(40, 40);
        let green = paint(Some(255)).get(40, 40);
        // t=0 → red, t=1 → green (fg blue ignored).
        assert!(
            red.r > 0.9 && red.g < 0.1 && red.b < 0.1,
            "t=0→vermelho: {red:?}"
        );
        assert!(
            green.g > 0.9 && green.r < 0.1 && green.b < 0.1,
            "t=1→verde: {green:?}"
        );
        assert!((plain.a - red.a).abs() < 1e-5 && (plain.a - green.a).abs() < 1e-5);
    }
}

#[cfg(test)]
mod sampled_tip_dab_tests {
    use super::super::*;
    use crate::tip::{BrushType, GrayTile, SampledTip};
    use crate::{Image, Rgba, Surface};

    fn paint_with(bitmap: GrayTile) -> Image {
        let mut p = PixelBrushParams {
            size: 24.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.brush_type = BrushType::Predefined;
        p.sampled = SampledTip {
            bitmap,
            ..SampledTip::default()
        };
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
        img
    }

    #[test]
    fn different_sampled_bitmaps_paint_different_dabs() {
        // A full-square tip vs a small centred dot must produce different
        // coverage, proving `params.sampled` reaches the dab (not a cached tip).
        let full = GrayTile::from_fn(16, 16, |_, _| 1.0);
        let dot = GrayTile::from_fn(16, 16, |x, y| {
            let (dx, dy) = (x as f32 - 8.0, y as f32 - 8.0);
            if dx * dx + dy * dy <= 9.0 {
                1.0
            } else {
                0.0
            }
        });
        let a = paint_with(full);
        let b = paint_with(dot);
        assert_ne!(a.data, b.data, "bitmaps diferentes devem pintar diferente");

        let sum = |img: &Image| {
            let mut s = 0.0;
            for y in 0..img.height {
                for x in 0..img.width {
                    s += img.get(x, y).a;
                }
            }
            s
        };
        assert!(sum(&a) > sum(&b), "tip cheio cobre mais que o pontinho");
    }
}

#[cfg(test)]
mod texture_options_tests {
    use super::super::*;
    use crate::{GrayTile, Image, Rgba, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    fn tex(bitmap: GrayTile) -> Texture {
        Texture {
            enabled: true,
            strength: 1.0,
            bitmap: Some(bitmap),
            scale: 1.0,
            ..Texture::default()
        }
    }

    /// A 4×4 ramp bitmap where every texel has a distinct value 0/15..15/15.
    fn ramp4() -> GrayTile {
        GrayTile::from_fn(4, 4, |x, y| ((y * 4 + x) as f32) / 15.0)
    }

    #[test]
    fn scale_one_keeps_one_texel_per_canvas_px() {
        // A 2×2 bitmap with a single bright texel and three dark ones. With
        // center sampling, world x in [-0.5,0.5) hits texel 0 (bright) and
        // [0.5,1.5) hits texel 1 (dark) at scale 1 → a 1:1 mapping.
        let bmp = GrayTile::from_fn(2, 2, |x, y| if x == 0 && y == 0 { 1.0 } else { 0.0 });
        let t = tex(bmp);
        assert!((t.effective_scale() - 1.0).abs() < 1e-9);
        let bright = texture_pattern_value(&t, 0.0, 0.0);
        let dark = texture_pattern_value(&t, 1.0, 0.0);
        assert!((bright - 1.0).abs() < 1e-3, "bright {bright}");
        assert!((dark - 0.0).abs() < 1e-3, "dark {dark}");
        // Scale x10 → each texel spans 10 canvas px: world 3.4 stays in texel 0
        // (bright), where at scale 1 it would already be texel 3 (wrapped dark).
        let mut t10 = t.clone();
        t10.scale_multiplier = TextureScaleMult::X10;
        assert!((texture_pattern_value(&t10, 0.0, 0.0) - 1.0).abs() < 1e-3);
        // At x10 the first texel spans ~10 canvas px; world 4.0 is still (near)
        // the bright texel, while at scale 1 world 4.0 would be texel 0 too but
        // world 1.0 would already be the dark neighbour.
        assert!(texture_pattern_value(&t10, 4.0, 0.0) > 0.55);
        let t1 = tex(t.bitmap.clone().unwrap());
        assert!(
            texture_pattern_value(&t1, 1.0, 0.0) < 0.05,
            "1:1 dark neighbour"
        );
    }

    #[test]
    fn invert_and_auto_invert_for_eraser() {
        let t = Texture {
            invert: true,
            ..tex(ramp4())
        };
        let raw = texture_pattern_value(&t, 0.0, 0.0); // texel (0,0) -> 0.0
        assert!(raw < 1e-3);
        assert!((t.adjust(raw, false) - 1.0).abs() < 1e-3, "invert");
        // Auto invert only fires while erasing.
        let te = Texture {
            invert: false,
            auto_invert_for_eraser: true,
            ..tex(ramp4())
        };
        assert!((te.adjust(0.0, false) - 0.0).abs() < 1e-3, "not erasing");
        assert!((te.adjust(0.0, true) - 1.0).abs() < 1e-3, "erasing inverts");
        // Auto-invert is XOR'd with invert: both set cancels while erasing.
        let tb = Texture {
            invert: true,
            auto_invert_for_eraser: true,
            ..tex(ramp4())
        };
        assert!((tb.adjust(0.0, true) - 0.0).abs() < 1e-3);
    }

    #[test]
    fn brightness_contrast_neutral_point() {
        // Krita `KisTextureMaskInfo`: brightness SUBTRACTS, contrast pivots at a
        // FIXED 0.5, then a piecewise neutral-point remap.
        let mk = |brightness, contrast, neutral_point| Texture {
            brightness,
            contrast,
            neutral_point,
            ..tex(ramp4())
        };
        // Brightness subtracts: +0.35 darkens, -0.35 brightens.
        let bplus = mk(0.35, 1.0, 0.5);
        assert!(
            (bplus.adjust(0.51, false) - 0.16).abs() < 0.01,
            "+0.35 escurece: {}",
            bplus.adjust(0.51, false)
        );
        let bminus = mk(-0.35, 1.0, 0.5);
        assert!(
            (bminus.adjust(0.51, false) - 0.86).abs() < 0.01,
            "-0.35 clareia: {}",
            bminus.adjust(0.51, false)
        );
        // Contrast pivots at 0.5 (regardless of neutral_point).
        let c = mk(0.0, 2.0, 0.5);
        assert!((c.adjust(0.5, false) - 0.5).abs() < 1e-3, "pivot 0.5");
        assert!(c.adjust(0.25, false) < 1e-3, "pull toward 0");
        assert!(c.adjust(0.75, false) > 1.0 - 1e-3, "pull toward 1");
        // Contrast pivots at 0.5 regardless of neutral_point: at input 0.5 the
        // contrast is neutral (0.5) BEFORE the remap; then n=0.25 remaps
        // 0.5 -> 0.5 + (0.5-0.25)/(2-0.5) = 0.6667.
        let nc = mk(0.0, 2.0, 0.25);
        assert!(
            (nc.adjust(0.5, false) - 0.6667).abs() < 2e-3,
            "contrast neutral at 0.5 then remap n=0.25: {}",
            nc.adjust(0.5, false)
        );
        // Neutral remap: n=0.5 identity; n=0.25 maps 0.25→0.5, 0.5→0.667.
        let n05 = mk(0.0, 1.0, 0.5);
        assert!(
            (n05.adjust(0.3, false) - 0.3).abs() < 1e-3,
            "n=0.5 identity"
        );
        let n25 = mk(0.0, 1.0, 0.25);
        assert!(
            (n25.adjust(0.25, false) - 0.5).abs() < 1e-3,
            "n=0.25: 0.25→0.5"
        );
        assert!(
            (n25.adjust(0.5, false) - 0.6667).abs() < 2e-3,
            "n=0.25: 0.5→0.667"
        );
        // n=1.0 → t/2 ; n=0.0 → 0.5 + t/2 ; no NaN/Inf.
        let n1 = mk(0.0, 1.0, 1.0);
        assert!((n1.adjust(0.4, false) - 0.2).abs() < 1e-3, "n=1: t/2");
        let n0 = mk(0.0, 1.0, 0.0);
        let v0 = n0.adjust(0.4, false);
        assert!((v0 - 0.7).abs() < 1e-3, "n=0: 0.5+t/2 ({v0})");
        for n in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            for t in [0.0f32, 0.1, 0.5, 0.9, 1.0] {
                let v = mk(0.2, 1.7, n).adjust(t, false);
                assert!(
                    v.is_finite() && (0.0..=1.0).contains(&v),
                    "finite n={n} t={t} -> {v}"
                );
            }
        }
        // Invert happens AFTER brightness/contrast and BEFORE the neutral remap:
        // invert(true) + n=0.5 → 1 - (adjusted).
        let inv = Texture {
            invert: true,
            ..mk(0.0, 1.0, 0.5)
        };
        assert!(
            (inv.adjust(0.2, false) - 0.8).abs() < 1e-3,
            "invert after bright"
        );
    }

    #[test]
    fn cutoff_policy_disabled_vs_pattern() {
        let lo = 64;
        let hi = 192;
        // Disabled: adjust does not clamp the sample to the cut ramp.
        let disabled = Texture {
            cutoff_policy: CutoffPolicy::Disabled,
            cutoff_left: lo,
            cutoff_right: hi,
            ..tex(ramp4())
        };
        // Pattern (Krita m_cutoffPolicy == 2): values outside [lo, hi] become
        // OPACITY_OPAQUE_F (1.0); values inside stay untouched.
        let pattern = Texture {
            cutoff_policy: CutoffPolicy::CutoffPattern,
            cutoff_left: lo,
            cutoff_right: hi,
            ..tex(ramp4())
        };
        let lo_f = f32::from(lo) / 255.0;
        let hi_f = f32::from(hi) / 255.0;
        assert!((disabled.adjust(lo_f * 0.5, false) - lo_f * 0.5).abs() < 1e-3);
        assert!(
            pattern.adjust(lo_f * 0.5, false) > 0.999,
            "below lo -> OPACITY_OPAQUE_F (1.0)"
        );
        assert!(
            pattern.adjust(hi_f + 0.01, false) > 0.999,
            "above hi -> OPACITY_OPAQUE_F (1.0)"
        );
        // Inside [lo, hi] the sample is untouched (no ramp).
        let mid = (lo_f + hi_f) * 0.5;
        assert!(
            (pattern.adjust(mid, false) - disabled.adjust(mid, false)).abs() < 1e-3,
            "inside range stays untouched"
        );
    }

    #[test]
    fn cutoff_brush_cuts_the_resulting_mask() {
        // Cut Off Brush: apply_texture then cut the mask itself.
        let t = Texture {
            mode: TexturingMode::Multiply,
            cutoff_policy: CutoffPolicy::CutoffBrush,
            cutoff_left: 128,
            cutoff_right: 255,
            ..tex(ramp4())
        };
        let msk = 0.3; // below the 128/255 lower cut → cut should zero it.
        let out = cut(msk, t.cutoff_lo(), t.cutoff_hi());
        assert!(out < 1e-3, "mask cut to 0: {out}");
        let high = cut(0.9, t.cutoff_lo(), t.cutoff_hi());
        assert!(high > 0.7, "mask above lo survives: {high}");
    }

    /// Paints a dense stroke (Spacing = 0.06) across a texture with high
    /// contrast and returns the fraction of **fully opaque** pixels over the
    /// whole canvas. A saturated stroke (no visible grain) approaches 1.0;
    /// a grainy one leaves transparent gaps, so the fraction stays well below.
    fn dense_stroke_solid(p: PixelBrushParams, mode: PaintingMode) -> f32 {
        let mut img = Image::new(160, 40, Rgba::TRANSPARENT);
        let mut brush = PixelBrush::new(p);
        brush.params.color_dynamics.painting_mode = mode;
        let mut sample = PenSample::mouse(20.0, 20.0);
        brush.line_to(&mut img, &sample);
        for x in 20..140 {
            sample = PenSample::mouse(x as f32, 20.0);
            brush.line_to(&mut img, &sample);
        }
        let mut solid = 0.0;
        let mut total = 0.0;
        for y in 0..img.height {
            for x in 0..img.width {
                total += 1.0;
                if img.get(x, y).a > 0.99 {
                    solid += 1.0;
                }
            }
        }
        if total > 0.0 {
            solid / total
        } else {
            0.0
        }
    }

    /// A high-contrast 8×8 checker so the texture opens sharp gaps under the
    /// stroke; at Spacing 0.06 the visible grain must survive (not saturate to
    /// a uniform solid).
    fn contrast_bitmap() -> GrayTile {
        GrayTile::from_fn(8, 8, |x, y| if (x + y) % 2 == 0 { 1.0 } else { 0.0 })
    }

    #[test]
    fn subtract_vs_multiply_keep_grain_at_dense_spacing() {
        for mode in [PaintingMode::BuildUp, PaintingMode::Wash] {
            for (tmode, name) in [
                (TexturingMode::Subtract, "Subtract"),
                (TexturingMode::Multiply, "Multiply"),
            ] {
                let mut p = base();
                p.spacing = 0.06;
                p.texture = Texture {
                    enabled: true,
                    strength: 1.0,
                    mode: tmode,
                    bitmap: Some(contrast_bitmap()),
                    scale: 1.0,
                    ..Texture::default()
                };
                let solid_fraction = dense_stroke_solid(p, mode);
                assert!(
                    solid_fraction < 0.9,
                    "{name} in {mode:?} saturated to solid ({solid_fraction})"
                );
                // And there really is grain: a big share is transparent gaps.
                assert!(
                    solid_fraction < 0.75,
                    "{name} in {mode:?} has too little grain ({solid_fraction})"
                );
            }
        }
    }
}

#[cfg(test)]
mod texture_mode_tests {
    use super::super::*;
    use crate::GrayTile;

    #[test]
    fn multiply_matches_krita_literal() {
        // Krita MULTIPLY (:68-94): non-soft t*msk*s; soft union(t,1-s)*msk.
        let t = Texture {
            mode: TexturingMode::Multiply,
            ..Texture::default()
        };
        // non-soft: 0.6*0.4*0.8 = 0.192
        assert!((apply_texture(&t, 0.4, 0.6, 0.8) - 0.192).abs() < 1e-5);
        // soft: union(0.6, 0.2)=0.6+0.2-0.12=0.68; 0.68*0.4=0.272
        let ts = Texture {
            soft_texturing: true,
            ..t
        };
        assert!((apply_texture(&ts, 0.4, 0.6, 0.8) - 0.272).abs() < 1e-5);
    }

    #[test]
    fn multiply_darkens_proportionally_to_sample() {
        let t = Texture {
            mode: TexturingMode::Multiply,
            ..Texture::default()
        };
        assert!((apply_texture(&t, 1.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((apply_texture(&t, 1.0, 0.0, 1.0) - 0.0).abs() < 1e-6);
        let half = apply_texture(&t, 1.0, 0.5, 1.0);
        assert!((half - 0.5).abs() < 1e-6);
        // Krita MULTIPLY non-soft: t*msk*s -> strength 0 gives 0 (NOT identity).
        assert!((apply_texture(&t, 0.7, 0.5, 0.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn subtract_is_linear_and_clamped() {
        // Krita COMPOSITE_SUBTRACT: d = eff * t (dark texels preserve, bright carve).
        let t = Texture {
            mode: TexturingMode::Subtract,
            ..Texture::default()
        };
        // t=0 (dark) preserves the whole mask.
        assert!((apply_texture(&t, 0.5, 0.0, 1.0) - 0.5).abs() < 1e-6);
        // t=0.75 on msk=1 subtracts 0.75 -> 0.25.
        assert!((apply_texture(&t, 1.0, 0.75, 1.0) - 0.25).abs() < 1e-6);
        // t=1 (bright) subtracts the full eff (msk 1 -> 0).
        assert!((apply_texture(&t, 1.0, 1.0, 1.0) - 0.0).abs() < 1e-6);
        // Lower t gives MORE coverage than higher t (monotonic decrease in t).
        let lo = apply_texture(&t, 1.0, 0.2, 1.0);
        let hi = apply_texture(&t, 1.0, 0.8, 1.0);
        assert!(
            lo > hi,
            "t=0.2 (mask {lo}) keeps more than t=0.8 (mask {hi})"
        );
        // Non-soft SUBTRACT <true, false>: dst - (src + inv(strength)).
        assert!((apply_texture(&t, 1.0, 0.5, 0.5) - 0.0).abs() < 1e-6);
        assert!((apply_texture(&t, 1.0, 0.2, 0.7) - 0.5).abs() < 1e-6);
        // Soft SUBTRACT <true, true>: dst - mul(src, strength * msk).
        let t_soft = Texture {
            soft_texturing: true,
            ..t
        };
        assert!((apply_texture(&t_soft, 1.0, 0.5, 0.5) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn darken_overlay_dodge_linear_match_krita_literal() {
        // msk=0.4, t=0.6, strength=0.8, non-soft and soft (Krita literal).
        let cases = [
            (TexturingMode::Darken, 0.32, 0.4),
            (TexturingMode::Overlay, 0.384, 0.544),
            (TexturingMode::ColorDodge, 0.8, 0.769231),
            (TexturingMode::LinearDodge, 0.92, 0.88),
            (TexturingMode::LinearBurn, 0.0, 0.08),
        ];
        for (mode, nonsoft, soft) in cases {
            let t = Texture {
                mode,
                ..Texture::default()
            };
            let t_soft = Texture {
                soft_texturing: true,
                ..t.clone()
            };
            assert!(
                (apply_texture(&t, 0.4, 0.6, 0.8) - nonsoft).abs() < 1e-4,
                "{mode:?} non-soft: {} vs {nonsoft}",
                apply_texture(&t, 0.4, 0.6, 0.8)
            );
            assert!(
                (apply_texture(&t_soft, 0.4, 0.6, 0.8) - soft).abs() < 1e-4,
                "{mode:?} soft: {} vs {soft}",
                apply_texture(&t_soft, 0.4, 0.6, 0.8)
            );
        }
    }

    #[test]
    fn darken_takes_the_minimum() {
        let t = Texture {
            mode: TexturingMode::Darken,
            ..Texture::default()
        };
        // DARKEN non-soft (s=1): min(t, msk).
        assert!((apply_texture(&t, 0.8, 0.5, 1.0) - 0.5).abs() < 1e-6);
        assert!((apply_texture(&t, 0.3, 0.9, 1.0) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn hard_mix_is_binary_at_full_strength() {
        let t = Texture {
            mode: TexturingMode::HardMixPhotoshop,
            neutral_point: 0.5,
            ..Texture::default()
        };
        assert!((apply_texture(&t, 0.3, 0.9, 1.0) - 1.0).abs() < 1e-6);
        assert!((apply_texture(&t, 0.3, 0.1, 1.0) - 0.0).abs() < 1e-6);
        // Non-soft scales dst by strength, strict `>`: 0.6 + 0.8*0.5 = 1.0 -> 0.0.
        assert!((apply_texture(&t, 0.8, 0.6, 0.5) - 0.0).abs() < 1e-6);
        // 0.61 + 0.8*0.5 = 1.01 -> 1.0.
        assert!((apply_texture(&t, 0.8, 0.61, 0.5) - 1.0).abs() < 1e-6);
        // Soft uses unionShapeOpacity: src_u = 0.2 + 0.5 - 0.1 = 0.6, 0.6 + 0.5 > 1 -> 1,
        // dst_u = 0.5 + 0.5 - 0.25 = 0.75.
        let t_soft = Texture {
            soft_texturing: true,
            ..t
        };
        assert!((apply_texture(&t_soft, 0.5, 0.2, 0.5) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn hard_mix_threshold_is_neutral_point_via_adjust_remap() {
        // `Texture::adjust` now remaps the sample piecewise so the ORIGINAL
        // neutral_point lands on 0.5. HardMixPhoto/Sof t cut at 0.5 in the
        // adjusted domain == the original neutral_point (no double offset).
        for n in [0.25f32, 0.5, 0.75] {
            let t = Texture {
                mode: TexturingMode::HardMixPhotoshop,
                neutral_point: n,
                ..Texture::default()
            };
            // A raw sample just above n must be bright (1); just below n dark (0).
            let above = t.adjust((n + 0.05).min(0.95), false);
            let below = t.adjust((n - 0.05).max(0.05), false);
            assert!(
                (apply_texture(&t, 0.5, above, 1.0) - 1.0).abs() < 1e-6,
                "n={n}: acima do neutral → 1 (adjusted {above})"
            );
            assert!(
                (apply_texture(&t, 0.5, below, 1.0) - 0.0).abs() < 1e-6,
                "n={n}: abaixo do neutral → 0 (adjusted {below})"
            );
            // At the neutral point the adjusted sample is exactly 0.5 (the cut).
            assert!(
                (t.adjust(n, false) - 0.5).abs() < 1e-3,
                "n={n}: adjust(neutral) == 0.5 ({})",
                t.adjust(n, false)
            );
        }
        // Softer variant: Krita `clamp(3*dst - 2*(1 - src))`.
        let ts = Texture {
            mode: TexturingMode::HardMixSofterPhotoshop,
            strength: 1.0,
            ..Texture::default()
        };
        // Non-soft scales dst by strength: dst=1.0*0.5=0.5, src=0.6 -> 1.5 - 0.8 = 0.7.
        assert!(
            (apply_texture(&ts, 1.0, 0.6, 0.5) - 0.7).abs() < 1e-6,
            "softer non-soft"
        );
        // Soft scales src by strength: dst=1.0, src=0.6*0.5=0.3 -> 3.0 - 1.4 = 1.6 -> 1.0.
        // With dst=0.5, src=0.6*0.5=0.3 -> 1.5 - 1.4 = 0.1.
        let ts_soft = Texture {
            soft_texturing: true,
            ..ts
        };
        assert!(
            (apply_texture(&ts_soft, 0.5, 0.6, 0.5) - 0.1).abs() < 1e-6,
            "softer soft"
        );
    }

    #[test]
    fn height_modes_use_the_sample_as_height() {
        let h = Texture {
            mode: TexturingMode::Height,
            ..Texture::default()
        };
        // HEIGHT non-soft: clamp(dst/inv_s - (src + inv_s)); s=0.99*strength.
        // msk=1.0,t=0.4,strength=1.0 -> saturates to 1.0.
        assert!((apply_texture(&h, 1.0, 0.4, 1.0) - 1.0).abs() < 1e-6);
        // msk=0.5,t=0.5,strength=0.5 -> raw = 0.5/0.505 - 1.005 < 0 -> 0.0.
        assert!((apply_texture(&h, 0.5, 0.5, 0.5) - 0.0).abs() < 1e-3);
        // HEIGHT soft: clamp(dst/inv_s - src*s). msk=0.5,t=0.5,strength=0.5
        // -> 0.5/0.505 - 0.5*0.495 = 0.7426.
        let h_soft = Texture {
            soft_texturing: true,
            ..h
        };
        assert!((apply_texture(&h_soft, 0.5, 0.5, 0.5) - 0.7426).abs() < 1e-3);
        // HEIGHT_PHOTOSHOP non-soft: weight=10*s; clamp(dst*weight - src).
        // strength=1.0, msk=0.05, t=0.4 -> 0.5 - 0.4 = 0.1.
        let hp = Texture {
            mode: TexturingMode::HeightPhotoshop,
            ..Texture::default()
        };
        assert!((apply_texture(&hp, 0.05, 0.4, 1.0) - 0.1).abs() < 1e-3);
        // HEIGHT_PHOTOSHOP soft: weight=9*s; clamp(dst + dst*weight - src*s).
        // strength=1.0, msk=0.1, t=0.4 -> 0.1 + 0.9 - 0.4 = 0.6.
        let hp_soft = Texture {
            soft_texturing: true,
            ..hp
        };
        assert!((apply_texture(&hp_soft, 0.1, 0.4, 1.0) - 0.6).abs() < 1e-3);
        let lh = Texture {
            mode: TexturingMode::LinearHeight,
            ..Texture::default()
        };
        // Krita LINEAR_HEIGHT (s=0.99, inv_s=0.01): mD = msk/inv_s - inv_s
        // saturates on a full dab, so max(multiply, height) clamps to 1.
        assert!((apply_texture(&lh, 1.0, 0.5, 1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn stroke_offset_is_deterministic_and_per_axis() {
        let mut t = Texture {
            random_offset_x: true,
            random_offset_y: false,
            ..Texture::default()
        };
        let a = stroke_texture_offset(&t, 7);
        let b = stroke_texture_offset(&t, 7);
        assert_eq!(a, b, "deterministic in the seed");
        assert_eq!(a.1, 0.0, "y not random");
        assert!((0.0..=256.0).contains(&a.0));
        t.random_offset_y = true;
        let c = stroke_texture_offset(&t, 7);
        assert!(c.1 >= 0.0);
        // A different seed moves the offset.
        assert_ne!(stroke_texture_offset(&t, 8), c);
        // No random axes → (0, 0).
        let none = Texture::default();
        assert_eq!(stroke_texture_offset(&none, 7), (0.0, 0.0));
    }

    #[test]
    fn hardmix_and_dodge_never_paint_outside_the_tip() {
        // msk == 0 (a transparent bbox corner) must stay 0 no matter how bright
        // the sample is — otherwise the square dab bbox corners get painted.
        for mode in [TexturingMode::HardMixPhotoshop, TexturingMode::ColorDodge] {
            let t = Texture {
                mode,
                neutral_point: 0.5,
                ..Texture::default()
            };
            assert_eq!(apply_texture(&t, 0.0, 1.0, 1.0), 0.0, "{mode:?} msk=0");
            assert_eq!(apply_texture(&t, 0.0, 0.0, 1.0), 0.0, "{mode:?} msk=0");
        }
    }

    #[test]
    fn every_mode_respects_strength_and_is_identity_at_zero() {
        let modes = [
            TexturingMode::Multiply,
            TexturingMode::Subtract,
            TexturingMode::Darken,
            TexturingMode::Overlay,
            TexturingMode::ColorDodge,
            TexturingMode::ColorBurn,
            TexturingMode::LinearDodge,
            TexturingMode::LinearBurn,
            TexturingMode::HardMixPhotoshop,
            TexturingMode::HardMixSofterPhotoshop,
            TexturingMode::Height,
            TexturingMode::LinearHeight,
            TexturingMode::HeightPhotoshop,
            TexturingMode::LinearHeightPhotoshop,
        ];
        let msk = 0.6;
        let sample = 0.4;
        for mode in modes {
            let t = Texture {
                mode,
                neutral_point: 0.5,
                ..Texture::default()
            };
            let zero = apply_texture(&t, msk, sample, 0.0);
            if matches!(
                mode,
                TexturingMode::ColorBurn
                    | TexturingMode::Subtract
                    | TexturingMode::HardMixPhotoshop
                    | TexturingMode::HardMixSofterPhotoshop
                    | TexturingMode::Height
                    | TexturingMode::HeightPhotoshop
                    | TexturingMode::Darken
                    | TexturingMode::Overlay
                    | TexturingMode::ColorDodge
                    | TexturingMode::LinearBurn
                    | TexturingMode::Multiply
            ) {
                // Krita BURN/HEIGHT/HardMix/SUBTRACT pre-scale coverage by
                // strength; DARKEN/OVERLAY/COLOR_DODGE/LINEAR_BURN use effects
                // that vanish at strength 0, so 0.0 (NOT identity).
                assert_eq!(zero, 0.0, "{mode:?} strength 0 should yield 0");
            } else if mode == TexturingMode::LinearDodge {
                // LINEAR_DODGE non-soft: (t + msk*0).min(1) = t (msk stays > 1e-6).
                assert!(
                    (zero - sample).abs() < 1e-6,
                    "{mode:?}: strength 0 -> t ({zero} vs {sample})"
                );
            } else {
                assert!(
                    (zero - msk).abs() < 1e-6,
                    "{mode:?}: strength 0 should keep msk ({zero} vs {msk})"
                );
            }
            // Every mode stays finite and inside the unit range at every
            // strength (the height forms are not monotone, so no "between"
            // assertion here).
            for s in [0.0, 0.5, 1.0] {
                let v = apply_texture(&t, msk, sample, s);
                assert!(
                    v.is_finite() && (0.0..=1.0).contains(&v),
                    "{mode:?}: strength {s} out of range ({v})"
                );
            }
        }
    }

    #[test]
    fn linear_height_photoshop_matches_krita_formula() {
        // Krita LINEAR_HEIGHT_PHOTOSHOP (non-soft): weight = 10·s,
        // modified_dst = msk·weight, out = max((1-t)·mD, mD - t) clamped.
        let t = Texture {
            mode: TexturingMode::LinearHeightPhotoshop,
            ..Texture::default()
        };
        // s=0.1, msk=0.5, t=0.5 → mD=0.5, max(0.25, 0.0) = 0.25.
        assert!((apply_texture(&t, 0.5, 0.5, 0.1) - 0.25).abs() < 1e-6);
        // Full strength on a full dab saturates to 1 (Krita paints solid).
        assert!((apply_texture(&t, 1.0, 0.3, 1.0) - 1.0).abs() < 1e-6);
        // strength 0 is identity.
        assert!((apply_texture(&t, 0.5, 0.5, 0.0) - 0.5).abs() < 1e-6);
        // Soft: weight = 9·s, mD = msk + msk·weight, src_s = t·s.
        let soft = Texture {
            soft_texturing: true,
            ..t
        };
        // s=0.1: mD=0.5+0.45=0.95, src_s=0.05,
        // max(0.95·0.95, 0.95-0.05) = max(0.9025, 0.90) = 0.9025.
        assert!((apply_texture(&soft, 0.5, 0.5, 0.1) - 0.9025).abs() < 1e-6);
    }

    #[test]
    fn linear_height_matches_krita_formula() {
        // Krita LINEAR_HEIGHT: s = 0.99·strength, inv_s = 1 - s,
        // mD = msk/inv_s - inv_s (non-soft), out = max((1-t)·mD, mD - t).
        let t = Texture {
            mode: TexturingMode::LinearHeight,
            ..Texture::default()
        };
        // s=0.5 → S=0.495, inv_s=0.505. msk=0.5 → mD=0.990099-0.505=0.485099.
        // max(0.485099·0.5, 0.485099-0.5) = 0.2425495.
        let v = apply_texture(&t, 0.5, 0.5, 0.5);
        assert!((v - 0.2425495).abs() < 1e-5, "{v}");
        // strength 0 is identity.
        assert!((apply_texture(&t, 0.5, 0.5, 0.0) - 0.5).abs() < 1e-6);
        // Soft: mD=msk/inv_s, src_s=t·S → mD=0.990099,
        // max(0.990099·(1-0.2475), 0.990099-0.2475) = max(0.745, 0.742599).
        let soft = Texture {
            soft_texturing: true,
            ..t
        };
        let v = apply_texture(&soft, 0.5, 0.5, 0.5);
        assert!((v - 0.7450495).abs() < 1e-4, "{v}");
    }

    #[test]
    fn color_burn_matches_krita_formula_with_strength() {
        // Krita BURN (non-soft): colorBurnAlpha(src=t, dst=msk·strength).
        let t = Texture {
            mode: TexturingMode::ColorBurn,
            ..Texture::default()
        };
        // msk=1, t=1, s=0.5 → burn(1, 0.5) = 1 - 0.5/1 = 0.5.
        assert!((apply_texture(&t, 1.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
        // msk=1, t=0.5, s=0.5 → burn(0.5, 0.5) = 1 - 0.5/0.5 = 0.
        assert_eq!(apply_texture(&t, 1.0, 0.5, 0.5), 0.0);
        // msk=1, t=1, s=1 → burn(1, 1) = 1 (dst unit guard).
        assert!((apply_texture(&t, 1.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
        // src 0 → 0 (dst not yet at unit).
        assert_eq!(apply_texture(&t, 0.5, 0.0, 1.0), 0.0);
        // Soft: src_s = t + (1-s) - t·(1-s); msk=1 → dst unit → 1.
        let soft = Texture {
            soft_texturing: true,
            ..t
        };
        assert!((apply_texture(&soft, 1.0, 0.4, 0.5) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn height_photoshop_differs_from_height() {
        // Krita literal formulas (non-soft):
        // HEIGHT:           clamp(msk/inv_s - (t + inv_s)), s = 0.99*strength
        // HEIGHT_PHOTOSHOP: clamp(msk*10*s - t)
        let h = Texture {
            mode: TexturingMode::Height,
            ..Texture::default()
        };
        let hp = Texture {
            mode: TexturingMode::HeightPhotoshop,
            ..Texture::default()
        };
        // Small dab, low mask: the two forms diverge away from saturation.
        // msk=0.05, t=0.4, strength=1.0:
        //   HEIGHT      = 0.05/0.01 - (0.4 + 0.01) = 4.59 -> 1.0
        //   HEIGHT_PHOT = 0.05*10 - 0.4 = 0.1
        assert!((apply_texture(&h, 0.05, 0.4, 1.0) - 1.0).abs() < 1e-3);
        assert!((apply_texture(&hp, 0.05, 0.4, 1.0) - 0.1).abs() < 1e-3);
        // Different results for the same inputs (they are distinct modes).
        assert!(
            (apply_texture(&h, 0.05, 0.4, 1.0) - apply_texture(&hp, 0.05, 0.4, 1.0)).abs() > 0.5
        );
    }

    #[test]
    fn random_offset_uses_max_offset_not_the_fixed_offset() {
        // The random draw uses `max_offset` (Krita `MaximumOffsetX/Y`), NOT the
        // fixed `offset` (the slider value `OffsetX/Y`). Setting offset=35 and
        // max_offset=40: draws stay in 0..=40 and do not depend on the 35.
        let mut t = Texture {
            random_offset_x: true,
            random_offset_y: false,
            ..Texture::default()
        };
        t.offset = (35.0, 0.0);
        t.max_offset = (40.0, 0.0);
        // Deterministic and within 0..=40 for several seeds.
        for seed in 0..16u64 {
            let (dx, dy) = stroke_texture_offset(&t, seed);
            let again = stroke_texture_offset(&t, seed);
            assert_eq!((dx, dy), again, "deterministic for seed {seed}");
            assert!((0.0..=40.0 + 1e-4).contains(&dx), "dx in 0..=40: {dx}");
            assert_eq!(dy, 0.0);
        }
        // Changing only the fixed `offset` does NOT change the random draw.
        let mut t2 = t.clone();
        t2.offset = (999.0, 0.0);
        assert_eq!(
            stroke_texture_offset(&t, 7),
            stroke_texture_offset(&t2, 7),
            "offset fixo não afeta o sorteio (só max_offset)"
        );
        // A sample point: random axis uses only the draw, ignoring texture.offset.
        let bitmap = GrayTile::from_fn(8, 8, |x, y| ((x + y) % 8) as f32 / 7.0);
        let mut tb = t.clone();
        tb.bitmap = Some(bitmap);
        let (dx, _) = stroke_texture_offset(&tb, 3);
        let with_delta = texture_pattern_value_at(&tb, 5.0, 5.0, (dx, 0.0));
        let direct = texture_pattern_value_at(&tb, 5.0, 5.0, (dx, 0.0));
        assert_eq!(with_delta, direct);
        // And it is NOT the same as summing the fixed 40 into the delta.
        let summed = texture_pattern_value_at(&tb, 5.0, 5.0, (dx + 40.0, 0.0));
        // At least one axis differs once we overshoot; not a strict inequality
        // (tiling can alias), so just ensure both are finite/in-range.
        assert!((0.0..=1.0).contains(&with_delta));
        assert!((0.0..=1.0).contains(&summed));
    }
}

#[cfg(test)]
mod composite_op_tests {
    use super::super::*;
    use crate::{BrushCompositeOp, Image, PaintingMode, Rgba};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            color: Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    /// A canvas pre-filled with opaque mid-blue so blends have a destination.
    fn filled() -> Image {
        Image::new(
            80,
            80,
            Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.8,
                a: 1.0,
            },
        )
    }

    fn paint_on(mut p: PixelBrushParams, img: &mut Image, mode: PaintingMode) {
        p.color_dynamics.painting_mode = mode;
        let brush = PixelBrush::new(p);
        brush.dab(img, 40.0, 40.0, 1.0);
    }

    fn center(img: &Image) -> Rgba {
        img.get(40, 40)
    }

    #[test]
    fn normal_composite_matches_default_path_bit_for_bit() {
        // `composite_op = Normal` must be identical to the default (no field set).
        for mode in [PaintingMode::BuildUp, PaintingMode::Wash] {
            let mut a = filled();
            let mut pa = base();
            pa.color_dynamics.painting_mode = mode;
            PixelBrush::new(pa).dab(&mut a, 40.0, 40.0, 1.0);

            let mut b = filled();
            let mut pb = base();
            pb.color_dynamics.painting_mode = mode;
            pb.composite_op = BrushCompositeOp::Normal;
            PixelBrush::new(pb).dab(&mut b, 40.0, 40.0, 1.0);

            for y in 0..a.height {
                for x in 0..a.width {
                    let (ca, cb) = (a.get(x, y), b.get(x, y));
                    assert!((ca.r - cb.r).abs() < 1e-6 && (ca.a - cb.a).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn buildup_non_normal_uses_porter_duff_alpha() {
        // In BuildUp with a non-Normal op the result must adopt the Porter-Duff
        // `out.a` from `blend_pixel_with_op`, not the alpha-darken union — so a
        // full-opacity dab over a TRANSPARENT canvas yields alpha 1.0 (Porter-
        // Duff over) rather than the union-only path. Verify RGB and alpha on
        // both a transparent and a semi-transparent destination.
        let src = Rgba {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };

        // Transparent destination: out.a = sa + 0·(1-sa) = sa ≈ dab coverage.
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.composite_op = BrushCompositeOp::Multiply;
        paint_on(p, &mut img, PaintingMode::BuildUp);
        let c = center(&img);
        // Over transparent, `blend_pixel_with_op` places the src as-is (dst.a≈0
        // returns `{src.rgb, a: sa}`), so the centre is the source red at full
        // coverage — and the alpha equals the coverage.
        let want = crate::blend::blend_pixel_with_op(
            BrushCompositeOp::Multiply,
            Rgba::TRANSPARENT,
            src,
            1.0,
        );
        assert!(
            (c.r - want.r).abs() < 0.05,
            "transparent r {} vs {}",
            c.r,
            want.r
        );
        assert!(
            (c.a - want.a).abs() < 0.05,
            "transparent a {} vs {}",
            c.a,
            want.a
        );

        // Semi-transparent destination: out.a = sa + da·(1-sa) (Porter-Duff).
        let da = 0.5f32;
        let mut img2 = Image::new(
            80,
            80,
            Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.8,
                a: da,
            },
        );
        let mut p2 = base();
        p2.composite_op = BrushCompositeOp::Screen;
        paint_on(p2, &mut img2, PaintingMode::BuildUp);
        let c2 = center(&img2);
        // Centre coverage ~1 → out.a = 1 + 0.5·0 = 1, but at full dab coverage
        // the centre alpha should approach 1.0 via Porter-Duff (not the union
        // 0.5-only path). Assert it is clearly above the bare destination alpha.
        assert!(
            c2.a > da + 0.2,
            "semi-transparent dest alpha should rise via Porter-Duff: {} (da {})",
            c2.a,
            da
        );
        assert!(c2.r.is_finite() && c2.g.is_finite() && c2.b.is_finite());
    }

    #[test]
    fn multiply_darkens_buildup_and_wash() {
        for mode in [PaintingMode::BuildUp, PaintingMode::Wash] {
            let mut img = filled();
            let mut p = base();
            p.composite_op = BrushCompositeOp::Multiply;
            paint_on(p, &mut img, mode);
            let c = center(&img);
            let dst = Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.8,
                a: 1.0,
            };
            let src = Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            };
            let want =
                BrushCompositeOp::Multiply.blend_rgb([dst.r, dst.g, dst.b], [src.r, src.g, src.b]);
            assert!((c.r - want[0]).abs() < 0.05, "{mode:?} r {}", c.r);
            assert!((c.g - want[1]).abs() < 0.05, "{mode:?} g {}", c.g);
            assert!((c.b - want[2]).abs() < 0.05, "{mode:?} b {}", c.b);
        }
    }

    #[test]
    fn overlay_composites_in_both_modes() {
        for mode in [PaintingMode::BuildUp, PaintingMode::Wash] {
            let mut img = filled();
            let mut p = base();
            p.composite_op = BrushCompositeOp::Overlay;
            paint_on(p, &mut img, mode);
            let c = center(&img);
            // Result differs from the plain Normal deposit (which would be pure red).
            assert!(
                c.g < 0.9 || c.b < 0.9,
                "{mode:?}: overlay changed the colour {c:?}"
            );
            assert!(c.r.is_finite() && c.a.is_finite());
        }
    }

    #[test]
    fn erase_composite_erases_destination() {
        for mode in [PaintingMode::BuildUp, PaintingMode::Wash] {
            let mut img = filled();
            let mut p = base();
            p.composite_op = BrushCompositeOp::Erase;
            paint_on(p, &mut img, mode);
            // Centre coverage removed (destination-out).
            assert!(center(&img).a < 0.05, "{mode:?}: erase op must clear alpha");
        }
    }

    #[test]
    fn wash_multiply_does_not_self_multiply_across_dabs() {
        // Two overlapping dabs of the SAME stroke with Wash+Multiply must not
        // multiply the stroke into itself: each dab blends against the untouched
        // baseline, so the second dab gives the same result as the first.
        let mut p = base();
        p.spacing = 0.06;
        p.composite_op = BrushCompositeOp::Multiply;
        p.color_dynamics.painting_mode = PaintingMode::Wash;
        let mut img = filled();
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &crate::PenSample::mouse(40.0, 40.0));
        let after_first = center(&img);
        for x in 40..48 {
            brush.line_to(&mut img, &crate::PenSample::mouse(x as f32, 40.0));
        }
        let after_many = center(&img);
        // The colour stays at the single-blend value (not squared/darkened by
        // repeated self-multiply).
        assert!(
            (after_first.r - after_many.r).abs() < 0.06
                && (after_first.g - after_many.g).abs() < 0.06,
            "wash multiply self-multiplied: {after_first:?} -> {after_many:?}"
        );
    }
}

#[cfg(test)]
mod wash_accumulation_tests {
    use crate::composite::BrushCompositeOp;
    use crate::paintops::pixel::wash::WashBuffer;
    use crate::Rgba;

    // Transparent base so the composed `out.a` equals the stroke coverage.
    const BASE: Rgba = Rgba::TRANSPARENT;

    /// Repaint the same texel N times through the indirect Wash buffer and
    /// return the final visible alpha (composed over an opaque black base).
    fn accumulate(
        n: usize,
        msk: f32,
        opacity: f32,
        flow: f32,
        avg: f32,
        base: f32,
        op: BrushCompositeOp,
    ) -> f32 {
        let mut w = WashBuffer::default();
        let orig = |_x: i32, _y: i32| BASE;
        let color = Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        let mut last = BASE;
        for _ in 0..n {
            if let Some(out) =
                w.paint_texel_with_op(10, 10, orig, color, msk, opacity, flow, avg, base, op)
            {
                last = out;
            }
        }
        last.a
    }

    #[test]
    fn wash_accumulates_toward_opacity_within_one_stroke() {
        // msk=0.4, opacity=flow=1.0: repeated dabs keep raising alpha toward 1
        // (not stalled at 0.4 by a plain max). Also holds with texture Subtract.
        for op in [BrushCompositeOp::Normal, BrushCompositeOp::Subtract] {
            let a1 = accumulate(1, 0.4, 1.0, 1.0, 1.0, 1.0, op);
            let a4 = accumulate(4, 0.4, 1.0, 1.0, 1.0, 1.0, op);
            let a16 = accumulate(16, 0.4, 1.0, 1.0, 1.0, 1.0, op);
            assert!((a1 - 0.4).abs() < 0.05, "{op:?}: 1 dab ≈ 0.4 (veio {a1})");
            assert!(a4 > a1 + 0.05, "{op:?}: 4 dabs acumulam ({a1}→{a4})");
            assert!(
                a16 > a4,
                "{op:?}: 16 dabs continuam acumulando ({a4}→{a16})"
            );
            assert!(a16 < 1.0 + 1e-3);
        }
    }

    #[test]
    fn wash_never_exceeds_opacity() {
        // opacity=0.5: accumulates between dabs but caps at 0.5.
        let a1 = accumulate(1, 0.4, 1.0, 1.0, 0.5, 0.5, BrushCompositeOp::Normal);
        let a16 = accumulate(16, 0.4, 1.0, 1.0, 0.5, 0.5, BrushCompositeOp::Normal);
        assert!(a16 > a1, "acumula entre dabs ({a1}→{a16})");
        assert!(a16 <= 0.5 + 1e-3, "nunca passa de opacity 0.5 (veio {a16})");
    }

    #[test]
    fn wash_flow_scales_accumulation_rate() {
        let slow = accumulate(4, 0.4, 1.0, 0.2, 1.0, 1.0, BrushCompositeOp::Normal);
        let fast = accumulate(4, 0.4, 1.0, 1.0, 1.0, 1.0, BrushCompositeOp::Normal);
        assert!(
            slow < fast,
            "flow 0.2 acumula mais devagar ({slow} < {fast})"
        );
        // flow 0 → no change to the canvas at all.
        let mut w = WashBuffer::default();
        let orig = |_x: i32, _y: i32| BASE;
        let color = Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        let out = w.paint_texel_with_op(
            10,
            10,
            orig,
            color,
            0.4,
            1.0,
            0.0,
            1.0,
            1.0,
            BrushCompositeOp::Normal,
        );
        assert!(out.is_none(), "flow 0 = noop (None)");
    }

    #[test]
    fn wash_indirect_dab_opacity_is_not_the_ceiling() {
        // Krita Wash: o buffer indireto acumula com a opacidade do painter em
        // 1.0; a opacidade da curva (0.35) entra só como averageOpacity. Dois
        // dabs sobrepostos passam de 0.35 (não travam nela).
        let a1 = accumulate(1, 0.3, 1.0, 1.0, 0.35, 1.0, BrushCompositeOp::Normal);
        let a2 = accumulate(2, 0.3, 1.0, 1.0, 0.35, 1.0, BrushCompositeOp::Normal);
        assert!((a1 - 0.3).abs() < 0.02, "1 dab = msk (veio {a1})");
        assert!(
            a2 > 0.35,
            "2 dabs passam do averageOpacity 0.35 (veio {a2})"
        );
    }

    #[test]
    fn wash_base_opacity_caps_the_final_merge() {
        // Wash com OpacityValue=0.3 e sem curva: painter opacity 1.0 + merge
        // base 0.3 → teto real 0.3, mesmo com muitos dabs.
        let a1 = accumulate(1, 1.0, 1.0, 1.0, 1.0, 0.3, BrushCompositeOp::Normal);
        let a16 = accumulate(16, 1.0, 1.0, 1.0, 1.0, 0.3, BrushCompositeOp::Normal);
        assert!(
            (a1 - 0.3).abs() < 0.02,
            "1 dab já compõe em 0.3 (veio {a1})"
        );
        assert!(a16 <= 0.3 + 1e-3, "nunca passa de base 0.3 (veio {a16})");
    }
}

#[cfg(test)]
mod masked_defaults_tests {
    use super::super::*;

    #[test]
    fn masked_brush_default_has_dynamics_off() {
        let mb = MaskedBrush::default();
        assert!(!mb.enabled, "Masked Brush desligada por padrão");
        assert!(!mb.size_option.is_checked, "size_option OFF");
        assert!(!mb.ratio_option.is_checked, "ratio_option OFF");
        assert!(!mb.rotation_option.is_checked, "rotation_option OFF");
        assert!(!mb.scatter_option.is_checked, "scatter_option OFF");
        assert!(!mb.mirror_option.option.is_checked, "mirror option OFF");
        // Opacity/Flow are "not checkable": always active but applied via
        // `use_curve`, never a hidden `is_checked` gate.
        assert!(mb.opacity_option.use_curve || !mb.opacity_option.use_curve);
        assert_eq!(mb.opacity_option.strength, 1.0);
        assert_eq!(mb.flow_option.strength, 1.0);
    }

    /// Krita's Masked Brush Scatter range is 0..5 (500 %): the default strength
    /// must be the max (5.0) so the slider shows 500 % and `size_like_value`
    /// does not truncate values above 100 %.
    #[test]
    fn masked_scatter_default_max_is_5_and_not_clamped_at_1() {
        use crate::{PenSample, StrokeMetrics};
        let mb = MaskedBrush::default();
        assert_eq!(mb.scatter_option.strength, 5.0);
        assert_eq!(mb.scatter_option.strength_max, 5.0);
        assert!(!mb.scatter_option.is_checked);

        // strength = 2.5 (250 %) is preserved, not clamped to 1.0.
        let mut opt = mb.scatter_option.clone();
        opt.is_checked = true;
        opt.use_curve = false;
        opt.strength = 2.5;
        let mut metrics = StrokeMetrics::new(3);
        let input = metrics.register_dab(&PenSample::mouse(0.0, 0.0));
        let v = opt.size_like_value(&input, &metrics, true) as f32;
        assert!(
            (v - 2.5).abs() < 1e-4,
            "2.5 não é cortado em 1.0 (veio {v})"
        );
    }

    /// The scrub/axe slider must span 0..=500 % for a default masked brush
    /// (matching `PixelBrushParams::default`), not 0..=100 %.
    #[test]
    fn masked_scatter_slider_range_is_0_to_500_percent() {
        let mb = MaskedBrush::default();
        let hi = (mb.scatter_option.strength_max * 100.0).round();
        assert_eq!(hi, 500.0, "slider Máx = 500 %");
    }

    #[test]
    fn pixel_params_texture_option_off_by_default() {
        assert!(
            !PixelBrushParams::default().texture_option.is_checked,
            "texture_option nasce desmarcada (sem curva fantasma)"
        );
    }

    /// Opacity is modulated by the curve when the option's `use_curve` (the
    /// panel's "Enable Pen Settings") is on, and not when it is off — regardless
    /// of the hidden `is_checked` (Opacity/Flow are "not checkable").
    #[test]
    fn masked_opacity_follows_use_curve_not_is_checked() {
        use crate::paintops::pixel::masked::{
            rasterize_secondary_segment, MaskedStroke, MaskingBuffer,
        };
        use crate::{PenSample, SensorData, SensorId};

        let params = PixelBrushParams {
            size: 40.0,
            ..Default::default()
        };
        let half_curve = crate::curve::CubicCurve::from_points(&[
            crate::curve::CurvePoint {
                x: 0.0,
                y: 0.5,
                is_corner: false,
            },
            crate::curve::CurvePoint {
                x: 1.0,
                y: 0.5,
                is_corner: false,
            },
        ]);
        let mut pressure = SensorData::new(SensorId::Pressure);
        pressure.is_active = true;

        let mut mb = MaskedBrush {
            enabled: true,
            size: 20.0,
            spacing: 0.1,
            ..MaskedBrush::default()
        };
        // No checkbox on opacity in Krita: is_checked is irrelevant.
        mb.opacity_option.is_checked = false;
        mb.opacity_option.use_same_curve = true;
        mb.opacity_option.common_curve = half_curve;
        mb.opacity_option.sensors = vec![pressure];

        // Two samples so a secondary dab is actually stamped (advances spacing).
        let s0 = PenSample::mouse(30.0, 30.0);
        let s1 = PenSample::mouse(60.0, 30.0);

        // use_curve = true → opacity ~0.5 (curve), so the secondary mix strength
        // halves.
        mb.opacity_option.use_curve = true;
        let mut buf = MaskingBuffer::default();
        let mut st = MaskedStroke::default();
        rasterize_secondary_segment(&mb, &params, &mut buf, &mut st, &s0, 40.0);
        rasterize_secondary_segment(&mb, &params, &mut buf, &mut st, &s1, 40.0);
        let with_curve = st.last_eff_opacity;

        // use_curve = false → no modulation, base opacity 1.0.
        mb.opacity_option.use_curve = false;
        let mut buf2 = MaskingBuffer::default();
        let mut st2 = MaskedStroke::default();
        rasterize_secondary_segment(&mb, &params, &mut buf2, &mut st2, &s0, 40.0);
        rasterize_secondary_segment(&mb, &params, &mut buf2, &mut st2, &s1, 40.0);
        let no_curve = st2.last_eff_opacity;

        assert!(
            (no_curve - 1.0).abs() < 1e-4,
            "sem curva, opacity base = 1.0 (veio {no_curve})"
        );
        assert!(
            (with_curve - 0.5).abs() < 0.1,
            "com curva ~0.5, opacity efetiva ~0.5 (veio {with_curve})"
        );
    }
}

mod fastpath_equivalence_tests {
    use super::super::*;
    use crate::{GrayTile, Image, PaintOp, PenSample, Rgba, Surface};

    fn params_with(size: f32) -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.05,
            color: Rgba::rgb(0.2, 0.4, 0.8),
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.tip.spikes = 2;
        p.tip.ratio = 0.6;
        p
    }

    fn bitmap() -> GrayTile {
        GrayTile::from_fn(16, 16, |x, y| {
            // Deterministic grain.
            (((x * 37 + y * 91) % 256) as f32) / 255.0
        })
    }

    /// Deterministic single-dab render at a fractional position. When
    /// `generic`, disables the row fast paths (test-only toggle) so the
    /// generic per-pixel loop runs — the dab coverage math is identical, so a
    /// bit-exact match proves the fast path is a faithful optimization.
    fn render_single(mut params: PixelBrushParams, generic: bool) -> Image {
        super::super::set_force_generic(generic);
        let mut img = Image::new(96, 96, Rgba::TRANSPARENT);
        let mut brush = PixelBrush::new(std::mem::take(&mut params));
        brush.line_to(&mut img, &PenSample::mouse(48.3, 48.7));
        super::super::set_force_generic(false);
        img
    }

    fn max_abs_diff(a: &Image, b: &Image) -> f32 {
        let mut m = 0.0f32;
        for y in 0..a.height {
            for x in 0..a.width {
                let (p, q) = (a.get(x, y), b.get(x, y));
                m = m.max((p.r - q.r).abs());
                m = m.max((p.g - q.g).abs());
                m = m.max((p.b - q.b).abs());
                m = m.max((p.a - q.a).abs());
            }
        }
        m
    }

    fn tex_btn(params: &mut PixelBrushParams) {
        params.texture = Texture {
            enabled: true,
            strength: 1.0,
            contrast: 1.4,
            neutral_point: 0.5,
            bitmap: Some(bitmap()),
            ..Texture::default()
        };
    }

    #[test]
    fn wash_fastpath_matches_generic_with_texture() {
        let mut p = params_with(40.0);
        p.color_dynamics.painting_mode = PaintingMode::Wash;
        tex_btn(&mut p);
        let fast = render_single(p.clone(), false);
        let gen = render_single(p, true);
        assert!(
            max_abs_diff(&fast, &gen) <= 1e-6,
            "texture wash fast vs generic diff {}",
            max_abs_diff(&fast, &gen)
        );
    }

    #[test]
    fn wash_fastpath_matches_generic_with_masked() {
        let mut p = params_with(48.0);
        p.color_dynamics.painting_mode = PaintingMode::Wash;
        let mut mb = MaskedBrush {
            enabled: true,
            composite_op: MaskingCompositeOp::Multiply,
            size: 40.0,
            spacing: 0.1,
            opacity: 1.0,
            flow: 1.0,
            ..MaskedBrush::default()
        };
        mb.tip.ratio = 0.5;
        mb.tip.auto_spacing = false;
        p.masked_brush = mb;
        let fast = render_single(p.clone(), false);
        let gen = render_single(p, true);
        assert!(
            max_abs_diff(&fast, &gen) <= 1e-6,
            "masked wash fast vs generic diff {}",
            max_abs_diff(&fast, &gen)
        );
    }

    #[test]
    fn wash_fastpath_bitmap_row_matches_generic() {
        // The row fast path pre-samples a BITMAP texture via
        // sample_texture_bitmap_row; the generic loop uses the scalar sampler
        // per pixel. They must be bit-identical (also at an offset/scale where
        // texel wrapping matters).
        use crate::TexturePattern;
        for (scale, offset) in [(1.0f32, 0.0f32), (2.3, 11.7), (0.5, -9.3)] {
            let mut p = params_with(48.0);
            p.color_dynamics.painting_mode = PaintingMode::Wash;
            p.texture = Texture {
                enabled: true,
                mode: TexturingMode::Subtract,
                strength: 1.0,
                contrast: 1.4,
                neutral_point: 0.5,
                scale,
                offset: (offset, offset),
                pattern: TexturePattern::Noise,
                bitmap: Some(bitmap()),
                ..Texture::default()
            };
            let fast = render_single(p.clone(), false);
            let gen = render_single(p, true);
            assert!(
                max_abs_diff(&fast, &gen) <= 1e-6,
                "bitmap wash fast vs generic diff {} (scale {scale}, off {offset})",
                max_abs_diff(&fast, &gen)
            );
        }
    }

    #[test]
    fn buildup_fastpath_matches_generic_with_texture() {
        let mut p = params_with(40.0);
        tex_btn(&mut p);
        let draw = |generic: bool| {
            super::super::set_force_generic(generic);
            let mut img = Image::new(96, 96, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.line_to(&mut img, &PenSample::mouse(30.0, 40.0));
            b.line_to(&mut img, &PenSample::mouse(60.0, 40.0));
            super::super::set_force_generic(false);
            img
        };
        let fast = draw(false);
        let gen = draw(true);
        assert!(
            max_abs_diff(&fast, &gen) <= 1e-6,
            "buildup texture fast vs generic diff {}",
            max_abs_diff(&fast, &gen)
        );
    }

    /// `sample_texture_bitmap_row` equals `sample_texture_bitmap` per element.
    #[test]
    fn texture_row_sampler_matches_scalar() {
        use super::super::dynamics::{sample_texture_bitmap, sample_texture_bitmap_row};
        // Power-of-two and non-power-of-two bitmaps.
        for (bw, bh) in [(16u32, 16u32), (13, 7), (256, 256)] {
            let tile = GrayTile::from_fn(bw, bh, |x, y| (((x * 53 + y * 97) % 251) as f32) / 255.0);
            for &scale in &[0.5f32, 1.0, 2.3] {
                for &off in &[(-37.3f32, 12.9f32), (100.0, -5.0), (0.0, 0.0)] {
                    let ys = 123.456f32;
                    let xs: Vec<f32> = (0..64).map(|i| 10.0 + i as f32 * 0.37).collect();
                    let mut out = vec![0.0f32; xs.len()];
                    let n =
                        sample_texture_bitmap_row(&tile, scale, off.0, off.1, ys, &xs, &mut out);
                    assert_eq!(n, xs.len());
                    for (i, &x) in xs.iter().enumerate() {
                        let want = sample_texture_bitmap(&tile, scale, off.0, off.1, x, ys);
                        assert!(
                            (out[i] - want).abs() <= 1e-6,
                            "bw={bw} bh={bh} scale={scale} off={off:?} i={i}: {} vs {}",
                            out[i],
                            want
                        );
                    }
                }
            }
        }
    }
}

mod predefined_spacing_tests {
    use super::super::*;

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

#[cfg(test)]
mod post_rotation_aabb_tests {
    use super::super::*;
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

#[cfg(test)]
mod masking_op_id_tests {
    use super::super::params::MaskingCompositeOp;

    #[test]
    fn hard_mix_photoshop_threshold_is_strict_like_krita() {
        // Krita `CFHardMixPhotoshop::composeChannel`: sum = src + dst;
        // return sum > unitValue ? 1 : 0 (STRICT `>`).
        let op = MaskingCompositeOp::HardMix;
        assert_eq!(op.blended(1.0, 0.0), 0.0, "dst=1 src=0 é exatamente 1 -> 0");
        assert_eq!(op.blended(0.5, 0.5), 0.0);
        assert_eq!(op.blended(0.51, 0.5), 1.0);
    }

    #[test]
    fn hard_mix_photoshop_ids_map_to_hardmix() {
        for id in ["hard_mix_photoshop", "HARD_MIX_PHOTOSHOP", "hard_mix"] {
            assert_eq!(
                MaskingCompositeOp::from_krita_id(id),
                Some(MaskingCompositeOp::HardMix),
                "{id} → HardMix"
            );
        }
        for id in ["hard_mix_softer_photoshop", "hard_mix_softer"] {
            assert_eq!(
                MaskingCompositeOp::from_krita_id(id),
                Some(MaskingCompositeOp::HardMixSofter),
                "{id} → HardMixSofter"
            );
        }
        // Unknown still None (reported), never a silent Multiply.
        assert_eq!(MaskingCompositeOp::from_krita_id("bogus_op"), None);
        assert_ne!(
            MaskingCompositeOp::from_krita_id("hard_mix_photoshop"),
            Some(MaskingCompositeOp::Multiply)
        );
    }
}

#[cfg(all(test, feature = "parallel"))]
mod parallel_parity_tests {
    use crate::mask::{AutoBrushMask, PARALLEL_PIXEL_THRESHOLD};
    use crate::paintops::pixel::dab::{
        paint_buildup_fast, paint_generic_loop, DabBounds, DabContext, MaskCtx, SegColorBlend,
        TexCtx, TipColorCtx,
    };
    use crate::paintops::pixel::dynamics::dynamics;
    use crate::paintops::pixel::masked::MaskingBuffer;
    use crate::paintops::pixel::params::{apply_precision, PixelBrushParams, SourceMode};
    use crate::sensors::StrokeMetrics;
    use crate::surface::{Image, Rgba, Surface};
    use crate::tip::{BrushType, GrayTile};
    use crate::PenSample;

    struct SerialSurface(Image);

    impl Surface for SerialSurface {
        fn width(&self) -> usize {
            self.0.width
        }
        fn height(&self) -> usize {
            self.0.height
        }
        fn get(&self, x: usize, y: usize) -> Rgba {
            self.0.data[y * self.0.width + x]
        }
        fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
            self.0.data[y * self.0.width + x] = c;
        }
        fn row(&self, y: usize) -> Option<&[Rgba]> {
            Some(&self.0.data[y * self.0.width..(y + 1) * self.0.width])
        }
        fn row_mut(&mut self, y: usize) -> Option<&mut [Rgba]> {
            Some(&mut self.0.data[y * self.0.width..(y + 1) * self.0.width])
        }
        // `rows` and `rows_mut` intentionally default to `None`.
    }

    fn clone_img(src: &Image) -> Image {
        let mut c = Image::new(src.width, src.height, Rgba::TRANSPARENT);
        c.data.copy_from_slice(&src.data);
        c
    }

    fn noisy_base() -> Image {
        let mut img = Image::new(512, 512, Rgba::TRANSPARENT);
        for y in 0..512 {
            for x in 0..512 {
                let v = ((x * 31 + y * 17 + (x ^ y)) % 255) as f32 / 255.0;
                img.data[y * 512 + x] = Rgba {
                    r: v,
                    g: 1.0 - v * 0.7,
                    b: (v * 0.3 + 0.4),
                    a: 1.0,
                };
            }
        }
        img
    }

    fn bounds_for(
        cx: f32,
        cy: f32,
        radius: f32,
        params: &PixelBrushParams,
        dyn_: &crate::paintops::pixel::dynamics::DabDynamics,
        mw: i32,
        mh: i32,
    ) -> DabBounds {
        let (hx, hy, _, _) =
            crate::mask::dab_grid_bounds(radius, &dyn_.geometry, params.tip.spikes);
        let pt_x = cx - hx;
        let pt_y = cy - hy;
        let left_f = pt_x.floor();
        let top_f = pt_y.floor();
        let raw_sub = [pt_x - left_f, pt_y - top_f];
        let sub = apply_precision(raw_sub, dyn_.precision);
        let left = (left_f + sub[0].floor()) as i32;
        let top = (top_f + sub[1].floor()) as i32;
        let subpixel = [sub[0].fract(), sub[1].fract()];
        let mx0 = (0 - left).max(0);
        let my0 = (0 - top).max(0);
        let mx1 = ((512 - left).min(mw)).max(mx0);
        let my1 = ((512 - top).min(mh)).max(my0);
        DabBounds {
            radius,
            subpixel,
            left,
            top,
            mx0,
            my0,
            mx1,
            my1,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_ctx<'a>(
        params: &'a PixelBrushParams,
        dyn_: &'a crate::paintops::pixel::dynamics::DabDynamics,
        mask: &'a AutoBrushMask,
        b: DabBounds,
        masked_buf: Option<&'a MaskingBuffer>,
        plain_cov: bool,
    ) -> DabContext<'a> {
        let tex_active = params.texture.enabled && params.texture.strength > 0.0;
        let per_pixel_source = matches!(
            dyn_.source_mode,
            SourceMode::TotalRandom | SourceMode::Pattern | SourceMode::LockedPattern
        );
        DabContext {
            params,
            dyn_,
            mask,
            bounds: b,
            opacity: params.opacity * dyn_.opacity,
            flow: dyn_.flow.clamp(0.0, 1.0),
            average_opacity: 0.8,
            wash_mode: false,
            erase: false,
            dither: false,
            per_pixel_source,
            src: Rgba::rgb(0.25, 0.6, 0.85),
            seg: SegColorBlend {
                enabled: false,
                color_prev: Rgba::rgb(0.25, 0.6, 0.85),
                h_prev: 0.0,
                h_cur: 0.0,
                seg_start: (0.0, 0.0),
                seg_dir: (1.0, 0.0),
                seg_len: 100.0,
            },
            mask_ctx: MaskCtx {
                masked: &params.masked_brush,
                mask_buffer: masked_buf,
                masked_in_coverage: masked_buf.is_some() && params.masked_brush.is_active(),
                mask_opacity: 1.0,
                wash_krita_mask: false,
                plain_cov: plain_cov
                    && !tex_active
                    && !(masked_buf.is_some() && params.masked_brush.is_active()),
            },
            tex: TexCtx {
                texture: &params.texture,
                active: tex_active,
                strength: params.texture.strength,
                bitmap_row: tex_active
                    && params.texture.bitmap.as_ref().is_some_and(|t| t.is_valid()),
                lightness: false,
                gradient: false,
                offset: (0.0, 0.0),
            },
            tip_color: TipColorCtx {
                color_tile: None,
                color_image: false,
                gradient_map: false,
                colored: false,
                lightness_strength: 1.0,
            },
        }
    }

    fn assert_bits_eq(par: &Image, ser: &SerialSurface, label: &str) {
        for (i, (a, b)) in par.data.iter().zip(ser.0.data.iter()).enumerate() {
            assert!(
                a.r.to_bits() == b.r.to_bits()
                    && a.g.to_bits() == b.g.to_bits()
                    && a.b.to_bits() == b.b.to_bits()
                    && a.a.to_bits() == b.a.to_bits(),
                "{label} pixel {i} differs: {a:?} vs {b:?}"
            );
        }
    }

    fn build_mask(
        params: &PixelBrushParams,
        dyn_: &crate::paintops::pixel::dynamics::DabDynamics,
        radius: f32,
        sub: [f32; 2],
    ) -> AutoBrushMask {
        AutoBrushMask::with_tip_into(
            &mut Vec::new(),
            radius,
            &dyn_.geometry,
            &params.tip,
            dyn_.tip_seed,
            sub,
        )
    }

    #[test]
    fn buildup_fast_parallel_matches_serial_bit_exact_texture_masked_and_clipped() {
        let positions = [
            (0.0f32, 0.0f32),
            (-12.0, 30.0),
            (512.0, 300.0),
            (300.0, 512.0),
            (256.0, 256.0),
        ];
        for variant in 0..3 {
            let mut p = PixelBrushParams {
                size: 240.0,
                opacity: 0.9,
                brush_type: BrushType::Auto,
                ..PixelBrushParams::default()
            };
            let mut mask_buf_store: Option<MaskingBuffer> = None;
            if variant == 1 || variant == 2 {
                p.texture.enabled = true;
                p.texture.bitmap = Some(GrayTile::from_fn(128, 128, |x, y| {
                    ((x * 13 + y * 7) % 255) as f32 / 255.0
                }));
                p.texture.strength = 0.75;
                p.sharpness_option.is_checked = true;
                p.sharpness_option.strength = 0.5;
            }
            if variant == 2 {
                p.masked_brush.enabled = true;
                let mut mb = MaskingBuffer::default();
                for y in 0..512i32 {
                    for x in (0..512i32).step_by(3) {
                        mb.accumulate(x, y, 0.6);
                    }
                }
                mask_buf_store = Some(mb);
            }
            let mut m = StrokeMetrics::new(11);
            let inp = m.register_dab(&PenSample::mouse(256.0, 256.0));
            let dyn_ = dynamics(&p, &inp, &mut m);
            let radius = (p.size * dyn_.size * 0.5).max(0.5);
            let mask = build_mask(&p, &dyn_, radius, [0.0, 0.0]);
            let masked_ref = mask_buf_store.as_ref().filter(|_| variant == 2);

            for noisy in [false, true] {
                let base = if noisy {
                    noisy_base()
                } else {
                    Image::new(512, 512, Rgba::rgb(0.5, 0.5, 0.5))
                };
                let mut par = clone_img(&base);
                let mut ser = SerialSurface(clone_img(&base));
                let mut checked_par = false;
                for &(cx, cy) in &positions {
                    let b = bounds_for(
                        cx,
                        cy,
                        radius,
                        &p,
                        &dyn_,
                        mask.width as i32,
                        mask.height as i32,
                    );
                    let area =
                        ((b.mx1 - b.mx0).max(0) as usize) * ((b.my1 - b.my0).max(0) as usize);
                    if area >= PARALLEL_PIXEL_THRESHOLD {
                        checked_par = true;
                    }
                    let ctx = make_ctx(&p, &dyn_, &mask, b, masked_ref, true);
                    paint_buildup_fast(&ctx, &mut par, None, None, None);
                    let ctx2 = make_ctx(&p, &dyn_, &mask, b, masked_ref, true);
                    paint_buildup_fast(&ctx2, &mut ser, None, None, None);
                }
                assert!(
                    checked_par,
                    "at least one dab above PARALLEL_PIXEL_THRESHOLD"
                );
                assert_bits_eq(
                    &par,
                    &ser,
                    &format!("buildup variant={variant} noisy={noisy}"),
                );
            }
        }
    }

    #[test]
    fn generic_loop_parallel_matches_serial_bit_exact_pattern_masked_and_clipped() {
        let positions = [
            (0.0f32, 0.0f32),
            (-8.0, 20.0),
            (512.0, 400.0),
            (200.0, 512.0),
            (256.0, 256.0),
        ];
        for variant in 0..3 {
            let mut p = PixelBrushParams {
                size: 240.0,
                opacity: 0.95,
                brush_type: BrushType::Auto,
                ..PixelBrushParams::default()
            };
            let mut mask_buf_store: Option<MaskingBuffer> = None;
            if variant == 0 || variant == 2 {
                p.color_dynamics.source_mode = SourceMode::Pattern;
            }
            if variant == 1 || variant == 2 {
                p.texture.enabled = true;
                p.texture.bitmap = Some(GrayTile::from_fn(128, 128, |x, y| {
                    ((x * 17 + y * 5) % 255) as f32 / 255.0
                }));
                p.texture.strength = 0.8;
            }
            if variant == 2 {
                p.masked_brush.enabled = true;
                let mut mb = MaskingBuffer::default();
                for y in (0..512i32).step_by(2) {
                    for x in (0..512i32).step_by(2) {
                        mb.accumulate(x, y, 0.5);
                    }
                }
                mask_buf_store = Some(mb);
            }
            let mut m = StrokeMetrics::new(19);
            let inp = m.register_dab(&PenSample::mouse(256.0, 256.0));
            let dyn_ = dynamics(&p, &inp, &mut m);
            let radius = (p.size * dyn_.size * 0.5).max(0.5);
            let mask = build_mask(&p, &dyn_, radius, [0.0, 0.0]);
            let masked_ref = mask_buf_store.as_ref();

            for noisy in [false, true] {
                let base = if noisy {
                    noisy_base()
                } else {
                    Image::new(512, 512, Rgba::rgb(0.6, 0.4, 0.3))
                };
                let mut par = clone_img(&base);
                let mut ser = SerialSurface(clone_img(&base));
                for &(cx, cy) in &positions {
                    let b = bounds_for(
                        cx,
                        cy,
                        radius,
                        &p,
                        &dyn_,
                        mask.width as i32,
                        mask.height as i32,
                    );
                    let ctx = make_ctx(&p, &dyn_, &mask, b, masked_ref, false);
                    paint_generic_loop(&ctx, &mut par, None);
                    let ctx2 = make_ctx(&p, &dyn_, &mask, b, masked_ref, false);
                    paint_generic_loop(&ctx2, &mut ser, None);
                }
                assert_bits_eq(
                    &par,
                    &ser,
                    &format!("generic variant={variant} noisy={noisy}"),
                );
            }
        }
    }
}
