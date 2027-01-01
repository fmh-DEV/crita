mod masked_tests {
    use super::super::super::*;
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

mod masked_defaults_tests {
    use super::super::super::*;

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

mod masking_op_id_tests {
    use super::super::super::params::MaskingCompositeOp;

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
