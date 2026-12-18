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

use super::dynamics::{alpha_darken_alpha, rotation_angle, update_average_opacity};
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
    /// clamped to 1.
    #[inline]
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
    #[allow(clippy::too_many_arguments)]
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

    #[inline]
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
}

impl Default for MaskedStroke {
    fn default() -> Self {
        MaskedStroke {
            state: StrokeState::default(),
            metrics: StrokeMetrics::new(0),
            average_opacity: 0.0,
            last_eff_opacity: 1.0,
            mask_scratch: Vec::new(),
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
) {
    if !mb.enabled {
        return;
    }
    let diameter = mb.effective_size(primary_diameter);
    if diameter <= 0.25 {
        return;
    }
    let step = {
        let d = diameter.max(1.0);
        let frac = mb.spacing;
        (frac * d).max(0.5)
    };
    let target = sample.pos;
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
        let (sx, sy) = scatter_secondary(mb, &input, &mut state.metrics, diameter * size * 0.5);
        let geom = DabGeometry {
            ratio: ratio.clamp(0.0, 1.0),
            rotation: rot,
            softness: 1.0,
            mirror_h: mh,
            mirror_v: mv,
            device_scale: params.device_scale.max(1.0),
        };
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
            BrushType::Predefined | BrushType::Text => AutoBrushMask::from_sampled_into(
                &mut state.mask_scratch,
                r,
                &geom,
                &mb.sampled,
                [0.0, 0.0],
            ),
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
        let (hx, hy, _, _) = dab_grid_bounds(r, &geom, mb.tip.spikes);
        let left = (cx - hx).floor() as i32;
        let top = (cy - hy).floor() as i32;
        for my in 0..mask.height {
            for mx in 0..mask.width {
                let a = mask.at(mx, my);
                if a <= 0.0 {
                    continue;
                }
                let px = left + mx as i32;
                let py = top + my as i32;
                match mb.behavior {
                    MaskingBehavior::Krita => {
                        buffer.paint_alpha_darken(px, py, a, eff_flow, eff_opacity, avg);
                    }
                    MaskingBehavior::CspPhotoshop => {
                        buffer.accumulate(px, py, a * eff_flow);
                    }
                }
            }
        }
        // Reclaim the scratch buffer for the next secondary dab (zero alloc).
        state.mask_scratch = mask.into_data();
    };
    state.state.line_to(step, target.0, target.1, stamp);
}

fn scatter_secondary(
    mb: &MaskedBrush,
    input: &SensorInput,
    metrics: &mut StrokeMetrics,
    radius: f32,
) -> (f32, f32) {
    if !mb.scatter_option.is_checked || !(mb.scatter_x || mb.scatter_y) {
        return (0.0, 0.0);
    }
    let amt = mb.scatter_option.size_like_value(input, metrics, true) as f32;
    if amt <= 0.0 {
        return (0.0, 0.0);
    }
    let rx = 2.0 * metrics.random_normalized() as f32 - 1.0;
    let ry = 2.0 * metrics.random_normalized() as f32 - 1.0;
    let sx = if mb.scatter_x { amt * rx * radius } else { 0.0 };
    let sy = if mb.scatter_y { amt * ry * radius } else { 0.0 };
    (sx, sy)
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
