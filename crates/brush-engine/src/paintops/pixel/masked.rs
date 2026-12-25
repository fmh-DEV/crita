//! Masked Brush: the secondary tip and its per-stroke coverage buffer
//! (Krita: `KisMaskingBrushRenderer` + `KisMaskingBrushCompositeOp`), plus the
//! optional CSP/Photoshop dual-brush behavior.
//!
//! Storage is sparse 64×64 `f32` tiles with a reusable pool (alloc once; `reset`
//! returns tiles so the paint loop does not allocate per dab after warm-up).
//! The secondary tip has its **own** metrics/RNG/spacing so it never perturbs
//! the primary brush's dab count, distance or random sequence.

use std::collections::HashMap;

use super::wash::TileHasher;

use crate::mask::{dab_grid_bounds, AutoBrushMask, DabGeometry};
use crate::paintops::StrokeState;
use crate::pen::PenSample;
use crate::sensors::{SensorInput, StrokeMetrics};
use crate::tip::BrushType;

use super::dynamics::{
    alpha_darken_alpha, auto_spacing_coeff, rotation_angle, update_average_opacity,
};
use super::params::{MaskedBrush, MaskingBehavior, MaskingCompositeOp, PixelBrushParams};

const TILE: usize = 64;

/// Sparse per-stroke coverage buffer for the secondary tip.
#[derive(Default)]
pub struct MaskingBuffer {
    tiles: HashMap<(i32, i32), Box<[f32; TILE * TILE]>, std::hash::BuildHasherDefault<TileHasher>>,
    free: Vec<Box<[f32; TILE * TILE]>>,
    any: bool,
}

impl MaskingBuffer {
    #[inline]
    fn tile_coord(px: i32, py: i32) -> (i32, i32) {
        (px.div_euclid(TILE as i32), py.div_euclid(TILE as i32))
    }

    /// Coverage at `(px, py)`; 0 outside any touched tile.
    #[inline]
    pub fn get(&self, px: i32, py: i32) -> f32 {
        if !self.any {
            return 0.0;
        }
        let (tx, ty) = Self::tile_coord(px, py);
        match self.tiles.get(&(tx, ty)) {
            Some(t) => {
                let lx = px.rem_euclid(TILE as i32) as usize;
                let ly = py.rem_euclid(TILE as i32) as usize;
                t[ly * TILE + lx]
            }
            None => 0.0,
        }
    }

    /// Raw accumulation (used by `CspPhotoshop`): `prev + dab_alpha * flow`,
    /// clamped to 1. Kept as the per-pixel reference (row paths use
    /// `accumulate_row`); exercised by the equivalence tests.
    #[inline]
    #[allow(dead_code)]
    pub fn accumulate(&mut self, px: i32, py: i32, add: f32) {
        if add <= 0.0 {
            return;
        }
        let idx = self.slot(px, py);
        let (tx, ty) = Self::tile_coord(px, py);
        let tile = self.tiles.entry((tx, ty)).or_insert_with(|| {
            self.free
                .pop()
                .unwrap_or_else(|| Box::new([0.0f32; TILE * TILE]))
        });
        tile[idx] = (tile[idx] + add).min(1.0);
        self.any = true;
    }

    /// Krita `AlphaDarken` accumulation for one secondary texel (reuses
    /// `alpha_darken_alpha` — no duplicated math).
    #[inline]
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn paint_alpha_darken(
        &mut self,
        px: i32,
        py: i32,
        dab_alpha: f32,
        flow: f32,
        opacity: f32,
        average_opacity: f32,
    ) {
        if dab_alpha <= 0.0 {
            return;
        }
        let (tx, ty) = Self::tile_coord(px, py);
        let idx = self.slot(px, py);
        let prev = match self.tiles.get(&(tx, ty)) {
            Some(t) => t[idx],
            None => 0.0,
        };
        let a = alpha_darken_alpha(
            flow,
            opacity,
            average_opacity,
            dab_alpha * opacity,
            prev,
            dab_alpha,
        );
        let tile = self.tiles.entry((tx, ty)).or_insert_with(|| {
            self.free
                .pop()
                .unwrap_or_else(|| Box::new([0.0f32; TILE * TILE]))
        });
        tile[idx] = a.clamp(0.0, 1.0);
        self.any = true;
    }

    /// Reads `out[i]` for `px = x0 + i` at row `py` with ONE `tiles.get` per
    /// 64-px tile crossed (instead of per pixel). `out` must have `len` slots.
    /// Missing tiles fill 0. Negative `x0` is handled (tested by callers).
    #[inline]
    #[allow(clippy::needless_range_loop)]
    pub(crate) fn get_row(&self, x0: i32, py: i32, out: &mut [f32]) {
        if !self.any {
            out.fill(0.0);
            return;
        }
        let ty = py.div_euclid(TILE as i32);
        let ly = py.rem_euclid(TILE as i32) as usize;
        let base = ly * TILE;
        let mut i = 0;
        let n = out.len();
        while i < n {
            let px = x0 + i as i32;
            let tx = px.div_euclid(TILE as i32);
            // Number of pixels until the tile ends (to `tx*TILE + TILE - 1`).
            let tile_end = (tx + 1) * TILE as i32; // exclusive
            let run = ((tile_end - px).max(0) as usize).min(n - i);
            match self.tiles.get(&(tx, ty)) {
                Some(t) => {
                    let lx0 = px.rem_euclid(TILE as i32) as usize;
                    for k in 0..run {
                        out[i + k] = t[base + lx0 + k];
                    }
                }
                None => out[i..i + run].fill(0.0),
            }
            i += run;
        }
    }

    /// Row version of [`paint_alpha_darken`](Self::paint_alpha_darken): one
    /// `tiles.entry` per 64-px tile crossed. `covs[i]` is the dab coverage for
    /// `px = x0 + i` at row `py`; entries `<= 0` are skipped.
    #[inline]
    #[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
    pub fn paint_alpha_darken_row(
        &mut self,
        x0: i32,
        py: i32,
        covs: &[f32],
        flow: f32,
        opacity: f32,
        average_opacity: f32,
    ) {
        let ty = py.div_euclid(TILE as i32);
        let ly = py.rem_euclid(TILE as i32) as usize;
        let base = ly * TILE;
        let mut i = 0;
        let n = covs.len();
        while i < n {
            let px = x0 + i as i32;
            let tx = px.div_euclid(TILE as i32);
            let tile_end = (tx + 1) * TILE as i32;
            let run = ((tile_end - px).max(0) as usize).min(n - i);
            let lx0 = px.rem_euclid(TILE as i32) as usize;
            // Only materialize the tile if this run has any positive coverage.
            if covs[i..i + run].iter().any(|&c| c > 0.0) {
                let tile = self.tiles.entry((tx, ty)).or_insert_with(|| {
                    self.free
                        .pop()
                        .unwrap_or_else(|| Box::new([0.0f32; TILE * TILE]))
                });
                for k in 0..run {
                    let a = covs[i + k];
                    if a <= 0.0 {
                        continue;
                    }
                    let idx = base + lx0 + k;
                    let prev = tile[idx];
                    tile[idx] =
                        alpha_darken_alpha(flow, opacity, average_opacity, a * opacity, prev, a)
                            .clamp(0.0, 1.0);
                }
                self.any = true;
            }
            i += run;
        }
    }

    /// Row version of [`accumulate`](Self::accumulate) (CSP/Photoshop): the
    /// coverage is `covs[i] * flow` added to the previous value, one `entry`
    /// per tile crossed, `<= 0` skipped.
    #[inline]
    #[allow(clippy::needless_range_loop)]
    pub fn accumulate_row(&mut self, x0: i32, py: i32, covs: &[f32], flow: f32) {
        let ty = py.div_euclid(TILE as i32);
        let ly = py.rem_euclid(TILE as i32) as usize;
        let base = ly * TILE;
        let mut i = 0;
        let n = covs.len();
        while i < n {
            let px = x0 + i as i32;
            let tx = px.div_euclid(TILE as i32);
            let tile_end = (tx + 1) * TILE as i32;
            let run = ((tile_end - px).max(0) as usize).min(n - i);
            let lx0 = px.rem_euclid(TILE as i32) as usize;
            if covs[i..i + run].iter().any(|&c| c > 0.0) {
                let tile = self.tiles.entry((tx, ty)).or_insert_with(|| {
                    self.free
                        .pop()
                        .unwrap_or_else(|| Box::new([0.0f32; TILE * TILE]))
                });
                for k in 0..run {
                    let a = covs[i + k];
                    if a <= 0.0 {
                        continue;
                    }
                    let idx = base + lx0 + k;
                    tile[idx] = (tile[idx] + a * flow).min(1.0);
                }
                self.any = true;
            }
            i += run;
        }
    }

    #[inline]
    #[allow(dead_code)]
    fn slot(&self, px: i32, py: i32) -> usize {
        let lx = px.rem_euclid(TILE as i32) as usize;
        let ly = py.rem_euclid(TILE as i32) as usize;
        ly * TILE + lx
    }

    /// Clears the touched tiles back into the pool (capacity kept).
    pub fn reset(&mut self) {
        for (_, mut tile) in self.tiles.drain() {
            tile.fill(0.0);
            self.free.push(tile);
        }
        self.any = false;
    }
}

/// Per-stroke state of the secondary tip: its **own** spacing, sensors/RNG and
/// AlphaDarken average — fully isolated from the primary brush.
pub(crate) struct MaskedStroke {
    pub state: StrokeState,
    pub metrics: StrokeMetrics,
    pub average_opacity: f32,
    /// Last effective opacity evaluated for the secondary (CSP/Photoshop uses
    /// it as the mix strength against the primary at compose time).
    pub last_eff_opacity: f32,
    /// Reusable mask scratch (zero heap alloc per secondary dab).
    pub mask_scratch: Vec<f32>,
    /// Reusable per-row coverage span (zero heap alloc per secondary dab).
    pub row_scratch: Vec<f32>,
}

impl Default for MaskedStroke {
    fn default() -> Self {
        MaskedStroke {
            state: StrokeState::default(),
            metrics: StrokeMetrics::new(0),
            average_opacity: 0.0,
            last_eff_opacity: 1.0,
            mask_scratch: Vec::new(),
            row_scratch: Vec::new(),
        }
    }
}

impl MaskedStroke {
    /// Deterministic per-stroke reset: own metrics seeded from the stroke seed
    /// (so a replay reproduces identical secondary dabs).
    pub fn reset_with_seed(&mut self, seed: u64) {
        self.state.reset();
        self.metrics = StrokeMetrics::new(seed);
        self.average_opacity = 0.0;
        self.last_eff_opacity = 1.0;
    }
}

/// Advances the secondary tip from its last position up to `target` (the
/// primary dab position) and stamps its own dabs (own spacing/geometry/scatter)
/// into `buffer`, using `behavior` for the accumulation model.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rasterize_secondary_segment(
    mb: &MaskedBrush,
    params: &PixelBrushParams,
    buffer: &mut MaskingBuffer,
    state: &mut MaskedStroke,
    sample: &PenSample,
    primary_diameter: f32,
) -> Option<(i32, i32, i32, i32)> {
    if !mb.enabled {
        return None;
    }
    let diameter = mb.effective_size(primary_diameter);
    if diameter <= 0.25 {
        return None;
    }
    let sec_size_scale = if mb.size_option.is_checked {
        let mut peek = state.metrics.clone();
        let inp = peek.register_dab(sample);
        mb.size_option.size_like_value(&inp, &peek, true) as f32
    } else {
        1.0
    };
    let (step_x, step_y) = secondary_spacing(mb, params, (diameter * sec_size_scale).max(0.5));
    let target = sample.pos;
    let mut dirty: Option<(i32, i32, i32, i32)> = None;
    let stamp = |x: f32, y: f32| {
        let s = PenSample {
            pos: (x, y),
            ..*sample
        };
        let input = state.metrics.register_dab(&s);
        // Secondary dynamics (independent curves/mirror/scatter).
        let size = if mb.size_option.is_checked {
            mb.size_option.size_like_value(&input, &state.metrics, true) as f32
        } else {
            1.0
        };
        let ratio = (if mb.ratio_option.is_checked {
            mb.ratio_option
                .size_like_value(&input, &state.metrics, true) as f32
        } else {
            1.0
        }) * mb.tip.ratio;
        let rot = mb.tip.angle
            + if mb.rotation_option.is_checked {
                rotation_angle(&mb.rotation_option, &input, &state.metrics)
            } else {
                0.0
            };
        let (mh, mv) = mb.mirror_option.apply(&input, &state.metrics);
        let geom = DabGeometry {
            ratio: ratio.clamp(0.0, 1.0),
            rotation: rot,
            softness: 1.0,
            mirror_h: mh,
            mirror_v: mv,
            device_scale: params.device_scale.max(1.0),
        };
        // Scatter uses the effective dab DIAMETER (spikes-aware `dab_grid_bounds`,
        // like `dynamics::scatter_offset`) and projects along/perpendicular to
        // the drawing angle when only one axis is enabled.
        let (sx, sy) =
            scatter_secondary(mb, &input, &mut state.metrics, diameter * size * 0.5, &geom);
        let r = (diameter * size * 0.5).max(0.25);
        // Deterministic tip seed from the secondary metrics (not 0).
        let tip_seed = (state.metrics.random_normalized() * u64::MAX as f64) as u64;
        let mask = match mb.brush_type {
            BrushType::Auto => AutoBrushMask::with_tip_into(
                &mut state.mask_scratch,
                r,
                &geom,
                &mb.tip,
                tip_seed,
                [0.0, 0.0],
            ),
            BrushType::Predefined | BrushType::Text => {
                if mb.sampled.has_multiple_frames() {
                    // Multi-frame `.gih` 2nd tip: pick the frame per secondary
                    // dab (same rules as the primary; only Random uses RNG).
                    let counter = state.metrics.next_gih_counter();
                    let rand01 = if mb.sampled.hose.as_ref().is_some_and(|h| h.uses_random()) {
                        state.metrics.random_normalized() as f32
                    } else {
                        0.0
                    };
                    let idx = mb.sampled.select_frame(counter, rand01, &input);
                    let frame = mb.sampled.frame_at(idx);
                    AutoBrushMask::from_sampled_tile_into(
                        &mut state.mask_scratch,
                        r,
                        &geom,
                        &mb.sampled,
                        frame,
                        [0.0, 0.0],
                    )
                } else {
                    AutoBrushMask::from_sampled_into(
                        &mut state.mask_scratch,
                        r,
                        &geom,
                        &mb.sampled,
                        [0.0, 0.0],
                    )
                }
            }
        };
        // Opacity/Flow are Krita "not checkable" options: they are ALWAYS
        // applied. The base value is modulated by the curve factor only when
        // `use_curve` is on, WITHOUT a second `strength` multiply (that would
        // double-apply) and without the hidden `is_checked` flag.
        // Krita: Opacity/Flow are curve options WITH a Strength (0..100%). The
        // effective value = base * strength-modulated curve when `use_curve`,
        // else the base. `size_like_value(use_strength=true)` folds the strength
        // in exactly once (KisCurveOption::computeSizeLikeValue).
        // Masked Opacity/Flow: the set value (mb.opacity / mb.flow) is the
        // base; the tree checkbox toggles the curve modulation. Strength stays
        // 1.0 (never a second multiply).
        // `Opacity`/`Flow` are Krita "not checkable" options: they are ALWAYS
        // active (never gated by the hidden `is_checked`); the curve modulates
        // them only when the option's own `use_curve` (the "Enable Pen
        // Settings" checkbox in the panel) is on. Strength stays 1.0, so there
        // is no double multiply.
        let curve_factor = |opt: &crate::sensors::CurveOption| -> f32 {
            if opt.use_curve {
                opt.size_like_value(&input, &state.metrics, true) as f32
            } else {
                1.0
            }
        };
        let eff_opacity = (mb.opacity * curve_factor(&mb.opacity_option)).clamp(0.0, 1.0);
        let eff_flow = (mb.flow * curve_factor(&mb.flow_option)).clamp(0.0, 1.0);
        state.last_eff_opacity = eff_opacity;
        let avg = update_average_opacity(&mut state.average_opacity, eff_opacity);
        let cx = x + sx;
        let cy = y + sy;
        let (hx, hy, _, _) = dab_grid_bounds(r, &geom, tip_spikes(mb));
        let left = (cx - hx).floor() as i32;
        let top = (cy - hy).floor() as i32;
        // Row-sliced accumulation: per row, gather the positive coverage into a
        // scratch span and hit the tile map once per 64-px tile instead of once
        // per pixel (and skip the `a <= 0` transparent bbox corners).
        let mut row_cov = state.row_scratch.split_off(0);
        row_cov.clear();
        for my in 0..mask.height {
            let py = top + my as i32;
            row_cov.clear();
            row_cov.extend((0..mask.width).map(|mx| mask.at(mx, my)));
            let any = row_cov.iter().any(|&a| a > 0.0);
            if !any {
                continue;
            }
            match mb.behavior {
                MaskingBehavior::Krita => {
                    buffer.paint_alpha_darken_row(left, py, &row_cov, eff_flow, eff_opacity, avg);
                }
                MaskingBehavior::CspPhotoshop => {
                    buffer.accumulate_row(left, py, &row_cov, eff_flow);
                }
            }
        }
        // Record the stamped dab's bbox so the caller can reproject earlier
        // primary pixels now that the masked buffer grew here.
        if mask.width > 0 && mask.height > 0 {
            let (bx0, by0, bx1, by1) = (
                left,
                top,
                left + mask.width as i32 - 1,
                top + mask.height as i32 - 1,
            );
            dirty = Some(match dirty {
                None => (bx0, by0, bx1, by1),
                Some((dx0, dy0, dx1, dy1)) => {
                    (dx0.min(bx0), dy0.min(by0), dx1.max(bx1), dy1.max(by1))
                }
            });
        }
        state.row_scratch = row_cov;
        // Reclaim the scratch buffer for the next secondary dab (zero alloc).
        state.mask_scratch = mask.into_data();
        // Krita `effectiveSpacing()` recomputes the step PER DAB from the dab's
        // own effective size (size_option applied). FuzzyPerDab can pick a tiny
        // size; returning the dynamic step avoids locking to the first draw.
        secondary_spacing(mb, params, (diameter * size).max(0.5))
    };
    state
        .state
        .line_to_aniso_dyn(step_x, step_y, target.0, target.1, stamp);
    dirty
}

/// Spikes used for the secondary dab grid / scatter diameter: only the
/// procedural (`Auto`) tip has spikes; a sampled tip is a plain rectangle
/// (same rule as `dynamics::dab_bbox`).
fn tip_spikes(mb: &MaskedBrush) -> u32 {
    if mb.brush_type == BrushType::Auto {
        mb.tip.spikes
    } else {
        2
    }
}

/// Per-axis distance between secondary dabs (physical px). Mirrors
/// `dynamics::effective_spacing_px` for the secondary tip: `auto_spacing`
/// (Krita `calcAutoSpacing`) or `spacing · diameter`, with `tip.ratio`
/// shortening the short axis, in physical px via `params.device_scale`, each
/// axis floored at `0.5 · device_scale`. Returning `(step_x, step_y)` lets the
/// anisotropic `line_to_aniso` keep the short axis tight (no seams on a
/// low-ratio tip), like the primary brush.
fn secondary_spacing(mb: &MaskedBrush, params: &PixelBrushParams, diameter: f32) -> (f32, f32) {
    let ds = params.device_scale.max(1.0);
    let width_doc = diameter / ds;
    // Predefined/Text bitmap tips: mirror the primary
    // `effective_spacing_px_ratio_rot` (commit 599d1c1) — `characteristicSize`
    // is the AABB of the tip AFTER rotation, with the native bitmap aspect.
    let bitmap_aspect: Option<f32> =
        if matches!(mb.brush_type, BrushType::Predefined | BrushType::Text)
            && mb.sampled.bitmap.is_valid()
            && mb.sampled.bitmap.width > 0
            && mb.sampled.bitmap.height > 0
        {
            let (bw, bh) = (mb.sampled.bitmap.width, mb.sampled.bitmap.height);
            Some(if bw >= bh {
                bh as f32 / bw as f32
            } else {
                bw as f32 / bh as f32
            })
        } else {
            None
        };
    let (wx_doc, wy_doc) = if let Some(short_frac) = bitmap_aspect {
        let ratio = mb.tip.ratio.clamp(0.0, 1.0);
        let (w0, h0) = if mb.sampled.bitmap.width >= mb.sampled.bitmap.height {
            (width_doc, width_doc * short_frac * ratio)
        } else {
            (width_doc * short_frac, width_doc * ratio)
        };
        let c = mb.tip.angle.cos().abs();
        let s = mb.tip.angle.sin().abs();
        (w0 * c + h0 * s, w0 * s + h0 * c)
    } else if tip_spikes(mb) > 2 {
        (width_doc, width_doc)
    } else {
        (width_doc, width_doc * mb.tip.ratio.clamp(0.0, 1.0))
    };
    let (base_x, base_y) = if mb.tip.auto_spacing {
        (
            auto_spacing_coeff(wx_doc, mb.tip.auto_spacing_coeff),
            auto_spacing_coeff(wy_doc, mb.tip.auto_spacing_coeff),
        )
    } else {
        (wx_doc * mb.spacing, wy_doc * mb.spacing)
    };
    let min = 0.5 * ds;
    let (sx, sy) = ((base_x * ds).max(min), (base_y * ds).max(min));
    // Mirror `Spacing/Isotropic` on the secondary tip too.
    if mb.isotropic_spacing {
        let m = sx.max(sy);
        (m, m)
    } else {
        (sx, sy)
    }
}

fn scatter_secondary(
    mb: &MaskedBrush,
    input: &SensorInput,
    metrics: &mut StrokeMetrics,
    radius: f32,
    geometry: &DabGeometry,
) -> (f32, f32) {
    let option = &mb.scatter_option;
    if !option.is_checked || !(mb.scatter_x || mb.scatter_y) {
        return (0.0, 0.0);
    }
    // Krita: KisScatterOption::apply scales by the dab DIAMETER (the same
    // `dab_grid_bounds` metric `dynamics::scatter_offset` uses), not the radius.
    let (_, _, width, height) = dab_grid_bounds(radius, geometry, tip_spikes(mb));
    let diameter = width.max(height) as f64;
    let amount = option.size_like_value(input, metrics, true);
    let jitter =
        |metrics: &mut StrokeMetrics| (2.0 * metrics.random_normalized() - 1.0) * diameter * amount;
    if mb.scatter_x && mb.scatter_y {
        // Independent X/Y jitter.
        let x = jitter(metrics);
        let y = jitter(metrics);
        (x as f32, y as f32)
    } else if mb.scatter_x {
        // Along the drawing angle.
        let j = jitter(metrics);
        (
            (j * input.drawing_angle.cos()) as f32,
            (j * input.drawing_angle.sin()) as f32,
        )
    } else {
        // Perpendicular to the drawing angle.
        let j = jitter(metrics);
        (
            (-j * input.drawing_angle.sin()) as f32,
            (j * input.drawing_angle.cos()) as f32,
        )
    }
}

/// Composes the primary dab coverage (`dst`) with the accumulated secondary
/// coverage from `buffer` at `(px,py)`, honoring the `MaskingBehavior`.
pub(crate) fn compose_masked(
    mb: &MaskedBrush,
    buffer: &MaskingBuffer,
    px: i32,
    py: i32,
    dst: f32,
    opacity: f32,
) -> f32 {
    if !mb.enabled {
        return dst;
    }
    let src = buffer.get(px, py);
    match mb.behavior {
        // Krita: combine dst and src directly (opacity/flow already went into
        // the buffer via AlphaDarken).
        MaskingBehavior::Krita => mb.composite_op.blended(dst, src).clamp(0.0, 1.0),
        // CSP/Photoshop: opacity is the blend strength against the primary.
        MaskingBehavior::CspPhotoshop => {
            MaskingCompositeOp::combine(mb.composite_op, dst, src, opacity)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::CubicCurve;
    use crate::sensors::{CurveOption, SensorData, SensorId};
    use crate::{PenSample, Rgba};

    #[test]
    fn secondary_spacing_uses_rotated_aabb_for_predefined_tips() {
        // Rectangular 100x50 bitmap tip (aspect 0.5), rotated 90 deg: the
        // primary rule (commit 599d1c1) makes the AABB swap axes, so the X
        // step must be the LONG-extent-derived one, not the pre-rotation one.
        let mut mb = MaskedBrush {
            enabled: true,
            brush_type: BrushType::Predefined,
            spacing: 0.1,
            ..MaskedBrush::default()
        };
        mb.tip.auto_spacing = false;
        mb.tip.ratio = 1.0;
        mb.tip.angle = 0.0;
        mb.sampled.bitmap = crate::tip::GrayTile {
            width: 100,
            height: 50,
            data: std::sync::Arc::from(vec![255u8; 100 * 50]),
        };
        let params = PixelBrushParams {
            device_scale: 1.0,
            ..PixelBrushParams::default()
        };
        let (sx0, sy0) = secondary_spacing(&mb, &params, 100.0);
        // Unrotated: long axis (100) on X, short (50) on Y => 10 / 5.
        assert!(
            (sx0 - 10.0).abs() < 1e-3 && (sy0 - 5.0).abs() < 1e-3,
            "{sx0}/{sy0}"
        );
        mb.tip.angle = std::f32::consts::FRAC_PI_2;
        let (sx1, sy1) = secondary_spacing(&mb, &params, 100.0);
        // Rotated 90 deg: the AABB swaps => 5 / 10.
        assert!(
            (sx1 - 5.0).abs() < 1e-3 && (sy1 - 10.0).abs() < 1e-3,
            "{sx1}/{sy1}"
        );
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn identity_scatter() -> CurveOption {
        let mut o = CurveOption::new("maskscatter");
        o.is_checked = true;
        o.use_curve = false;
        o.sensors.clear();
        o
    }

    /// The row accumulation (`paint_alpha_darken_row` / `accumulate_row`) and
    /// `get_row` must equal the per-pixel `paint_alpha_darken` / `accumulate`
    /// / `get` for the same inputs — including negative coordinates and spans
    /// crossing a tile boundary (x = -1..65 crosses tiles -1 and 0).
    #[test]
    #[allow(clippy::needless_range_loop)]
    fn masking_row_methods_match_per_pixel() {
        // ---- paint_alpha_darken_row == paint_alpha_darken ----
        let mut a = MaskingBuffer::default();
        let mut b = MaskingBuffer::default();
        let (x0, py) = (-1i32, 5i32);
        let n = 67usize; // x0..x0+n = -1..66, crosses x=63/64 tile boundary
        let covs: Vec<f32> = (0..n)
            .map(|i| {
                if i % 3 == 0 {
                    0.0
                } else {
                    0.1 + (i as f32) * 0.01
                }
            })
            .collect();
        for i in 0..n {
            let px = x0 + i as i32;
            a.paint_alpha_darken(px, py, covs[i], 0.7, 0.8, 0.6);
        }
        b.paint_alpha_darken_row(x0, py, &covs, 0.7, 0.8, 0.6);
        for i in 0..n {
            let px = x0 + i as i32;
            assert!(
                (a.get(px, py) - b.get(px, py)).abs() < 1e-6,
                "alpha_darken mismatch at {px}: {} vs {}",
                a.get(px, py),
                b.get(px, py)
            );
        }

        // ---- accumulate_row == accumulate ----
        let mut c = MaskingBuffer::default();
        let mut d = MaskingBuffer::default();
        for i in 0..n {
            let px = x0 + i as i32;
            c.accumulate(px, py, covs[i] * 0.5);
        }
        d.accumulate_row(x0, py, &covs, 0.5);
        for i in 0..n {
            let px = x0 + i as i32;
            assert!(
                (c.get(px, py) - d.get(px, py)).abs() < 1e-6,
                "accumulate mismatch at {px}: {} vs {}",
                c.get(px, py),
                d.get(px, py)
            );
        }

        // ---- get_row == get (per pixel) ----
        let mut out = vec![0.0f32; n];
        c.get_row(x0, py, &mut out);
        for i in 0..n {
            let px = x0 + i as i32;
            assert!(
                (out[i] - c.get(px, py)).abs() < 1e-6,
                "get_row mismatch at {px}"
            );
        }
    }

    /// Scatter with Scatter x-only must displace the dab along the drawing
    /// angle and use the dab DIAMETER (not the radius) as the scale.
    #[test]
    fn scatter_secondary_matches_diameter_and_axis_projection() {
        let mut m = StrokeMetrics::new(9);
        m.register_dab(&PenSample::mouse(0.0, 0.0));
        // Horizontal stroke: drawing_angle = 0 (jitter projected on +X only).
        let input = m.register_dab(&PenSample::mouse(40.0, 0.0));
        assert!(approx(input.drawing_angle as f32, 0.0));

        let geom = DabGeometry {
            ratio: 1.0,
            rotation: 0.0,
            softness: 1.0,
            mirror_h: false,
            mirror_v: false,
            device_scale: 1.0,
        };
        let radius = 10.0; // diameter 20
        let mb = MaskedBrush {
            scatter_option: identity_scatter(),
            scatter_x: true,
            scatter_y: false,
            ..MaskedBrush::default()
        };
        let mut metrics = StrokeMetrics::new(123);
        // Deterministic probe of what one jitter roll yields for this seed.
        let mut probe = StrokeMetrics::new(123);
        let r = 2.0 * probe.random_normalized() - 1.0;
        let (sx, sy) = scatter_secondary(&mb, &input, &mut metrics, radius, &geom);
        let (_, _, width, _) = dab_grid_bounds(radius, &geom, mb.tip.spikes);
        let expect = (r * f64::from(width as u32)) as f32;
        assert!(
            approx(sx, expect),
            "sx = jitter·diâmetro ({sx} vs {expect})"
        );
        assert!(approx(sy, 0.0), "eixo Y desligado → 0 ({sy})");
        // Diameter (20) — not the radius (10) — is the bound of the offset.
        assert!(
            sx.abs() <= 20.0 + 1e-3,
            "deslocamento usa o diâmetro ({sx})"
        );

        // Without axes, no offset and no RNG draw.
        let mut metrics = StrokeMetrics::new(123);
        let none = MaskedBrush {
            scatter_option: identity_scatter(),
            scatter_x: false,
            scatter_y: false,
            ..MaskedBrush::default()
        };
        assert_eq!(
            scatter_secondary(&none, &input, &mut metrics, radius, &geom),
            (0.0, 0.0)
        );
    }

    /// Scatter with only Y enabled projects perpendicular to the drawing angle.
    #[test]
    fn scatter_secondary_y_only_is_perpendicular_to_the_stroke() {
        let mut m = StrokeMetrics::new(5);
        m.register_dab(&PenSample::mouse(0.0, 0.0));
        // Vertical stroke → drawing_angle = π/2.
        let input = m.register_dab(&PenSample::mouse(0.0, 40.0));
        let geom = DabGeometry {
            ratio: 1.0,
            rotation: 0.0,
            softness: 1.0,
            mirror_h: false,
            mirror_v: false,
            device_scale: 1.0,
        };
        let mb = MaskedBrush {
            scatter_option: identity_scatter(),
            scatter_x: false,
            scatter_y: true,
            ..MaskedBrush::default()
        };
        let mut metrics = StrokeMetrics::new(77);
        let (sx, sy) = scatter_secondary(&mb, &input, &mut metrics, 8.0, &geom);
        // Perpendicular to π/2 is the -X axis: |sx| carries the jitter, sy ≈ 0.
        assert!(approx(sy, 0.0), "perpendicular a π/2 → sy≈0 ({sy})");
        assert!(sx.abs() > 1e-4, "jitter no eixo -X ({sx})");
    }

    /// The secondary spacing honours `auto_spacing` (Krita `calcAutoSpacing`),
    /// `tip.ratio` and `device_scale`, like `dynamics::effective_spacing_px`.
    #[test]
    fn secondary_spacing_honours_auto_spacing_ratio_and_device_scale() {
        let params = PixelBrushParams {
            device_scale: 1.0,
            ..Default::default()
        };
        // The step is anisotropic: 10 % of 40 px = 4 px on X; `tip.ratio`
        // shortens the short (Y) axis, so ratio 0.5 → (4.0, 2.0).
        let manual = MaskedBrush {
            spacing: 0.1,
            tip: crate::mask::BrushTip {
                ratio: 1.0,
                auto_spacing: false,
                ..crate::mask::BrushTip::default()
            },
            ..MaskedBrush::default()
        };
        assert_eq!(secondary_spacing(&manual, &params, 40.0), (4.0, 4.0));
        let low_ratio = MaskedBrush {
            tip: crate::mask::BrushTip {
                ratio: 0.5,
                ..manual.tip.clone()
            },
            ..manual.clone()
        };
        assert_eq!(secondary_spacing(&low_ratio, &params, 40.0), (4.0, 2.0));

        // Auto spacing: coeff·(d<1 ? d : √d) = √40 ≈ 6.32 per axis (square here).
        let auto = MaskedBrush {
            tip: crate::mask::BrushTip {
                auto_spacing: true,
                auto_spacing_coeff: 1.0,
                ratio: 1.0,
                spikes: 2,
                ..crate::mask::BrushTip::default()
            },
            ..MaskedBrush::default()
        };
        let (ax, ay) = secondary_spacing(&auto, &params, 40.0);
        assert!(approx(ax, 40.0f32.sqrt()) && approx(ay, 40.0f32.sqrt()));

        // A fractional spacing is device-scale independent in physical px
        // (physical diameter = doc·ds, step = frac·diameter).
        let params2 = PixelBrushParams {
            device_scale: 2.0,
            ..Default::default()
        };
        assert_eq!(secondary_spacing(&manual, &params2, 40.0), (4.0, 4.0));
        // Auto spacing measures √(doc px) then scales back to physical, so
        // device_scale DOES matter: coeff·√(diameter/ds)·ds = coeff·√(diameter·ds).
        let expect_auto_ds2 = 40.0f32.sqrt() * 2.0f32.sqrt();
        let (bx, by) = secondary_spacing(&auto, &params2, 40.0);
        assert!(approx(bx, expect_auto_ds2) && approx(by, expect_auto_ds2));
    }

    /// The secondary spacing respects `MaskedBrush::isotropic_spacing`.
    #[test]
    fn secondary_spacing_isotropic_matches_the_larger_axis() {
        let params = PixelBrushParams {
            device_scale: 1.0,
            ..Default::default()
        };
        let aniso = MaskedBrush {
            spacing: 0.1,
            tip: crate::mask::BrushTip {
                ratio: 0.5,
                auto_spacing: false,
                ..crate::mask::BrushTip::default()
            },
            ..MaskedBrush::default()
        };
        assert_eq!(secondary_spacing(&aniso, &params, 40.0), (4.0, 2.0));
        let iso = MaskedBrush {
            isotropic_spacing: true,
            ..aniso.clone()
        };
        assert_eq!(secondary_spacing(&iso, &params, 40.0), (4.0, 4.0));
    }

    /// On a low-ratio tip, a vertical stroke must emit MORE secondary dabs than
    /// a horizontal one of the same length (the short axis is stepped tighter).
    #[test]
    fn rasterize_secondary_anisotropic_vertical_uses_short_axis() {
        let mut mb = MaskedBrush {
            enabled: true,
            size: 40.0,
            spacing: 0.1,
            tip: crate::mask::BrushTip {
                ratio: 0.25,
                auto_spacing: false,
                spikes: 2,
                ..crate::mask::BrushTip::default()
            },
            ..MaskedBrush::default()
        };
        mb.opacity_option.use_curve = false;
        mb.flow_option.use_curve = false;
        let params = PixelBrushParams {
            size: 40.0,
            ..Default::default()
        };
        // Draw a horizontal and a vertical segment of the same length in ONE
        // call each and count the secondary dabs (`dab_count`).
        let count = |dx: f32, dy: f32| -> u32 {
            let mut st = MaskedStroke::default();
            st.reset_with_seed(7);
            // Prime `last` at the origin (the first dab is always stamped).
            rasterize_secondary_segment(
                &mb,
                &params,
                &mut MaskingBuffer::default(),
                &mut st,
                &PenSample::mouse(0.0, 0.0),
                40.0,
            );
            let before = st.metrics.dab_count();
            rasterize_secondary_segment(
                &mb,
                &params,
                &mut MaskingBuffer::default(),
                &mut st,
                &PenSample::mouse(dx, dy),
                40.0,
            );
            st.metrics.dab_count() - before
        };
        // 200 px long segments; labels are physical px.
        let horizontal = count(200.0, 0.0);
        let vertical = count(0.0, 200.0);
        assert!(
            vertical > horizontal,
            "traço vertical em ratio 0.25 gera mais dabs que o horizontal ({vertical} vs {horizontal})"
        );
        // Sanity: both actually paint.
        assert!(horizontal > 0 && vertical > 0);
    }

    /// Masked rotation driven by FuzzyPerDab varies from dab to dab, bounded by
    /// the option's strength (`rotation_angle`).
    #[test]
    fn masked_rotation_with_fuzzy_dab_varies_across_dabs() {
        let mut sensor = SensorData::new(SensorId::FuzzyPerDab);
        sensor.is_active = true;
        let curve = CubicCurve::from_string("0,0;1,1;");
        let mut opt = CurveOption::new("maskrotation");
        opt.is_checked = true;
        opt.use_curve = true;
        opt.use_same_curve = true;
        opt.common_curve = curve;
        opt.strength = 1.0;
        opt.strength_max = 1.0;
        opt.sensors = vec![sensor];

        let mut metrics = StrokeMetrics::new(4242);
        let mut angles = Vec::new();
        for i in 0..24 {
            let input = metrics.register_dab(&PenSample::mouse(i as f32 * 5.0, 0.0));
            let a = rotation_angle(&opt, &input, &metrics);
            assert!(
                (0.0..std::f32::consts::TAU).contains(&a),
                "ângulo em [0,2π): {a}"
            );
            angles.push(a);
        }
        let first = angles[0];
        assert!(
            angles.iter().any(|a| (a - first).abs() > 1e-3),
            "FuzzyPerDab varia a rotação entre dabs: {angles:?}"
        );
    }

    /// Scatter displaces but still paints the secondary tip (smoke check that
    /// the new plumbing keeps stamping coverage).
    #[test]
    fn scatter_secondary_still_paints_coverage() {
        let mut mb = MaskedBrush {
            enabled: true,
            size: 16.0,
            spacing: 0.5,
            scatter_option: {
                let mut o = identity_scatter();
                o.strength = 0.5;
                o
            },
            scatter_x: true,
            scatter_y: true,
            ..MaskedBrush::default()
        };
        mb.opacity_option.use_curve = false;
        mb.flow_option.use_curve = false;
        let params = PixelBrushParams {
            size: 30.0,
            ..Default::default()
        };
        let mut buf = MaskingBuffer::default();
        let mut st = MaskedStroke::default();
        for i in 0..=10 {
            let s = PenSample {
                pos: (30.0 + i as f32 * 4.0, 30.0),
                ..PenSample::mouse(0.0, 0.0)
            };
            rasterize_secondary_segment(&mb, &params, &mut buf, &mut st, &s, 30.0);
        }
        let mut any_painted = false;
        for y in 20..44 {
            for x in 20..80 {
                if buf.get(x, y) > 0.0 {
                    any_painted = true;
                }
            }
        }
        assert!(
            any_painted,
            "scatter não impede a ponta secundária de pintar"
        );
        let _ = Rgba::TRANSPARENT;
    }
}
