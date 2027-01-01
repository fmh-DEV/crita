mod texture_tests {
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

mod texture_bitmap_tests {
    use super::super::super::*;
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

mod texture_lightness_tests {
    use super::super::super::*;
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

mod texture_options_tests {
    use super::super::super::*;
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
