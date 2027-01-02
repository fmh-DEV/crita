#[cfg(test)]
mod texture_mode_coercion_tests {
    use super::super::super::{ColorSmudgeBrush, ColorSmudgeParams, SmudgeMode};
    use super::*;
    use crate::color::{ColorGradient, ColorMixMode};
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Image;
    use std::sync::Arc;

    fn make_tex_brush(
        app: BrushApplication,
        new_engine: bool,
        tex_mode: TexturingMode,
        mix: ColorMixMode,
        pattern_v: f32,
        with_grad: bool,
    ) -> ColorSmudgeBrush {
        let (w, h) = (32u32, 32u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[180, 40, 60, 255]);
        }
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(w, h, |_, _| 1.0),
            color_bitmap: Some(RgbaTile {
                width: w,
                height: h,
                data: Arc::from(rgba),
            }),
            kind: TipKind::Image,
            application: app,
            ..SampledTip::default()
        };
        let texture = Texture {
            enabled: true,
            mode: tex_mode,
            strength: 1.0,
            scale: 1.0,
            soft_texturing: false,
            brightness: 0.0,
            contrast: 1.0,
            neutral_point: 0.5,
            cutoff_policy: CutoffPolicy::Disabled,
            invert: false,
            offset: (0.0, 0.0),
            random_offset_x: false,
            random_offset_y: false,
            bitmap: Some(GrayTile::from_fn(64, 64, |_, _| pattern_v)),
            ..Texture::default()
        };
        let gradient = if with_grad {
            Some(ColorGradient::two_stop(
                Rgba::rgb(1.0, 0.0, 1.0),
                Rgba::rgb(0.0, 1.0, 0.2),
            ))
        } else {
            None
        };
        let base = crate::paintops::PixelBrushParams {
            size: 40.0,
            spacing: 0.2,
            opacity: 1.0,
            color: Rgba::rgb(0.1, 0.25, 0.9),
            brush_type: BrushType::Predefined,
            sampled,
            texture,
            texture_option: crate::sensors::CurveOption::new("Strength/"),
            color_mix_mode: mix,
            gradient,
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: new_engine,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.5,
            color_rate: 0.6,
            opacity: 1.0,
            color: Rgba::rgb(0.1, 0.25, 0.9),
            color_mix_mode: mix,
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    fn render_stroke(
        app: BrushApplication,
        new_engine: bool,
        tex_mode: TexturingMode,
        mix: ColorMixMode,
        pattern_v: f32,
        with_grad: bool,
    ) -> Image {
        let mut img = Image::new(200, 160, Rgba::rgb(0.75, 0.78, 0.8));
        for y in 40..120 {
            for x in 20..80 {
                img.set_pixel(x, y, Rgba::rgb(0.2, 0.5, 0.3));
            }
        }
        let mut b = make_tex_brush(app, new_engine, tex_mode, mix, pattern_v, with_grad);
        for x in [95.0, 115.0, 135.0] {
            b.dab(&mut img, x, 80.0, 1.0);
        }
        img
    }

    #[test]
    fn coerced_modes_equal_subtract_bit_for_bit_across_strategies_and_mix_modes() {
        let cases = [
            (BrushApplication::AlphaMask, true),
            (BrushApplication::AlphaMask, false),
            (BrushApplication::ColorImage, true),
            (BrushApplication::LightnessMap, true),
        ];
        for (app, ne) in cases {
            for mix in [ColorMixMode::None, ColorMixMode::Spectral] {
                for pattern_v in [0.2, 0.85] {
                    let sub =
                        render_stroke(app, ne, TexturingMode::Subtract, mix, pattern_v, false);
                    let light =
                        render_stroke(app, ne, TexturingMode::Lightness, mix, pattern_v, true);
                    let grad =
                        render_stroke(app, ne, TexturingMode::Gradient, mix, pattern_v, true);
                    assert_eq!(
                        light.data, sub.data,
                        "app={app:?} ne={ne} mix={mix:?} pattern={pattern_v}: Lightness must execute Subtract exactly"
                    );
                    assert_eq!(
                        grad.data, sub.data,
                        "app={app:?} ne={ne} mix={mix:?} pattern={pattern_v}: Gradient must execute Subtract exactly (gradient ignored)"
                    );
                }
            }
        }
    }

    #[test]
    fn coerced_lightness_carves_bright_pattern_alpha_and_dark_preserves_it() {
        // Solid bright texture t=1.0 in Krita SUBTRACT (strength 1, non-soft):
        // alpha_out = msk - (1.0 + (1 - 1)) = 0 -> nothing painted. Old Crita
        // `apply_texture` treated Lightness as alpha no-op and painted the dab.
        for (app, ne) in [
            (BrushApplication::AlphaMask, true),
            (BrushApplication::AlphaMask, false),
        ] {
            let bright_sub = render_stroke(
                app,
                ne,
                TexturingMode::Lightness,
                ColorMixMode::None,
                1.0,
                false,
            );
            let initial = {
                let mut img = Image::new(200, 160, Rgba::rgb(0.75, 0.78, 0.8));
                for y in 40..120 {
                    for x in 20..80 {
                        img.set_pixel(x, y, Rgba::rgb(0.2, 0.5, 0.3));
                    }
                }
                img
            };
            assert_eq!(
                bright_sub.data, initial.data,
                "bright pattern at Subtract strength 1 must fully mask coverage"
            );
            let dark_sub = render_stroke(
                app,
                ne,
                TexturingMode::Lightness,
                ColorMixMode::None,
                0.0,
                false,
            );
            assert_ne!(
                dark_sub.data, initial.data,
                "dark pattern preserves coverage and paints"
            );
            assert_ne!(bright_sub.data, dark_sub.data);
        }
    }
}

#[test]
fn step3_uses_linear_mask_ramp_with_spectral_and_pbm() {
    let cur = Rgba::rgb(1.0, 1.0, 0.0);
    let blend = Rgba::rgb(0.35, 1.0, 0.35);
    for mix in [ColorMixMode::Spectral, ColorMixMode::Pbm] {
        for final_copy in [true, false] {
            let rp = DabRowParams {
                mw: 1,
                sw: 16,
                sh: 16,
                dst_left: 0,
                dst_top: 0,
                src_left: 0,
                src_top: 0,
                erasing: false,
                cr_on: true,
                mode: SmudgeMode::Smearing,
                mix_mode: mix,
                color: blend,
                dulling_avg: None,
                rates: SmudgeRates {
                    smear_copy: true,
                    final_copy,
                    final_opacity: 1.0,
                    smear_rate_opacity: 0.7,
                    dulling_rate_opacity: 0.5,
                    color_rate_opacity: 0.2,
                },
                color_spec: None,
                dull_spec: None,
            };
            for eff in [0.0f32, 0.05, 0.10, 0.20, 0.50, 0.75, 1.0] {
                for comp_op in [None, Some(BrushCompositeOp::Normal)] {
                    let got = step3_pixel(cur, blend, eff, comp_op, &rp);
                    let exp = [
                        cur.r + (blend.r - cur.r) * eff,
                        cur.g + (blend.g - cur.g) * eff,
                        cur.b + (blend.b - cur.b) * eff,
                    ];
                    let maxdiff = (got.r - exp[0])
                        .abs()
                        .max((got.g - exp[1]).abs())
                        .max((got.b - exp[2]).abs());
                    assert!(
                        maxdiff < 1e-6,
                        "Step 3 must be linear mask ramp (mix={mix:?} final_copy={final_copy} eff={eff}): got {got:?}, exp {exp:?}, maxdiff={maxdiff}"
                    );
                    assert!(
                        (got.a - 1.0).abs() < 1e-6,
                        "opaque alpha preserved: {got:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn colorsmudge_spectral_pbm_no_runaway_drift_200_dabs() {
    use crate::paintops::colorsmudge::ColorSmudgeBrush;
    use crate::paintops::PixelBrushParams;
    use crate::surface::Image;
    use crate::PaintOp;

    let same_color_cases = [
        ("black", [0.0f32, 0.0, 0.0]),
        ("pure_blue", [0.0, 0.0, 1.0]),
        ("dark_gray", [0.078, 0.078, 0.102]),
    ];
    for (label, bg) in same_color_cases {
        for mix in [ColorMixMode::Spectral, ColorMixMode::Pbm] {
            for smode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
                for new_eng in [true, false] {
                    let col = Rgba::rgb(bg[0], bg[1], bg[2]);
                    let mut img = Image::new(128, 128, col);
                    let params = ColorSmudgeParams {
                        krita_engine: true,
                        use_new_engine: new_eng,
                        mode: smode,
                        smear_alpha: true,
                        smudge_rate: 0.7,
                        max_smudge_rate: 0.7,
                        color_rate: 0.4,
                        smudge_radius: 0.5,
                        opacity: 1.0,
                        size: 32.0,
                        spacing: 0.1,
                        color: col,
                        color_mix_mode: mix,
                        ..ColorSmudgeParams::default()
                    };
                    let base = PixelBrushParams {
                        size: 32.0,
                        spacing: 0.1,
                        opacity: 1.0,
                        color: col,
                        color_mix_mode: mix,
                        ..PixelBrushParams::default()
                    };
                    let mut b = ColorSmudgeBrush::new(params).with_base(Box::new(base));
                    b.reset_stroke();
                    for i in 0..200 {
                        let x = if i % 2 == 0 { 56.0 } else { 64.0 };
                        b.dab(&mut img, x, 64.0, 1.0);
                    }
                    let mut max_drift = 0.0f32;
                    for y in 56..=72 {
                        for x in 56..=72 {
                            let p = img.get(x, y);
                            assert!(p.r.is_finite() && p.g.is_finite() && p.b.is_finite());
                            let d = (p.r - bg[0])
                                .abs()
                                .max((p.g - bg[1]).abs())
                                .max((p.b - bg[2]).abs());
                            max_drift = max_drift.max(d);
                        }
                    }
                    assert!(
                        max_drift <= 0.01,
                        "{label} {mix:?} {smode:?} new={new_eng} drifted {max_drift} after 200 dabs"
                    );
                }
            }
        }
    }

    // Cyan over black: pigment converges toward cyan without runaway/overshoot.
    for mix in [ColorMixMode::Spectral, ColorMixMode::Pbm] {
        for smode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
            let col = Rgba::rgb(0.0, 1.0, 1.0);
            let mut img = Image::new(128, 128, Rgba::rgb(0.0, 0.0, 0.0));
            let params = ColorSmudgeParams {
                krita_engine: true,
                use_new_engine: true,
                mode: smode,
                smear_alpha: true,
                smudge_rate: 0.7,
                max_smudge_rate: 0.7,
                color_rate: 0.4,
                smudge_radius: 0.5,
                opacity: 1.0,
                size: 32.0,
                spacing: 0.1,
                color: col,
                color_mix_mode: mix,
                ..ColorSmudgeParams::default()
            };
            let base = PixelBrushParams {
                size: 32.0,
                spacing: 0.1,
                opacity: 1.0,
                color: col,
                color_mix_mode: mix,
                ..PixelBrushParams::default()
            };
            let mut b = ColorSmudgeBrush::new(params).with_base(Box::new(base));
            b.reset_stroke();
            let mut c150 = Rgba::TRANSPARENT;
            for i in 0..200 {
                let x = if i % 2 == 0 { 56.0 } else { 64.0 };
                b.dab(&mut img, x, 64.0, 1.0);
                if i == 149 {
                    c150 = img.get(64, 64);
                }
            }
            let p = img.get(64, 64);
            assert!(
                p.r.is_finite() && p.g.is_finite() && p.b.is_finite(),
                "finite pixel: {p:?}"
            );
            assert!(
                (0.0..=0.05).contains(&p.r) && (0.9..=1.0).contains(&p.g) && (0.9..=1.0).contains(&p.b),
                "cyan over black stays in cyan gamut without runaway ({mix:?} {smode:?}): got {p:?}"
            );
            assert!(
                p.r <= c150.r + 1e-5 && p.g >= c150.g - 1e-5 && p.b >= c150.b - 1e-5,
                "late-stage mixing must converge or stay settled toward pure cyan (never run away) ({mix:?} {smode:?}, c150={c150:?} c200={p:?})"
            );
        }
    }
}
