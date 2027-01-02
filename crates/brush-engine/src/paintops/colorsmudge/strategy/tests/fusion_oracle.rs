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
