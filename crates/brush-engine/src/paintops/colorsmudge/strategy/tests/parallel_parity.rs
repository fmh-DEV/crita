#[cfg(all(test, feature = "parallel"))]
mod parallel_parity_tests {
    use super::*;
    use crate::surface::Image;

    /// Wraps `Image` with `rows`/`rows_mut` left as default `None` so every
    /// dab runs the exact serial fallback (non-contiguous surface path).
    pub(super) struct SerialSurface(pub Image);

    impl Surface for SerialSurface {
        fn width(&self) -> usize {
            self.0.width
        }
        fn height(&self) -> usize {
            self.0.height
        }
        fn get(&self, x: usize, y: usize) -> Rgba {
            self.0.get(x, y)
        }
        fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
            self.0.set_pixel(x, y, c);
        }
    }

    fn copy_image(src: &Image) -> Image {
        let mut out = Image::new(src.width, src.height, Rgba::TRANSPARENT);
        out.data.copy_from_slice(&src.data);
        out
    }

    fn noisy_canvas(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let hsh = ((x * 73856093) ^ (y * 19349663)) as u32;
                let r = (hsh % 256) as f32 / 255.0;
                let g = ((hsh >> 8) % 256) as f32 / 255.0;
                let b = ((hsh >> 16) % 256) as f32 / 255.0;
                let a = match hsh % 7 {
                    0 => 0.0,
                    1 => 0.35,
                    _ => 0.4 + 0.6 * ((hsh >> 24) as f32 / 255.0),
                };
                img.data[y * w + x] = Rgba { r, g, b, a };
            }
        }
        img
    }

    fn run_stroke<S: Surface>(
        surface: &mut S,
        params: &ColorSmudgeParams,
        base: &PixelBrushParams,
        points: &[(f32, f32)],
    ) -> Vec<Rgba> {
        let mut metrics = StrokeMetrics::new(42);
        let mut last_pos = None;
        let mut dab_index = 0u32;
        let mut mask_buf = Vec::new();
        let mut blend_buf = Vec::new();
        let mut eff_buf = Vec::new();
        let mut tex_offset = None;
        for &(x, y) in points {
            let pen = crate::PenSample::mouse(x, y);
            let input = metrics.register_dab(&pen);
            let mut ctx = SmudgeDabCtx {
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
            paint_krita_dab(params, surface, &mut last_pos, x, y, 1.0, &mut ctx);
        }
        surface_rows(surface)
    }

    fn surface_rows(s: &dyn Surface) -> Vec<Rgba> {
        let (w, h) = (s.width(), s.height());
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                out.push(s.get(x, y));
            }
        }
        out
    }

    fn assert_pixels_bits_eq(got: &[Rgba], want: &[Rgba], label: &str) {
        assert_eq!(got.len(), want.len(), "{label}: length mismatch");
        for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
            assert!(
                g.r.to_bits() == w.r.to_bits()
                    && g.g.to_bits() == w.g.to_bits()
                    && g.b.to_bits() == w.b.to_bits()
                    && g.a.to_bits() == w.a.to_bits(),
                "{label}: pixel {i} bit mismatch: got ({}, {}, {}, {}) want ({}, {}, {}, {})",
                g.r,
                g.g,
                g.b,
                g.a,
                w.r,
                w.g,
                w.b,
                w.a
            );
        }
    }

    fn check_combo(params: &ColorSmudgeParams, comp_op: BrushCompositeOp, noisy: bool) {
        let (w, h) = (280usize, 260usize);
        let canvas = if noisy {
            noisy_canvas(w, h)
        } else {
            Image::new(w, h, Rgba::rgb(0.92, 0.91, 0.9))
        };
        let mut b = PixelBrushParams {
            size: 240.0,
            opacity: 1.0,
            composite_op: comp_op,
            ..PixelBrushParams::default()
        };
        b.size_option.is_checked = false;
        let points = [
            (8.0, 10.0),
            (34.0, 24.0),
            (w as f32 - 12.0, 16.0),
            (w as f32 - 20.0, h as f32 - 18.0),
        ];

        let ser_canvas = copy_image(&canvas);
        let mut par_img = canvas;
        let got = run_stroke(&mut par_img, params, &b, &points);
        let mut ser_surface = SerialSurface(ser_canvas);
        let want = run_stroke(&mut ser_surface, params, &b, &points);
        assert_pixels_bits_eq(
            &got,
            &want,
            &format!(
                "noisy={noisy} mode={:?} mix={:?} new={} sr_op={} smear_alpha={} cr={} op={comp_op:?}",
                params.mode, params.color_mix_mode, params.use_new_engine, params.smudge_rate, params.smear_alpha, params.color_rate
            ),
        );
    }

    #[test]
    fn parallel_rows_match_serial_fallback_bit_exact_full_matrix() {
        // Sanity: Image exposes contiguous rows, SerialSurface opts out.
        let mut probe = Image::new(16, 16, Rgba::rgb(0.5, 0.5, 0.5));
        assert!(probe.rows(1, 5).is_some());
        assert!(probe.rows_mut(1, 5).is_some());
        assert!(probe.rows(5, 5).is_none());

        let mut count = 0usize;
        for mode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
            for mix_mode in [ColorMixMode::Spectral, ColorMixMode::Pbm] {
                for use_new_engine in [false, true] {
                    for smear_alpha in [false, true] {
                        for color_rate in [0.0, 0.5] {
                            for comp_op in [BrushCompositeOp::Normal, BrushCompositeOp::Erase] {
                                let params = ColorSmudgeParams {
                                    krita_engine: true,
                                    mode,
                                    color_mix_mode: mix_mode,
                                    use_new_engine,
                                    smear_alpha,
                                    smudge_rate: 0.65,
                                    color_rate,
                                    smudge_radius: 0.4,
                                    color: Rgba::rgb(0.12, 0.28, 0.9),
                                    ..ColorSmudgeParams::default()
                                };
                                // Noisy canvas + clipped dab edges for every combination.
                                check_combo(&params, comp_op, true);
                                count += 1;
                                // Flat canvas across the same parameter space (subset
                                // balancing runtime: every other combination).
                                if count.is_multiple_of(4) {
                                    check_combo(&params, comp_op, false);
                                }
                            }
                        }
                    }
                }
            }
        }
        // Also verify ColorMixMode::None stays exact with cached/parallel plumbing.
        for mode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
            for use_new_engine in [false, true] {
                for comp_op in [BrushCompositeOp::Normal, BrushCompositeOp::Erase] {
                    let params = ColorSmudgeParams {
                        krita_engine: true,
                        mode,
                        color_mix_mode: ColorMixMode::None,
                        use_new_engine,
                        smudge_rate: 0.7,
                        color_rate: 0.5,
                        color: Rgba::rgb(0.9, 0.2, 0.1),
                        ..ColorSmudgeParams::default()
                    };
                    check_combo(&params, comp_op, true);
                    check_combo(&params, comp_op, false);
                }
            }
        }
    }
    fn assert_images_bits_eq(a: &Image, b: &Image, label: &str) {
        assert_eq!((a.width, a.height), (b.width, b.height), "{label}: dims");
        assert_pixels_bits_eq(&a.data, &b.data, label);
    }

    fn run_stamp_surf<S: ?Sized + Surface>(
        surface: &mut S,
        params: &ColorSmudgeParams,
        base: &PixelBrushParams,
        overlay: &mut Option<Image>,
        points: &[(f32, f32)],
    ) {
        let mut metrics = StrokeMetrics::new(7);
        let mut last_pos = None;
        let mut dab_index = 0u32;
        let mut mask_buf = Vec::new();
        let mut blend_buf = Vec::new();
        let mut eff_buf = Vec::new();
        let mut tex_offset = None;
        let mut ov_dev = overlay.take().map(OverlayDevice::Dense);
        for &(x, y) in points {
            let pen = crate::PenSample::mouse(x, y);
            let input = metrics.register_dab(&pen);
            let mut ctx = SmudgeDabCtx {
                base: Some(base),
                curves: None,
                input,
                metrics: &mut metrics,
                dab_index: &mut dab_index,
                mask_buf: &mut mask_buf,
                blend_buf: &mut blend_buf,
                eff_buf: &mut eff_buf,
                tex_offset: &mut tex_offset,
                overlay_buf: ov_dev.as_mut(),
            };
            paint_stamp_dab(params, surface, x, y, 1.0, &mut ctx, &mut last_pos);
        }
        *overlay = ov_dev.map(|d| match d {
            OverlayDevice::Dense(img) => img,
            _ => unreachable!(),
        });
    }

    fn make_stamp_params_base(
        app: crate::tip::BrushApplication,
        gradient: Option<crate::color::ColorGradient>,
    ) -> (ColorSmudgeParams, PixelBrushParams) {
        use crate::tip::{GrayTile, RgbaTile, SampledTip, TipKind};
        use std::sync::Arc;
        let (tw, th) = (128u32, 128u32);
        let mut rgba = Vec::with_capacity((tw * th * 4) as usize);
        for y in 0..th {
            for x in 0..tw {
                let r = ((x * 255) / (tw - 1)) as u8;
                let g = ((y * 255) / (th - 1)) as u8;
                let b = (((x + y) * 255) / (tw + th - 2)) as u8;
                let a = (180 + (x % 76)) as u8;
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(tw, th, |x, y| 0.25 + 0.75 * ((x + y) % 17) as f32 / 16.0),
            color_bitmap: Some(RgbaTile {
                width: tw,
                height: th,
                data: Arc::from(rgba),
            }),
            kind: TipKind::Image,
            application: app,
            auto_midpoint: false,
            midpoint: 120,
            ..SampledTip::default()
        };
        let base = PixelBrushParams {
            size: 230.0,
            opacity: 0.95,
            brush_type: BrushType::Predefined,
            sampled,
            gradient,
            ..PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.55,
            color_rate: 0.7,
            smudge_radius: 0.8,
            opacity: 1.0,
            color: Rgba::rgb(0.95, 0.35, 0.08),
            ..ColorSmudgeParams::default()
        };
        (params, base)
    }

    #[test]
    fn parallel_stamp_pipeline_bit_exact_serial_vs_parallel() {
        let (w, h) = (360usize, 340usize);
        let canvas = noisy_canvas(w, h);
        let points = [
            (12.0, 10.0),
            (45.0, 22.0),
            (348.0, 18.0),
            (338.0, 325.0),
            (170.0, 165.0),
        ];
        let grad_a = crate::color::ColorGradient::two_stop(
            Rgba {
                r: 0.1,
                g: 0.2,
                b: 0.8,
                a: 0.6,
            },
            Rgba {
                r: 0.95,
                g: 0.85,
                b: 0.1,
                a: 1.0,
            },
        );
        let cases = [
            (crate::tip::BrushApplication::ColorImage, None),
            (crate::tip::BrushApplication::GradientMap, Some(grad_a)),
            (crate::tip::BrushApplication::GradientMap, None),
        ];
        let mut checked = 0usize;
        for (app, grad) in cases {
            let (p_tmpl, base) = make_stamp_params_base(app, grad);
            for mode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
                for mix_mode in [
                    ColorMixMode::None,
                    ColorMixMode::Pbm,
                    ColorMixMode::Spectral,
                ] {
                    for color_rate in [0.0, 0.7] {
                        for overlay_mode in [false, true] {
                            let mut params = p_tmpl;
                            params.mode = mode;
                            params.color_mix_mode = mix_mode;
                            params.color_rate = color_rate;
                            params.overlay_mode = overlay_mode;

                            let mut par_img = copy_image(&canvas);
                            let mut ser_surf = SerialSurface(copy_image(&canvas));
                            let mut par_ov = if overlay_mode {
                                Some(noisy_canvas(w, h))
                            } else {
                                None
                            };
                            let mut ser_ov = par_ov.as_ref().map(copy_image);

                            run_stamp_surf(&mut par_img, &params, &base, &mut par_ov, &points);
                            run_stamp_surf(&mut ser_surf, &params, &base, &mut ser_ov, &points);

                            let label = format!(
                                "stamp app={app:?} mode={mode:?} mix={mix_mode:?} cr={color_rate} ov={overlay_mode}"
                            );
                            let ser_img = ser_surf.0;
                            assert_images_bits_eq(&par_img, &ser_img, &label);
                            if let (Some(po), Some(so)) = (par_ov, ser_ov) {
                                assert_images_bits_eq(&po, &so, &format!("{label} overlay"));
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 72);
    }

    #[test]
    fn parallel_overlay_step3_blit_and_mask_bit_exact() {
        // Direct step3_blit serial vs parallel on Image targets.
        let (w, h) = (340usize, 320usize);
        let mut row_params = DabRowParams {
            mw: 240,
            sw: w as i32,
            sh: h as i32,
            dst_left: -7,
            dst_top: -5,
            src_left: -12,
            src_top: -9,
            erasing: false,
            cr_on: true,
            mode: SmudgeMode::Smearing,
            mix_mode: ColorMixMode::Spectral,
            color: Rgba::rgb(0.2, 0.6, 0.9),
            dulling_avg: Some(Rgba::rgb(0.7, 0.3, 0.2)),
            rates: compute_rates(
                &ColorSmudgeParams {
                    krita_engine: true,
                    use_new_engine: true,
                    smudge_rate: 0.6,
                    color_rate: 0.5,
                    ..ColorSmudgeParams::default()
                },
                0.9,
                0.6,
                0.5,
            ),
            color_spec: None,
            dull_spec: None,
        };
        let mut b0 = vec![Rgba::TRANSPARENT; row_params.mw * 260];
        let mut e0 = vec![0.0f32; row_params.mw * 260];
        for (i, px) in b0.iter_mut().enumerate() {
            let hsh = (i as u32).wrapping_mul(2654435761);
            *px = Rgba {
                r: (hsh & 255) as f32 / 255.0,
                g: ((hsh >> 8) & 255) as f32 / 255.0,
                b: ((hsh >> 16) & 255) as f32 / 255.0,
                a: ((hsh >> 24) & 255) as f32 / 255.0,
            };
            e0[i] = ((i * 37 % 101) as f32) / 100.0;
        }
        for mix_mode in [
            ColorMixMode::None,
            ColorMixMode::Pbm,
            ColorMixMode::Spectral,
        ] {
            for final_copy in [false, true] {
                row_params.mix_mode = mix_mode;
                let mut rp = row_params;
                rp.rates.final_copy = final_copy;
                let mut t_ser = noisy_canvas(w, h);
                let mut t_par = copy_image(&t_ser);
                step3_blit(
                    &mut t_ser,
                    &rp,
                    Some(BrushCompositeOp::Normal),
                    &b0,
                    &e0,
                    260,
                    false,
                );
                step3_blit(
                    &mut t_par,
                    &rp,
                    Some(BrushCompositeOp::Normal),
                    &b0,
                    &e0,
                    260,
                    true,
                );
                assert_images_bits_eq(&t_ser, &t_par, "step3_blit serial vs parallel");
            }
        }

        // OverlayMode Mask stroke with overlay mirror + projection reads.
        let mut canvas = noisy_canvas(w, h);
        let mut ser = SerialSurface(copy_image(&canvas));
        for mix_mode in [
            ColorMixMode::None,
            ColorMixMode::Pbm,
            ColorMixMode::Spectral,
        ] {
            for mode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
                let params = ColorSmudgeParams {
                    krita_engine: true,
                    use_new_engine: true,
                    mode,
                    color_mix_mode: mix_mode,
                    overlay_mode: true,
                    smudge_rate: 0.65,
                    color_rate: 0.45,
                    smudge_radius: 0.5,
                    color: Rgba::rgb(0.8, 0.2, 0.3),
                    ..ColorSmudgeParams::default()
                };
                canvas = noisy_canvas(w, h);
                ser.0 = copy_image(&canvas);
                let mut par_ov = Some(noisy_canvas(w, h));
                let mut ser_ov = par_ov.as_ref().map(copy_image);
                let mut par_ovd = par_ov.take().map(OverlayDevice::Dense);
                let mut ser_ovd = ser_ov.take().map(OverlayDevice::Dense);
                let mut par_b = copy_image(&canvas);

                let pts = [(8.0, 12.0), (60.0, 30.0), (320.0, 40.0), (300.0, 290.0)];
                // Run via concrete types to exercise Image rows vs SerialSurface fallback.
                {
                    let mut metrics = StrokeMetrics::new(3);
                    let mut last_pos = None;
                    let mut dab_index = 0u32;
                    let mut mask_buf = Vec::new();
                    let mut blend_buf = Vec::new();
                    let mut eff_buf = Vec::new();
                    let mut tex_offset = None;
                    for &(x, y) in &pts {
                        let input = metrics.register_dab(&crate::PenSample::mouse(x, y));
                        let mut ctx = SmudgeDabCtx {
                            base: None,
                            curves: None,
                            input,
                            metrics: &mut metrics,
                            dab_index: &mut dab_index,
                            mask_buf: &mut mask_buf,
                            blend_buf: &mut blend_buf,
                            eff_buf: &mut eff_buf,
                            tex_offset: &mut tex_offset,
                            overlay_buf: par_ovd.as_mut(),
                        };
                        paint_krita_dab(&params, &mut par_b, &mut last_pos, x, y, 1.0, &mut ctx);
                    }
                }
                {
                    let mut metrics = StrokeMetrics::new(3);
                    let mut last_pos = None;
                    let mut dab_index = 0u32;
                    let mut mask_buf = Vec::new();
                    let mut blend_buf = Vec::new();
                    let mut eff_buf = Vec::new();
                    let mut tex_offset = None;
                    for &(x, y) in &pts {
                        let input = metrics.register_dab(&crate::PenSample::mouse(x, y));
                        let mut ctx = SmudgeDabCtx {
                            base: None,
                            curves: None,
                            input,
                            metrics: &mut metrics,
                            dab_index: &mut dab_index,
                            mask_buf: &mut mask_buf,
                            blend_buf: &mut blend_buf,
                            eff_buf: &mut eff_buf,
                            tex_offset: &mut tex_offset,
                            overlay_buf: ser_ovd.as_mut(),
                        };
                        paint_krita_dab(&params, &mut ser, &mut last_pos, x, y, 1.0, &mut ctx);
                    }
                }
                let par_ov = par_ovd.map(|d| match d {
                    OverlayDevice::Dense(img) => img,
                    _ => unreachable!(),
                });
                let ser_ov = ser_ovd.map(|d| match d {
                    OverlayDevice::Dense(img) => img,
                    _ => unreachable!(),
                });
                assert_images_bits_eq(&par_b, &ser.0, "overlay mask surface");
                assert_images_bits_eq(
                    par_ov.as_ref().unwrap(),
                    ser_ov.as_ref().unwrap(),
                    "overlay mask mirror",
                );
            }
        }
    }
    fn make_light_brush_for_par(
        mix_mode: ColorMixMode,
        mode: SmudgeMode,
        pt_mode: PaintThicknessMode,
        color_rate: f32,
    ) -> crate::paintops::ColorSmudgeBrush {
        use crate::tip::{GrayTile, RgbaTile, SampledTip, TipKind};
        use std::sync::Arc;
        let (tw, th) = (64u32, 64u32);
        let mut bytes = Vec::with_capacity((tw * th * 4) as usize);
        for y in 0..th {
            for x in 0..tw {
                let g = ((x * 200 + y * 55) % 256) as u8;
                bytes.extend_from_slice(&[g, g, g, 230]);
            }
        }
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(tw, th, |x, y| {
                0.35 + 0.65 * ((x * 3 + y) % 13) as f32 / 12.0
            }),
            color_bitmap: Some(RgbaTile {
                width: tw,
                height: th,
                data: Arc::from(bytes),
            }),
            kind: TipKind::Image,
            application: crate::tip::BrushApplication::LightnessMap,
            auto_midpoint: false,
            midpoint: 127,
            ..SampledTip::default()
        };
        let mut base = PixelBrushParams {
            size: 230.0,
            spacing: 0.2,
            opacity: 0.95,
            brush_type: BrushType::Predefined,
            sampled,
            ..PixelBrushParams::default()
        };
        base.size_option.is_checked = false;
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode,
            color_mix_mode: mix_mode,
            smear_alpha: true,
            smudge_rate: 0.6,
            color_rate,
            smudge_radius: 0.7,
            opacity: 1.0,
            color: Rgba::rgb(0.15, 0.65, 0.3),
            paint_thickness: 0.85,
            paint_thickness_mode: pt_mode,
            ..ColorSmudgeParams::default()
        };
        crate::paintops::ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    fn assert_sparse_tiles_bits_eq(a: &SparseTileSurface, b: &SparseTileSurface, label: &str) {
        assert_eq!(a.w, b.w, "{label}: w");
        assert_eq!(a.h, b.h, "{label}: h");
        assert_eq!(
            a.tiles.keys().collect::<Vec<_>>(),
            b.tiles.keys().collect::<Vec<_>>(),
            "{label}: tile key sets differ (allocated={} vs {})",
            a.tiles.len(),
            b.tiles.len()
        );
        for (k, ta) in &a.tiles {
            let tb = &b.tiles[k];
            for (i, (pa, pb)) in ta.iter().zip(tb.iter()).enumerate() {
                assert!(
                    pa.r.to_bits() == pb.r.to_bits()
                        && pa.g.to_bits() == pb.g.to_bits()
                        && pa.b.to_bits() == pb.b.to_bits()
                        && pa.a.to_bits() == pb.a.to_bits(),
                    "{label}: tile {k:?} px {i} bit mismatch"
                );
            }
        }
    }

    #[test]
    fn parallel_lightness_map_pipeline_bit_exact_serial_vs_parallel() {
        let (w, h) = (360usize, 340usize);
        let canvas = noisy_canvas(w, h);
        let points = [
            (10.0, 12.0),
            (45.0, 30.0),
            (345.0, 22.0),
            (335.0, 325.0),
            (180.0, 170.0),
        ];
        let mut checked = 0usize;
        for mix_mode in [
            ColorMixMode::None,
            ColorMixMode::Pbm,
            ColorMixMode::Spectral,
        ] {
            for mode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
                for color_rate in [0.0, 0.7] {
                    for pt_mode in [PaintThicknessMode::Overlay, PaintThicknessMode::Overwrite] {
                        let mut b_par =
                            make_light_brush_for_par(mix_mode, mode, pt_mode, color_rate);
                        let mut b_ser =
                            make_light_brush_for_par(mix_mode, mode, pt_mode, color_rate);
                        let mut par_img = copy_image(&canvas);
                        let mut ser_surf = SerialSurface(copy_image(&canvas));
                        for &(x, y) in &points {
                            b_par.dab(&mut par_img, x, y, 1.0);
                            b_ser.dab(&mut ser_surf, x, y, 1.0);
                        }
                        let label = format!(
                            "lightness mix={mix_mode:?} mode={mode:?} cr={color_rate} pt={pt_mode:?}"
                        );
                        assert_images_bits_eq(&par_img, &ser_surf.0, &label);
                        assert_sparse_tiles_bits_eq(
                            &b_par.state.heightmap_buf,
                            &b_ser.state.heightmap_buf,
                            &format!("{label} heightmap"),
                        );
                        assert_sparse_tiles_bits_eq(
                            &b_par.state.color_only_buf,
                            &b_ser.state.color_only_buf,
                            &format!("{label} color_only"),
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 24);
    }
}
