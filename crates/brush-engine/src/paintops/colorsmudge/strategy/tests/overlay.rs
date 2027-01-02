#[cfg(test)]
mod overlay_mode_tests {
    use super::super::super::{ColorSmudgeBrush, ColorSmudgeParams, SmudgeMode};
    use super::*;
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Image;
    use std::sync::Arc;

    fn copy_check(p: ColorSmudgeParams) -> ColorSmudgeParams {
        let moved = p;
        let _ = p; // ColorSmudgeParams remains `Copy` with `overlay_mode: bool`.
        moved
    }

    fn make_cs_brush(
        app: BrushApplication,
        new_engine: bool,
        mode: SmudgeMode,
        sr: f32,
        cr: f32,
        overlay_mode: bool,
        proj: Option<Image>,
    ) -> ColorSmudgeBrush {
        let w = 32u32;
        let h = 32u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[200, 30, 40, 255]);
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
        let base = crate::paintops::PixelBrushParams {
            size: 40.0,
            spacing: 0.25,
            opacity: 1.0,
            color: Rgba::rgb(0.05, 0.2, 0.95),
            brush_type: BrushType::Predefined,
            sampled,
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = copy_check(ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: new_engine,
            mode,
            smear_alpha: true,
            smudge_rate: sr,
            max_smudge_rate: sr,
            color_rate: cr,
            opacity: 1.0,
            overlay_mode,
            ..ColorSmudgeParams::default()
        });
        let b = ColorSmudgeBrush::new(params).with_base(Box::new(base));
        match proj {
            Some(img) => b.with_overlay_source(img),
            None => b,
        }
    }

    /// Transparent active layer over an opaque red bottom layer; initial
    /// projection = bottom layer pixels. Stroke moves right by 4 dabs.
    fn run_stroke(
        app: BrushApplication,
        new_engine: bool,
        mode: SmudgeMode,
        overlay: bool,
        attach_proj_even_if_off: bool,
    ) -> Image {
        let (w, h) = (200usize, 200usize);
        let mut top = Image::new(w, h, Rgba::TRANSPARENT);
        let bottom = Image::new(w, h, Rgba::rgb(0.85, 0.12, 0.08));
        let mut proj = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                proj.set_pixel(x, y, bottom.get(x, y));
            }
        }
        let proj_arg = if overlay || attach_proj_even_if_off {
            Some(proj)
        } else {
            None
        };
        let mut b = make_cs_brush(app, new_engine, mode, 0.8, 0.0, overlay, proj_arg);
        for x in [70.0, 86.0, 102.0, 118.0] {
            b.dab(&mut top, x, 100.0, 1.0);
        }
        top
    }

    #[test]
    fn smearing_overlay_drags_bottom_color_into_transparent_top_layer() {
        for new_engine in [true, false] {
            let off = run_stroke(
                BrushApplication::AlphaMask,
                new_engine,
                SmudgeMode::Smearing,
                false,
                false,
            );
            let off_with_src = run_stroke(
                BrushApplication::AlphaMask,
                new_engine,
                SmudgeMode::Smearing,
                false,
                true,
            );
            assert_eq!(
                off.data, off_with_src.data,
                "overlay_mode=false must ignore overlay_source"
            );
            assert!(
                off.data.iter().all(|p| p.a <= 1e-6),
                "with MergedPaint=false and color_rate=0 nothing smears off an empty layer"
            );

            let on = run_stroke(
                BrushApplication::AlphaMask,
                new_engine,
                SmudgeMode::Smearing,
                true,
                false,
            );
            let dragged: Vec<&Rgba> = on.data.iter().filter(|p| p.a > 0.05).collect();
            assert!(
                !dragged.is_empty(),
                "MergedPaint=true smears lower-layer ink onto top layer"
            );
            assert!(
                dragged.iter().any(|p| p.r > 0.5 && p.r > p.b * 2.0),
                "dragged pixels carry bottom-layer red, got e.g. {:?}",
                dragged.first()
            );
        }
    }

    #[test]
    fn dulling_overlay_samples_dulling_color_from_projection() {
        for new_engine in [true, false] {
            let off = run_stroke(
                BrushApplication::AlphaMask,
                new_engine,
                SmudgeMode::Dulling,
                false,
                false,
            );
            assert!(
                off.data.iter().all(|p| p.a <= 1e-6),
                "Legacy/New Mask dulling off smears layer only"
            );
            let on = run_stroke(
                BrushApplication::AlphaMask,
                new_engine,
                SmudgeMode::Dulling,
                true,
                false,
            );
            assert!(
                on.data.iter().any(|p| p.a > 0.05 && p.r > 0.4 && p.r > p.b * 2.0),
                "Dulling MergedPaint=true samples bottom color from projection (new_engine={new_engine})"
            );
        }
    }

    #[test]
    fn stamp_smearing_overlay_reads_projection_source() {
        let off = run_stroke(
            BrushApplication::ColorImage,
            true,
            SmudgeMode::Smearing,
            false,
            false,
        );
        assert!(off.data.iter().all(|p| p.a <= 1e-6));
        let on = run_stroke(
            BrushApplication::ColorImage,
            true,
            SmudgeMode::Smearing,
            true,
            false,
        );
        assert!(
            on.data.iter().any(|p| p.a > 0.05 && p.r > 0.4),
            "StrategyStamp (WithOverlay) MergedPaint=true smears from projection"
        );
    }

    #[test]
    fn lightness_strategy_ignores_overlay_mode_like_krita() {
        let app = BrushApplication::LightnessMap;
        let (w, h) = (200usize, 200usize);
        let mut a = Image::new(w, h, Rgba::rgb(0.5, 0.55, 0.6));
        let mut b_img = Image::new(w, h, Rgba::rgb(0.5, 0.55, 0.6));
        // Non-uniform grey stroke so Lightness smearing has something to move.
        for y in 70..130 {
            for x in 40..100 {
                let c = Rgba::rgb(0.9, 0.9, 0.9);
                a.set_pixel(x, y, c);
                b_img.set_pixel(x, y, c);
            }
        }
        let proj = Image::new(w, h, Rgba::rgb(0.95, 0.1, 0.1));
        let mut b_off = make_cs_brush(app, true, SmudgeMode::Smearing, 0.7, 0.4, false, None);
        let mut b_on = make_cs_brush(app, true, SmudgeMode::Smearing, 0.7, 0.4, true, Some(proj));
        for x in [120.0, 130.0, 140.0] {
            b_off.dab(&mut a, x, 100.0, 1.0);
            b_on.dab(&mut b_img, x, 100.0, 1.0);
        }
        assert_eq!(
            a.data, b_img.data,
            "StrategyLightness does not receive useOverlayMode in Krita"
        );
        let _ = copy_check(ColorSmudgeParams::default());
    }
}

#[cfg(test)]
mod lazy_overlay_provider_tests {
    use super::*;
    use crate::paintops::colorsmudge::{ColorSmudgeBrush, OverlayProjectionProvider, SmudgeMode};
    use crate::paintops::{PaintOp, PixelBrushParams};
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::{PenSample, Stabilization};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn copy_img(src: &Image) -> Image {
        Image {
            width: src.width,
            height: src.height,
            data: src.data.clone(),
        }
    }

    fn rich_proj(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 37 + y * 11) % 255) as f32 / 255.0;
                let g = ((x * 17 + y * 31) % 255) as f32 / 255.0;
                let b = ((x * 53 + y * 7) % 255) as f32 / 255.0;
                img.data[y * w + x] = Rgba {
                    r: 0.15 + 0.8 * r,
                    g: 0.1 + 0.7 * g,
                    b: 0.2 + 0.6 * b,
                    a: 0.75 + 0.25 * r,
                };
            }
        }
        img
    }

    type OriginMap = Arc<Mutex<BTreeMap<(usize, usize), usize>>>;

    struct SliceProvider {
        img: Arc<Image>,
        calls: Option<Arc<AtomicUsize>>,
        origins: Option<OriginMap>,
    }

    impl OverlayProjectionProvider for SliceProvider {
        fn width(&self) -> usize {
            self.img.width
        }
        fn height(&self) -> usize {
            self.img.height
        }
        fn render_rect(&self, x0: usize, y0: usize, x1: usize, y1: usize, dst: &mut [Rgba]) {
            assert_eq!(dst.len(), (x1 - x0) * (y1 - y0));
            if let Some(c) = &self.calls {
                c.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(orig) = &self.origins {
                let mut map = orig.lock().unwrap();
                *map.entry((x0, y0)).or_insert(0) += 1;
            }
            let iw = self.img.width;
            for y in y0..y1 {
                let dst_row = &mut dst[(y - y0) * (x1 - x0)..(y - y0 + 1) * (x1 - x0)];
                dst_row.copy_from_slice(&self.img.data[y * iw + x0..y * iw + x1]);
            }
        }
    }

    fn assert_bits_eq(a: &Image, b: &Image, label: &str) {
        assert_eq!((a.width, a.height), (b.width, b.height), "{label} dims");
        for (i, (p, q)) in a.data.iter().zip(&b.data).enumerate() {
            assert!(
                p.r.to_bits() == q.r.to_bits()
                    && p.g.to_bits() == q.g.to_bits()
                    && p.b.to_bits() == q.b.to_bits()
                    && p.a.to_bits() == q.a.to_bits(),
                "{label}: pixel {i} differs {p:?} vs {q:?}"
            );
        }
    }

    fn run_lines(op: &mut dyn PaintOp, surface: &mut Image, pts: &[(f32, f32)]) {
        for (i, &(x, y)) in pts.iter().enumerate() {
            let pen = PenSample {
                pressure: 0.85,
                ..PenSample::mouse(x, y)
            };
            if i == 0 {
                op.reset_stroke();
            }
            let _ = i;
            op.line_to(surface, &pen);
        }
    }

    fn stamp_base_and_params() -> (ColorSmudgeParams, Box<PixelBrushParams>) {
        let (tw, th) = (96u32, 96u32);
        let mut rgba = Vec::with_capacity((tw * th * 4) as usize);
        for y in 0..th {
            for x in 0..tw {
                rgba.extend_from_slice(&[
                    ((x * 255) / (tw - 1)) as u8,
                    ((y * 255) / (th - 1)) as u8,
                    180,
                    (170 + (x % 80)) as u8,
                ]);
            }
        }
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(tw, th, |x, y| {
                0.3 + 0.7 * ((x * 3 + y * 5) % 23) as f32 / 22.0
            }),
            color_bitmap: Some(RgbaTile {
                width: tw,
                height: th,
                data: Arc::from(rgba),
            }),
            kind: TipKind::Image,
            application: BrushApplication::ColorImage,
            auto_midpoint: false,
            midpoint: 120,
            ..SampledTip::default()
        };
        let base = PixelBrushParams {
            size: 170.0,
            opacity: 0.95,
            brush_type: crate::BrushType::Predefined,
            sampled,
            ..PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.6,
            color_rate: 0.5,
            smudge_radius: 0.8,
            opacity: 1.0,
            color: Rgba::rgb(0.9, 0.3, 0.1),
            color_mix_mode: crate::ColorMixMode::Spectral,
            overlay_mode: true,
            ..ColorSmudgeParams::default()
        };
        (params, Box::new(base))
    }

    #[test]
    fn lazy_provider_matches_dense_overlay_bit_exact_mask_dulling_stamp() {
        let (w, h) = (512usize, 640usize);
        let proj = rich_proj(w, h);
        let mut initial_layer = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                initial_layer.data[y * w + x] = Rgba {
                    r: 0.3,
                    g: 0.3,
                    b: 0.35,
                    a: 0.4,
                };
            }
        }
        let pts: Vec<(f32, f32)> = (0..10)
            .map(|i| (180.0 + i as f32 * 16.0, 200.0 + i as f32 * 18.0))
            .collect();

        for (new_engine, mode, rad) in [
            (true, SmudgeMode::Smearing, 1.0),
            (false, SmudgeMode::Smearing, 1.0),
            (true, SmudgeMode::Dulling, 0.8),
            (false, SmudgeMode::Dulling, 2.5),
            (true, SmudgeMode::Dulling, 0.5),
        ] {
            for mix in [crate::ColorMixMode::Spectral, crate::ColorMixMode::Pbm] {
                let params = ColorSmudgeParams {
                    krita_engine: true,
                    use_new_engine: new_engine,
                    mode,
                    smear_alpha: true,
                    smudge_rate: 0.75,
                    color_rate: 0.4,
                    smudge_radius: rad,
                    opacity: 1.0,
                    color: Rgba::rgb(0.85, 0.25, 0.15),
                    color_mix_mode: mix,
                    overlay_mode: true,
                    ..ColorSmudgeParams::default()
                };
                let mut pb = PixelBrushParams {
                    size: 180.0,
                    opacity: 1.0,
                    spacing: 0.25,
                    color: params.color,
                    color_mix_mode: mix,
                    ..PixelBrushParams::default()
                };
                pb.stabilization = Stabilization::off();

                let mut op_dense = ColorSmudgeBrush::new(params)
                    .with_base(Box::new(pb.clone()))
                    .with_overlay_source(copy_img(&proj));
                let mut op_lazy = ColorSmudgeBrush::new(params)
                    .with_base(Box::new(pb))
                    .with_overlay_provider(Arc::new(SliceProvider {
                        img: Arc::new(copy_img(&proj)),
                        calls: None,
                        origins: None,
                    }));

                let mut c_dense = copy_img(&initial_layer);
                let mut c_lazy = copy_img(&initial_layer);
                run_lines(&mut op_dense, &mut c_dense, &pts);
                run_lines(&mut op_lazy, &mut c_lazy, &pts);
                assert_bits_eq(
                    &c_lazy,
                    &c_dense,
                    &format!(
                        "dense vs lazy mask new={new_engine} mode={mode:?} rad={rad} mix={mix:?}"
                    ),
                );
                // Sanity: overlay projection actually smeared colour onto the layer.
                assert!(c_dense.data.iter().any(|p| p.a > 0.05 && p.r != 0.3));
            }
        }

        // Stamp (IMAGESTAMP) dense vs lazy.
        let (params, base) = stamp_base_and_params();
        let mut s_dense = ColorSmudgeBrush::new(params)
            .with_base(base.clone())
            .with_overlay_source(copy_img(&proj));
        let mut s_lazy = ColorSmudgeBrush::new(params)
            .with_base(base)
            .with_overlay_provider(Arc::new(SliceProvider {
                img: Arc::new(copy_img(&proj)),
                calls: None,
                origins: None,
            }));
        let spts: Vec<(f32, f32)> = (0..8)
            .map(|i| (170.0 + i as f32 * 20.0, 210.0 + i as f32 * 22.0))
            .collect();
        let mut sc_dense = copy_img(&initial_layer);
        let mut sc_lazy = copy_img(&initial_layer);
        run_lines(&mut s_dense, &mut sc_dense, &spts);
        run_lines(&mut s_lazy, &mut sc_lazy, &spts);
        assert_bits_eq(&sc_lazy, &sc_dense, "stamp dense vs lazy");
    }

    #[test]
    fn lazy_provider_renders_each_tile_once_and_only_over_stroke_area() {
        let (w, h) = (2000usize, 2000usize);
        let proj = rich_proj(w, h);
        let calls = Arc::new(AtomicUsize::new(0));
        let origins = Arc::new(Mutex::new(BTreeMap::new()));
        let provider = Arc::new(SliceProvider {
            img: Arc::new(proj),
            calls: Some(calls.clone()),
            origins: Some(origins.clone()),
        });
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.7,
            color_rate: 0.3,
            overlay_mode: true,
            color: Rgba::rgb(0.8, 0.2, 0.3),
            ..ColorSmudgeParams::default()
        };
        let mut brush = ColorSmudgeBrush::new(params)
            .with_base(Box::new(PixelBrushParams {
                size: 48.0,
                opacity: 1.0,
                spacing: 0.3,
                ..PixelBrushParams::default()
            }))
            .with_overlay_provider(provider);

        // ~200x200 cluster of overlapping dabs inside a 300x300 window on A4-size canvas.
        let mut surface = Image::new(w, h, Rgba::TRANSPARENT);
        for i in 0..12 {
            let x = 560.0 + (i % 4) as f32 * 25.0;
            let y = 560.0 + (i / 4) as f32 * 25.0;
            brush.dab(&mut surface, x, y, 1.0);
        }
        let tiles = brush.overlay_allocated_tiles();
        let total_calls = calls.load(Ordering::SeqCst);
        assert!(
            tiles > 0 && tiles <= 16,
            "expected <= 16 tiles, got {tiles}"
        );
        assert_eq!(total_calls, tiles, "each allocated tile rendered once");
        let map = origins.lock().unwrap();
        assert_eq!(map.len(), tiles);
        assert!(
            map.values().all(|&c| c == 1),
            "every 128 tile rendered <= 1 time"
        );

        // With overlay_mode = false, zero render_rect calls.
        let calls_off = Arc::new(AtomicUsize::new(0));
        let mut off_brush = ColorSmudgeBrush::new(ColorSmudgeParams {
            overlay_mode: false,
            ..params
        })
        .with_base(Box::new(PixelBrushParams {
            size: 48.0,
            ..PixelBrushParams::default()
        }))
        .with_overlay_provider(Arc::new(SliceProvider {
            img: Arc::new(rich_proj(w, h)),
            calls: Some(calls_off.clone()),
            origins: None,
        }));
        off_brush.dab(&mut surface, 600.0, 600.0, 1.0);
        assert_eq!(calls_off.load(Ordering::SeqCst), 0);
        assert_eq!(off_brush.overlay_allocated_tiles(), 0);
    }
    #[test]
    fn step3_blit_overlay_matches_dense_serial_and_parallel_across_tiles_and_edges() {
        let cases = [
            // mw, dst_left, dst_top: crosses four 128x128 tiles (0,0),(1,0),(0,1),(1,1)
            (200usize, 100i32, 110i32, 420usize, 420usize),
            // Partial right/bottom edge tiles on a non-128-multiple canvas
            (120usize, 180i32, 175i32, 260usize, 255usize),
        ];
        for (mw, dst_left, dst_top, w, h) in cases {
            let mh = mw;
            let params = ColorSmudgeParams {
                krita_engine: true,
                use_new_engine: true,
                mode: SmudgeMode::Smearing,
                color_mix_mode: crate::ColorMixMode::Spectral,
                smudge_rate: 0.7,
                color_rate: 0.4,
                color: Rgba::rgb(0.8, 0.2, 0.3),
                ..ColorSmudgeParams::default()
            };
            let rates = compute_rates(&params, 1.0, 0.7, 0.4);
            let rp = DabRowParams {
                mw,
                sw: w as i32,
                sh: h as i32,
                dst_left,
                dst_top,
                src_left: dst_left - 12,
                src_top: dst_top - 10,
                erasing: false,
                cr_on: true,
                mode: params.mode,
                mix_mode: params.color_mix_mode,
                color: params.color,
                dulling_avg: None,
                rates,
                color_spec: None,
                dull_spec: None,
            };
            let mut blend_buf = vec![Rgba::TRANSPARENT; mw * mh];
            let mut eff_buf = vec![0.0f32; mw * mh];
            for my in 0..mh {
                for mx in 0..mw {
                    blend_buf[my * mw + mx] = Rgba {
                        r: ((mx * 5 + my * 3) % 255) as f32 / 255.0,
                        g: ((mx * 7 + my * 11) % 255) as f32 / 255.0,
                        b: ((mx + my * 13) % 255) as f32 / 255.0,
                        a: 0.8,
                    };
                    eff_buf[my * mw + mx] = if (mx + my) % 5 == 0 {
                        0.0
                    } else {
                        ((mx * 3 + my * 7) % 100) as f32 / 100.0
                    };
                }
            }
            let base = rich_proj(w, h);
            let mk_lazy = || -> OverlayDevice {
                let mut d = OverlayDevice::from_provider(Arc::new(SliceProvider {
                    img: Arc::new(copy_img(&base)),
                    calls: None,
                    origins: None,
                }));
                d.ensure_rect(0, 0, w as i32, h as i32);
                d
            };

            for use_par in [false, true] {
                let mut lazy = mk_lazy();
                let alloc = lazy.allocated_tiles();
                assert!(alloc >= 2, "ensured lazy tiles resident before step3");
                step3_blit_overlay(&mut lazy, &rp, None, &blend_buf, &eff_buf, mh, use_par);
                let mut lazy_mul = mk_lazy();
                let mut dense_mul = OverlayDevice::Dense(copy_img(&base));
                step3_blit_overlay(
                    &mut lazy_mul,
                    &rp,
                    Some(BrushCompositeOp::Multiply),
                    &blend_buf,
                    &eff_buf,
                    mh,
                    use_par,
                );
                step3_blit(
                    &mut dense_mul,
                    &rp,
                    Some(BrushCompositeOp::Multiply),
                    &blend_buf,
                    &eff_buf,
                    mh,
                    use_par,
                );
                for y in 0..h {
                    for x in 0..w {
                        let a = lazy_mul.get(x, y);
                        let b = dense_mul.get(x, y);
                        assert!(
                            a.r.to_bits() == b.r.to_bits()
                                && a.g.to_bits() == b.g.to_bits()
                                && a.b.to_bits() == b.b.to_bits()
                                && a.a.to_bits() == b.a.to_bits(),
                            "Multiply overlay mirror mismatch at ({x},{y})"
                        );
                    }
                }
                // Also verify Lazy serial vs Lazy parallel bit-exact.
                let mut lazy_serial = mk_lazy();
                step3_blit_overlay(&mut lazy_serial, &rp, None, &blend_buf, &eff_buf, mh, false);
                let mut dense_par = OverlayDevice::Dense(copy_img(&base));
                step3_blit(&mut dense_par, &rp, None, &blend_buf, &eff_buf, mh, use_par);
                for y in 0..h {
                    for x in 0..w {
                        let a = lazy.get(x, y);
                        let b = dense_par.get(x, y);
                        assert!(
                            a.r.to_bits() == b.r.to_bits()
                                && a.g.to_bits() == b.g.to_bits()
                                && a.b.to_bits() == b.b.to_bits()
                                && a.a.to_bits() == b.a.to_bits(),
                            "step3_blit_overlay vs step3_blit mismatch at ({x},{y}) mw={mw} par={use_par}: {a:?} vs {b:?}"
                        );
                    }
                }
            }

            // OverlayReadCursor boundary transitions and OOB.
            let dev = mk_lazy();
            let mut cur = dev.read_cursor();
            for &(x, y) in &[
                (126usize, 126usize),
                (127, 127),
                (128, 127),
                (127, 128),
                (128, 128),
                (129, 128),
                (127, 129),
                (w - 1, h - 1),
                (0, 0),
            ] {
                let got = cur.get(x, y);
                let want = dev.get(x, y);
                assert_eq!(
                    (got.r.to_bits(), got.a.to_bits()),
                    (want.r.to_bits(), want.a.to_bits()),
                    "cursor mismatch at ({x},{y})"
                );
            }
            assert_eq!(cur.get(w, 10), Rgba::TRANSPARENT);
            assert_eq!(cur.get(10, h), Rgba::TRANSPARENT);
            assert_eq!(cur.get(usize::MAX, usize::MAX), Rgba::TRANSPARENT);
        }
    }
}
