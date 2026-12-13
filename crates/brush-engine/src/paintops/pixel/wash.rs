//! Per-stroke indirect painting buffer for `PaintingMode::Wash`.
//!
//! In Wash the primary tip does **not** compose onto the canvas dab-by-dab.
//! Each touched pixel keeps (a) its untouched original (`baseline`) and (b) the
//! stroke's accumulated colour+coverage (`stroke`, uniform within the stroke:
//! union of dab coverage, never summing past the stroke opacity). The visible
//! pixel is `blend(baseline, stroke)`, recomposed over the dirty region so the
//! live preview stays real-time.
//!
//! Because everything is relative to `baseline`, later operations on the *same
//! stroke* (Subtract/Multiply/Burn/Hard Mix via the Masked Brush) modulate or
//! erase only this stroke's ink — the pre-existing canvas is restored from
//! `baseline`, never corrupted. Sparse 64×64 tiles with a reusable pool keep it
//! zero-allocation per dab after warm-up. Only active in `Wash` (BuildUp/Erase
//! keep their direct paths).

use std::collections::HashMap;

use crate::surface::Rgba;

const TILE: usize = 64;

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
    baseline: HashMap<(i32, i32), Box<[Rgba; TILE * TILE]>>,
    stroke: HashMap<(i32, i32), Box<[WashTexel; TILE * TILE]>>,
    free_rgba: Vec<Box<[Rgba; TILE * TILE]>>,
    free_texel: Vec<Box<[WashTexel; TILE * TILE]>>,
    touched: bool,
}

#[inline]
fn tile_coord(px: i32, py: i32) -> (i32, i32) {
    (px.div_euclid(TILE as i32), py.div_euclid(TILE as i32))
}

#[inline]
fn slot(px: i32, py: i32) -> usize {
    let lx = px.rem_euclid(TILE as i32) as usize;
    let ly = py.rem_euclid(TILE as i32) as usize;
    ly * TILE + lx
}

impl WashBuffer {
    /// Ensures the baseline tile for `(px,py)` holds the original surface pixel
    /// (called on first touch of the pixel in this stroke).
    fn ensure_baseline(&mut self, px: i32, py: i32, orig: Rgba) {
        let (tx, ty) = tile_coord(px, py);
        let idx = slot(px, py);
        let tile = self.baseline.entry((tx, ty)).or_insert_with(|| {
            self.free_rgba
                .pop()
                .unwrap_or_else(|| Box::new([Rgba::TRANSPARENT; TILE * TILE]))
        });
        tile[idx] = orig;
    }

    /// Accumulates a dab's `color`/`cov` into the stroke layer at `(px,py)`.
    /// Coverage is the **union** (max) within the stroke — a Wash does not build
    /// up past the stroke's own coverage regardless of dab overlap. Colour is
    /// blended toward the newest dab weighted by its coverage.
    #[inline]
    pub fn accumulate(&mut self, px: i32, py: i32, orig: Rgba, color: Rgba, cov: f32) {
        if cov <= 0.0 {
            return;
        }
        if !self.baseline.contains_key(&tile_coord(px, py)) {
            self.ensure_baseline(px, py, orig);
        }
        let (tx, ty) = tile_coord(px, py);
        let idx = slot(px, py);
        let tile = self.stroke.entry((tx, ty)).or_insert_with(|| {
            self.free_texel
                .pop()
                .unwrap_or_else(|| Box::new([WashTexel::default(); TILE * TILE]))
        });
        let t = &mut tile[idx];
        if cov >= t.alpha {
            // New coverage dominates: take its colour for the union.
            t.color = color;
            t.alpha = cov;
        } else {
            // Blend colour toward the new dab in proportion to its coverage.
            let w = cov / t.alpha.max(1e-6);
            t.color = Rgba {
                r: t.color.r + (color.r - t.color.r) * w,
                g: t.color.g + (color.g - t.color.g) * w,
                b: t.color.b + (color.b - t.color.b) * w,
                a: 1.0,
            };
        }
        self.touched = true;
    }

    /// Composes the visible pixel: `baseline` with the stroke layer over it.
    #[inline]
    pub fn compose(&self, px: i32, py: i32, baseline: Rgba) -> Rgba {
        let (tx, ty) = tile_coord(px, py);
        let Some(tile) = self.stroke.get(&(tx, ty)) else {
            return baseline;
        };
        let t = tile[slot(px, py)];
        if t.alpha <= 0.0 {
            return baseline;
        }
        let a = t.alpha.clamp(0.0, 1.0);
        // Stroke over baseline (straight alpha): out = lerp(baseline, stroke, a).
        Rgba {
            r: baseline.r + (t.color.r - baseline.r) * a,
            g: baseline.g + (t.color.g - baseline.g) * a,
            b: baseline.b + (t.color.b - baseline.b) * a,
            a: (baseline.a + (1.0 - baseline.a) * a).clamp(0.0, 1.0),
        }
    }

    /// Restores the `baseline` pixel exactly (no stroke there) — used when a
    /// mask removes the stroke's contribution entirely.
    #[inline]
    pub fn baseline_at(&self, px: i32, py: i32, fallback: Rgba) -> Rgba {
        let (tx, ty) = tile_coord(px, py);
        match self.baseline.get(&(tx, ty)) {
            Some(t) => t[slot(px, py)],
            None => fallback,
        }
    }

    /// Clears the stroke (keeps the tiles/pools for reuse). Called by
    /// `reset_stroke`; baseline is dropped too (a new stroke has new baseline).
    pub fn reset(&mut self) {
        for (_, mut t) in self.baseline.drain() {
            for v in t.iter_mut() {
                *v = Rgba::TRANSPARENT;
            }
            self.free_rgba.push(t);
        }
        for (_, mut t) in self.stroke.drain() {
            for v in t.iter_mut() {
                *v = WashTexel::default();
            }
            self.free_texel.push(t);
        }
        self.touched = false;
    }
}
