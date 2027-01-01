mod precision_tests {
    use super::super::super::*;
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

mod colored_tip_tests {
    use super::super::super::*;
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

mod sampled_tip_dab_tests {
    use super::super::super::*;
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
