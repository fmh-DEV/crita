//! Faithful port of the Krita 6.0.2.1 Color Smudge core
//! (`KisColorSmudgeStrategyBase.cpp` / `Mask.cpp` / `MaskLegacy.cpp` /
//! `KisColorSmudgeSampleUtils.h`): Legacy vs NewEngine, Smearing vs Dulling,
//! `smear_alpha` (COPY/OVER), `SmudgeRadius` blow-rect sampling, and optional
//! K-M / PBM ink mixing.

use crate::color::{mix_colors_stable, ColorMixMode};
use crate::composite::BrushCompositeOp;
use crate::mask::AutoBrushMask;
use crate::paintops::pixel::dynamics::{
    apply_texture, dynamics, stroke_texture_offset, texture_pattern_value_at,
};
use crate::paintops::{CutoffPolicy, PixelBrushParams, Texture};
use crate::sensors::{SensorInput, StrokeMetrics};
use crate::surface::{Rgba, Surface};
use crate::tip::BrushType;

use super::params::{ColorSmudgeCurves, ColorSmudgeParams, SmudgeMode};

/// The per-dab composite op / opacity set computed by the Krita strategies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmudgeRates {
    /// `true` = `COMPOSITE_COPY`, `false` = `COMPOSITE_OVER` for the smear pass.
    pub smear_copy: bool,
    /// `true` = `COMPOSITE_COPY`, `false` = `COMPOSITE_OVER` for the final blit.
    pub final_copy: bool,
    pub final_opacity: f32,
    pub smear_rate_opacity: f32,
    pub dulling_rate_opacity: f32,
    pub color_rate_opacity: f32,
}

/// `KisColorSmudgeStrategyBase::*RateOpacity` (NewEngine) vs
/// `KisColorSmudgeStrategyMaskLegacy::*` (Legacy). Inputs are clamped 0..=1.
pub fn compute_rates(
    params: &ColorSmudgeParams,
    opacity: f32,
    smudge_rate: f32,
    color_rate: f32,
) -> SmudgeRates {
    let op = opacity.clamp(0.0, 1.0);
    let sr = smudge_rate.clamp(0.0, 1.0);
    let cr = color_rate.clamp(0.0, 1.0);
    if params.use_new_engine {
        SmudgeRates {
            smear_copy: params.smear_alpha,
            // Krita `KisColorSmudgeStrategyBase::finalCompositeOp` always
            // returns COMPOSITE_COPY; only MaskLegacy overrides it with
            // `smearAlpha ? COPY : OVER`.
            final_copy: true,
            final_opacity: 1.0,
            smear_rate_opacity: (sr * op).clamp(0.0, 1.0),
            dulling_rate_opacity: (0.8 * sr * op).clamp(0.0, 1.0),
            color_rate_opacity: (cr * cr * op).clamp(0.0, 1.0),
        }
    } else {
        let max_color_rate = (1.0 - params.max_smudge_rate.clamp(0.0, 1.0)).max(0.2);
        SmudgeRates {
            smear_copy: true,
            final_copy: params.smear_alpha,
            final_opacity: (sr * op).clamp(0.0, 1.0),
            smear_rate_opacity: 1.0,
            dulling_rate_opacity: 1.0,
            color_rate_opacity: (max_color_rate * cr * op).clamp(0.0, 1.0),
        }
    }
}

/// Mix two sRGB colours; `t` is the fraction of `src`. `None` = literal lerp.
#[inline]
fn blend_rgb(mode: ColorMixMode, dst: [f32; 3], src: [f32; 3], t: f32) -> [f32; 3] {
    if mode.is_active() {
        mix_colors_stable(mode, dst, src, t)
    } else {
        [
            dst[0] + (src[0] - dst[0]) * t,
            dst[1] + (src[1] - dst[1]) * t,
            dst[2] + (src[2] - dst[2]) * t,
        ]
    }
}

/// `COMPOSITE_COPY` in premultiplied alpha (`KoCompositeOpCopy2`), returned as
/// straight alpha; avoids dark halos when blending against transparent pixels.
/// K-M/PBM mixing (`mix_mode`) blends the two opaque colours before the alpha
/// maths, so `None` stays bit-identical to the plain premultiplied COPY.
#[inline]
fn composite_copy(dst: Rgba, src: Rgba, opacity: f32, mix_mode: ColorMixMode) -> Rgba {
    let t = opacity.clamp(0.0, 1.0);
    let da = dst.a * (1.0 - t);
    let sa = src.a * t;
    let out_a = da + sa;
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    if mix_mode.is_active() && dst.a > f32::EPSILON && src.a > f32::EPSILON {
        let mix_t = (sa / out_a).clamp(0.0, 1.0);
        let rgb = blend_rgb(
            mix_mode,
            [dst.r, dst.g, dst.b],
            [src.r, src.g, src.b],
            mix_t,
        );
        Rgba {
            r: rgb[0],
            g: rgb[1],
            b: rgb[2],
            a: out_a,
        }
    } else {
        Rgba {
            r: (dst.r * da + src.r * sa) / out_a,
            g: (dst.g * da + src.g * sa) / out_a,
            b: (dst.b * da + src.b * sa) / out_a,
            a: out_a,
        }
    }
}

/// `COMPOSITE_OVER` in straight alpha, with optional K-M/PBM colour mixing.
#[inline]
fn composite_over(dst: Rgba, src: Rgba, opacity: f32, mix_mode: ColorMixMode) -> Rgba {
    let sa = (src.a * opacity).clamp(0.0, 1.0);
    let out_a = sa + dst.a * (1.0 - sa);
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    if mix_mode.is_active() && dst.a > f32::EPSILON {
        let t = (sa / out_a).clamp(0.0, 1.0);
        let rgb = blend_rgb(mix_mode, [dst.r, dst.g, dst.b], [src.r, src.g, src.b], t);
        Rgba {
            r: rgb[0],
            g: rgb[1],
            b: rgb[2],
            a: out_a,
        }
    } else {
        let da = dst.a * (1.0 - sa);
        Rgba {
            r: (src.r * sa + dst.r * da) / out_a,
            g: (src.g * sa + dst.g * da) / out_a,
            b: (src.b * sa + dst.b * da) / out_a,
            a: out_a,
        }
    }
}

/// Weighted / averaged ink sampling for Dulling. Mirrors
/// `KisColorSmudgeSampleUtils::sampleColor` blow-rect (`:152-156`) and the
/// weighted (`WeightedSampleWrapper`) vs averaged (`AveragedSampleWrapper`)
/// wrappers, including the single restart with a slightly bigger radius.
pub fn sample_dulling_color<S: ?Sized + Surface>(
    surface: &S,
    src_left: i32,
    src_top: i32,
    mask: &AutoBrushMask,
    radius: f32,
    weighted: bool,
) -> Rgba {
    let mw = mask.width as i32;
    let mh = mask.height as i32;
    // Center of the source dab (Krita: `srcRect` center = brushed area center).
    let cx = src_left + mw / 2;
    let cy = src_top + mh / 2;

    let max_rad = if weighted { 1.0 } else { 3.0 };
    let mut rad = radius.clamp(0.0, max_rad);
    loop {
        // Krita `blowRect(srcRect, 0.5 * (radius - 1.0)) | minimalRect`.
        let (x0, y0, x1, y1) = if rad > 0.0 {
            let dx = (0.5 * (rad - 1.0) * mw as f32).round() as i32;
            let dy = (0.5 * (rad - 1.0) * mh as f32).round() as i32;
            let x0 = src_left - dx;
            let y0 = src_top - dy;
            let x1 = src_left + mw + dx;
            let y1 = src_top + mh + dy;
            if x1 <= x0 || y1 <= y0 {
                (cx, cy, cx + 1, cy + 1)
            } else {
                (x0, y0, x1, y1)
            }
        } else {
            (cx, cy, cx + 1, cy + 1)
        };

        // Clamp to the canvas.
        let sw = surface.width() as i32;
        let sh = surface.height() as i32;
        let cx0 = x0.clamp(0, sw);
        let cy0 = y0.clamp(0, sh);
        let cx1 = x1.clamp(0, sw);
        let cy1 = y1.clamp(0, sh);
        if cx1 <= cx0 || cy1 <= cy0 {
            return Rgba::TRANSPARENT;
        }

        let (mut sum_w, mut sum_a, mut sum_ra, mut sum_ga, mut sum_ba) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for sy in cy0..cy1 {
            for sx in cx0..cx1 {
                let w = if weighted {
                    // WeightedSampleWrapper: weight = mask at the corresponding
                    // texel; 0 outside the mask rect.
                    let mrel_x = sx - src_left;
                    let mrel_y = sy - src_top;
                    if mrel_x >= 0 && mrel_y >= 0 && mrel_x < mw && mrel_y < mh {
                        mask.at(mrel_x as usize, mrel_y as usize) as f64
                    } else {
                        0.0
                    }
                } else {
                    // AveragedSampleWrapper: uniform weight.
                    1.0
                };
                if w <= 0.0 {
                    continue;
                }
                let c = surface.get(sx as usize, sy as usize);
                let a = c.a as f64;
                sum_w += w;
                sum_a += w * a;
                sum_ra += w * a * c.r as f64;
                sum_ga += w * a * c.g as f64;
                sum_ba += w * a * c.b as f64;
            }
        }

        if sum_w <= f64::EPSILON {
            return Rgba::TRANSPARENT;
        }

        // WeightedSampleWrapper::shouldRestartWithBiggerRadius(): if the total
        // sampled weight is tiny (most sampled pixels masked out) and the radius
        // can grow, retry once with radius + 0.05.
        if weighted && sum_w < (128.0 / 255.0) && rad < 1.0 {
            rad = (rad + 0.05).min(1.0);
            continue;
        }

        let mean_a = sum_a / sum_w;
        if mean_a <= f64::EPSILON {
            return Rgba::TRANSPARENT;
        }
        return Rgba {
            r: (sum_ra / sum_a) as f32,
            g: (sum_ga / sum_a) as f32,
            b: (sum_ba / sum_a) as f32,
            a: mean_a as f32,
        };
    }
}

/// Per-dab inputs and per-stroke scratch for [`paint_krita_dab`].
pub(super) struct KritaDabCtx<'a> {
    /// Full decoded preset (`PixelBrushParams`): real brush tip (`Auto` or a
    /// sampled `.gbr`/`.gih`/`.png`) plus `ratio`/`rotation`/`softness`/`mirror`/
    /// `scatter`/`size` dynamics. `None` = legacy circular mask.
    pub(super) base: Option<&'a PixelBrushParams>,
    /// Pressure/sensor curves for `SmudgeRate`/`ColorRate`/`SmudgeRadius`
    /// (Krita `KisColorSmudgeOp` options). `None` = the scalar params apply.
    pub(super) curves: Option<&'a ColorSmudgeCurves>,
    /// Sensor input of this dab (built from the `PenSample` by the caller).
    pub(super) input: SensorInput,
    /// Per-stroke sensor accumulators.
    pub(super) metrics: &'a mut StrokeMetrics,
    /// Painted-dab counter (multi-frame `.gih` frame selection).
    pub(super) dab_index: &'a mut u32,
    /// Reusable mask scratch (`AutoBrushMask::into_data` → next dab).
    pub(super) mask_buf: &'a mut Vec<f32>,
    /// Scratch buffer for one dab's blended pixels.
    pub(super) blend_buf: &'a mut Vec<Rgba>,
    /// Reusable per-dab scratch of final effective coverage `eff` for pixels
    /// painted by Step 3 (0 elsewhere, so Step 3 skips in one branch).
    pub(super) eff_buf: &'a mut Vec<f32>,
    /// Per-stroke texture offset (drawn once when `base.texture` is active).
    pub(super) tex_offset: &'a mut Option<(f32, f32)>,
}

/// One Color Smudge dab, faithful to `KisColorSmudgeOp::paintAt`: the first dab
/// only anchors (`m_firstRun`), later dabs read the previous dab's region, apply
/// the smear/dulling pass, then the color-rate pass, then the final masked blit.
pub(super) fn paint_krita_dab<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    last_pos: &mut Option<(f32, f32)>,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut KritaDabCtx<'_>,
) {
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

    // Keep `blend_buf` separate from `surface`: `src` (`src_left`/`src_top`)
    // overlaps `dst` (`dst_left`/`dst_top`) whenever the dab moves, and Step 3
    // must composite against the untouched pre-dab canvas. Loop A computes
    // Steps 1+2 ONLY for pixels that Step 3 actually paints (skipping inactive
    // pixels never changes `blend_buf` values that Step 3 reads), and caches
    // `eff` so texture/cutoff is evaluated once per pixel instead of twice.
    if ctx.blend_buf.len() != mw * mh {
        ctx.blend_buf.resize(mw * mh, Rgba::TRANSPARENT);
    }
    if ctx.eff_buf.len() < mw * mh {
        ctx.eff_buf.resize(mw * mh, 0.0);
    }
    // `resize` on shrink keeps old values: zero the active slice explicitly so
    // skipped pixels never carry a stale non-zero `eff` from a previous dab.
    ctx.eff_buf[..mw * mh].fill(0.0);

    let sw = surface.width() as i32;
    let sh = surface.height() as i32;
    let comp_op = ctx.base.map(|b| b.composite_op);
    let erasing = comp_op == Some(BrushCompositeOp::Erase);
    let cr_on = rates.color_rate_opacity > f32::EPSILON;

    // Dulling samples the average ink once per dab (Krita does it once).
    // When `dulling_rate_opacity == 0.0`, `composite_over`'s `sa` is exactly
    // 0.0: `avg.r/g/b` never contribute (`avg * 0.0 == 0.0`, and active mix with
    // `t == 0.0` returns `dst` early in `mix_colors_stable`), so skip the scan.
    let dulling_avg = if params.mode == SmudgeMode::Dulling {
        Some(if rates.dulling_rate_opacity == 0.0 {
            Rgba::TRANSPARENT
        } else {
            sample_dulling_color(
                surface,
                src_left,
                src_top,
                &mask,
                eff_smudge_radius,
                params.use_new_engine,
            )
        })
    } else {
        None
    };

    // ---- Fused Step 1 + Step 2 (active pixels only) ----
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
                m = apply_texture(texture, m, t, strength);
                if m <= 0.0 {
                    continue;
                }
            }
            let eff = (m * rates.final_opacity).clamp(0.0, 1.0);
            if eff <= f32::EPSILON {
                continue;
            }
            let idx = my * mw + mx;
            ctx.eff_buf[idx] = eff;

            let dst = surface.get(dpx as usize, dpy as usize);
            let mut blended = match params.mode {
                SmudgeMode::Smearing => {
                    let spx = src_left + mx as i32;
                    let spy = src_top + my as i32;
                    let src = if spx >= 0 && spy >= 0 && spx < sw && spy < sh {
                        surface.get(spx as usize, spy as usize)
                    } else {
                        Rgba::TRANSPARENT
                    };
                    if rates.smear_copy {
                        composite_copy(dst, src, rates.smear_rate_opacity, params.color_mix_mode)
                    } else {
                        composite_over(dst, src, rates.smear_rate_opacity, params.color_mix_mode)
                    }
                }
                SmudgeMode::Dulling => {
                    let avg = dulling_avg.unwrap_or(Rgba::TRANSPARENT);
                    composite_over(dst, avg, rates.dulling_rate_opacity, params.color_mix_mode)
                }
            };
            if cr_on {
                blended = composite_over(
                    blended,
                    params.color,
                    rates.color_rate_opacity,
                    params.color_mix_mode,
                );
            }
            ctx.blend_buf[idx] = blended;
        }
    }

    // ---- Step 3: final masked blit onto the surface ----
    // Per-brush composite op (Krita `CompositeOp`): `Normal` keeps the verbatim
    // CS4a blit; any other mode blends `cur` with the dab through the shared
    // `blend_pixel_with_op` (and `Erase` is destination-out, like `pixel/dab.rs`).
    for my in 0..mh {
        for mx in 0..mw {
            let idx = my * mw + mx;
            let eff = ctx.eff_buf[idx];
            if eff <= f32::EPSILON {
                continue;
            }
            let dpx = dst_left + mx as i32;
            let dpy = dst_top + my as i32;
            let cur = surface.get(dpx as usize, dpy as usize);
            let blend = ctx.blend_buf[idx];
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
                        composite_copy(cur, blend, eff, params.color_mix_mode)
                    } else {
                        composite_over(cur, blend, eff, params.color_mix_mode)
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
        ctx: &mut KritaDabCtx<'_>,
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
                            composite_copy(
                                dst,
                                src,
                                rates.smear_rate_opacity,
                                params.color_mix_mode,
                            )
                        } else {
                            composite_over(
                                dst,
                                src,
                                rates.smear_rate_opacity,
                                params.color_mix_mode,
                            )
                        }
                    }
                    SmudgeMode::Dulling => {
                        let avg = dulling_avg.unwrap_or(Rgba::TRANSPARENT);
                        composite_over(dst, avg, rates.dulling_rate_opacity, params.color_mix_mode)
                    }
                };
                local_blend[my * mw + mx] = blended;
            }
        }

        // ---- Step 2: color-rate pass (blend the brush colour into blend_buf) ----
        if rates.color_rate_opacity > f32::EPSILON {
            for px in local_blend.iter_mut() {
                *px = composite_over(
                    *px,
                    params.color,
                    rates.color_rate_opacity,
                    params.color_mix_mode,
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
                    m = apply_texture(texture, m, t, strength);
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
                            composite_copy(cur, blend, eff, params.color_mix_mode)
                        } else {
                            composite_over(cur, blend, eff, params.color_mix_mode)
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

                                let mut ctx_new = KritaDabCtx {
                                    base: b_dyn.as_ref(),
                                    curves: None,
                                    input: input_new,
                                    metrics: &mut metrics_new,
                                    dab_index: &mut dab_new,
                                    mask_buf: &mut mask_buf_new,
                                    blend_buf: &mut blend_new,
                                    eff_buf: &mut eff_new,
                                    tex_offset: &mut tex_off_new,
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

                                let mut ctx_ref = KritaDabCtx {
                                    base: b_dyn.as_ref(),
                                    curves: None,
                                    input: input_ref,
                                    metrics: &mut metrics_ref,
                                    dab_index: &mut dab_ref,
                                    mask_buf: &mut mask_buf_ref,
                                    blend_buf: &mut dummy_blend_ref,
                                    eff_buf: &mut dummy_eff_ref,
                                    tex_offset: &mut tex_off_ref,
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
