//! Faithful port of the Krita 6.0.2.1 Color Smudge core
//! (`KisColorSmudgeStrategyBase.cpp` / `Mask.cpp` / `MaskLegacy.cpp` /
//! `KisColorSmudgeSampleUtils.h`): Legacy vs NewEngine, Smearing vs Dulling,
//! `smear_alpha` (COPY/OVER), `SmudgeRadius` blow-rect sampling, and optional
//! K-M / PBM ink mixing.

use crate::color::spectral::SpectralColor;
use crate::color::{mix_colors_stable, ColorMixMode, STABLE_MIX_EPS};
use crate::composite::BrushCompositeOp;
use crate::mask::AutoBrushMask;
#[cfg(feature = "parallel")]
use crate::mask::PARALLEL_PIXEL_THRESHOLD;
use crate::paintops::pixel::dynamics::{
    apply_texture_with_mode, dynamics, stroke_texture_offset, texture_pattern_value_at,
};
use crate::paintops::{CutoffPolicy, PixelBrushParams, Texture, TexturingMode};
use crate::sensors::{SensorInput, StrokeMetrics};
use crate::surface::{Image, Rgba, Surface};
use crate::tip::BrushType;
#[cfg(feature = "parallel")]
use rayon::prelude::*;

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
        if (dst[0] - src[0]).abs() <= STABLE_MIX_EPS
            && (dst[1] - src[1]).abs() <= STABLE_MIX_EPS
            && (dst[2] - src[2]).abs() <= STABLE_MIX_EPS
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
            _ => mix_colors_stable(mode, dst, src, t),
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
        Rgba {
            r: (dst.r * da + src.r * sa) / out_a,
            g: (dst.g * da + src.g * sa) / out_a,
            b: (dst.b * da + src.b * sa) / out_a,
            a: out_a,
        }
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
        let da = dst.a * (1.0 - sa);
        Rgba {
            r: (src.r * sa + dst.r * da) / out_a,
            g: (src.g * sa + dst.g * da) / out_a,
            b: (src.b * sa + dst.b * da) / out_a,
            a: out_a,
        }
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
    get_px: impl Fn(i32, i32) -> Rgba,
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

/// One pixel of Step 3 final blit.
#[inline]
fn step3_pixel(
    cur: Rgba,
    blend: Rgba,
    eff: f32,
    comp_op: Option<BrushCompositeOp>,
    p: &DabRowParams,
    cache: &mut MixCache,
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
                composite_copy_cached(cur, blend, eff, p.mix_mode, None, cache)
            } else {
                composite_over_cached(cur, blend, eff, p.mix_mode, None, cache)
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
    let mut step3_cache = MixCache::default();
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
        dst_row[dpx as usize] = step3_pixel(cur, blend, eff, comp_op, p, &mut step3_cache);
    }
}

/// Step 3 final masked blit for a whole target surface. Bit-exact serial and
/// parallel (`rows_mut` row bands with per-row local `MixCache`); serial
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
                let mut step3_cache = MixCache::default();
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
                    let out = step3_pixel(cur, blend, eff, comp_op, p, &mut step3_cache);
                    target.set_pixel(dpx as usize, dpy as usize, out);
                }
            }
        }
    }
}

/// Validates projection `overlay` dimensions once at strategy entry so Step 1,
/// dulling sampling and Step 3 never mix layer and projection sources: debug
/// builds assert on mismatch, release builds disable `overlay` consistently.
#[inline]
fn checked_overlay(buf: Option<&mut Image>, sw: usize, sh: usize) -> Option<&mut Image> {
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
    /// Optional per-stroke projection overlay device for `OverlayMode`
    /// (`MergedPaint`): seeded from the image projection snapshot by
    /// `ColorSmudgeBrush` only when `params.overlay_mode` is true.
    pub(super) overlay_buf: Option<&'a mut Image>,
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
    // OverlayMode source device is `image->projection()` overlay
    // (`KisColorSmudgeStrategyWithOverlay.cpp:26-33`, `KisColorSmudgeSource.cpp:56-59`).
    // When `overlay_mode == false`, `overlay` is `None` and every branch below
    // takes the exact pre-existing layer/surface path with zero extra work.
    let overlay = if params.overlay_mode {
        checked_overlay(
            ctx.overlay_buf.as_deref_mut(),
            surface.width(),
            surface.height(),
        )
    } else {
        None
    };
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
            if let Some((src_rows, stride)) = surface.rows(row_y0, row_y1) {
                let ov_rows: Option<(&[Rgba], usize)> =
                    overlay.as_deref().and_then(|ob| ob.rows(row_y0, row_y1));
                ctx.blend_buf[..mw * mh]
                    .par_chunks_mut(mw)
                    .zip(ctx.eff_buf[..mw * mh].par_chunks_mut(mw))
                    .enumerate()
                    .for_each(|(my, (blend_row, eff_row))| {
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
                                } else {
                                    src_rows[(py as usize - row_y0) * stride + px as usize]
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
            let ov_ro: Option<&Image> = overlay.as_deref();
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
                        if let Some(ob) = ov_ro {
                            ob.get(px as usize, py as usize)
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
                    let mut step3_cache = MixCache::default();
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
                        let out =
                            step3_pixel(cur, blend, eff, comp_op, &row_params, &mut step3_cache);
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
        step3_blit(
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

use super::params::PaintThicknessMode;

/// Lazy scratch references threaded through for `StrategyLightness` only
/// (zero allocation unless a LightnessMap brush actually paints).
const LIGHTNESS_TILE: usize = 128;
const LIGHTNESS_TILE_PX: usize = LIGHTNESS_TILE * LIGHTNESS_TILE;

/// Sparse 128×128 tile map for `StrategyLightness` buffers. Empty `BTreeMap`
/// allocates zero heap memory, untouched tiles read as `Rgba::TRANSPARENT`
/// (neutral heightmap because weight alpha is 0), and `clear()` drops every
/// heap `Box` immediately (unlike `Vec::clear()` which keeps capacity).
#[derive(Default)]
pub(super) struct SparseTileSurface {
    w: usize,
    h: usize,
    tiles: std::collections::BTreeMap<(u32, u32), Box<[Rgba]>>,
}

impl SparseTileSurface {
    pub(super) fn clear(&mut self) {
        self.tiles.clear();
        self.w = 0;
        self.h = 0;
    }

    pub(super) fn reset_dims_if_changed(&mut self, w: usize, h: usize) {
        if self.w != w || self.h != h {
            self.clear();
            self.w = w;
            self.h = h;
        }
    }

    #[cfg(test)]
    pub(super) fn allocated_pixels(&self) -> usize {
        self.tiles.len() * LIGHTNESS_TILE_PX
    }

    fn ensure_zero_tile(&mut self, tx: u32, ty: u32) -> &mut [Rgba] {
        self.tiles
            .entry((tx, ty))
            .or_insert_with(|| vec![Rgba::TRANSPARENT; LIGHTNESS_TILE_PX].into_boxed_slice())
            .as_mut()
    }

    fn ensure_tile_from_surface<S: ?Sized + Surface>(&mut self, tx: u32, ty: u32, surface: &S) {
        if self.tiles.contains_key(&(tx, ty)) {
            return;
        }
        let mut buf = vec![Rgba::TRANSPARENT; LIGHTNESS_TILE_PX].into_boxed_slice();
        let x0 = tx as usize * LIGHTNESS_TILE;
        let y0 = ty as usize * LIGHTNESS_TILE;
        let x1 = (x0 + LIGHTNESS_TILE).min(self.w);
        let y1 = (y0 + LIGHTNESS_TILE).min(self.h);
        if x1 <= x0 || y1 <= y0 {
            self.tiles.insert((tx, ty), buf);
            return;
        }
        if let Some((rows, stride)) = surface.rows(y0, y1) {
            let cols = x1 - x0;
            for y in y0..y1 {
                let r = y - y0;
                let dst_start = r * LIGHTNESS_TILE;
                let src_start = r * stride + x0;
                buf[dst_start..dst_start + cols]
                    .copy_from_slice(&rows[src_start..src_start + cols]);
            }
        } else {
            for y in y0..y1 {
                for x in x0..x1 {
                    buf[(y - y0) * LIGHTNESS_TILE + (x - x0)] = surface.get(x, y);
                }
            }
        }
        self.tiles.insert((tx, ty), buf);
    }

    fn ensure_rect_from_surface<S: ?Sized + Surface>(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        surface: &S,
    ) {
        let cx0 = x0.clamp(0, self.w as i32);
        let cy0 = y0.clamp(0, self.h as i32);
        let cx1 = x1.clamp(0, self.w as i32);
        let cy1 = y1.clamp(0, self.h as i32);
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let tx0 = (cx0 as usize) / LIGHTNESS_TILE;
        let tx1 = (cx1 as usize - 1) / LIGHTNESS_TILE;
        let ty0 = (cy0 as usize) / LIGHTNESS_TILE;
        let ty1 = (cy1 as usize - 1) / LIGHTNESS_TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                self.ensure_tile_from_surface(tx as u32, ty as u32, surface);
            }
        }
    }

    /// Copies region `[rx0, rx1) × [ry0, ry1)` into a dense `rw × rh` scratch
    /// buffer (out-of-canvas or unallocated tile pixels become `TRANSPARENT`),
    /// doing one `BTreeMap` lookup per overlapped tile instead of per pixel.
    fn stage_rect(&self, rx0: i32, ry0: i32, rx1: i32, ry1: i32, out: &mut Vec<Rgba>) {
        let rw = (rx1 - rx0).max(0) as usize;
        let rh = (ry1 - ry0).max(0) as usize;
        out.clear();
        out.resize(rw * rh, Rgba::TRANSPARENT);
        let cx0 = rx0.clamp(0, self.w as i32);
        let cy0 = ry0.clamp(0, self.h as i32);
        let cx1 = rx1.clamp(0, self.w as i32);
        let cy1 = ry1.clamp(0, self.h as i32);
        if cx1 <= cx0 || cy1 <= cy0 || rw == 0 {
            return;
        }
        let tx0 = (cx0 as usize) / LIGHTNESS_TILE;
        let tx1 = (cx1 as usize - 1) / LIGHTNESS_TILE;
        let ty0 = (cy0 as usize) / LIGHTNESS_TILE;
        let ty1 = (cy1 as usize - 1) / LIGHTNESS_TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let Some(buf) = self.tiles.get(&(tx as u32, ty as u32)) else {
                    continue;
                };
                let tile_x0 = (tx * LIGHTNESS_TILE) as i32;
                let tile_y0 = (ty * LIGHTNESS_TILE) as i32;
                let ix0 = (tile_x0.max(cx0)).max(rx0);
                let ix1 = (tile_x0 + LIGHTNESS_TILE as i32).min(cx1).min(rx1);
                let iy0 = (tile_y0.max(cy0)).max(ry0);
                let iy1 = (tile_y0 + LIGHTNESS_TILE as i32).min(cy1).min(ry1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let len = (ix1 - ix0) as usize;
                for y in iy0..iy1 {
                    let src0 = ((y - tile_y0) as usize) * LIGHTNESS_TILE + (ix0 - tile_x0) as usize;
                    let dst0 = ((y - ry0) as usize) * rw + (ix0 - rx0) as usize;
                    out[dst0..dst0 + len].copy_from_slice(&buf[src0..src0 + len]);
                }
            }
        }
    }

    /// Writes back in-canvas intersection of canvas target rect `[cx0, cx1) ×
    /// [cy0, cy1)` from dense `rect` (origin `(rx0, ry0)`, stride `rw`) into
    /// ALREADY allocated tiles only (`color_only` tiles were pre-ensured).
    #[allow(clippy::too_many_arguments)]
    fn writeback_existing(
        &mut self,
        rx0: i32,
        ry0: i32,
        rw: usize,
        rect: &[Rgba],
        cx0: i32,
        cy0: i32,
        cx1: i32,
        cy1: i32,
    ) {
        self.for_each_tile_subrect(rx0, ry0, rw, rect, cx0, cy0, cx1, cy1, false);
    }

    /// Heightmap write-back preserving sparse allocation semantics: updates
    /// existing tiles in place and only allocates a missing tile when a pixel
    /// inside its in-canvas sub-rect was written with non-zero alpha.
    #[allow(clippy::too_many_arguments)]
    fn writeback_heightmap(
        &mut self,
        rx0: i32,
        ry0: i32,
        rw: usize,
        rect: &[Rgba],
        cx0: i32,
        cy0: i32,
        cx1: i32,
        cy1: i32,
    ) {
        self.for_each_tile_subrect(rx0, ry0, rw, rect, cx0, cy0, cx1, cy1, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn for_each_tile_subrect(
        &mut self,
        rx0: i32,
        ry0: i32,
        rw: usize,
        rect: &[Rgba],
        cx0: i32,
        cy0: i32,
        cx1: i32,
        cy1: i32,
        alloc_nonzero_height: bool,
    ) {
        let cx0 = cx0.clamp(0, self.w as i32);
        let cy0 = cy0.clamp(0, self.h as i32);
        let cx1 = cx1.clamp(0, self.w as i32);
        let cy1 = cy1.clamp(0, self.h as i32);
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let tx0 = (cx0 as usize) / LIGHTNESS_TILE;
        let tx1 = (cx1 as usize - 1) / LIGHTNESS_TILE;
        let ty0 = (cy0 as usize) / LIGHTNESS_TILE;
        let ty1 = (cy1 as usize - 1) / LIGHTNESS_TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let tile_x0 = (tx * LIGHTNESS_TILE) as i32;
                let tile_y0 = (ty * LIGHTNESS_TILE) as i32;
                let ix0 = tile_x0.max(cx0);
                let ix1 = (tile_x0 + LIGHTNESS_TILE as i32).min(cx1);
                let iy0 = tile_y0.max(cy0);
                let iy1 = (tile_y0 + LIGHTNESS_TILE as i32).min(cy1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let len = (ix1 - ix0) as usize;
                let t_key = (tx as u32, ty as u32);
                if !self.tiles.contains_key(&t_key) {
                    if !alloc_nonzero_height {
                        continue;
                    }
                    let mut any_nonzero = false;
                    for y in iy0..iy1 {
                        let s0 = ((y - ry0) as usize) * rw + (ix0 - rx0) as usize;
                        if rect[s0..s0 + len].iter().any(|p| p.a.to_bits() != 0) {
                            any_nonzero = true;
                            break;
                        }
                    }
                    if !any_nonzero {
                        continue;
                    }
                }
                let buf = self.ensure_zero_tile(t_key.0, t_key.1);
                for y in iy0..iy1 {
                    let s0 = ((y - ry0) as usize) * rw + (ix0 - rx0) as usize;
                    let d0 = ((y - tile_y0) as usize) * LIGHTNESS_TILE + (ix0 - tile_x0) as usize;
                    buf[d0..d0 + len].copy_from_slice(&rect[s0..s0 + len]);
                }
            }
        }
    }

    fn get(&self, x: usize, y: usize) -> Rgba {
        let (tx, ty) = ((x / LIGHTNESS_TILE) as u32, (y / LIGHTNESS_TILE) as u32);
        let (lx, ly) = (x % LIGHTNESS_TILE, y % LIGHTNESS_TILE);
        self.tiles
            .get(&(tx, ty))
            .map_or(Rgba::TRANSPARENT, |b| b[ly * LIGHTNESS_TILE + lx])
    }

    fn set(&mut self, x: usize, y: usize, c: Rgba) {
        let (tx, ty) = ((x / LIGHTNESS_TILE) as u32, (y / LIGHTNESS_TILE) as u32);
        let (lx, ly) = (x % LIGHTNESS_TILE, y % LIGHTNESS_TILE);
        self.ensure_zero_tile(tx, ty)[ly * LIGHTNESS_TILE + lx] = c;
    }
}

impl Surface for SparseTileSurface {
    fn width(&self) -> usize {
        self.w
    }
    fn height(&self) -> usize {
        self.h
    }
    fn get(&self, x: usize, y: usize) -> Rgba {
        SparseTileSurface::get(self, x, y)
    }
    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        self.set(x, y, c);
    }
}

pub(super) struct LightnessScratch<'a> {
    pub heightmap: &'a mut SparseTileSurface,
    pub color_only: &'a mut SparseTileSurface,
    pub last_pos: &'a mut Option<(f32, f32)>,
    pub color_rect: &'a mut Vec<Rgba>,
    pub height_rect: &'a mut Vec<Rgba>,
}

/// Routes ColorSmudge dabs to the strategy selected in
/// `kis_colorsmudgeop.cpp:81-110` (`StrategyLightness` for LightnessMap,
/// `StrategyStamp` for IMAGESTAMP/GRADIENTMAP, `paint_krita_dab` for AlphaMask).
pub(super) fn paint_dab_dispatch<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut KritaDabCtx<'_>,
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

/// `KisPaintThicknessOption::apply` (`KisPaintThicknessOption.cpp:21-25`):
/// `if (!isChecked()) return 1.0; return computeSizeLikeValue(info);`.
/// Plus strategy thicknessMode selection in `KisColorSmudgeOp::paintAt`
/// (`kis_colorsmudgeop.cpp:80-85`): unchecked option passes `OVERWRITE` to the
/// strategy; checked passes `mode` (`RESERVED` already coerced to `Overlay`).
fn eval_paint_thickness(
    params: &ColorSmudgeParams,
    curves: Option<&ColorSmudgeCurves>,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> (f32, PaintThicknessMode) {
    match curves {
        Some(c) => {
            let on = c.paint_thickness.is_checked;
            let v = if on {
                (params.paint_thickness
                    * c.paint_thickness.size_like_value(input, metrics, true) as f32)
                    .clamp(0.0, 1.0)
            } else {
                1.0
            };
            let mode = if on {
                params.paint_thickness_mode
            } else {
                PaintThicknessMode::Overwrite
            };
            (v, mode)
        }
        None => (
            params.paint_thickness.clamp(0.0, 1.0),
            params.paint_thickness_mode,
        ),
    }
}

/// `KisAlgebra2D::lerp(a, b, t)` + `overlayAdjustment` (`KisColorSmudgeStrategyLightness.cpp:165-169`):
/// `overlaySmearRate = smudgeRateValue - 0.01` (verbatim, unclamped here);
/// `OVERWRITE` -> `1.0`, `OVERLAY` -> `lerp(overlaySmearRate, 1.0, paintThickness)`;
/// `brushHeightmapOpacity = opacity * overlayAdjustment` (`setOpacityF` clamps 0..1).
fn overlay_heightmap_opacity(
    mode: PaintThicknessMode,
    smudge_rate_value: f32,
    paint_thickness: f32,
    opacity: f32,
) -> f32 {
    let overlay_smear_rate = f64::from(smudge_rate_value) - 0.01;
    let overlay_adj = if mode == PaintThicknessMode::Overwrite {
        1.0
    } else {
        overlay_smear_rate + (1.0 - overlay_smear_rate) * f64::from(paint_thickness)
    };
    (f64::from(opacity) * overlay_adj).clamp(0.0, 1.0) as f32
}

/// `modulateLightnessByGrayBrushRGB` (`KoColorSpacePreserveLightnessUtils.h:86-110`)
/// called with `strength = 1.0` from `KisColorSmudgeStrategyLightness.cpp:186-190`.
/// Unlike `color::apply_lightness_map`, this includes `qAlpha(brush)` in the
/// `brushMaskL` weight and does NOT clamp `brushMaskL` before the quadratic
/// (`qBound(0, ...)` applies only to `finalLightness`). Destination alpha is
/// preserved (Krita leaves alpha write commented out at lines 111-112 of header).
#[inline]
fn modulate_lightness_by_gray(dst: Rgba, brush_r: f32, brush_a: f32, strength: f32) -> Rgba {
    let src_l = crate::color::get_lightness_hsl([dst.r, dst.g, dst.b]);
    let brush_mask_l = (brush_r - 0.5) * strength * brush_a + 0.5;
    let b = 4.0 * src_l - 1.0;
    let a = 1.0 - b;
    let final_l = (a * brush_mask_l * brush_mask_l + b * brush_mask_l).clamp(0.0, 1.0);
    let rgb = crate::color::set_lightness_hsl([dst.r, dst.g, dst.b], final_l);
    Rgba {
        r: rgb[0],
        g: rgb[1],
        b: rgb[2],
        a: dst.a,
    }
}

#[inline]
fn q_gray(r: u32, g: u32, b: u32) -> i32 {
    // Qt `qGray(QRgb)` = `(11*r + 16*g + 5*b) / 32` integer.
    ((11 * r + 16 * g + 5 * b) / 32) as i32
}

#[inline]
fn qt_fuzzy_compare(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * a.abs().min(b.abs())
}

#[inline]
fn qt_fuzzy_is_null(v: f64) -> bool {
    v.abs() <= 1e-12
}

/// Precomputed piecewise-linear lightness curve from
/// `KisColorfulBrush::brushTipImage` (`KisColorfulBrush.cpp:80-113`).
struct TipLightnessCurve {
    active: bool,
    mid_x: f64,
    lo_a: f64,
    lo_b: f64,
    hi_a: f64,
    hi_b: f64,
}

impl TipLightnessCurve {
    fn new(mid_x: f64, brightness: f32, contrast: f32) -> Self {
        let b_adj = f64::from(brightness);
        let c_adj = f64::from(contrast);
        let half = 127.0f64;
        let unit = 255.0f64;
        let active =
            (mid_x - 127.0).abs() > 0.1 || !qt_fuzzy_is_null(b_adj) || !qt_fuzzy_is_null(c_adj);
        // KoColorSpaceMaths<float>::blend(a, b, alpha) = (a - b) * alpha + b.
        let mid_y = if b_adj > 0.0 {
            (unit - half) * b_adj + half
        } else {
            (0.0 - half) * (-b_adj) + half
        };
        let (mut lo_a, mut lo_b, mut hi_a, mut hi_b) = (0.0, 0.0, 0.0, unit);
        if !qt_fuzzy_compare(c_adj, 1.0) {
            let den_c = 1.0 - c_adj;
            if c_adj > 0.0 && mid_x.abs() > 1e-9 && den_c.abs() > 1e-9 {
                lo_a = mid_y / den_c / mid_x;
                hi_a = (unit - mid_y) / den_c / (unit - mid_x);
            } else if c_adj <= 0.0 && mid_x.abs() > 1e-9 {
                lo_a = mid_y * (1.0 + c_adj) / mid_x;
                hi_a = (unit - mid_y) * (1.0 + c_adj) / (unit - mid_x);
            }
            if (unit - mid_x).abs() < 1e-9 {
                hi_a = 0.0;
            }
            lo_b = mid_y - mid_x * lo_a;
            hi_b = mid_y - mid_x * hi_a;
        }
        Self {
            active,
            mid_x,
            lo_a,
            lo_b,
            hi_a,
            hi_b,
        }
    }

    fn apply(&self, v: i32) -> i32 {
        if !self.active {
            return v;
        }
        let vf = f64::from(v);
        if vf >= self.mid_x {
            (self.hi_a * vf + self.hi_b).round().clamp(0.0, 255.0) as i32
        } else {
            (self.lo_a * vf + self.lo_b).round().clamp(0.0, 255.0) as i32
        }
    }
}

/// `estimateImageAverage` (`KisColorfulBrush.cpp:22-44`): alpha-weighted mean
/// of `qRound(qGray * alpha / 255)` in 0..255 units, or manual `midpoint` (u8).
fn estimate_midpoint_u8(color: Option<&crate::tip::RgbaTile>, auto: bool, manual: u8) -> f64 {
    if !auto {
        return f64::from(manual);
    }
    let Some(t) = color else {
        return f64::from(manual);
    };
    let mut lsum = 0u64;
    let mut asum = 0u64;
    for px in t.data.as_chunks::<4>().0.iter() {
        let g = q_gray(u32::from(px[0]), u32::from(px[1]), u32::from(px[2])) as u64;
        let a = u64::from(px[3]);
        lsum += (g * a + 127) / 255;
        asum += a;
    }
    if asum == 0 {
        0.0
    } else {
        255.0 * (lsum as f64) / (asum as f64)
    }
}

/// Bilinear sample (UV convention matching `mask::bilinear`: `u*w - 0.5`) of
/// the ALREADY-curve-adjusted tip gray and tip alpha (`KisColorfulBrush` builds
/// pyramid from adjusted `brushTipImage()`, then `createImage` scales it).
fn sample_adjusted_tip_gray(
    color: Option<&crate::tip::RgbaTile>,
    u: f32,
    v: f32,
    curve: &TipLightnessCurve,
) -> Option<(f32, f32)> {
    let t = color?;
    let (w, h) = (t.width as usize, t.height as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let x = (u * w as f32 - 0.5).clamp(0.0, w as f32 - 1.0);
    let y = (v * h as f32 - 0.5).clamp(0.0, h as f32 - 1.0);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let tex = |tx: usize, ty: usize| -> (f32, f32) {
        let i = (ty * w + tx) * 4;
        let d = &t.data;
        let gr = q_gray(u32::from(d[i]), u32::from(d[i + 1]), u32::from(d[i + 2]));
        (curve.apply(gr) as f32 / 255.0, f32::from(d[i + 3]) / 255.0)
    };
    let (g00, a00) = tex(x0, y0);
    let (g10, a10) = tex(x1, y0);
    let (g01, a01) = tex(x0, y1);
    let (g11, a11) = tex(x1, y1);
    let top_g = g00 * (1.0 - fx) + g10 * fx;
    let bot_g = g01 * (1.0 - fx) + g11 * fx;
    let top_a = a00 * (1.0 - fx) + a10 * fx;
    let bot_a = a01 * (1.0 - fx) + a11 * fx;
    Some((
        top_g * (1.0 - fy) + bot_g * fy,
        top_a * (1.0 - fy) + bot_a * fy,
    ))
}

/// `updateMask` gray rescale when `paintThickness < 1.0`
/// (`KisColorSmudgeStrategyLightness.cpp:107-130`): u8 multiply around 127 via
/// `KoColorSpaceMaths<quint8>::multiply` (`UINT8_MULT`, `KoIntegerMaths.h:66`).
#[inline]
fn rescale_paint_thickness(v: i32, paint_thickness: f32) -> i32 {
    if paint_thickness >= 1.0 {
        return v.clamp(0, 255);
    }
    let den = ((paint_thickness as f64) * 255.0).round().clamp(0.0, 255.0) as u32;
    let delta = v - 127;
    let mag = delta.unsigned_abs().min(255);
    let c = mag * den + 0x80;
    let m = ((c >> 8) + c) >> 8;
    let signed = if delta >= 0 { m as i32 } else { -(m as i32) };
    (signed + 127).clamp(0, 255)
}

/// Krita `.gih` per-rank selection for StrategyLightness (`KisImageBrushesPipe`):
/// `selectPre` Angular adds `M_PI_2 + M_PI_4` and Pressure uses `p*(rank-1)+0.5`
/// (`libs/brush/kis_imagepipe_brush.cpp:41-55`), strides from `KisPipeBrushParasite`
/// (`libs/brush/kis_pipebrush_parasite.cpp:104-122`). Random/Incremental cells keep
/// the already-drawn values from `chosen` (zero extra RNG draws).
fn lightness_krita_gih_frame(
    sampled: &crate::tip::SampledTip,
    chosen: u32,
    input: &crate::sensors::SensorInput,
) -> u32 {
    let Some(hose) = sampled.hose.as_ref() else {
        return chosen;
    };
    if !sampled.has_multiple_frames() {
        return chosen;
    }
    let d = hose.dim.clamp(1, 3) as usize;
    let mut strides = [1u32; 3];
    let mut s = 1u32;
    for i in (0..d).rev() {
        strides[i] = s;
        s = s.saturating_mul(hose.ranks[i].max(1));
    }
    let mut flat = 0u32;
    for i in 0..d {
        let count = hose.ranks[i].max(1);
        let mut cell = (chosen / strides[i]) % count;
        cell = match hose.modes[i] {
            crate::tip::GihMode::Angular => {
                let a = (input.drawing_angle
                    + std::f64::consts::FRAC_PI_2
                    + std::f64::consts::FRAC_PI_4)
                    .rem_euclid(std::f64::consts::TAU);
                ((a / std::f64::consts::TAU * f64::from(count)) as u32).min(count - 1)
            }
            crate::tip::GihMode::Pressure => {
                let pr = f64::from(input.sample.pressure.clamp(0.0, 1.0));
                ((pr * f64::from(count - 1) + 0.5) as u32).min(count - 1)
            }
            _ => cell,
        };
        flat += cell * strides[i];
    }
    flat.min(s.saturating_sub(1))
}

/// LightnessMap strategy (`KisColorSmudgeStrategyLightness.cpp`) over lazy
/// `color_only` + `heightmap` stroke buffers.
/// - `blendBrush` part uses `DabColoringStrategyMask` (`KisColorSmudgeStrategyBase.cpp:19-64`)
///   with `m_finalPainter` `COMPOSITE_COPY` (`KisColorSmudgeStrategyLightness.cpp:75`)
///   and base/NewEngine rates (`KisColorSmudgeStrategyBase.cpp:146-180`).
/// - `m_heightmapDevice` accumulates `m_origDab` with `COMPOSITE_OVER` at
///   `brushHeightmapOpacity` (`KisColorSmudgeStrategyLightness.cpp:95,169-171`).
/// - Projection lightness modulated from unmodulated `color_only` by the
///   cumulative heightmap (`:175-196`); `color_only` itself is not modified.
fn paint_lightness_dab<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut KritaDabCtx<'_>,
    scratch: &mut LightnessScratch<'_>,
) {
    let last_pos = &mut *scratch.last_pos;
    let heightmap_buf = &mut *scratch.heightmap;
    let color_only_buf = &mut *scratch.color_only;
    let Some(b) = ctx.base else {
        paint_krita_dab(params, surface, last_pos, x, y, pressure, ctx);
        return;
    };
    let mut tex: Option<(&Texture, f32, (f32, f32))> = None;
    let (cx, cy, opacity, radius, geom, gih_frame, mask) = {
        let dyn_ = dynamics(b, &ctx.input, &mut *ctx.metrics);
        let gih_frame = lightness_krita_gih_frame(&b.sampled, dyn_.gih_frame, &ctx.input);
        let (cx, cy) = (x + dyn_.scatter.0, y + dyn_.scatter.1);
        if last_pos.is_none() {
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
        return;
    }
    let sw_u = sw as usize;
    let sh_u = sh as usize;

    // Curve rates identical to paint_krita_dab's interpolation; rates themselves
    // are base/NewEngine (`KisColorSmudgeStrategyBase.cpp:146-180`).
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
    let mut rate_params = *params;
    rate_params.use_new_engine = true;
    let rates = compute_rates(&rate_params, opacity, eff_smudge_rate, eff_color_rate);
    let cr_on = rates.color_rate_opacity > f32::EPSILON;
    let comp_op = ctx.base.map(|b| b.composite_op);
    let erasing = comp_op == Some(BrushCompositeOp::Erase);

    let (pt_val, thickness_mode) =
        eval_paint_thickness(params, ctx.curves, &ctx.input, ctx.metrics);
    let brush_heightmap_opacity =
        overlay_heightmap_opacity(thickness_mode, eff_smudge_rate, pt_val, opacity);

    if ctx.blend_buf.len() != mw * mh {
        ctx.blend_buf.resize(mw * mh, Rgba::TRANSPARENT);
    }
    if ctx.eff_buf.len() < mw * mh {
        ctx.eff_buf.resize(mw * mh, 0.0);
    }
    ctx.eff_buf[..mw * mh].fill(0.0);

    // Lazy sparse tile maps (empty `BTreeMap` allocates zero heap for AlphaMask).
    heightmap_buf.reset_dims_if_changed(sw_u, sh_u);
    color_only_buf.reset_dims_if_changed(sw_u, sh_u);
    let dst_x1 = dst_left + mw as i32;
    let dst_y1 = dst_top + mh as i32;
    color_only_buf.ensure_rect_from_surface(dst_left, dst_top, dst_x1, dst_y1, surface);
    if params.mode == SmudgeMode::Smearing {
        color_only_buf.ensure_rect_from_surface(
            src_left,
            src_top,
            src_left + mw as i32,
            src_top + mh as i32,
            surface,
        );
    }

    let dulling_avg = if params.mode == SmudgeMode::Dulling {
        Some(if rates.dulling_rate_opacity == 0.0 {
            Rgba::TRANSPARENT
        } else {
            // Exact upper bound on `sample_dulling_color` blow-rect expansion
            // (restart only grows `rad` by +0.05 up to `max_rad`, never past it).
            let max_rad = if rate_params.use_new_engine {
                1.0f32
            } else {
                3.0f32
            };
            let max_dx = (0.5 * (max_rad - 1.0).max(0.0) * mw as f32).round() as i32;
            let max_dy = (0.5 * (max_rad - 1.0).max(0.0) * mh as f32).round() as i32;
            color_only_buf.ensure_rect_from_surface(
                src_left - max_dx,
                src_top - max_dy,
                src_left + mw as i32 + max_dx,
                src_top + mh as i32 + max_dy,
                surface,
            );
            // Fix 2A: Lightness base rates are NewEngine (`rate_params.use_new_engine`).
            sample_dulling_color(
                color_only_buf,
                src_left,
                src_top,
                &mask,
                eff_smudge_radius,
                rate_params.use_new_engine,
            )
        })
    } else {
        None
    };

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
    let use_par = mw.saturating_mul(mh) >= PARALLEL_PIXEL_THRESHOLD;

    // Stage the union of dst/src rects from sparse tiles into one contiguous
    // buffer (origin `(rx0, ry0)`, stride `rw`) so Step 1/2/3 and the heightmap
    // loop do zero per-pixel `BTreeMap` lookups. Sparse tile allocation rules
    // are preserved on write-back below.
    let smearing_mode = params.mode == SmudgeMode::Smearing;
    let rx0 = if smearing_mode {
        dst_left.min(src_left)
    } else {
        dst_left
    };
    let ry0 = if smearing_mode {
        dst_top.min(src_top)
    } else {
        dst_top
    };
    let rx1 = if smearing_mode {
        (dst_left + mw as i32).max(src_left + mw as i32)
    } else {
        dst_left + mw as i32
    };
    let ry1 = if smearing_mode {
        (dst_top + mh as i32).max(src_top + mh as i32)
    } else {
        dst_top + mh as i32
    };
    let rw = (rx1 - rx0) as usize;
    let color_rect = &mut *scratch.color_rect;
    color_only_buf.stage_rect(rx0, ry0, rx1, ry1, color_rect);

    // Step 1 + Step 2 into `blend_buf` reading staged unmodulated `color_only`.
    {
        let color_src: &[Rgba] = color_rect.as_slice();
        #[cfg(feature = "parallel")]
        let mut ran_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            ctx.blend_buf[..mw * mh]
                .par_chunks_mut(mw)
                .zip(ctx.eff_buf[..mw * mh].par_chunks_mut(mw))
                .enumerate()
                .for_each(|(my, (blend_row, eff_row))| {
                    fill_active_row(
                        my,
                        &mask,
                        tex.as_ref(),
                        &row_params,
                        blend_row,
                        eff_row,
                        |px, py| {
                            debug_assert!(px >= 0 && px < sw && py >= 0 && py < sh);
                            debug_assert!(px >= rx0 && px < rx1 && py >= ry0 && py < ry1);
                            color_src[((py - ry0) as usize) * rw + (px - rx0) as usize]
                        },
                    );
                });
            ran_par = true;
        }
        #[cfg(feature = "parallel")]
        let do_serial = !ran_par;
        #[cfg(not(feature = "parallel"))]
        let do_serial = true;
        if do_serial {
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
                    |px, py| color_src[((py - ry0) as usize) * rw + (px - rx0) as usize],
                );
            }
        }
    }

    // Step 3 blits onto staged `color_only` (`COMPOSITE_COPY`, opacity 1.0).
    {
        let c_off = (dst_left - rx0) as usize;
        let cy_start = (dst_top - ry0) as usize;
        let color_dst_view = &mut color_rect[cy_start * rw..(cy_start + mh) * rw];
        let s3_row = |my: usize, color_sub: &mut [Rgba], blend_row: &[Rgba], eff_row: &[f32]| {
            let dpy = dst_top + my as i32;
            if dpy < 0 || dpy >= sh {
                return;
            }
            let mut step3_cache = MixCache::default();
            for (mx, c_dst) in color_sub.iter_mut().enumerate() {
                let eff = eff_row[mx];
                if eff <= f32::EPSILON {
                    continue;
                }
                let dpx = dst_left + mx as i32;
                if dpx < 0 || dpx >= sw {
                    continue;
                }
                let cur = *c_dst;
                let blend = blend_row[mx];
                *c_dst = step3_pixel(cur, blend, eff, comp_op, &row_params, &mut step3_cache);
            }
        };

        #[cfg(feature = "parallel")]
        let mut ran_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            color_dst_view
                .par_chunks_mut(rw)
                .zip(ctx.blend_buf[..mw * mh].par_chunks(mw))
                .zip(ctx.eff_buf[..mw * mh].par_chunks(mw))
                .enumerate()
                .for_each(|(my, ((crow, brow), erow))| {
                    s3_row(my, &mut crow[c_off..c_off + mw], brow, erow);
                });
            ran_par = true;
        }
        #[cfg(feature = "parallel")]
        let do_serial = !ran_par;
        #[cfg(not(feature = "parallel"))]
        let do_serial = true;
        if do_serial {
            for (my, crow) in color_dst_view.chunks_mut(rw).enumerate() {
                s3_row(
                    my,
                    &mut crow[c_off..c_off + mw],
                    &ctx.blend_buf[my * mw..(my + 1) * mw],
                    &ctx.eff_buf[my * mw..(my + 1) * mw],
                );
            }
        }
    }
    color_only_buf.writeback_existing(rx0, ry0, rw, color_rect, dst_left, dst_top, dst_x1, dst_y1);

    // Heightmap OVER update + projection lightness modulation over dstRect.
    let tip_color = b.sampled.color_frame_at(gih_frame);
    let mid_x = estimate_midpoint_u8(tip_color, b.sampled.auto_midpoint, b.sampled.midpoint);
    let curve = TipLightnessCurve::new(mid_x, b.sampled.brightness, b.sampled.contrast);
    let bmp_w = tip_color.map(|t| t.width).unwrap_or(0);
    let bmp_h = tip_color.map(|t| t.height).unwrap_or(0);

    let height_rect = &mut *scratch.height_rect;
    height_rect.resize(mw * mh, Rgba::TRANSPARENT);
    height_rect.fill(Rgba::TRANSPARENT);
    // Stage heightmap dstRect into `height_rect` (origin `(dst_left, dst_top)`, stride `mw`).
    heightmap_buf.stage_rect(dst_left, dst_top, dst_x1, dst_y1, height_rect);

    // Pure per-pixel evaluation: given current heightmap pixel `hp0`, coverage
    // `eff` and post-Step-3 `color_only` `co`, returns `(new_heightmap_if_written,
    // projection_color_if_written)`. Shared by serial and parallel drivers so
    // both produce bit-identical results.
    let hm_eval = |my: usize,
                   mx: usize,
                   hp0: Rgba,
                   eff: f32,
                   co: Rgba|
     -> (Option<Rgba>, Option<Rgba>) {
        let mut hp = hp0;
        let mut new_h = None;
        let sample_opt =
            crate::mask::sampled_tip_uv(bmp_w, bmp_h, radius, &geom, mw, mh, [0.0, 0.0], mx, my)
                .and_then(|(u, v)| sample_adjusted_tip_gray(tip_color, u, v, &curve));
        if let Some((g_lin, a_lin)) = sample_opt {
            if g_lin.is_finite() && a_lin.is_finite() {
                let v_i = (g_lin * 255.0).round() as i32;
                let h_l = rescale_paint_thickness(v_i, pt_val) as f32 / 255.0;
                let src_a = if tex.is_some() { eff } else { a_lin };
                let ea = (src_a * brush_heightmap_opacity).clamp(0.0, 1.0);
                if ea > 0.0 {
                    let da = hp.a.clamp(0.0, 1.0);
                    let out_a = (ea + da * (1.0 - ea)).clamp(0.0, 1.0);
                    let out_r = if out_a > f32::EPSILON {
                        ((h_l * ea + hp.r * da * (1.0 - ea)) / out_a).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    hp = Rgba {
                        r: out_r,
                        g: out_r,
                        b: out_r,
                        a: out_a,
                    };
                    new_h = Some(hp);
                }
            }
        }
        let proj = if hp.a <= f32::EPSILON && eff <= f32::EPSILON {
            None
        } else {
            Some(modulate_lightness_by_gray(co, hp.r, hp.a, 1.0))
        };
        (new_h, proj)
    };

    let dst_y0 = dst_top.max(0) as usize;
    let dst_y1_c = (dst_top + mh as i32).min(sh) as usize;
    if dst_y0 < dst_y1_c {
        let my_start = (dst_y0 as i32 - dst_top) as usize;
        let row_count = dst_y1_c - dst_y0;

        let color_src: &[Rgba] = color_rect.as_slice();

        #[cfg(feature = "parallel")]
        let mut ran_hm_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            if let Some((dst_rows, stride)) = surface.rows_mut(dst_y0, dst_y1_c) {
                let h_start = my_start * mw;
                let h_end = (my_start + row_count) * mw;
                dst_rows
                    .par_chunks_mut(stride)
                    .zip(height_rect[h_start..h_end].par_chunks_mut(mw))
                    .zip(ctx.eff_buf[h_start..h_end].par_chunks(mw))
                    .enumerate()
                    .for_each(|(r, ((drow, hrow), erow))| {
                        let my = my_start + r;
                        let dpy = dst_top + my as i32;
                        let color_row_base =
                            ((dpy - ry0) as usize) * rw + (dst_left - rx0) as usize;
                        for (mx, h_cell) in hrow.iter_mut().enumerate() {
                            let dpx = dst_left + mx as i32;
                            if dpx < 0 || dpx >= sw {
                                continue;
                            }
                            let eff = erow[mx];
                            let co = color_src[color_row_base + mx];
                            let (nh, proj) = hm_eval(my, mx, *h_cell, eff, co);
                            if let Some(nh_v) = nh {
                                *h_cell = nh_v;
                            }
                            if let Some(out) = proj {
                                drow[dpx as usize] = out;
                            }
                        }
                    });
                ran_hm_par = true;
            }
        }

        #[cfg(feature = "parallel")]
        let do_hm_serial = !ran_hm_par;
        #[cfg(not(feature = "parallel"))]
        let do_hm_serial = true;
        if do_hm_serial {
            for my in my_start..(my_start + row_count) {
                let dpy = dst_top + my as i32;
                let color_row_base = ((dpy - ry0) as usize) * rw + (dst_left - rx0) as usize;
                for mx in 0..mw {
                    let dpx = dst_left + mx as i32;
                    if dpx < 0 || dpx >= sw {
                        continue;
                    }
                    let idx = my * mw + mx;
                    let eff = ctx.eff_buf[idx];
                    let co = color_src[color_row_base + mx];
                    let hp0 = height_rect[idx];
                    let (nh, proj) = hm_eval(my, mx, hp0, eff, co);
                    if let Some(nh_v) = nh {
                        height_rect[idx] = nh_v;
                    }
                    if let Some(out) = proj {
                        surface.set_pixel(dpx as usize, dpy as usize, out);
                    }
                }
            }
        }
    }
    heightmap_buf.writeback_heightmap(
        dst_left,
        dst_top,
        mw,
        height_rect,
        dst_left,
        dst_top,
        dst_x1,
        dst_y1,
    );

    *ctx.mask_buf = mask.into_data();
    *last_pos = Some((cx, cy));
    *ctx.dab_index = ctx.dab_index.wrapping_add(1);
}

// ---------------------------------------------------------------------------
// StrategyStamp (`KisColorSmudgeStrategyStamp` + `WithOverlay` + `StrategyBase`)
// ---------------------------------------------------------------------------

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
fn paint_stamp_dab<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut KritaDabCtx<'_>,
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
    let overlay = if params.overlay_mode {
        checked_overlay(
            ctx.overlay_buf.as_deref_mut(),
            surface.width(),
            surface.height(),
        )
    } else {
        None
    };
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
            if let Some((src_rows, stride)) = surface.rows(row_y0, row_y1) {
                let ov_rows: Option<(&[Rgba], usize)> =
                    overlay.as_deref().and_then(|ob| ob.rows(row_y0, row_y1));
                ctx.blend_buf[..mw * mh]
                    .par_chunks_mut(mw)
                    .zip(ctx.eff_buf[..mw * mh].par_chunks_mut(mw))
                    .enumerate()
                    .for_each(|(my, (blend_row, eff_row))| {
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
                                } else {
                                    src_rows[(py as usize - row_y0) * stride + px as usize]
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
            let ov_ro: Option<&Image> = overlay.as_deref();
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
                        if let Some(ob) = ov_ro {
                            ob.get(px as usize, py as usize)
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
        step3_blit(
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
            let mut ctx = KritaDabCtx {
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
        for &(x, y) in points {
            let pen = crate::PenSample::mouse(x, y);
            let input = metrics.register_dab(&pen);
            let mut ctx = KritaDabCtx {
                base: Some(base),
                curves: None,
                input,
                metrics: &mut metrics,
                dab_index: &mut dab_index,
                mask_buf: &mut mask_buf,
                blend_buf: &mut blend_buf,
                eff_buf: &mut eff_buf,
                tex_offset: &mut tex_offset,
                overlay_buf: overlay.as_mut(),
            };
            paint_stamp_dab(params, surface, x, y, 1.0, &mut ctx, &mut last_pos);
        }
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
                        let mut ctx = KritaDabCtx {
                            base: None,
                            curves: None,
                            input,
                            metrics: &mut metrics,
                            dab_index: &mut dab_index,
                            mask_buf: &mut mask_buf,
                            blend_buf: &mut blend_buf,
                            eff_buf: &mut eff_buf,
                            tex_offset: &mut tex_offset,
                            overlay_buf: par_ov.as_mut(),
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
                        let mut ctx = KritaDabCtx {
                            base: None,
                            curves: None,
                            input,
                            metrics: &mut metrics,
                            dab_index: &mut dab_index,
                            mask_buf: &mut mask_buf,
                            blend_buf: &mut blend_buf,
                            eff_buf: &mut eff_buf,
                            tex_offset: &mut tex_offset,
                            overlay_buf: ser_ov.as_mut(),
                        };
                        paint_krita_dab(&params, &mut ser, &mut last_pos, x, y, 1.0, &mut ctx);
                    }
                }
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
    use super::super::ColorSmudgeBrush;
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
    use super::super::ColorSmudgeBrush;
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
                let mut ctx = super::KritaDabCtx {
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
    use super::super::{ColorSmudgeBrush, ColorSmudgeParams, SmudgeMode};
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
    use super::super::{ColorSmudgeBrush, ColorSmudgeParams, SmudgeMode};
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
