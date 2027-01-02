//! `StrategyStamp` (ColorImage / GradientMap) port.

use super::lightness::*;
use super::*;

/// `KisColorSmudgeStrategyStamp` (`brushApplication` `IMAGESTAMP=1` or
/// `GRADIENTMAP=3`, `kis_colorsmudgeop.cpp:98-104` — independent of
/// `useNewEngine`).
///
/// Verified against Krita v6.0.2.1 (`06190602`):
/// - `updateMask` (`KisColorSmudgeStrategyStamp.cpp:26-49`): `m_origDab` is the
///   colored stamp dab (`paintDevice` for `IMAGESTAMP` via `KisDabCacheUtils.cpp:51-54`,
///   or gradient-mapped tip for `GRADIENTMAP` via `kis_brush.cpp:644-662`) and
///   `m_maskDab` is `copyOpacityU8(m_origDab)` (stamp alpha only). `paintColor`
///   (`params.color`) is `Q_UNUSED` in `DabColoringStrategyStamp::blendInColorRate`
///   (`KisColorSmudgeStrategyBase.cpp:76`).
/// - Rates: `StrategyStamp` overrides none (`KisColorSmudgeStrategyStamp.cpp:14-50`),
///   so base NewEngine rates apply (`KisColorSmudgeStrategyBase.cpp:135-170`:
///   `smear_copy = smear_alpha`, `final_copy = true`, `final_opacity = 1.0`,
///   `smear_rate_opacity = sr*op`, `dulling_rate_opacity = 0.8*sr*op`,
///   `color_rate_opacity = cr^2*op`).
/// - `paintDab` inherited from `WithOverlay` (`KisColorSmudgeStrategyWithOverlay.cpp:72-109`)
///   calls non-fused `blendBrush` (`supportsFusedDullingBlending() = false`,
///   `KisColorSmudgeStrategyBase.cpp:88-91`): Step 1 background smear/dulling ->
///   Step 2 per-pixel `m_origDab` composited via `m_colorRateOp` at `colorRateOpacity`
///   (`:70-86,240-246`) -> Step 3 `m_finalPainter` (`COMPOSITE_COPY`, opacity 1.0)
///   through `m_maskDab` selection (`:251-258`, `:140-152`). No interstroke
///   heightmap or color-only buffers are allocated.
pub(super) fn paint_stamp_dab<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut SmudgeDabCtx<'_>,
    last_pos: &mut Option<(f32, f32)>,
) {
    let Some(b) = ctx.base else {
        paint_krita_dab(params, surface, last_pos, x, y, pressure, ctx);
        return;
    };
    let app = b.sampled.effective_application();
    let mut tex: Option<(&Texture, f32, (f32, f32))> = None;
    let (cx, cy, opacity, radius, geom, gih_frame, mask) = {
        let dyn_ = dynamics(b, &ctx.input, &mut *ctx.metrics);
        let (cx, cy) = (x + dyn_.scatter.0, y + dyn_.scatter.1);
        if last_pos.is_none() {
            // First dab only anchors (`m_firstRun`, `kis_colorsmudgeop.cpp:196-199`).
            *last_pos = Some((cx, cy));
            return;
        }
        if b.texture.enabled && dyn_.texture_strength > 0.0 {
            let delta = *ctx
                .tex_offset
                .get_or_insert_with(|| stroke_texture_offset(&b.texture, 0));
            tex = Some((&b.texture, dyn_.texture_strength, delta));
        }
        let radius = (b.size * dyn_.size * 0.5).max(0.5);
        let gih_frame = lightness_krita_gih_frame(&b.sampled, dyn_.gih_frame, &ctx.input);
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
                    let frame = b.sampled.frame_at(gih_frame);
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
        (
            cx,
            cy,
            params.opacity * dyn_.opacity,
            radius,
            dyn_.geometry,
            gih_frame,
            mask,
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
    let off_x = (lx - cx).round() as i32;
    let off_y = (ly - cy).round() as i32;
    let src_left = dst_left + off_x;
    let src_top = dst_top + off_y;

    let sw = surface.width() as i32;
    let sh = surface.height() as i32;
    if sw <= 0 || sh <= 0 || mw == 0 || mh == 0 {
        *ctx.mask_buf = mask.into_data();
        *last_pos = Some((cx, cy));
        return;
    }

    // `kis_colorsmudgeop.cpp:201-202` curve gating (Pressure* flags), identical
    // to the other strategies; base/NewEngine rates per `StrategyBase.cpp:154-170`.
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
            let rad = if c.smudge_radius.is_checked {
                (params.smudge_radius
                    * c.smudge_radius
                        .size_like_value(&ctx.input, ctx.metrics, true)
                        as f32)
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            (sr, cr, rad)
        }
        None => (params.smudge_rate, params.color_rate, params.smudge_radius),
    };
    let mut rate_params = *params;
    rate_params.use_new_engine = true;
    let rates = compute_rates(&rate_params, opacity, eff_smudge_rate, eff_color_rate);
    let cr_on = rates.color_rate_opacity > f32::EPSILON;
    let comp_op = Some(b.composite_op);
    let erasing = comp_op == Some(BrushCompositeOp::Erase);

    if ctx.blend_buf.len() != mw * mh {
        ctx.blend_buf.resize(mw * mh, Rgba::TRANSPARENT);
    }
    if ctx.eff_buf.len() < mw * mh {
        ctx.eff_buf.resize(mw * mh, 0.0);
    }
    ctx.eff_buf[..mw * mh].fill(0.0);

    // `sampleDullingColor` uses `WeightedSampleWrapper` (`StrategyBase.cpp:172-181`).
    // Skip sampling when `dulling_rate_opacity == 0.0` (composite opacity 0 is a
    // no-op on `blend`; Step 2 stamp color still applies per `:240-246`).
    let mut overlay = if params.overlay_mode {
        checked_overlay(
            ctx.overlay_buf.as_deref_mut(),
            surface.width(),
            surface.height(),
        )
    } else {
        None
    };
    if let Some(ob) = overlay.as_deref_mut() {
        let (mut ux0, mut uy0) = (dst_left.min(src_left), dst_top.min(src_top));
        let (mut ux1, mut uy1) = (
            (dst_left + mw as i32).max(src_left + mw as i32),
            (dst_top + mh as i32).max(src_top + mh as i32),
        );
        if params.mode == SmudgeMode::Dulling && rates.dulling_rate_opacity > 0.0 {
            let (dx0, dy0, dx1, dy1) = dulling_sample_rect(
                src_left,
                src_top,
                mw as i32,
                mh as i32,
                eff_smudge_radius,
                true,
            );
            ux0 = ux0.min(dx0);
            uy0 = uy0.min(dy0);
            ux1 = ux1.max(dx1);
            uy1 = uy1.max(dy1);
        }
        ob.ensure_rect(ux0, uy0, ux1, uy1);
    }
    let dulling_avg = if params.mode == SmudgeMode::Dulling {
        Some(if rates.dulling_rate_opacity == 0.0 {
            Rgba::TRANSPARENT
        } else if let Some(ob) = overlay.as_deref() {
            sample_dulling_color(ob, src_left, src_top, &mask, eff_smudge_radius, true)
        } else {
            sample_dulling_color(surface, src_left, src_top, &mask, eff_smudge_radius, true)
        })
    } else {
        None
    };

    let step1_params = DabRowParams {
        mw,
        sw,
        sh,
        dst_left,
        dst_top,
        src_left,
        src_top,
        erasing,
        cr_on: false,
        mode: params.mode,
        mix_mode: params.color_mix_mode,
        color: params.color,
        dulling_avg,
        rates,
        color_spec: None,
        dull_spec: if params.mode == SmudgeMode::Dulling
            && params.color_mix_mode == ColorMixMode::Spectral
            && rates.dulling_rate_opacity > 0.0
        {
            dulling_avg.map(|c| SpectralColor::from_srgb([c.r, c.g, c.b]))
        } else {
            None
        },
    };
    #[cfg(feature = "parallel")]
    let use_par = mw.saturating_mul(mh) >= PARALLEL_PIXEL_THRESHOLD;
    #[cfg(not(feature = "parallel"))]
    let use_par = false;

    // Step 1 into `blend_buf` (+ `eff` = `m_maskDab` alpha incl. Texture/cutoff).
    {
        #[cfg(feature = "parallel")]
        let (row_y0, row_y1) = if params.mode == SmudgeMode::Dulling {
            (
                dst_top.max(0) as usize,
                (dst_top + mh as i32).min(sh) as usize,
            )
        } else {
            (
                dst_top.min(src_top).max(0) as usize,
                (dst_top + mh as i32).max(src_top + mh as i32).min(sh) as usize,
            )
        };

        #[cfg(feature = "parallel")]
        let mut ran_parallel = false;
        #[cfg(feature = "parallel")]
        if use_par && row_y0 < row_y1 {
            let ov_ro: Option<&OverlayDevice> = overlay.as_deref();
            let ov_rows: Option<(&[Rgba], usize)> = ov_ro.and_then(|ob| ob.rows(row_y0, row_y1));
            let src_rows: Option<(&[Rgba], usize)> = if ov_ro.is_none() {
                surface.rows(row_y0, row_y1)
            } else {
                None
            };
            if ov_ro.is_some() || src_rows.is_some() {
                ctx.blend_buf[..mw * mh]
                    .par_chunks_mut(mw)
                    .zip(ctx.eff_buf[..mw * mh].par_chunks_mut(mw))
                    .enumerate()
                    .for_each(|(my, (blend_row, eff_row))| {
                        let mut ov_cursor = ov_ro.map(OverlayDevice::read_cursor);
                        fill_active_row(
                            my,
                            &mask,
                            tex.as_ref(),
                            &step1_params,
                            blend_row,
                            eff_row,
                            |px, py| {
                                debug_assert!(px >= 0 && px < sw && py >= 0 && py < sh);
                                debug_assert!(py >= row_y0 as i32 && py < row_y1 as i32);
                                if let Some((ovr, ovs)) = ov_rows {
                                    ovr[(py as usize - row_y0) * ovs + px as usize]
                                } else if let Some(cur) = ov_cursor.as_mut() {
                                    cur.get(px as usize, py as usize)
                                } else {
                                    let (sr, ss) = src_rows.expect("checked above");
                                    sr[(py as usize - row_y0) * ss + px as usize]
                                }
                            },
                        );
                    });
                ran_parallel = true;
            }
        }

        #[cfg(feature = "parallel")]
        let do_serial = !ran_parallel;
        #[cfg(not(feature = "parallel"))]
        let do_serial = true;

        if do_serial {
            let mut ov_cursor = overlay.as_deref().map(OverlayDevice::read_cursor);
            for my in 0..mh {
                let blend_row = &mut ctx.blend_buf[my * mw..(my + 1) * mw];
                let eff_row = &mut ctx.eff_buf[my * mw..(my + 1) * mw];
                fill_active_row(
                    my,
                    &mask,
                    tex.as_ref(),
                    &step1_params,
                    blend_row,
                    eff_row,
                    |px, py| {
                        if let Some(cur) = ov_cursor.as_mut() {
                            cur.get(px as usize, py as usize)
                        } else {
                            surface.get(px as usize, py as usize)
                        }
                    },
                );
            }
        }
    }

    // Step 2: `DabColoringStrategyStamp::blendInColorRate` (`StrategyBase.cpp:70-86`)
    // composites per-pixel `m_origDab` onto `blend` at `colorRateOpacity` (`cr^2*op`).
    // Skipping `eff == 0` pixels is exact: Step 3 masks by the same `m_maskDab`.
    // GradientMap tip lightness uses Krita's `KisColorfulBrush::brushTipImage`
    // `qGray` + `TipLightnessCurve` (`KisColorfulBrush.cpp:80-120`, curve applied to
    // `qGray` in u8 units) and `gradientvalue = qGray(mask)/255`
    // (`kis_brush.cpp:648-651`) — NOT HSL lightness + `SampledTip::adjust`.
    // Built only for GradientMap (`ColorImage` pays nothing).
    let grad_curve = if app == crate::tip::BrushApplication::GradientMap {
        let tc = b.sampled.color_frame_at(gih_frame);
        let mid = estimate_midpoint_u8(tc, b.sampled.auto_midpoint, b.sampled.midpoint);
        Some((
            TipLightnessCurve::new(mid, b.sampled.brightness, b.sampled.contrast),
            tc,
        ))
    } else {
        None
    };

    // Step 2: `DabColoringStrategyStamp::blendInColorRate` (`StrategyBase.cpp:70-86`)
    // composites per-pixel `m_origDab` onto `blend` at `colorRateOpacity` (`cr^2*op`).
    // Skipping `eff == 0` pixels is exact: Step 3 masks by the same `m_maskDab`.
    if cr_on {
        let tip_color = b.sampled.color_frame_at(gih_frame);
        let (bmp_w, bmp_h) = tip_color
            .map(|t| (t.width, t.height))
            .unwrap_or((b.sampled.bitmap.width, b.sampled.bitmap.height));
        let step2_row = |my: usize, blend_row: &mut [Rgba], eff_row: &mut [f32]| {
            let mut step2_cache = MixCache::default();
            for mx in 0..mw {
                let eff = eff_row[mx];
                if eff <= f32::EPSILON {
                    continue;
                }
                let Some((u, v)) = crate::mask::sampled_tip_uv(
                    bmp_w,
                    bmp_h,
                    radius,
                    &geom,
                    mw,
                    mh,
                    [0.0, 0.0],
                    mx,
                    my,
                ) else {
                    continue;
                };
                if app == crate::tip::BrushApplication::ColorImage {
                    let stamp_rgba = match tip_color {
                        Some(tile) => {
                            let [tr, tg, tb, ta] = tile.sample_bilinear(u, v);
                            Rgba {
                                r: tr,
                                g: tg,
                                b: tb,
                                a: ta,
                            }
                        }
                        None => params.color,
                    };
                    if stamp_rgba.a > f32::EPSILON {
                        let cur_blend = blend_row[mx];
                        blend_row[mx] = composite_over_cached(
                            cur_blend,
                            stamp_rgba,
                            rates.color_rate_opacity,
                            params.color_mix_mode,
                            None,
                            &mut step2_cache,
                        );
                    }
                } else {
                    let Some((curve, tip_tc)) = grad_curve.as_ref() else {
                        continue;
                    };
                    let Some(tile) = tip_tc else {
                        let cur_blend = blend_row[mx];
                        blend_row[mx] = composite_over_cached(
                            cur_blend,
                            params.color,
                            rates.color_rate_opacity,
                            params.color_mix_mode,
                            None,
                            &mut step2_cache,
                        );
                        continue;
                    };
                    let Some((g_lin, ta)) = sample_adjusted_tip_gray(Some(tile), u, v, curve)
                    else {
                        continue;
                    };
                    let (stamp_a, eff_out) = match b.gradient.as_ref() {
                        Some(grad) => {
                            let gc = grad.sample(g_lin);
                            let gc_a = gc.a.clamp(0.0, 1.0);
                            (
                                Rgba {
                                    r: gc.r,
                                    g: gc.g,
                                    b: gc.b,
                                    a: (gc_a * ta).clamp(0.0, 1.0),
                                },
                                (eff * gc_a).clamp(0.0, 1.0),
                            )
                        }
                        None => (
                            Rgba {
                                r: 1.0,
                                g: 0.0,
                                b: 0.0,
                                a: ta,
                            },
                            eff,
                        ),
                    };
                    eff_row[mx] = eff_out;
                    if stamp_a.a > f32::EPSILON {
                        let cur_blend = blend_row[mx];
                        blend_row[mx] = composite_over_cached(
                            cur_blend,
                            stamp_a,
                            rates.color_rate_opacity,
                            params.color_mix_mode,
                            None,
                            &mut step2_cache,
                        );
                    }
                }
            }
        };

        #[cfg(feature = "parallel")]
        let mut ran_s2_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            ctx.blend_buf[..mw * mh]
                .par_chunks_mut(mw)
                .zip(ctx.eff_buf[..mw * mh].par_chunks_mut(mw))
                .enumerate()
                .for_each(|(my, (br, er))| step2_row(my, br, er));
            ran_s2_par = true;
        }
        #[cfg(feature = "parallel")]
        let do_s2_serial = !ran_s2_par;
        #[cfg(not(feature = "parallel"))]
        let do_s2_serial = true;
        if do_s2_serial {
            for my in 0..mh {
                step2_row(
                    my,
                    &mut ctx.blend_buf[my * mw..(my + 1) * mw],
                    &mut ctx.eff_buf[my * mw..(my + 1) * mw],
                );
            }
        }
    } else if app == crate::tip::BrushApplication::GradientMap {
        // GradientMap's `m_maskDab` alpha carries `gc.a` even when `cr_on` is false
        // (`KisColorSmudgeStrategyStamp.cpp:43-47`, `kis_brush.cpp:656-657`).
        if let (Some(grad), Some((curve, Some(tile)))) = (b.gradient.as_ref(), grad_curve.as_ref())
        {
            let (bmp_w, bmp_h) = (tile.width, tile.height);
            let grad_eff_row = |_my: usize, eff_row: &mut [f32]| {
                for (mx, eff_cell) in eff_row.iter_mut().enumerate() {
                    let eff = *eff_cell;
                    if eff <= f32::EPSILON {
                        continue;
                    }
                    let Some((u, v)) = crate::mask::sampled_tip_uv(
                        bmp_w,
                        bmp_h,
                        radius,
                        &geom,
                        mw,
                        mh,
                        [0.0, 0.0],
                        mx,
                        _my,
                    ) else {
                        continue;
                    };
                    if let Some((g_lin, _)) = sample_adjusted_tip_gray(Some(*tile), u, v, curve) {
                        let gc_a = grad.sample(g_lin).a.clamp(0.0, 1.0);
                        *eff_cell = (eff * gc_a).clamp(0.0, 1.0);
                    }
                }
            };
            #[cfg(feature = "parallel")]
            if use_par {
                ctx.eff_buf[..mw * mh]
                    .par_chunks_mut(mw)
                    .enumerate()
                    .for_each(|(my, er)| grad_eff_row(my, er));
            } else {
                for my in 0..mh {
                    grad_eff_row(my, &mut ctx.eff_buf[my * mw..(my + 1) * mw]);
                }
            }
            #[cfg(not(feature = "parallel"))]
            for my in 0..mh {
                grad_eff_row(my, &mut ctx.eff_buf[my * mw..(my + 1) * mw]);
            }
        }
    }

    // Step 3: `m_finalPainter` `COMPOSITE_COPY` at opacity 1.0 via `m_maskDab`.
    step3_blit(
        surface,
        &step1_params,
        comp_op,
        ctx.blend_buf,
        ctx.eff_buf,
        mh,
        use_par,
    );

    // OverlayMode Step 3 mirror into projection overlay (`m_overlayPainter`).
    if let Some(ob) = overlay {
        step3_blit_overlay(
            ob,
            &step1_params,
            comp_op,
            ctx.blend_buf,
            ctx.eff_buf,
            mh,
            use_par,
        );
    }

    *ctx.mask_buf = mask.into_data();
    *last_pos = Some((cx, cy));
    *ctx.dab_index = ctx.dab_index.wrapping_add(1);
}
