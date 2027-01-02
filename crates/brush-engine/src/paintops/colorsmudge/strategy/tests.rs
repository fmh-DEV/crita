//! Unit tests extracted from `strategy.rs` (mechanical move, unchanged bodies).

use super::lightness::*;
use super::*;

#[cfg(test)]
mod fusion_oracle_tests {
    use super::*;
    use crate::surface::Image;
    use crate::tip::{BrushApplication, GrayTile};

    fn reference_dab_three_pass<S: ?Sized + Surface>(
        params: &ColorSmudgeParams,
        surface: &mut S,
        last_pos: &mut Option<(f32, f32)>,
        x: f32,
        y: f32,
        pressure: f32,
        ctx: &mut SmudgeDabCtx<'_>,
    ) {
        let mut local_blend: Vec<Rgba> = Vec::new();
        // Resolve this dab's center/opacity/mask. With `base` the real brush tip and
        // the pixel dynamics are evaluated per dab (Krita: `paintAt` applies the
        // brush shape + paint-op options); without it the CS3d circular mask is
        // kept verbatim.
        let mut tex: Option<(&Texture, f32, (f32, f32))> = None;
        let (cx, cy, opacity, mask) = if let Some(b) = ctx.base {
            let dyn_ = dynamics(b, &ctx.input, &mut *ctx.metrics);
            let (cx, cy) = (x + dyn_.scatter.0, y + dyn_.scatter.1);
            if last_pos.is_none() {
                // First run: only record the anchor position (Krita: `m_firstRun`).
                *last_pos = Some((cx, cy));
                return;
            }
            // Texture: active only when enabled AND with non-zero strength (same
            // fast-path gate as `pixel/op.rs`). The per-stroke random offset is
            // drawn once on the first painted dab of the stroke.
            if b.texture.enabled && dyn_.texture_strength > 0.0 {
                let delta = *ctx
                    .tex_offset
                    .get_or_insert_with(|| stroke_texture_offset(&b.texture, 0));
                tex = Some((&b.texture, dyn_.texture_strength, delta));
            }
            let radius = (b.size * dyn_.size * 0.5).max(0.5);
            let mask = match b.brush_type {
                BrushType::Auto => AutoBrushMask::with_tip_into(
                    &mut *ctx.mask_buf,
                    radius,
                    &dyn_.geometry,
                    &b.tip,
                    dyn_.tip_seed,
                    [0.0, 0.0],
                ),
                BrushType::Predefined | BrushType::Text => {
                    if b.sampled.has_multiple_frames() {
                        // Frame already selected by the dynamics (`.gih` hose).
                        let frame = b.sampled.frame_at(dyn_.gih_frame);
                        AutoBrushMask::from_sampled_tile_into(
                            &mut *ctx.mask_buf,
                            radius,
                            &dyn_.geometry,
                            &b.sampled,
                            frame,
                            [0.0, 0.0],
                        )
                    } else {
                        AutoBrushMask::from_sampled_into(
                            &mut *ctx.mask_buf,
                            radius,
                            &dyn_.geometry,
                            &b.sampled,
                            [0.0, 0.0],
                        )
                    }
                }
            };
            (cx, cy, params.opacity * dyn_.opacity, mask)
        } else {
            if last_pos.is_none() {
                // First run: only record the anchor position (Krita: `m_firstRun`).
                *last_pos = Some((x, y));
                return;
            }
            let radius = (params.size * pressure * 0.5).max(0.5);
            (
                x,
                y,
                params.opacity,
                AutoBrushMask::new(radius, params.hardness),
            )
        };

        let (lx, ly) = match *last_pos {
            Some(p) => p,
            None => return,
        };
        let mw = mask.width;
        let mh = mask.height;

        let dst_left = (cx - mask.extent_x).floor() as i32;
        let dst_top = (cy - mask.extent_y).floor() as i32;
        // srcDabRect = dstDabRect translated by (lastPos - newCenter).
        let off_x = (lx - cx).round() as i32;
        let off_y = (ly - cy).round() as i32;
        let src_left = dst_left + off_x;
        let src_top = dst_top + off_y;

        // ---- Krita `kis_colorsmudgeop.cpp:172,197-199` ----------------------
        // Each option is `isChecked ? params.scalar * sizeLikeValue : fallback`,
        // where the fallbacks are `1.0` (smudge rate), `0.0` (color rate) and
        // `0.0` (radius). Without curves the scalars apply verbatim.
        // `params.color_rate` carries `.kpp` `ColorRateValue` (KisCurveOption
        // strength; the importer normalizes `CurveOption.strength` to 1.0 so it
        // is applied once, here). Verified on live Krita 6.0.2.1 (`/render`,
        // black bg + white fg, p=1.0): `ColorRateValue=0` with a non-zero curve
        // (`27_inkp_25`, `memileo 07`) deposits ~0 fg ink (core mean luminance
        // 1.24/255 and 1.99/255 vs 195.64/255 for `23_i_wet_paint` with
        // `ColorRateValue=1`, which Crita matches at 196.61/255).
        let (eff_smudge_rate, eff_color_rate, eff_smudge_radius) = match ctx.curves {
            Some(c) => {
                let sr = if c.smudge_rate.is_checked {
                    (params.smudge_rate
                        * c.smudge_rate.size_like_value(&ctx.input, ctx.metrics, true) as f32)
                        .clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let cr = if c.color_rate.is_checked {
                    (params.color_rate
                        * c.color_rate.size_like_value(&ctx.input, ctx.metrics, true) as f32)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let max_rad = if params.use_new_engine { 1.0 } else { 3.0 };
                let rad = if c.smudge_radius.is_checked {
                    (params.smudge_radius
                        * c.smudge_radius
                            .size_like_value(&ctx.input, ctx.metrics, true)
                            as f32)
                        .clamp(0.0, max_rad)
                } else {
                    0.0
                };
                (sr, cr, rad)
            }
            None => (params.smudge_rate, params.color_rate, params.smudge_radius),
        };
        let rates = compute_rates(params, opacity, eff_smudge_rate, eff_color_rate);
        let cr_on = rates.color_rate_opacity > f32::EPSILON;
        let color_spec = if cr_on && params.color_mix_mode == ColorMixMode::Spectral {
            Some(SpectralColor::from_srgb([
                params.color.r,
                params.color.g,
                params.color.b,
            ]))
        } else {
            None
        };
        let mut step1_cache = MixCache::default();
        let mut step2_cache = MixCache::default();

        local_blend.clear();
        local_blend.resize(mw * mh, Rgba::TRANSPARENT);

        let sw = surface.width() as i32;
        let sh = surface.height() as i32;

        // ---- Step 1: smear / dulling background pass into `blend_buf` ----
        // Dulling samples the average ink once per dab (Krita does it once).
        let dulling_avg = if params.mode == SmudgeMode::Dulling {
            Some(sample_dulling_color(
                surface,
                src_left,
                src_top,
                &mask,
                eff_smudge_radius,
                params.use_new_engine,
            ))
        } else {
            None
        };
        let dull_spec = if params.mode == SmudgeMode::Dulling
            && params.color_mix_mode == ColorMixMode::Spectral
            && rates.dulling_rate_opacity > 0.0
        {
            dulling_avg.map(|c| SpectralColor::from_srgb([c.r, c.g, c.b]))
        } else {
            None
        };

        for my in 0..mh {
            for mx in 0..mw {
                let dpx = dst_left + mx as i32;
                let dpy = dst_top + my as i32;
                let dst = if dpx >= 0 && dpy >= 0 && dpx < sw && dpy < sh {
                    surface.get(dpx as usize, dpy as usize)
                } else {
                    Rgba::TRANSPARENT
                };
                let blended = match params.mode {
                    SmudgeMode::Smearing => {
                        let spx = src_left + mx as i32;
                        let spy = src_top + my as i32;
                        let src = if spx >= 0 && spy >= 0 && spx < sw && spy < sh {
                            surface.get(spx as usize, spy as usize)
                        } else {
                            Rgba::TRANSPARENT
                        };
                        if rates.smear_copy {
                            composite_copy_cached(
                                dst,
                                src,
                                rates.smear_rate_opacity,
                                params.color_mix_mode,
                                None,
                                &mut step1_cache,
                            )
                        } else {
                            composite_over_cached(
                                dst,
                                src,
                                rates.smear_rate_opacity,
                                params.color_mix_mode,
                                None,
                                &mut step1_cache,
                            )
                        }
                    }
                    SmudgeMode::Dulling => {
                        let avg = dulling_avg.unwrap_or(Rgba::TRANSPARENT);
                        composite_over_cached(
                            dst,
                            avg,
                            rates.dulling_rate_opacity,
                            params.color_mix_mode,
                            dull_spec.as_ref(),
                            &mut step1_cache,
                        )
                    }
                };
                local_blend[my * mw + mx] = blended;
            }
        }

        // ---- Step 2: color-rate pass (blend the brush colour into blend_buf) ----
        if rates.color_rate_opacity > f32::EPSILON {
            for px in local_blend.iter_mut() {
                *px = composite_over_cached(
                    *px,
                    params.color,
                    rates.color_rate_opacity,
                    params.color_mix_mode,
                    color_spec.as_ref(),
                    &mut step2_cache,
                );
            }
        }

        // ---- Step 3: final masked blit onto the surface ----
        // Per-brush composite op (Krita `CompositeOp`): `Normal` keeps the verbatim
        // CS4a blit; any other mode blends `cur` with the dab through the shared
        // `blend_pixel_with_op` (and `Erase` is destination-out, like `pixel/dab.rs`).
        let comp_op = ctx.base.map(|b| b.composite_op);
        let erasing = comp_op == Some(BrushCompositeOp::Erase);
        for my in 0..mh {
            for mx in 0..mw {
                let dpx = dst_left + mx as i32;
                let dpy = dst_top + my as i32;
                if dpx < 0 || dpy < 0 || dpx >= sw || dpy >= sh {
                    continue;
                }
                let mut m = mask.at(mx, my);
                if m <= 0.0 {
                    continue;
                }
                if let Some((texture, strength, delta)) = tex {
                    let t = texture_pattern_value_at(texture, dpx as f32, dpy as f32, delta);
                    let t = texture.adjust(t, erasing);
                    if texture.cutoff_policy == CutoffPolicy::CutoffBrush
                        && (t < texture.cutoff_lo() || t > texture.cutoff_hi())
                    {
                        continue;
                    }
                    m = apply_texture_with_mode(texture, texture.mode, m, t, strength);
                    if m <= 0.0 {
                        continue;
                    }
                }
                let eff = (m * rates.final_opacity).clamp(0.0, 1.0);
                if eff <= f32::EPSILON {
                    continue;
                }
                let cur = surface.get(dpx as usize, dpy as usize);
                let blend = local_blend[my * mw + mx];
                let out = match comp_op {
                    Some(op) if op != BrushCompositeOp::Normal => {
                        if op == BrushCompositeOp::Erase {
                            // Destination-out: keep the colour, shrink the alpha.
                            Rgba {
                                r: cur.r,
                                g: cur.g,
                                b: cur.b,
                                a: (cur.a * (1.0 - eff)).clamp(0.0, 1.0),
                            }
                        } else {
                            crate::blend::blend_pixel_with_op(op, cur, blend, eff)
                        }
                    }
                    _ => {
                        if rates.final_copy {
                            composite_copy(cur, blend, eff, ColorMixMode::None)
                        } else {
                            composite_over(cur, blend, eff, ColorMixMode::None)
                        }
                    }
                };
                surface.set_pixel(dpx as usize, dpy as usize, out);
            }
        }

        // Reclaim the mask scratch for the next dab (zero re-allocation).
        *ctx.mask_buf = mask.into_data();
        *last_pos = Some((cx, cy));
        *ctx.dab_index = ctx.dab_index.wrapping_add(1);
    }

    fn make_base(non_square: bool, with_tex: bool, with_cutoff: bool) -> PixelBrushParams {
        let tex = Texture {
            enabled: with_tex,
            strength: 0.85,
            scale: 1.0,
            cutoff_policy: if with_cutoff {
                CutoffPolicy::CutoffBrush
            } else {
                CutoffPolicy::default()
            },
            ..Texture::default()
        };
        if non_square {
            PixelBrushParams {
                size: 60.0,
                spacing: 0.1,
                tip: crate::mask::BrushTip {
                    ratio: 1.0,
                    angle: 0.4,
                    antialias: true,
                    ..crate::mask::BrushTip::default()
                },
                brush_type: BrushType::Predefined,
                sampled: crate::tip::SampledTip {
                    bitmap: GrayTile::from_u8(
                        48,
                        26,
                        (0..48 * 26).map(|i| ((i * 37) % 256) as u8).collect(),
                    ),
                    application: BrushApplication::AlphaMask,
                    ..crate::tip::SampledTip::default()
                },
                texture: tex,
                ..PixelBrushParams::default()
            }
        } else {
            PixelBrushParams {
                size: 50.0,
                spacing: 0.1,
                texture: tex,
                ..PixelBrushParams::default()
            }
        }
    }

    fn fill_ink(img: &mut Image) {
        for y in 0..img.height {
            for x in 0..img.width {
                let c = if x < img.width / 2 {
                    Rgba::rgb(0.85, 0.15, 0.1)
                } else if y % 9 < 3 {
                    Rgba::rgb(0.2, 0.75, 0.3)
                } else {
                    Rgba::rgb(0.1, 0.2, 0.85)
                };
                img.data[y * img.width + x] = c;
            }
        }
    }

    #[test]
    fn fused_active_loop_is_bit_identical_to_three_pass_reference() {
        let sizes = [70.0f32, 8.0, 120.0, 14.0, 50.0, 5.0, 90.0];
        let pressures = [0.2f32, 1.0, 0.45, 0.9, 0.05];
        let mut configs = 0usize;
        for base_kind in 0..3 {
            for mode in [SmudgeMode::Smearing, SmudgeMode::Dulling] {
                for new_engine in [false, true] {
                    for mix in [
                        ColorMixMode::None,
                        ColorMixMode::Pbm,
                        ColorMixMode::Spectral,
                    ] {
                        for comp in [
                            BrushCompositeOp::Normal,
                            BrushCompositeOp::Erase,
                            BrushCompositeOp::Multiply,
                        ] {
                            let base_template = match base_kind {
                                0 => Some(make_base(
                                    true,
                                    configs.is_multiple_of(2),
                                    configs.is_multiple_of(3),
                                )),
                                1 => Some(make_base(false, !configs.is_multiple_of(2), false)),
                                _ => None,
                            };
                            let params = ColorSmudgeParams {
                                krita_engine: true,
                                size: 50.0,
                                opacity: 0.85,
                                spacing: 0.1,
                                mode,
                                use_new_engine: new_engine,
                                smear_alpha: !configs.is_multiple_of(4),
                                smudge_rate: if configs.is_multiple_of(7) { 0.0 } else { 0.65 },
                                max_smudge_rate: 0.65,
                                color_rate: if configs.is_multiple_of(5) { 0.0 } else { 0.55 },
                                color_mix_mode: mix,
                                ..Default::default()
                            };

                            let mut img_new = Image::new(96, 96, Rgba::TRANSPARENT);
                            let mut img_ref = Image::new(96, 96, Rgba::TRANSPARENT);
                            fill_ink(&mut img_new);
                            fill_ink(&mut img_ref);

                            let mut metrics_new = StrokeMetrics::new(42);
                            let mut metrics_ref = StrokeMetrics::new(42);
                            let mut mask_buf_new = Vec::new();
                            let mut mask_buf_ref = Vec::new();
                            let mut blend_new: Vec<Rgba> = Vec::new();
                            let mut eff_new: Vec<f32> = vec![999.0; 20000]; // dirty garbage initially
                            let mut dummy_blend_ref = Vec::new();
                            let mut dummy_eff_ref = Vec::new();
                            let mut dab_new = 0u32;
                            let mut dab_ref = 0u32;
                            let mut tex_off_new = None;
                            let mut tex_off_ref = None;
                            let mut last_new = None;
                            let mut last_ref = None;

                            // 22 dabs with big->small->bigger size changes and out-of-canvas positions.
                            for i in 0..22usize {
                                let sz = sizes[i % sizes.len()];
                                let pr = pressures[i % pressures.len()];
                                let x = -12.0 + i as f32 * 6.3; // crosses left edge then interior
                                let y = 48.0 + ((i as f32 * 1.3).sin()) * 52.0; // crosses top/bottom borders
                                let mut b_dyn = base_template.clone();
                                if let Some(b) = &mut b_dyn {
                                    b.size = sz;
                                    b.tip.angle = 0.2 * i as f32; // rotates non-square tip
                                }
                                let pen = crate::PenSample {
                                    pos: (x, y),
                                    pressure: pr,
                                    ..crate::PenSample::mouse(x, y)
                                };
                                let input_new = metrics_new.register_dab(&pen);
                                let input_ref = metrics_ref.register_dab(&pen);

                                let mut ctx_new = SmudgeDabCtx {
                                    base: b_dyn.as_ref(),
                                    curves: None,
                                    input: input_new,
                                    metrics: &mut metrics_new,
                                    dab_index: &mut dab_new,
                                    mask_buf: &mut mask_buf_new,
                                    blend_buf: &mut blend_new,
                                    eff_buf: &mut eff_new,
                                    tex_offset: &mut tex_off_new,
                                    overlay_buf: None,
                                };
                                paint_krita_dab(
                                    &params,
                                    &mut img_new,
                                    &mut last_new,
                                    x,
                                    y,
                                    pr,
                                    &mut ctx_new,
                                );

                                let mut ctx_ref = SmudgeDabCtx {
                                    base: b_dyn.as_ref(),
                                    curves: None,
                                    input: input_ref,
                                    metrics: &mut metrics_ref,
                                    dab_index: &mut dab_ref,
                                    mask_buf: &mut mask_buf_ref,
                                    blend_buf: &mut dummy_blend_ref,
                                    eff_buf: &mut dummy_eff_ref,
                                    tex_offset: &mut tex_off_ref,
                                    overlay_buf: None,
                                };
                                reference_dab_three_pass(
                                    &params,
                                    &mut img_ref,
                                    &mut last_ref,
                                    x,
                                    y,
                                    pr,
                                    &mut ctx_ref,
                                );

                                assert_eq!(
                                    img_new.data, img_ref.data,
                                    "bit mismatch at config={configs} dab={i} mode={mode:?} new={new_engine} mix={mix:?} comp={comp:?} base_kind={base_kind}"
                                );
                            }
                            configs += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(configs, 108, "all 108 configurations tested");
    }
}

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

#[cfg(test)]
mod lightness_strategy_tests {
    use super::*;
    use crate::paintops::{ColorSmudgeBrush, PaintOp};
    use crate::pen::PenSample;
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Stabilization;
    use std::sync::Arc;

    fn make_lightness_brush(
        gray_u8: u8,
        pt: f32,
        pt_mode: PaintThicknessMode,
        paint_op_app: BrushApplication,
    ) -> ColorSmudgeBrush {
        let mut bytes = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 {
            bytes.extend_from_slice(&[gray_u8, gray_u8, gray_u8, 255]);
        }
        let rgba = RgbaTile {
            width: 16,
            height: 16,
            data: Arc::from(bytes),
        };
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 1.0),
            color_bitmap: Some(rgba),
            kind: TipKind::Image,
            application: paint_op_app,
            auto_midpoint: false,
            midpoint: 127,
            brightness: 0.0,
            contrast: 0.0,
            ..SampledTip::default()
        };
        let base = crate::paintops::PixelBrushParams {
            size: 32.0,
            spacing: 0.2,
            opacity: 1.0,
            color: Rgba::rgb(0.8, 0.2, 0.2),
            brush_type: BrushType::Predefined,
            sampled,
            stabilization: Stabilization::off(),
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.5,
            color_rate: 0.8,
            opacity: 1.0,
            paint_thickness: pt,
            paint_thickness_mode: pt_mode,
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    fn run_stroke(brush: &mut ColorSmudgeBrush, pts: &[(f32, f32)]) -> crate::Image {
        let mut img = crate::Image::new(200, 120, Rgba::rgb(0.4, 0.5, 0.6));
        for &(x, y) in pts {
            brush.line_to(
                &mut img,
                &PenSample {
                    pos: (x, y),
                    pressure: 1.0,
                    ..PenSample::mouse(x, y)
                },
            );
        }
        img
    }

    #[test]
    fn neutral_gray_modulation_preserves_hsl_lightness() {
        let src = Rgba::rgb(0.8, 0.2, 0.2);
        let l0 = crate::color::get_lightness_hsl([src.r, src.g, src.b]);
        // Exact 0.5 heightmap gray is exact identity.
        let out_half = modulate_lightness_by_gray(src, 0.5, 1.0, 1.0);
        assert!(
            (crate::color::get_lightness_hsl([out_half.r, out_half.g, out_half.b]) - l0).abs()
                < 1e-5
        );
        // 127/255 ≈ 0.498 is within 0.01 lightness of identity.
        let out_127 = modulate_lightness_by_gray(src, 127.0 / 255.0, 1.0, 1.0);
        assert!(
            (crate::color::get_lightness_hsl([out_127.r, out_127.g, out_127.b]) - l0).abs() < 0.01
        );
    }

    #[test]
    fn high_and_low_gray_tips_brighten_and_darken_stroke() {
        let pts = [(50.0, 60.0), (70.0, 60.0), (90.0, 60.0), (110.0, 60.0)];
        let mut hi = make_lightness_brush(
            250,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let mut lo = make_lightness_brush(
            5,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let hi_img = run_stroke(&mut hi, &pts);
        let lo_img = run_stroke(&mut lo, &pts);
        // Sample stroke interior away from edge and outside initial dab anchor.
        let hi_px = hi_img.get(95, 60);
        let lo_px = lo_img.get(95, 60);
        let hi_l = crate::color::get_lightness_hsl([hi_px.r, hi_px.g, hi_px.b]);
        let lo_l = crate::color::get_lightness_hsl([lo_px.r, lo_px.g, lo_px.b]);
        assert!(
            hi_l > lo_l + 0.05,
            "light heightmap should brighten vs dark: hi_l={hi_l} lo_l={lo_l}"
        );
    }

    #[test]
    fn paint_thickness_modes_and_values_affect_overlay_adjustment_and_output() {
        // Exact formula checks (KisColorSmudgeStrategyLightness.cpp:165-169):
        assert_eq!(
            overlay_heightmap_opacity(PaintThicknessMode::Overwrite, 0.5, 0.25, 1.0),
            1.0
        );
        let want_lerp = (0.5 - 0.01) + (1.0 - (0.5 - 0.01)) * 0.25;
        assert!(
            (overlay_heightmap_opacity(PaintThicknessMode::Overlay, 0.5, 0.25, 1.0)
                - want_lerp as f32)
                .abs()
                < 1e-5
        );

        let pts = [(40.0, 60.0), (65.0, 60.0), (90.0, 60.0), (115.0, 60.0)];
        let mut ov_full = make_lightness_brush(
            230,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let mut ov_thin = make_lightness_brush(
            230,
            0.25,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let mut ow_full = make_lightness_brush(
            230,
            1.0,
            PaintThicknessMode::Overwrite,
            BrushApplication::LightnessMap,
        );
        let a = run_stroke(&mut ov_full, &pts).get(95, 60);
        let b = run_stroke(&mut ov_thin, &pts).get(95, 60);
        let c = run_stroke(&mut ow_full, &pts).get(95, 60);
        assert!(
            (a.r - b.r).abs() + (a.g - b.g).abs() > 1e-3,
            "Overlay pt 0.25 differs from 1.0"
        );
        assert!(
            (a.r - c.r).abs() + (a.g - c.g).abs() > 1e-4 || (b.r - c.r).abs() > 1e-4,
            "mode changes output"
        );
    }

    #[test]
    fn alpha_mask_never_allocates_heightmap_buffer() {
        let mut brush = make_lightness_brush(
            128,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::AlphaMask,
        );
        assert_eq!(brush.heightmap_buffer_len(), 0);
        run_stroke(&mut brush, &[(40.0, 50.0), (80.0, 50.0), (120.0, 50.0)]);
        assert_eq!(
            brush.heightmap_buffer_len(),
            0,
            "AlphaMask never allocates heightmap"
        );

        let mut lbrush = make_lightness_brush(
            220,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        run_stroke(&mut lbrush, &[(40.0, 50.0), (80.0, 50.0)]);
        assert!(
            lbrush.heightmap_buffer_len() > 0,
            "Lightness allocates lazy heightmap"
        );
        lbrush.reset_stroke();
        assert_eq!(
            lbrush.heightmap_buffer_len(),
            0,
            "reset_stroke clears lazy buffers"
        );
    }

    #[test]
    fn lightness_clipped_edge_dabs_do_not_panic_and_modify_canvas() {
        for start in [
            (3.0, 4.0),
            (-10.0, -5.0),
            (195.0, 2.0),
            (192.0, 115.0),
            (205.0, 125.0),
        ] {
            let mut brush = make_lightness_brush(
                240,
                0.6,
                PaintThicknessMode::Overlay,
                BrushApplication::LightnessMap,
            );
            let img = run_stroke(
                &mut brush,
                &[
                    start,
                    (start.0 + 12.0, start.1 + 3.0),
                    (start.0 + 24.0, start.1 + 5.0),
                ],
            );
            assert!(img.data.iter().any(|p| (p.r - 0.4).abs() > 1e-4
                || (p.g - 0.5).abs() > 1e-4
                || (p.b - 0.6).abs() > 1e-4));
        }
    }
}

#[cfg(test)]
mod sparse_lightness_tests {
    use super::super::super::ColorSmudgeBrush;
    use super::*;
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Image;
    use crate::Stabilization;
    use std::sync::Arc;

    fn sparse_test_brush(
        size: f32,
        mode: SmudgeMode,
        color_rate: f32,
        smudge_rate: f32,
        smudge_radius: f32,
    ) -> ColorSmudgeBrush {
        let mut bytes = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..16u32 {
                // Soft radial gray with slight variation around 0.5.
                let dx = x as f32 - 7.5;
                let dy = y as f32 - 7.5;
                let d = (dx * dx + dy * dy).sqrt() / 8.0;
                let g = ((0.45 + 0.25 * (1.0 - d)) * 255.0).clamp(0.0, 255.0) as u8;
                bytes.extend_from_slice(&[g, g, g, 255]);
            }
        }
        let rgba = RgbaTile {
            width: 16,
            height: 16,
            data: Arc::from(bytes),
        };
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 1.0),
            color_bitmap: Some(rgba),
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            auto_midpoint: false,
            midpoint: 127,
            ..SampledTip::default()
        };
        let base = crate::paintops::PixelBrushParams {
            size,
            spacing: 0.2,
            opacity: 1.0,
            color: Rgba::rgb(0.85, 0.25, 0.15),
            brush_type: BrushType::Predefined,
            sampled,
            stabilization: Stabilization::off(),
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode,
            smear_alpha: true,
            smudge_rate,
            color_rate,
            smudge_radius,
            opacity: 1.0,
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    #[test]
    fn sparse_heightmap_uses_few_tiles_on_huge_canvas_and_frees_on_reset() {
        let mut brush = sparse_test_brush(60.0, SmudgeMode::Smearing, 0.8, 0.5, 0.4);
        let mut img = Image::new(2048, 2048, Rgba::rgb(0.5, 0.5, 0.5));
        brush.dab(&mut img, 64.0, 64.0, 1.0);
        brush.dab(&mut img, 65.0, 64.0, 1.0);
        let alloc = brush.heightmap_buffer_len();
        assert!(alloc > 0, "Lightness allocated some sparse tiles");
        assert!(
            alloc <= 4 * 128 * 128,
            "60px dab on 2048x2048 must touch at most ~4 tiles, got {alloc} px allocated"
        );
        assert!(alloc < 2048 * 2048 / 32, "not full canvas");
        crate::paintops::PaintOp::reset_stroke(&mut brush);
        assert_eq!(
            brush.heightmap_buffer_len(),
            0,
            "reset_stroke drops all tile boxes"
        );
    }

    #[test]
    fn dulling_lightness_on_sparse_surface_populates_blow_rect_and_paints() {
        let mut brush = sparse_test_brush(80.0, SmudgeMode::Dulling, 0.3, 0.7, 1.0);
        let mut img = Image::new(300, 300, Rgba::rgb(0.2, 0.4, 0.9));
        // Pre-existing paint patch inside source blow area.
        for y in 100..200 {
            for x in 100..200 {
                img.data[y * 300 + x] = Rgba::rgb(0.9, 0.8, 0.1);
            }
        }
        let before = img.data.clone();
        brush.dab(&mut img, 150.0, 150.0, 1.0);
        brush.dab(&mut img, 165.0, 152.0, 1.0);
        brush.dab(&mut img, 180.0, 154.0, 1.0);
        let changed = img
            .data
            .iter()
            .zip(&before)
            .filter(|(a, b)| {
                (a.r.to_bits(), a.g.to_bits(), a.b.to_bits(), a.a.to_bits())
                    != (b.r.to_bits(), b.g.to_bits(), b.b.to_bits(), b.a.to_bits())
            })
            .count();
        assert!(
            changed > 0,
            "Dulling Lightness changed pixels on sparse surface"
        );
        assert!(brush.heightmap_buffer_len() > 0);
        assert!(
            brush.heightmap_buffer_len() <= 4 * 128 * 128,
            "sparse heightmap (<= 4 tiles), not dense canvas"
        );
    }

    #[test]
    fn untouched_bbox_corners_with_zero_heightmap_and_eff_stay_bit_exact() {
        let mut brush = sparse_test_brush(60.0, SmudgeMode::Smearing, 0.8, 0.5, 0.4);
        let sentinel = Rgba {
            r: 0.312_5,
            g: 0.723_4,
            b: 0.441_1,
            a: 0.638_8,
        };
        let mut img = Image::new(200, 200, sentinel);
        let before = img.data.clone();
        brush.dab(&mut img, 80.0, 80.0, 1.0);
        brush.dab(&mut img, 100.0, 80.0, 1.0);
        // With Overlay pt=1 and mask coverage m, every pixel with hp.a == 0 AND
        // outside active tip must have been skipped and kept bit-identical.
        let mut checked_zero = 0usize;
        for y in 0..200 {
            for x in 0..200 {
                let hp_a = brush.state.heightmap_buf.get(x, y).a;
                if hp_a <= f32::EPSILON {
                    checked_zero += 1;
                    let got = img.data[y * 200 + x];
                    let want = before[y * 200 + x];
                    // A pixel can be modified by color_only blit only where eff > 0;
                    // untouched corners (far outside tip circle) must match exactly.
                    if !(30..=170).contains(&x) || !(30..=130).contains(&y) {
                        assert_eq!(
                            (
                                got.r.to_bits(),
                                got.g.to_bits(),
                                got.b.to_bits(),
                                got.a.to_bits()
                            ),
                            (
                                want.r.to_bits(),
                                want.g.to_bits(),
                                want.b.to_bits(),
                                want.a.to_bits()
                            ),
                            "untouched corner ({x},{y}) changed"
                        );
                    }
                }
            }
        }
        assert!(checked_zero > 0);
    }
}

#[cfg(test)]
mod lightness_gih_selection_tests {
    use super::lightness_krita_gih_frame;
    use crate::sensors::{SensorInput, StrokeMetrics};
    use crate::tip::{GihHose, GihMode, GrayTile, SampledTip};
    use crate::PenSample;

    fn sensor_input(pressure: f32, angle: f64) -> SensorInput {
        let mut m = StrokeMetrics::new(0);
        let s = PenSample {
            pos: (10.0, 10.0),
            pressure,
            ..PenSample::mouse(10.0, 10.0)
        };
        let mut inp: SensorInput = m.register_dab(&s);
        inp.drawing_angle = angle;
        inp
    }

    #[test]
    fn angular_and_pressure_cells_match_krita_select_pre_without_extra_rng() {
        // memileo 01 hose: rank0:18 angular, rank1:5 random, rank2:3 pressure.
        let sampled = SampledTip {
            frames: std::sync::Arc::from(vec![GrayTile::dot(); 269]),
            hose: Some(GihHose {
                modes: [GihMode::Angular, GihMode::Random, GihMode::Pressure],
                ranks: [18, 5, 3],
                dim: 3,
                counter: 0,
            }),
            ..SampledTip::default()
        };
        assert!(sampled.has_multiple_frames());

        // Pre-chosen cells (c0=0, c1=3 random draw, c2=0) -> flat = 0*15 + 3*3 + 0 = 9.
        let chosen = 9;
        let inp = sensor_input(1.0, 0.0);
        let got = lightness_krita_gih_frame(&sampled, chosen, &inp);
        // Krita selectPre: Angular angle = 0 + M_PI_2 + M_PI_4 = 3*PI/4 -> 3/8*18 = 6.75 -> 6;
        // Pressure p=1.0 rank=3 -> int(1.0*(3-1)+0.5) = 2; Random cell c1=3 preserved:
        // flat = 6*(5*3) + 3*3 + 2 = 90 + 9 + 2 = 101.
        assert_eq!(got, 101);

        // Non-horizontal direction exercises drawingAngle offset: angle = -3*PI/4 -> +3*PI/4 = 0 -> cell 0.
        let inp_neg = sensor_input(0.2, -std::f64::consts::PI * 0.75);
        // Chosen with c0=8, c1=2, c2=1 -> flat = 8*15 + 2*3 + 1 = 127.
        let chosen2 = 8 * 15 + 2 * 3 + 1;
        // Expected: Angular angle = 0 -> c0=0; Random c1=2 preserved; Pressure p=0.2 rank=3 -> int(0.4+0.5)=0.
        let want2 = 2 * 3;
        assert_eq!(
            lightness_krita_gih_frame(&sampled, chosen2, &inp_neg),
            want2
        );
    }

    #[test]
    fn non_hose_tip_keeps_chosen_frame() {
        let sampled = SampledTip {
            frames: std::sync::Arc::from(vec![GrayTile::dot(); 3]),
            hose: None,
            ..SampledTip::default()
        };
        let inp = sensor_input(0.5, 0.0);
        assert_eq!(lightness_krita_gih_frame(&sampled, 2, &inp), 2);
    }
}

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
