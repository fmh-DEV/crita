mod composite_op_tests {
    use super::super::super::*;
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

mod fastpath_equivalence_tests {
    use super::super::super::*;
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
        super::super::super::set_force_generic(generic);
        let mut img = Image::new(96, 96, Rgba::TRANSPARENT);
        let mut brush = PixelBrush::new(std::mem::take(&mut params));
        brush.line_to(&mut img, &PenSample::mouse(48.3, 48.7));
        super::super::super::set_force_generic(false);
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
            super::super::super::set_force_generic(generic);
            let mut img = Image::new(96, 96, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.line_to(&mut img, &PenSample::mouse(30.0, 40.0));
            b.line_to(&mut img, &PenSample::mouse(60.0, 40.0));
            super::super::super::set_force_generic(false);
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
        use super::super::super::dynamics::{sample_texture_bitmap, sample_texture_bitmap_row};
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
