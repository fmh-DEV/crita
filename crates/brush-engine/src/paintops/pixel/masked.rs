//! Masked Brush: the secondary tip and its per-stroke coverage buffer
//! (Krita: `KisMaskingBrushRenderer` + `KisMaskingBrushCompositeOp`).
//!
//! The secondary tip has its **own** tip (Auto/Predefined/Text), diameter,
//! spacing, scatter, mirror, rotation and dynamics. It paints into its own
//! sparse alpha buffer (`MaskingBuffer`) with AlphaDarken/Wash accumulation.
//! The primary dab then reads that coverage (`src`, 0 where the secondary
//! never touched) and combines it with its own coverage (`dst`) through a
//! `MaskingCompositeOp`.
//!
//! Storage is **sparse tiles** (64×64 `f32`) in a reusable pool: touching a
//! texel allocates a tile once; `begin_stroke` clears the touched tiles but
//! keeps their capacity, so the paint loop does not allocate per dab after
//! warm-up. When the masked brush is disabled the buffer stays empty and none
//! of this runs (fast path intact).

use std::collections::HashMap;

use crate::paintops::StrokeState;

/// Tile edge (px). 64×64 f32 = 16 KiB per tile; a dab touches only a few.
const TILE: usize = 64;

/// Sparse per-stroke coverage buffer for the secondary tip.
#[derive(Default)]
pub struct MaskingBuffer {
    tiles: HashMap<(i32, i32), Box<[f32; TILE * TILE]>>,
    /// Reusable pool of cleared tiles, so re-touching a region after a clear
    /// does not reallocate.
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

    /// Accumulates `add` coverage into `(px, py)` (clamped to 1). Allocates the
    /// tile on first touch (pooled).
    #[inline]
    pub fn accumulate(&mut self, px: i32, py: i32, add: f32) {
        if add <= 0.0 {
            return;
        }
        let (tx, ty) = Self::tile_coord(px, py);
        let lx = px.rem_euclid(TILE as i32) as usize;
        let ly = py.rem_euclid(TILE as i32) as usize;
        let idx = ly * TILE + lx;
        let tile = self.tiles.entry((tx, ty)).or_insert_with(|| {
            self.free
                .pop()
                .unwrap_or_else(|| Box::new([0.0f32; TILE * TILE]))
        });
        tile[idx] = (tile[idx] + add).min(1.0);
        self.any = true;
    }

    /// Clears the touched tiles back into the pool (capacity kept). Called by
    /// `begin_stroke`.
    pub fn reset(&mut self) {
        for (_, mut tile) in self.tiles.drain() {
            for v in tile.iter_mut() {
                *v = 0.0;
            }
            self.free.push(tile);
        }
        self.any = false;
    }

    /// Whether any secondary texel has coverage.
    #[inline]
    pub fn is_empty(&self) -> bool {
        !self.any
    }
}

/// Per-stroke state of the secondary tip (its own spacing and AlphaDarken
/// average). Reset in `begin_stroke`.
#[derive(Default)]
pub(crate) struct MaskedStroke {
    pub state: StrokeState,
}

impl MaskedStroke {
    pub fn reset(&mut self) {
        self.state.reset();
    }
}
use crate::mask::{dab_grid_bounds, AutoBrushMask, DabGeometry};
use crate::pen::PenSample;
use crate::sensors::{SensorInput, StrokeMetrics};
use crate::tip::BrushType;

use super::params::{MaskedBrush, MaskingCompositeOp, PixelBrushParams};

/// Advances the secondary tip from its last position up to `target` (the
/// primary dab position), stamping its own dabs (own spacing/geometry/scatter)
/// into `buffer`. The secondary tip paints its coverage with `flow` (AlphaDarken
/// style: each secondary dab adds `coverage * flow`, accumulated to 1). Its
/// dynamics (size/ratio/rotation/mirror/scatter) come from its OWN options, not
/// the primary's. Returns the last secondary angle for next-segment continuity.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rasterize_secondary_segment(
    mb: &MaskedBrush,
    params: &PixelBrushParams,
    buffer: &mut MaskingBuffer,
    state: &mut MaskedStroke,
    metrics: &mut StrokeMetrics,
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
    // Spacing of the secondary tip (its own fraction; auto-spacing uses the tip).
    let step = {
        let d = diameter.max(1.0);
        let frac = if mb.tip.auto_spacing {
            mb.tip.auto_spacing_coeff / d.sqrt()
        } else {
            mb.spacing
        };
        (frac * d).max(0.5)
    };
    let flow = mb.flow.clamp(0.0, 1.0);
    let target = sample.pos;
    let stamp = |x: f32, y: f32| {
        let s = PenSample {
            pos: (x, y),
            ..*sample
        };
        let input = metrics.register_dab(&s);
        // Secondary dynamics (independent curves/mirror/scatter).
        let size = if mb.size_option.is_checked {
            mb.size_option.size_like_value(&input, metrics, true) as f32
        } else {
            1.0
        };
        let ratio = (if mb.ratio_option.is_checked {
            mb.ratio_option.size_like_value(&input, metrics, true) as f32
        } else {
            1.0
        }) * mb.tip.ratio;
        let rot = mb.tip.angle
            + if mb.rotation_option.is_checked {
                super::dynamics::rotation_angle(&mb.rotation_option, &input, metrics)
            } else {
                0.0
            };
        let (mh, mv) = mb.mirror_option.apply(&input, metrics);
        let (sx, sy) = scatter_secondary(mb, &input, metrics, diameter * size * 0.5);
        let geom = DabGeometry {
            ratio: ratio.clamp(0.0, 1.0),
            rotation: rot,
            softness: 1.0,
            mirror_h: mh,
            mirror_v: mv,
            device_scale: params.device_scale.max(1.0),
        };
        let r = (diameter * size * 0.5).max(0.25);
        let mask = match mb.brush_type {
            BrushType::Auto => AutoBrushMask::with_tip(r, &geom, &mb.tip, 0, [0.0, 0.0]),
            BrushType::Predefined | BrushType::Text => {
                AutoBrushMask::from_sampled(r, &geom, &mb.sampled, [0.0, 0.0])
            }
        };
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
                buffer.accumulate(px, py, a * flow);
            }
        }
    };
    // Walk the segment with the secondary's own spacing.
    state.state.line_to(step, target.0, target.1, stamp);
}

/// Scatter of the secondary tip (its own option/x-y flags), independent of the
/// primary. 0 when the option is off.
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
/// coverage from `buffer` at `(px,py)` using the configured op and opacity.
#[inline]
pub(crate) fn compose_masked(
    mb: &MaskedBrush,
    buffer: &MaskingBuffer,
    px: i32,
    py: i32,
    dst: f32,
) -> f32 {
    if !mb.enabled {
        return dst;
    }
    let src = buffer.get(px, py);
    // Always go through the operator (even src == 0): e.g. Multiply zeroes,
    // Lighten keeps dst. Opacity 0 returns dst untouched.
    MaskingCompositeOp::combine(mb.composite_op, dst, src, mb.opacity)
}
