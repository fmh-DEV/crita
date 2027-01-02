//! Dab strategies of Color Smudge (`Mask`, `MaskLegacy`, `Lightness`, `Stamp`)
//! ported from `KisColorSmudgeOp` (Krita 6.0.2.1 faithful core:
//! `KisColorSmudgeStrategyBase.cpp` / `Mask.cpp` / `MaskLegacy.cpp` /
//! `KisColorSmudgeSampleUtils.h`): Legacy vs NewEngine, Smearing vs Dulling,
//! `smear_alpha` (COPY/OVER), `SmudgeRadius` blow-rect sampling, and optional
//! K-M / PBM ink mixing.

use crate::color::spectral::SpectralColor;
use crate::color::{mix_colors, mix_colors_stable, ColorMixMode};
use crate::composite::BrushCompositeOp;
use crate::mask::AutoBrushMask;
#[cfg(feature = "parallel")]
use crate::mask::PARALLEL_PIXEL_THRESHOLD;
use crate::paintops::pixel::dynamics::{
    apply_texture_with_mode, dynamics, stroke_texture_offset, texture_pattern_value_at,
};
use crate::paintops::{CutoffPolicy, PixelBrushParams, Texture, TexturingMode};
use crate::sensors::{SensorInput, StrokeMetrics};
#[cfg(test)]
use crate::surface::Image;
use crate::surface::{Rgba, Surface};
use crate::tip::BrushType;
#[cfg(feature = "parallel")]
use rayon::prelude::*;

use super::overlay::{dulling_sample_rect, OverlayDevice};
use super::params::{ColorSmudgeCurves, ColorSmudgeParams, PaintThicknessMode, SmudgeMode};

mod lightness;
mod stamp;
#[cfg(test)]
mod tests;

use lightness::paint_lightness_dab;
use stamp::paint_stamp_dab;

pub(crate) use lightness::{LightnessScratch, SparseTileSurface};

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
#[cfg(test)]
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
#[cfg(test)]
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

/// Near-equal colour guard local to Color Smudge's `MixCache` (tighter than the
/// Pixel brush's global `STABLE_MIX_EPS` so fine smudge gradients do not stick on
/// ~0.8% plateaus). Exact/near-exact repeats within `1/1024` still return `dst`.
const SMUDGE_MIX_EPS: f32 = 1.0 / 1024.0;

/// Per-row 1-slot memo for active colour mixing (keyed by exact f32 bits).
/// Only used for active modes (`Spectral`/`Pbm`); `None` delegates straight to
/// `blend_rgb` so literal lerp math is never touched.
#[derive(Clone, Copy, Default)]
struct MixCache {
    valid: bool,
    dst: [u32; 3],
    src: [u32; 3],
    t: u32,
    out: [f32; 3],
}

impl MixCache {
    #[inline]
    fn mix(
        &mut self,
        mode: ColorMixMode,
        dst: [f32; 3],
        src: [f32; 3],
        t: f32,
        pre: Option<&SpectralColor>,
    ) -> [f32; 3] {
        if !mode.is_active() {
            return blend_rgb(mode, dst, src, t);
        }
        if t <= 0.0 {
            return dst;
        }
        if (dst[0] - src[0]).abs() <= SMUDGE_MIX_EPS
            && (dst[1] - src[1]).abs() <= SMUDGE_MIX_EPS
            && (dst[2] - src[2]).abs() <= SMUDGE_MIX_EPS
        {
            return dst;
        }
        let db = [dst[0].to_bits(), dst[1].to_bits(), dst[2].to_bits()];
        let sb = [src[0].to_bits(), src[1].to_bits(), src[2].to_bits()];
        let tb = t.to_bits();
        if self.valid && self.dst == db && self.src == sb && self.t == tb {
            return self.out;
        }
        let out = match (mode, pre) {
            (ColorMixMode::Spectral, Some(sp)) => sp.mix_dst(dst, t),
            _ => mix_colors(mode, dst, src, t),
        };
        self.valid = true;
        self.dst = db;
        self.src = sb;
        self.t = tb;
        self.out = out;
        out
    }
}

#[inline]
fn composite_copy_linear(dst: Rgba, src: Rgba, opacity: f32) -> Rgba {
    let t = opacity.clamp(0.0, 1.0);
    let da = dst.a * (1.0 - t);
    let sa = src.a * t;
    let out_a = da + sa;
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    Rgba {
        r: (dst.r * da + src.r * sa) / out_a,
        g: (dst.g * da + src.g * sa) / out_a,
        b: (dst.b * da + src.b * sa) / out_a,
        a: out_a,
    }
}

#[inline]
fn composite_over_linear(dst: Rgba, src: Rgba, opacity: f32) -> Rgba {
    let sa = (src.a * opacity).clamp(0.0, 1.0);
    let out_a = sa + dst.a * (1.0 - sa);
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    let da = dst.a * (1.0 - sa);
    Rgba {
        r: (src.r * sa + dst.r * da) / out_a,
        g: (src.g * sa + dst.g * da) / out_a,
        b: (src.b * sa + dst.b * da) / out_a,
        a: out_a,
    }
}

#[inline]
fn composite_copy_cached(
    dst: Rgba,
    src: Rgba,
    opacity: f32,
    mix_mode: ColorMixMode,
    pre: Option<&SpectralColor>,
    cache: &mut MixCache,
) -> Rgba {
    let t = opacity.clamp(0.0, 1.0);
    let da = dst.a * (1.0 - t);
    let sa = src.a * t;
    let out_a = da + sa;
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    if mix_mode.is_active() && dst.a > f32::EPSILON && src.a > f32::EPSILON {
        let mix_t = (sa / out_a).clamp(0.0, 1.0);
        let rgb = cache.mix(
            mix_mode,
            [dst.r, dst.g, dst.b],
            [src.r, src.g, src.b],
            mix_t,
            pre,
        );
        Rgba {
            r: rgb[0],
            g: rgb[1],
            b: rgb[2],
            a: out_a,
        }
    } else {
        composite_copy_linear(dst, src, opacity)
    }
}

#[inline]
fn composite_over_cached(
    dst: Rgba,
    src: Rgba,
    opacity: f32,
    mix_mode: ColorMixMode,
    pre: Option<&SpectralColor>,
    cache: &mut MixCache,
) -> Rgba {
    let sa = (src.a * opacity).clamp(0.0, 1.0);
    let out_a = sa + dst.a * (1.0 - sa);
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    if mix_mode.is_active() && dst.a > f32::EPSILON {
        let t = (sa / out_a).clamp(0.0, 1.0);
        let rgb = cache.mix(
            mix_mode,
            [dst.r, dst.g, dst.b],
            [src.r, src.g, src.b],
            t,
            pre,
        );
        Rgba {
            r: rgb[0],
            g: rgb[1],
            b: rgb[2],
            a: out_a,
        }
    } else {
        composite_over_linear(dst, src, opacity)
    }
}

/// Copy-only parameters shared by per-row Step 1+2 and Step 3 workers.
#[derive(Clone, Copy)]
struct DabRowParams {
    mw: usize,
    sw: i32,
    sh: i32,
    dst_left: i32,
    dst_top: i32,
    src_left: i32,
    src_top: i32,
    erasing: bool,
    cr_on: bool,
    mode: SmudgeMode,
    mix_mode: ColorMixMode,
    color: Rgba,
    dulling_avg: Option<Rgba>,
    rates: SmudgeRates,
    color_spec: Option<SpectralColor>,
    dull_spec: Option<SpectralColor>,
}

/// Effective texture alpha mode for ColorSmudge (`KisColorSmudgeOp`).
/// `KisColorSmudgeOp` constructs `KisBrushBasedPaintOp(settings, painter)` without
/// texture flags (`plugins/paintops/colorsmudge/kis_colorsmudgeop.cpp:49`), defaulting
/// to `KisBrushTextureFlags::None` (`plugins/paintops/libpaintop/kis_brush_based_paintop.h:53`;
/// forwarded to `KisTextureOption` at `kis_brush_based_paintop.cpp:68-75`).
/// Consequently `KisTextureOption::fillProperties`
/// (`plugins/paintops/libpaintop/kis_texture_option.cpp:70-76`) coerces `LIGHTNESS`
/// (2) and `GRADIENT` (3) to `SUBTRACT` (1), and the ColorSmudge texture widget
/// does not even offer Lightness/Gradient entries
/// (`kis_colorsmudgeop_settings_widget.cpp:109`, `kis_texture_chooser.cpp:50-58`).
/// Texture is applied in `postProcessDab` (`KisDabCacheUtils.cpp:102-103`) to the
/// dab's alpha before `m_maskDab` is built. Verified live against Krita 6.0.2.1:
/// modes 2 and 3 render bit-identical PNGs to mode 1 (`Subtract`) in all four
/// ColorSmudge strategies. Pixel Brush (`SupportsLightnessMode | SupportsGradientMode`,
/// `kis_brushop.cpp:48`) is untouched and keeps colour recolouring.
#[inline]
fn cs_texture_mode(texture: &Texture) -> TexturingMode {
    match texture.mode {
        TexturingMode::Lightness | TexturingMode::Gradient => TexturingMode::Subtract,
        other => other,
    }
}

/// Step 1 + Step 2 for one mask row `my`: evaluates coverage/texture into
/// `eff_row` and blended dab colours into `blend_row`. Local 1-slot caches only.
fn fill_active_row(
    my: usize,
    mask: &AutoBrushMask,
    tex: Option<&(&Texture, f32, (f32, f32))>,
    p: &DabRowParams,
    blend_row: &mut [Rgba],
    eff_row: &mut [f32],
    mut get_px: impl FnMut(i32, i32) -> Rgba,
) {
    eff_row.fill(0.0);
    let mut step1_cache = MixCache::default();
    let mut step2_cache = MixCache::default();
    for mx in 0..p.mw {
        let dpx = p.dst_left + mx as i32;
        let dpy = p.dst_top + my as i32;
        if dpx < 0 || dpy < 0 || dpx >= p.sw || dpy >= p.sh {
            continue;
        }
        let mut m = mask.at(mx, my);
        if m <= 0.0 {
            continue;
        }
        if let Some(&tex_tuple) = tex {
            let (texture, strength, delta) = tex_tuple;
            let t = texture_pattern_value_at(texture, dpx as f32, dpy as f32, delta);
            let t = texture.adjust(t, p.erasing);
            if texture.cutoff_policy == CutoffPolicy::CutoffBrush
                && (t < texture.cutoff_lo() || t > texture.cutoff_hi())
            {
                continue;
            }
            m = apply_texture_with_mode(texture, cs_texture_mode(texture), m, t, strength);
            if m <= 0.0 {
                continue;
            }
        }
        let eff = (m * p.rates.final_opacity).clamp(0.0, 1.0);
        if eff <= f32::EPSILON {
            continue;
        }
        eff_row[mx] = eff;

        let dst = get_px(dpx, dpy);
        let mut blended = match p.mode {
            SmudgeMode::Smearing => {
                let spx = p.src_left + mx as i32;
                let spy = p.src_top + my as i32;
                let src = if spx >= 0 && spy >= 0 && spx < p.sw && spy < p.sh {
                    get_px(spx, spy)
                } else {
                    Rgba::TRANSPARENT
                };
                if p.rates.smear_copy {
                    composite_copy_cached(
                        dst,
                        src,
                        p.rates.smear_rate_opacity,
                        p.mix_mode,
                        None,
                        &mut step1_cache,
                    )
                } else {
                    composite_over_cached(
                        dst,
                        src,
                        p.rates.smear_rate_opacity,
                        p.mix_mode,
                        None,
                        &mut step1_cache,
                    )
                }
            }
            SmudgeMode::Dulling => {
                let avg = p.dulling_avg.unwrap_or(Rgba::TRANSPARENT);
                composite_over_cached(
                    dst,
                    avg,
                    p.rates.dulling_rate_opacity,
                    p.mix_mode,
                    p.dull_spec.as_ref(),
                    &mut step1_cache,
                )
            }
        };
        if p.cr_on {
            blended = composite_over_cached(
                blended,
                p.color,
                p.rates.color_rate_opacity,
                p.mix_mode,
                p.color_spec.as_ref(),
                &mut step2_cache,
            );
        }
        blend_row[mx] = blended;
    }
}

/// One pixel of Step 3 final blit. Pigment mixing (K-M / PBM) happens only in
/// Steps 1 and 2; Step 3 is Krita's linear alpha-masked blit of `blend` onto `cur`
/// (`KisColorSmudgeStrategyBase.cpp:251-258`) with `ColorMixMode::None`, so the
/// mask ramp never re-applies a spectral/PBM ring near the dab border.
#[inline]
fn step3_pixel(
    cur: Rgba,
    blend: Rgba,
    eff: f32,
    comp_op: Option<BrushCompositeOp>,
    p: &DabRowParams,
) -> Rgba {
    match comp_op {
        Some(op) if op != BrushCompositeOp::Normal => {
            if op == BrushCompositeOp::Erase {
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
            if p.rates.final_copy {
                composite_copy_linear(cur, blend, eff)
            } else {
                composite_over_linear(cur, blend, eff)
            }
        }
    }
}

/// Step 3 final masked blit for one row whose pixels are inside canvas bounds.
fn composite_active_row(
    p: &DabRowParams,
    comp_op: Option<BrushCompositeOp>,
    blend_row: &[Rgba],
    eff_row: &[f32],
    dst_row: &mut [Rgba],
) {
    for mx in 0..p.mw {
        let eff = eff_row[mx];
        if eff <= f32::EPSILON {
            continue;
        }
        let dpx = p.dst_left + mx as i32;
        if dpx < 0 || dpx >= p.sw {
            continue;
        }
        let cur = dst_row[dpx as usize];
        let blend = blend_row[mx];
        dst_row[dpx as usize] = step3_pixel(cur, blend, eff, comp_op, p);
    }
}

/// Step 3 final masked blit for a whole target surface. Bit-exact serial and
/// parallel (`rows_mut` row bands); serial
/// `get`/`set_pixel` fallback for non-contiguous surfaces. Used to mirror
/// Step 3 into the projection overlay in `OverlayMode` (`m_overlayPainter`),
/// matching Krita's `KisColorSmudgeStrategyWithOverlay.cpp:62-70` and
/// `KisColorSmudgeStrategyBase.cpp:251-260`, and for Stamp's own Step 3.
#[allow(clippy::too_many_arguments)]
fn step3_blit<S: ?Sized + Surface>(
    target: &mut S,
    p: &DabRowParams,
    comp_op: Option<BrushCompositeOp>,
    blend_buf: &[Rgba],
    eff_buf: &[f32],
    mh: usize,
    use_par: bool,
) {
    let sw = target.width() as i32;
    let sh = target.height() as i32;
    let mw = p.mw;
    let dst_left = p.dst_left;
    let dst_top = p.dst_top;
    let dst_y0 = dst_top.max(0) as usize;
    let dst_y1 = (dst_top + mh as i32).min(sh).max(0) as usize;
    if dst_y0 >= dst_y1 || sw <= 0 {
        return;
    }
    let my_start = (dst_y0 as i32 - dst_top) as usize;
    let row_count = dst_y1 - dst_y0;

    #[cfg(feature = "parallel")]
    let mut ran_parallel = false;
    #[cfg(feature = "parallel")]
    if use_par {
        let b_start = my_start * mw;
        let b_end = (my_start + row_count) * mw;
        let b_slice = &blend_buf[b_start..b_end];
        let e_slice = &eff_buf[b_start..b_end];
        if let Some((dst_rows, stride)) = target.rows_mut(dst_y0, dst_y1) {
            dst_rows
                .par_chunks_mut(stride)
                .zip(b_slice.par_chunks(mw))
                .zip(e_slice.par_chunks(mw))
                .for_each(|((dst_row, blend_row), eff_row)| {
                    composite_active_row(p, comp_op, blend_row, eff_row, dst_row);
                });
            ran_parallel = true;
        }
    }
    #[cfg(feature = "parallel")]
    let do_serial = !ran_parallel;
    #[cfg(not(feature = "parallel"))]
    let do_serial = true;
    #[cfg(not(feature = "parallel"))]
    let _ = use_par;

    if do_serial {
        if let Some((dst_rows, stride)) = target.rows_mut(dst_y0, dst_y1) {
            for r in 0..row_count {
                let dst_row = &mut dst_rows[r * stride..(r + 1) * stride];
                let my = my_start + r;
                let blend_row = &blend_buf[my * mw..(my + 1) * mw];
                let eff_row = &eff_buf[my * mw..(my + 1) * mw];
                composite_active_row(p, comp_op, blend_row, eff_row, dst_row);
            }
        } else {
            for r in 0..row_count {
                let my = my_start + r;
                let dpy = (dst_y0 + r) as i32;
                for mx in 0..mw {
                    let eff = eff_buf[my * mw + mx];
                    if eff <= f32::EPSILON {
                        continue;
                    }
                    let dpx = dst_left + mx as i32;
                    if dpx < 0 || dpy < 0 || dpx >= sw || dpy >= sh {
                        continue;
                    }
                    let cur = target.get(dpx as usize, dpy as usize);
                    let blend = blend_buf[my * mw + mx];
                    let out = step3_pixel(cur, blend, eff, comp_op, p);
                    target.set_pixel(dpx as usize, dpy as usize, out);
                }
            }
        }
    }
}

/// Step 3 mirror into an `OverlayDevice`: Lazy tiles run per 128×128 slice
/// (parallel across disjoint tiles when `use_par`), Dense falls back to
/// contiguous `step3_blit`. Bit-exact with `step3_blit` on the same device.
#[allow(clippy::too_many_arguments)]
fn step3_blit_overlay(
    target: &mut OverlayDevice,
    p: &DabRowParams,
    comp_op: Option<BrushCompositeOp>,
    blend_buf: &[Rgba],
    eff_buf: &[f32],
    mh: usize,
    use_par: bool,
) {
    let sw = target.width() as i32;
    let sh = target.height() as i32;
    let mw = p.mw;
    let dst_left = p.dst_left;
    let dst_top = p.dst_top;
    let dst_x0 = dst_left.max(0).min(sw) as usize;
    let dst_y0 = dst_top.max(0).min(sh) as usize;
    let dst_x1 = (dst_left + mw as i32).min(sw).max(0) as usize;
    let dst_y1 = (dst_top + mh as i32).min(sh).max(0) as usize;
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }
    let tile_side = crate::sparse::SPARSE_TILE_SIZE;
    let handled = target.for_each_lazy_tile_mut(
        dst_x0,
        dst_y0,
        dst_x1,
        dst_y1,
        use_par,
        |tile_x0, tile_y0, tile| {
            let rx0 = dst_x0.max(tile_x0);
            let rx1 = dst_x1.min(tile_x0 + tile_side);
            let ry0 = dst_y0.max(tile_y0);
            let ry1 = dst_y1.min(tile_y0 + tile_side);
            let count = rx1 - rx0;
            for dpy in ry0..ry1 {
                let my = (dpy as i32 - dst_top) as usize;
                let ly = dpy - tile_y0;
                let lx0 = rx0 - tile_x0;
                let mx0 = (rx0 as i32 - dst_left) as usize;
                let dst_sub = &mut tile[ly * tile_side + lx0..ly * tile_side + lx0 + count];
                let blend_sub = &blend_buf[my * mw + mx0..my * mw + mx0 + count];
                let eff_sub = &eff_buf[my * mw + mx0..my * mw + mx0 + count];
                for i in 0..count {
                    let eff = eff_sub[i];
                    if eff <= f32::EPSILON {
                        continue;
                    }
                    dst_sub[i] = step3_pixel(dst_sub[i], blend_sub[i], eff, comp_op, p);
                }
            }
        },
    );
    if !handled {
        step3_blit(target, p, comp_op, blend_buf, eff_buf, mh, use_par);
    }
}

/// Validates projection `overlay` dimensions once at strategy entry so Step 1,
/// dulling sampling and Step 3 never mix layer and projection sources: debug
/// builds assert on mismatch, release builds disable `overlay` consistently.
#[inline]
fn checked_overlay(
    buf: Option<&mut OverlayDevice>,
    sw: usize,
    sh: usize,
) -> Option<&mut OverlayDevice> {
    buf.filter(|ob| {
        let ok = ob.width() == sw && ob.height() == sh;
        debug_assert!(
            ok,
            "overlay_buf dimensions ({}x{}) must match surface ({}x{})",
            ob.width(),
            ob.height(),
            sw,
            sh
        );
        ok
    })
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
pub(super) struct SmudgeDabCtx<'a> {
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
    /// Optional per-stroke projection overlay device for `OverlayMode`
    /// (`MergedPaint`): seeded from the projection provider or snapshot by
    /// `ColorSmudgeBrush` only when `params.overlay_mode` is true.
    pub(super) overlay_buf: Option<&'a mut OverlayDevice>,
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
    ctx: &mut SmudgeDabCtx<'_>,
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
    // OverlayMode source device is `image->projection()` overlay
    // (`KisColorSmudgeStrategyWithOverlay.cpp:26-33`, `KisColorSmudgeSource.cpp:56-59`).
    // When `overlay_mode == false`, `overlay` is `None` and every branch below
    // takes the exact pre-existing layer/surface path with zero extra work.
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
                params.use_new_engine,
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
            // `sampleDullingColor` samples `srcSampleDevice` (`StrategyBase.cpp:192-196`).
            sample_dulling_color(
                ob,
                src_left,
                src_top,
                &mask,
                eff_smudge_radius,
                params.use_new_engine,
            )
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

    // Precompute constant-colour spectral data once per dab (only for Spectral).
    let color_spec = if cr_on && params.color_mix_mode == ColorMixMode::Spectral {
        Some(SpectralColor::from_srgb([
            params.color.r,
            params.color.g,
            params.color.b,
        ]))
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
    let row_params = DabRowParams {
        mw,
        sw,
        sh,
        dst_left,
        dst_top,
        src_left,
        src_top,
        erasing,
        cr_on,
        mode: params.mode,
        mix_mode: params.color_mix_mode,
        color: params.color,
        dulling_avg,
        rates,
        color_spec,
        dull_spec,
    };

    #[cfg(feature = "parallel")]
    let use_par =
        params.color_mix_mode.is_active() && mw.saturating_mul(mh) >= PARALLEL_PIXEL_THRESHOLD;
    #[cfg(not(feature = "parallel"))]
    let use_par = false;

    // ---- Fused Step 1 + Step 2 (active pixels only) ----
    // Scoped so the immutable `surface` slice borrow ends before Step 3's
    // `surface.rows_mut` call.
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
                            &row_params,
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
            // `blendInBackgroundWithSmearing`/`WithDulling` initialize `dst` via
            // `src->readBytes(dst->data(), dstRect)` (`StrategyBase.cpp:271,295`),
            // so in OverlayMode BOTH `dst` and smear `src` come from projection.
            let mut ov_cursor = overlay.as_deref().map(OverlayDevice::read_cursor);
            for my in 0..mh {
                let blend_row = &mut ctx.blend_buf[my * mw..(my + 1) * mw];
                let eff_row = &mut ctx.eff_buf[my * mw..(my + 1) * mw];
                fill_active_row(
                    my,
                    &mask,
                    tex.as_ref(),
                    &row_params,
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

    // ---- Step 3: final masked blit onto the surface ----
    let dst_y0 = dst_top.max(0) as usize;
    let dst_y1 = (dst_top + mh as i32).min(sh) as usize;
    if dst_y0 < dst_y1 {
        let my_start = (dst_y0 as i32 - dst_top) as usize;
        let row_count = dst_y1 - dst_y0;

        #[cfg(feature = "parallel")]
        let mut ran_parallel = false;
        #[cfg(feature = "parallel")]
        if use_par {
            let b_start = my_start * mw;
            let b_end = (my_start + row_count) * mw;
            let b_slice = &ctx.blend_buf[b_start..b_end];
            let e_slice = &ctx.eff_buf[b_start..b_end];
            if let Some((dst_rows, stride)) = surface.rows_mut(dst_y0, dst_y1) {
                dst_rows
                    .par_chunks_mut(stride)
                    .zip(b_slice.par_chunks(mw))
                    .zip(e_slice.par_chunks(mw))
                    .for_each(|((dst_row, blend_row), eff_row)| {
                        composite_active_row(&row_params, comp_op, blend_row, eff_row, dst_row);
                    });
                ran_parallel = true;
            }
        }

        #[cfg(feature = "parallel")]
        let do_serial = !ran_parallel;
        #[cfg(not(feature = "parallel"))]
        let do_serial = true;

        if do_serial {
            if let Some((dst_rows, stride)) = surface.rows_mut(dst_y0, dst_y1) {
                for r in 0..row_count {
                    let dst_row = &mut dst_rows[r * stride..(r + 1) * stride];
                    let my = my_start + r;
                    let blend_row = &ctx.blend_buf[my * mw..(my + 1) * mw];
                    let eff_row = &ctx.eff_buf[my * mw..(my + 1) * mw];
                    composite_active_row(&row_params, comp_op, blend_row, eff_row, dst_row);
                }
            } else {
                for r in 0..row_count {
                    let my = my_start + r;
                    let dpy = (dst_y0 + r) as i32;
                    for mx in 0..mw {
                        let eff = ctx.eff_buf[my * mw + mx];
                        if eff <= f32::EPSILON {
                            continue;
                        }
                        let dpx = dst_left + mx as i32;
                        if dpx < 0 || dpy < 0 || dpx >= sw || dpy >= sh {
                            continue;
                        }
                        let cur = surface.get(dpx as usize, dpy as usize);
                        let blend = ctx.blend_buf[my * mw + mx];
                        let out = step3_pixel(cur, blend, eff, comp_op, &row_params);
                        surface.set_pixel(dpx as usize, dpy as usize, out);
                    }
                }
            }
        }
    }

    // `WithOverlay::finalPainters` also blits Step 3 into `m_imageOverlayDevice`
    // (`KisColorSmudgeStrategyWithOverlay.cpp:52-69,88-104`) so intra-stroke
    // projection reads accumulate this stroke's dabs; layer itself was written
    // above and `image->projection()` is never overwritten out-of-band.
    if let Some(ob) = overlay {
        step3_blit_overlay(
            ob,
            &row_params,
            comp_op,
            ctx.blend_buf,
            ctx.eff_buf,
            mh,
            use_par,
        );
    }

    // Reclaim the mask scratch for the next dab (zero re-allocation).
    *ctx.mask_buf = mask.into_data();
    *last_pos = Some((cx, cy));
    *ctx.dab_index = ctx.dab_index.wrapping_add(1);
}

// ---------------------------------------------------------------------------
// StrategyLightness (`KisColorSmudgeStrategyLightness`, v6.0.2.1) + PaintThickness
// ---------------------------------------------------------------------------

/// Routes ColorSmudge dabs to the strategy selected in
/// `kis_colorsmudgeop.cpp:81-110` (`StrategyLightness` for LightnessMap,
/// `StrategyStamp` for IMAGESTAMP/GRADIENTMAP, `paint_krita_dab` for AlphaMask).
pub(super) fn paint_dab_dispatch<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut SmudgeDabCtx<'_>,
    scratch: &mut LightnessScratch<'_>,
) {
    let app = ctx
        .base
        .map(|b| b.sampled.effective_application())
        .unwrap_or(crate::tip::BrushApplication::AlphaMask);
    match app {
        crate::tip::BrushApplication::LightnessMap => {
            paint_lightness_dab(params, surface, x, y, pressure, ctx, scratch);
        }
        crate::tip::BrushApplication::ColorImage | crate::tip::BrushApplication::GradientMap => {
            paint_stamp_dab(params, surface, x, y, pressure, ctx, scratch.last_pos);
        }
        _ => paint_krita_dab(params, surface, scratch.last_pos, x, y, pressure, ctx),
    }
}
