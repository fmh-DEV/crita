#[cfg(test)]
mod stamp_strategy_tests {
    use super::super::super::ColorSmudgeBrush;
    use super::*;
    use crate::color::ColorGradient;
    use crate::paintops::colorsmudge::params::ColorSmudgeParams;
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Image;
    use std::sync::Arc;

    #[allow(clippy::too_many_arguments)]
    fn make_stamp_brush(
        app: BrushApplication,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
        alpha_val: f32,
        smudge_rate: f32,
        color_rate: f32,
        gradient: Option<ColorGradient>,
    ) -> ColorSmudgeBrush {
        let color_bitmap = RgbaTile {
            width: w,
            height: h,
            data: Arc::from(rgba),
        };
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(w, h, move |_, _| alpha_val),
            color_bitmap: Some(color_bitmap),
            kind: TipKind::Image,
            application: app,
            auto_midpoint: false,
            midpoint: 127,
            ..SampledTip::default()
        };
        let base = crate::paintops::PixelBrushParams {
            size: w.max(h) as f32,
            spacing: 0.5,
            opacity: 1.0,
            color: Rgba::rgb(0.0, 0.0, 1.0),
            brush_type: BrushType::Predefined,
            sampled,
            gradient,
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate,
            color_rate,
            opacity: 1.0,
            size: w.max(h) as f32,
            color: Rgba::rgb(0.0, 0.0, 1.0),
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    fn halves_tip(left: [u8; 4], right: [u8; 4]) -> (u32, u32, Vec<u8>) {
        let (w, h) = (32u32, 32u32);
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                let px = if x < 16 { left } else { right };
                v.extend_from_slice(&px);
            }
        }
        (w, h, v)
    }

    fn px_bits_eq_close(a: Rgba, b: Rgba, tol: f32) -> bool {
        (a.r - b.r).abs() < tol && (a.g - b.g).abs() < tol && (a.b - b.b).abs() < tol
    }

    #[test]
    fn color_image_deposits_stamp_halves_not_fg_and_no_alpha_square_rgb() {
        let (w, h, rgba) = halves_tip([220, 30, 20, 255], [20, 210, 40, 255]);
        let mut b = make_stamp_brush(
            BrushApplication::ColorImage,
            w,
            h,
            rgba,
            1.0,
            0.0,
            1.0,
            None,
        );
        let mut img = Image::new(200, 200, Rgba::rgb(1.0, 1.0, 1.0));
        // Anchor + paint at same center so smear source == destination.
        b.dab(&mut img, 100.0, 100.0, 1.0);
        b.dab(&mut img, 100.0, 100.0, 1.0);
        let left = img.get(92, 100);
        let right = img.get(108, 100);
        assert!(
            left.r > 0.65 && left.r > left.g * 2.0 && left.b < 0.3,
            "left stamp red, got {left:?}"
        );
        assert!(
            right.g > 0.65 && right.g > right.r * 2.0,
            "right stamp green, got {right:?}"
        );

        // Uniform alpha = 0.5 tip on white canvas with smudge=0, color_rate=1:
        // Step 2 OVER mixes straight RGB (no premultiply of rgb by ta):
        // blend = lerp(1, c, 0.5), then Step 3 blit via mask m ~ 0.5.
        let uniform_c = [204, 51, 102, 128]; // (0.8, 0.2, 0.4) * 255, alpha 128/255 = 0.50196
        let rgba2 = uniform_c.to_vec().repeat(32 * 32);
        let mut b2 = make_stamp_brush(
            BrushApplication::ColorImage,
            32,
            32,
            rgba2,
            0.5,
            0.0,
            1.0,
            None,
        );
        let mut img2 = Image::new(200, 200, Rgba::rgb(1.0, 1.0, 1.0));
        b2.dab(&mut img2, 100.0, 100.0, 1.0);
        b2.dab(&mut img2, 100.0, 100.0, 1.0);
        let p = img2.get(100, 100);
        let ta = 128.0f32 / 255.0;
        let m = 0.5f32;
        // Expected blend (straight src.rgb, sa = ta * cr_op where cr_op = 1):
        let bl = [
            1.0 + (0.8 - 1.0) * ta,
            1.0 + (0.2 - 1.0) * ta,
            1.0 + (0.4 - 1.0) * ta,
        ];
        let exp = Rgba {
            r: 1.0 + (bl[0] - 1.0) * m,
            g: 1.0 + (bl[1] - 1.0) * m,
            b: 1.0 + (bl[2] - 1.0) * m,
            a: 1.0,
        };
        assert!(
            px_bits_eq_close(p, exp, 0.04),
            "alpha applied once per stage (no squared RGB / alpha^3 bug): got {p:?}, want ~{exp:?}"
        );
        assert_eq!(b.heightmap_buffer_len(), 0);
        assert_eq!(b2.heightmap_buffer_len(), 0);
    }

    #[test]
    fn gradient_map_maps_dark_to_start_and_bright_to_end() {
        let (w, h, rgba) = halves_tip([0, 0, 0, 255], [255, 255, 255, 255]);
        let start_c = Rgba::rgb(0.1, 0.8, 0.9);
        let end_c = Rgba::rgb(0.9, 0.4, 0.05);
        let grad = ColorGradient::two_stop(start_c, end_c);
        let mut b = make_stamp_brush(
            BrushApplication::GradientMap,
            w,
            h,
            rgba,
            1.0,
            0.0,
            1.0,
            Some(grad),
        );
        let mut img = Image::new(200, 200, Rgba::rgb(1.0, 1.0, 1.0));
        b.dab(&mut img, 100.0, 100.0, 1.0);
        b.dab(&mut img, 100.0, 100.0, 1.0);
        let left = img.get(92, 100);
        let right = img.get(108, 100);
        assert!(
            px_bits_eq_close(left, start_c, 0.05),
            "dark->start: got {left:?}, want {start_c:?}"
        );
        assert!(
            px_bits_eq_close(right, end_c, 0.05),
            "bright->end: got {right:?}, want {end_c:?}"
        );
        assert_eq!(b.heightmap_buffer_len(), 0);
    }

    #[test]
    fn gradient_map_missing_gradient_matches_explicit_qt_red_bit_for_bit() {
        // `kis_brush.cpp:631-636`: missing `d->cachedGradient` sets `color` to
        // solid `Qt::red` (`gradientOpacity = 1`). With `b.gradient == None` our
        // port takes that branch; it must match an opaque red gradient exactly
        // for both cr > 0 and cr == 0 (where `eff_out` stays unscaled).
        for cr in [0.0, 1.0] {
            let (w, h, rgba) = halves_tip([40, 90, 180, 255], [220, 40, 30, 255]);
            let red = Rgba::rgb(1.0, 0.0, 0.0);
            let mut b_none = make_stamp_brush(
                BrushApplication::GradientMap,
                w,
                h,
                rgba.clone(),
                1.0,
                0.5,
                cr,
                None,
            );
            let mut b_red = make_stamp_brush(
                BrushApplication::GradientMap,
                w,
                h,
                rgba,
                1.0,
                0.5,
                cr,
                Some(ColorGradient::two_stop(red, red)),
            );
            assert!(b_none.params.krita_engine);
            let mut img_none = Image::new(200, 200, Rgba::rgb(0.9, 0.85, 0.8));
            let mut img_red = Image::new(200, 200, Rgba::rgb(0.9, 0.85, 0.8));
            b_none.dab(&mut img_none, 100.0, 100.0, 1.0);
            b_none.dab(&mut img_none, 108.0, 100.0, 1.0);
            b_red.dab(&mut img_red, 100.0, 100.0, 1.0);
            b_red.dab(&mut img_red, 108.0, 100.0, 1.0);
            assert_eq!(img_none.data, img_red.data, "cr={cr} Qt::red fallback");
            if cr > 0.0 {
                let p = img_none.get(100, 100);
                assert!(p.r > 0.9 && p.g < 0.2 && p.b < 0.2, "red stamp pixel {p:?}");
            }
        }
    }

    #[test]
    fn color_image_zero_color_rate_smears_without_stamp_color() {
        // Magenta stamp tip, yellow->blue source shift on canvas: smearing mixes
        // yellow/blue, never magenta.
        let (w, h, rgba) = halves_tip([255, 0, 255, 255], [255, 0, 255, 255]);
        let mut b = make_stamp_brush(
            BrushApplication::ColorImage,
            w,
            h,
            rgba,
            1.0,
            1.0, // smudge_rate = 1
            0.0, // color_rate = 0
            None,
        );
        let mut img = Image::new(200, 200, Rgba::rgb(0.0, 0.0, 1.0));
        for y in 50..150 {
            for x in 10..112 {
                img.data[y * 200 + x] = Rgba::rgb(1.0, 1.0, 0.0); // yellow patch
            }
        }
        let before = img.data.clone();
        b.dab(&mut img, 80.0, 100.0, 1.0);
        b.dab(&mut img, 120.0, 100.0, 1.0); // move right -> pulls from left yellow
        let changed = img
            .data
            .iter()
            .zip(&before)
            .filter(|(a, c)| (a.r - c.r).abs() + (a.g - c.g).abs() + (a.b - c.b).abs() > 1e-4)
            .count();
        assert!(changed > 0, "smearing still ran with color_rate=0");
        for p in &img.data {
            let is_magenta_stamp = p.r > 0.8 && p.b > 0.8 && p.g < 0.2;
            assert!(
                !is_magenta_stamp,
                "stamp color must not be deposited at color_rate=0"
            );
        }
        assert_eq!(b.heightmap_buffer_len(), 0);
    }

    #[test]
    fn gradient_map_none_gradient_fallback_no_panic() {
        let (w, h, rgba) = halves_tip([60, 60, 60, 255], [200, 200, 200, 255]);
        let mut b = make_stamp_brush(
            BrushApplication::GradientMap,
            w,
            h,
            rgba,
            1.0,
            0.0,
            1.0,
            None,
        );
        let mut img = Image::new(200, 200, Rgba::rgb(1.0, 1.0, 1.0));
        b.dab(&mut img, 100.0, 100.0, 1.0);
        b.dab(&mut img, 100.0, 100.0, 1.0);
        let p = img.get(100, 100);
        assert!(
            p.r > p.g + 0.1 && p.r > p.b + 0.1,
            "Krita missing-gradient red fallback, got {p:?}"
        );
        assert_eq!(b.heightmap_buffer_len(), 0);
    }

    #[test]
    fn stamp_clipped_canvas_edges_and_empty_color_tile_do_not_panic() {
        let (w, h, rgba) = halves_tip([255, 120, 0, 200], [0, 180, 200, 200]);
        let mut b = make_stamp_brush(
            BrushApplication::ColorImage,
            w,
            h,
            rgba,
            1.0,
            0.7,
            0.8,
            None,
        );
        let mut img = Image::new(64, 64, Rgba::rgb(0.3, 0.3, 0.3));
        for &(x, y) in &[
            (-20.0, -20.0),
            (0.0, 0.0),
            (63.0, 63.0),
            (80.0, 70.0),
            (5.0, -8.0),
            (-3.0, 30.0),
        ] {
            b.dab(&mut img, x, y, 1.0);
        }
        assert_eq!(b.heightmap_buffer_len(), 0);
    }

    #[test]
    fn stamp_dulling_with_zero_dulling_rate_still_applies_stamp_color() {
        let (w, h, rgba) = halves_tip([10, 230, 40, 255], [10, 230, 40, 255]);
        let mut b = make_stamp_brush(
            BrushApplication::ColorImage,
            w,
            h,
            rgba,
            1.0,
            0.0, // smudge_rate = 0 -> dulling_rate_opacity = 0
            1.0, // color_rate = 1 -> stamp still applies
            None,
        );
        b.params.mode = SmudgeMode::Dulling;
        let mut img = Image::new(200, 200, Rgba::rgb(0.2, 0.2, 0.9));
        b.dab(&mut img, 100.0, 100.0, 1.0);
        b.dab(&mut img, 100.0, 100.0, 1.0);
        let p = img.get(100, 100);
        assert!(
            p.g > 0.6,
            "dulling rate 0 skips smudge avg but keeps Step 2 stamp: {p:?}"
        );
        assert_eq!(b.heightmap_buffer_len(), 0);
    }

    #[test]
    fn gradient_map_mask_dab_alpha_scales_by_gc_a_even_when_color_rate_zero() {
        // Direct `paint_stamp_dab` call so we inspect `ctx.eff_buf` (m_maskDab) exactly.
        let (w, h, rgba) = halves_tip([60, 60, 60, 255], [200, 200, 200, 255]);
        let b1 = make_stamp_brush(
            BrushApplication::GradientMap,
            w,
            h,
            rgba.clone(),
            1.0,
            0.0,
            0.0, // color_rate = 0 -> cr_on false
            Some(ColorGradient::two_stop(
                Rgba {
                    r: 0.2,
                    g: 0.3,
                    b: 0.4,
                    a: 1.0,
                },
                Rgba {
                    r: 0.6,
                    g: 0.7,
                    b: 0.8,
                    a: 1.0,
                },
            )),
        );
        let b2 = make_stamp_brush(
            BrushApplication::GradientMap,
            w,
            h,
            rgba,
            1.0,
            0.0,
            0.0,
            Some(ColorGradient::two_stop(
                Rgba {
                    r: 0.2,
                    g: 0.3,
                    b: 0.4,
                    a: 0.5,
                },
                Rgba {
                    r: 0.6,
                    g: 0.7,
                    b: 0.8,
                    a: 0.5,
                },
            )),
        );
        // Run two dabs at same point on a test surface and compare eff_buf via helper.
        fn eff_after_two_dabs(brush: &ColorSmudgeBrush) -> Vec<f32> {
            let base = brush.tip_base.as_deref().unwrap();
            let params = brush.params;
            let mut metrics = crate::sensors::StrokeMetrics::new(0);
            let mut last_pos = None;
            let mut dab_index = 0u32;
            let mut mask_buf = Vec::new();
            let mut blend_buf = Vec::new();
            let mut eff_buf = Vec::new();
            let mut tex_offset = None;
            let mut s_img = crate::Image::new(200, 200, Rgba::rgb(0.4, 0.6, 0.2));
            let mut out_eff = Vec::new();
            for i in 0..2usize {
                let input = metrics.register_dab(&crate::PenSample::mouse(100.0, 100.0));
                let mut ctx = super::SmudgeDabCtx {
                    base: Some(base),
                    curves: None,
                    input,
                    metrics: &mut metrics,
                    dab_index: &mut dab_index,
                    mask_buf: &mut mask_buf,
                    blend_buf: &mut blend_buf,
                    eff_buf: &mut eff_buf,
                    tex_offset: &mut tex_offset,
                    overlay_buf: None,
                };
                super::paint_stamp_dab(
                    &params,
                    &mut s_img,
                    100.0,
                    100.0,
                    1.0,
                    &mut ctx,
                    &mut last_pos,
                );
                if i == 1 {
                    out_eff = eff_buf.clone();
                }
            }
            out_eff
        }
        let e1 = eff_after_two_dabs(&b1);
        let e2 = eff_after_two_dabs(&b2);
        assert_eq!(e1.len(), e2.len());
        let mut n = 0usize;
        for (a, b) in e1.iter().zip(&e2) {
            if *a > 0.05 {
                n += 1;
                assert!(
                    (*a - 2.0 * *b).abs() < 1e-4,
                    "gc.a=0.5 halves m_maskDab even at color_rate=0: {a} vs {b}"
                );
            }
        }
        assert!(n > 100, "non-empty active mask checked ({n})");
        assert_eq!(b1.heightmap_buffer_len(), 0);
    }

    #[test]
    fn gradient_map_uses_qgray_tip_lightness_curve_not_hsl_adjust() {
        // Pure red tip: HSL lightness L = (1+0)/2 = 0.5, qGray = (11*255)/32 = 87 -> 87/255 = 0.341.
        let mut rgba = Vec::new();
        for _ in 0..32 * 32 {
            rgba.extend_from_slice(&[255, 0, 0, 255]);
        }
        let mut b = make_stamp_brush(
            BrushApplication::ColorImage, // temporarily override below
            32,
            32,
            rgba,
            1.0,
            0.0,
            1.0,
            Some(ColorGradient::two_stop(
                Rgba::rgb(0.1, 0.2, 0.8),
                Rgba::rgb(0.9, 0.5, 0.1),
            )),
        );
        {
            let base = b.tip_base.as_deref_mut().unwrap();
            base.sampled.application = BrushApplication::GradientMap;
            base.sampled.auto_midpoint = false;
            base.sampled.midpoint = 127;
            base.sampled.brightness = 0.0;
            base.sampled.contrast = 0.0;
        }
        let mut img = Image::new(200, 200, Rgba::rgb(1.0, 1.0, 1.0));
        b.dab(&mut img, 100.0, 100.0, 1.0);
        b.dab(&mut img, 100.0, 100.0, 1.0);
        let p = img.get(100, 100);
        // Expected lightness from qGray = 87/255 (neutral curve since mid_x = 127, b=c=0).
        let q = (11u32 * 255) / 32;
        let l = f64::from(q) / 255.0;
        let gc = b
            .tip_base
            .as_ref()
            .unwrap()
            .gradient
            .as_ref()
            .unwrap()
            .sample(l as f32);
        assert!(
            px_bits_eq_close(p, gc, 0.04),
            "qGray gradient index: got {p:?}, want ~{gc:?} (not HSL L=0.5)"
        );
    }
}
