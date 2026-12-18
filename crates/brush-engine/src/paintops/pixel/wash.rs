//! Per-stroke indirect painting buffer for `PaintingMode::Wash`.
//!
//! In Wash the primary tip does **not** compose onto the canvas dab-by-dab.
//! Each touched pixel keeps (a) its untouched original (`baseline`) and (b) the
//! stroke's accumulated colour+coverage (`stroke`, uniform within the stroke:
//! union of dab coverage, never summing past the stroke opacity). The visible
//! pixel is `blend(baseline, stroke)`, recomposed over the dirty region so the
//! live preview stays real-time.
//!
//! Crucially the stroke channel is **isolated from the baseline**: alpha is
//! accumulated against the stroke's own coverage (`WashTexel.alpha`), never
//! against the on-canvas alpha (which already contains earlier dabs of this
//! stroke). Only the final `compose` reads the baseline. This keeps Wash from
//! double-applying alpha or building past the stroke opacity over pre-existing
//! art.
//!
//! Sparse 64×64 tiles with a reusable pool + a fast integer hasher keep the hot
//! loop allocation-free and hash-light (one map lookup per touched tile row, not
//! per pixel). Only active in `Wash` (BuildUp/Erase keep their direct paths).

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::surface::Rgba;

const TILE: usize = 64;
const TILE_AREA: usize = TILE * TILE;

/// Fast FNV-1a hasher for `(i32, i32)` tile coordinates — avoids SipHash on the
/// per-tile lookups of the hot loop without adding a crate.
#[derive(Default)]
pub struct TileHasher(pub u64);

impl Hasher for TileHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = h;
    }
    #[inline]
    fn write_u64(&mut self, n: u64) {
        // Mix the (tx,ty) packed word directly.
        let mut h = n.wrapping_add(0xcbf2_9ce4_8422_2325);
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        self.0 = h;
    }
    #[inline]
    fn finish(&self) -> u64 {
        if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        }
    }
}

type TileMap<V> = HashMap<(i32, i32), Box<V>, BuildHasherDefault<TileHasher>>;

#[derive(Clone, Copy)]
struct WashTexel {
    /// Stroke colour and coverage (independent of the baseline colour).
    color: Rgba,
    alpha: f32,
}

impl Default for WashTexel {
    fn default() -> Self {
        WashTexel {
            color: Rgba::TRANSPARENT,
            alpha: 0.0,
        }
    }
}

#[derive(Default)]
pub struct WashBuffer {
    baseline: TileMap<[Rgba; TILE_AREA]>,
    stroke: TileMap<[WashTexel; TILE_AREA]>,
    free_rgba: Vec<Box<[Rgba; TILE_AREA]>>,
    free_texel: Vec<Box<[WashTexel; TILE_AREA]>>,
    touched: bool,
}

#[inline]
fn tile_coord(px: i32, py: i32) -> (i32, i32) {
    // 64 is a power of two: `div_euclid`/`rem_euclid` collapse to shifts.
    (px >> 6, py >> 6)
}

#[inline]
fn local_slot(px: i32, py: i32) -> usize {
    ((py & 63) as usize) * TILE + (px & 63) as usize
}

impl WashBuffer {
    /// Paints one dab texel: ensures the baseline tile (filling it once from
    /// `orig_at`, the untouched surface), accumulates the dab's `color`/`cov`
    /// into the **stroke channel only** (dst = stroke alpha, isolated from the
    /// canvas — fixes Wash double-apply), and returns the composed visible pixel
    /// (baseline over which the stroke is laid). 2 map lookups/pixel, fast hash.
    /// The `Normal` fast path; `op.rs` calls [`paint_texel_with_op`](Self::paint_texel_with_op)
    /// directly with the brush's `composite_op`.
    #[allow(dead_code)]
    #[inline]
    pub fn paint_texel(
        &mut self,
        px: i32,
        py: i32,
        orig_at: impl FnMut(i32, i32) -> Rgba,
        color: Rgba,
        cov: f32,
    ) -> Option<Rgba> {
        self.paint_texel_with_op(
            px,
            py,
            orig_at,
            color,
            cov,
            crate::composite::BrushCompositeOp::Normal,
        )
    }

    /// Like [`paint_texel`](Self::paint_texel), but composes the accumulated
    /// stroke over the baseline with `op` instead of a fixed `src_over`. With
    /// `op != Normal`, the stroke's accumulated colour (not the canvas) is the
    /// blend source, so `Multiply`/`Overlay` in `Wash` never multiply the stroke
    /// into itself at overlapping dabs of the same stroke; the canvas is the
    /// blend base exactly once.
    #[inline]
    pub fn paint_texel_with_op(
        &mut self,
        px: i32,
        py: i32,
        mut orig_at: impl FnMut(i32, i32) -> Rgba,
        color: Rgba,
        cov: f32,
        op: crate::composite::BrushCompositeOp,
    ) -> Option<Rgba> {
        if cov <= 0.0 {
            return None;
        }
        let (tx, ty) = tile_coord(px, py);
        let idx = local_slot(px, py);
        // Baseline tile (created + fully filled on first touch).
        if !self.baseline.contains_key(&(tx, ty)) {
            let mut tile = self
                .free_rgba
                .pop()
                .unwrap_or_else(|| Box::new([Rgba::TRANSPARENT; TILE_AREA]));
            let ox = tx * TILE as i32;
            let oy = ty * TILE as i32;
            for ly in 0..TILE {
                for lx in 0..TILE {
                    tile[ly * TILE + lx] = orig_at(ox + lx as i32, oy + ly as i32);
                }
            }
            self.baseline.insert((tx, ty), tile);
        }
        let base = self.baseline[&(tx, ty)][idx];
        let stroke = self.stroke.entry((tx, ty)).or_insert_with(|| {
            self.free_texel
                .pop()
                .unwrap_or_else(|| Box::new([WashTexel::default(); TILE_AREA]))
        });
        let st = &mut stroke[idx];
        // Whether this dab changes any visible colour of the pixel. Interior
        // pixels saturate to the stroke's full alpha quickly; once `cov` no
        // longer exceeds the stored `alpha` AND the colour is the same, the
        // composed `src_over(base, stroke)` is byte-identical to what is already
        // on the canvas — so the caller can skip the `surface.set_pixel`. This
        // is the dominant cost of Wash (dabs overlap heavily), and skipping an
        // identical write is exact, not an approximation.
        let prev_alpha = st.alpha;
        let prev_color = st.color;
        let mut changed = false;
        if cov >= st.alpha {
            if cov > st.alpha + 1e-6
                || color.r != st.color.r
                || color.g != st.color.g
                || color.b != st.color.b
            {
                changed = true;
            }
            st.color = color;
            st.alpha = cov;
        } else {
            let wgt = cov / st.alpha.max(1e-6);
            let newr = st.color.r + (color.r - st.color.r) * wgt;
            let newg = st.color.g + (color.g - st.color.g) * wgt;
            let newb = st.color.b + (color.b - st.color.b) * wgt;
            if (newr - st.color.r).abs() > 1e-6
                || (newg - st.color.g).abs() > 1e-6
                || (newb - st.color.b).abs() > 1e-6
            {
                changed = true;
            }
            st.color = Rgba {
                r: newr,
                g: newg,
                b: newb,
                a: 1.0,
            };
        }
        let _ = (prev_alpha, prev_color);
        self.touched = true;
        let a = st.alpha.clamp(0.0, 1.0);
        let stc = st.color;
        // Compose the stroke colour over the baseline as a proper straight-alpha
        // `src_over`. The previous manual lerp `base.rgb + (stc.rgb - base.rgb)*a`
        // ignored `base.a`: over a transparent/semi-transparent baseline it wrote
        // premultiplied RGB (`stc.rgb * a`) into the straight-alpha `Image`,
        // darkening the anti-aliased edges and biasing `sampled_color` ~2–5%
        // dark each dab — enough to break `mix_colors_stable`'s identity
        // threshold and drift the hue/brightness on an empty canvas. `src_over`
        // keeps pure straight alpha at every `0.0 <= base.a <= 1.0`.
        if !changed {
            return None;
        }
        let stroke = Rgba {
            r: stc.r,
            g: stc.g,
            b: stc.b,
            a,
        };
        Some(if op == crate::composite::BrushCompositeOp::Normal {
            crate::blend::src_over(base, stroke)
        } else {
            // A non-Normal op blends the stroke's colour with the untouched
            // canvas baseline once (the baseline is fixed per stroke), so
            // overlapping dabs of the same stroke do not self-compose.
            let tmp = crate::blend::blend_pixel_with_op(op, base, stroke, a);
            // Keep the stroke's coverage curve: the alpha is `src_over`'s, the
            // colour comes from the blend (over transparent, `paint_texel`'s own
            // path already did it).
            let over = crate::blend::src_over(base, stroke);
            Rgba {
                r: tmp.r,
                g: tmp.g,
                b: tmp.b,
                a: over.a,
            }
        })
    }

    /// Clears the stroke (keeps the tiles/pools for reuse). Called by
    /// `reset_stroke`; baseline is dropped too (a new stroke has new baseline).
    pub fn reset(&mut self) {
        for (_, mut t) in self.baseline.drain() {
            t.fill(Rgba::TRANSPARENT);
            self.free_rgba.push(t);
        }
        for (_, mut t) in self.stroke.drain() {
            t.fill(WashTexel::default());
            self.free_texel.push(t);
        }
        self.touched = false;
    }
}
