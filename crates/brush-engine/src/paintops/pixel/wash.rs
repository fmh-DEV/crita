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

use crate::surface::{Rgba, Surface};

use super::params::MaskedBrush;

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
            1.0,
            1.0,
            1.0,
            1.0,
            crate::composite::BrushCompositeOp::Normal,
        )
    }

    /// Like [`paint_texel`](Self::paint_texel), but composes the accumulated
    /// stroke over the baseline with `op` instead of a fixed `src_over`. With
    /// `op != Normal`, the stroke's accumulated colour (not the canvas) is the
    /// blend source, so `Multiply`/`Overlay` in `Wash` never multiply the stroke
    /// into itself at overlapping dabs of the same stroke; the canvas is the
    /// blend base exactly once.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn paint_texel_with_op(
        &mut self,
        px: i32,
        py: i32,
        mut orig_at: impl FnMut(i32, i32) -> Rgba,
        color: Rgba,
        msk: f32,
        opacity: f32,
        flow: f32,
        average_opacity: f32,
        base_opacity: f32,
        op: crate::composite::BrushCompositeOp,
    ) -> Option<Rgba> {
        if msk <= f32::EPSILON || opacity <= f32::EPSILON || flow <= f32::EPSILON {
            return None;
        }
        let (tx, ty) = tile_coord(px, py);
        let idx = local_slot(px, py);
        self.ensure_tiles(tx, ty, &mut orig_at);
        let base = self.baseline[&(tx, ty)][idx];
        let stroke = self.stroke.get_mut(&(tx, ty)).expect("ensured");
        let out = compose_texel(
            base,
            &mut stroke[idx],
            color,
            msk,
            opacity,
            flow,
            average_opacity,
            base_opacity,
            op,
        );
        if out.is_some() {
            self.touched = true;
        }
        out
    }

    /// Krita masked-brush projection: accumulates the PRIMARY coverage into the
    /// stroke channel (no compose), then projects it onto the canvas with the
    /// masked composite (`stroke.alpha` as src, `mask` value as dst). The mask
    /// buffer must already be advanced (see `rasterize_secondary_segment`).
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn paint_texel_masked(
        &mut self,
        px: i32,
        py: i32,
        mut orig_at: impl FnMut(i32, i32) -> Rgba,
        color: Rgba,
        msk: f32,
        opacity: f32,
        flow: f32,
        average_opacity: f32,
        base_opacity: f32,
        op: crate::composite::BrushCompositeOp,
        masked: &MaskedBrush,
        mask: &super::masked::MaskingBuffer,
    ) -> Option<Rgba> {
        if msk <= f32::EPSILON || opacity <= f32::EPSILON || flow <= f32::EPSILON {
            return None;
        }
        let (tx, ty) = tile_coord(px, py);
        let idx = local_slot(px, py);
        self.ensure_tiles(tx, ty, &mut orig_at);
        let base = self.baseline[&(tx, ty)][idx];
        let stroke = self.stroke.get_mut(&(tx, ty)).expect("ensured");
        accumulate_texel(&mut stroke[idx], color, msk, opacity, flow, average_opacity)?;
        self.touched = true;
        let src = mask.get(px, py);
        project_texel(base, &stroke[idx], base_opacity, op, Some((masked, src)))
    }

    /// Paints a horizontal span `px0..=px1` on row `py` in one pass, resolving
    /// each 64-px tile's baseline/stroke ONCE per tile instead of per pixel
    /// (`paint_texel_with_op` does 3 hash lookups per pixel; this does 2 per
    /// tile). `covs[x - px0]` / `cols[x - px0]` give the per-pixel coverage and
    /// colour; changed pixels are pushed to `out` (the caller uploads them, so
    /// the surface is borrowed immutably only while this runs — no alias with
    /// the later writes). `touched` is set on any real change.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn paint_span_with_op(
        &mut self,
        px0: i32,
        px1: i32,
        py: i32,
        mut orig_at: impl FnMut(i32, i32) -> Rgba,
        covs: &[f32],
        cols: &[Rgba],
        opacity: f32,
        flow: f32,
        average_opacity: f32,
        base_opacity: f32,
        op: crate::composite::BrushCompositeOp,
        out: &mut Vec<(usize, usize, Rgba)>,
    ) {
        if px1 < px0 {
            return;
        }
        let ty = py >> 6;
        let mut px = px0;
        while px <= px1 {
            let tx = px >> 6;
            // Last column of this tile within the span.
            let tile_end = ((tx << 6) + 63).min(px1);
            self.ensure_tiles(tx, ty, &mut orig_at);
            let base_tile = &self.baseline[&(tx, ty)];
            let stroke_tile = self.stroke.get_mut(&(tx, ty)).expect("ensured");
            let mut x = px;
            while x <= tile_end {
                let idx = local_slot(x, py);
                let k = (x - px0) as usize;
                let base = base_tile[idx];
                if let Some(res) = compose_texel(
                    base,
                    &mut stroke_tile[idx],
                    cols[k],
                    covs[k],
                    opacity,
                    flow,
                    average_opacity,
                    base_opacity,
                    op,
                ) {
                    self.touched = true;
                    out.push((x as usize, py as usize, res));
                }
                x += 1;
            }
            px = tile_end + 1;
        }
    }

    /// Uniform-colour variant of [`paint_span_with_op`](Self::paint_span_with_op):
    /// takes one scalar `color` (the common case — a solid brush colour) instead
    /// of a per-pixel `cols` slice, and reads the baseline via `Surface::row`
    /// (row-slice copy) when the surface exposes it, instead of `orig_at` per
    /// pixel. Uses the same [`compose_texel`] core, so the output is bit-for-bit
    /// identical to the other span/texel paths. Results are pushed to `out`.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_span_uniform_with_op<S: Surface + ?Sized>(
        &mut self,
        surface: &S,
        px0: i32,
        px1: i32,
        py: i32,
        covs: &[f32],
        color: Rgba,
        opacity: f32,
        flow: f32,
        average_opacity: f32,
        base_opacity: f32,
        op: crate::composite::BrushCompositeOp,
        out: &mut Vec<(usize, usize, Rgba)>,
    ) {
        if px1 < px0 {
            return;
        }
        let ty = py >> 6;
        let mut px = px0;
        while px <= px1 {
            let tx = px >> 6;
            let tile_end = ((tx << 6) + 63).min(px1);
            self.ensure_tiles_surface(tx, ty, surface);
            let base_tile = &self.baseline[&(tx, ty)];
            let stroke_tile = self.stroke.get_mut(&(tx, ty)).expect("ensured");
            let mut x = px;
            while x <= tile_end {
                let idx = local_slot(x, py);
                let k = (x - px0) as usize;
                let base = base_tile[idx];
                if let Some(res) = compose_texel(
                    base,
                    &mut stroke_tile[idx],
                    color,
                    covs[k],
                    opacity,
                    flow,
                    average_opacity,
                    base_opacity,
                    op,
                ) {
                    self.touched = true;
                    out.push((x as usize, py as usize, res));
                }
                x += 1;
            }
            px = tile_end + 1;
        }
    }

    /// Masked-brush variant of [`paint_span_uniform_with_op`](Self::paint_span_uniform_with_op):
    /// accumulates each pixel into the stroke channel, then projects it with the
    /// masked composite. `covs[k]` must already exclude the masked brush (only
    /// texture/cutoff), as `updateProjection` does.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_span_uniform_masked<S: Surface + ?Sized>(
        &mut self,
        surface: &S,
        px0: i32,
        px1: i32,
        py: i32,
        covs: &[f32],
        color: Rgba,
        opacity: f32,
        flow: f32,
        average_opacity: f32,
        base_opacity: f32,
        op: crate::composite::BrushCompositeOp,
        masked: &MaskedBrush,
        mask: &super::masked::MaskingBuffer,
        out: &mut Vec<(usize, usize, Rgba)>,
    ) {
        if px1 < px0 {
            return;
        }
        let ty = py >> 6;
        let mut px = px0;
        while px <= px1 {
            let tx = px >> 6;
            let tile_end = ((tx << 6) + 63).min(px1);
            self.ensure_tiles_surface(tx, ty, surface);
            let base_tile = &self.baseline[&(tx, ty)];
            let stroke_tile = self.stroke.get_mut(&(tx, ty)).expect("ensured");
            let mut x = px;
            while x <= tile_end {
                let idx = local_slot(x, py);
                let k = (x - px0) as usize;
                let base = base_tile[idx];
                if accumulate_texel(
                    &mut stroke_tile[idx],
                    color,
                    covs[k],
                    opacity,
                    flow,
                    average_opacity,
                )
                .is_some()
                {
                    self.touched = true;
                    let src = mask.get(x, py);
                    if let Some(res) = project_texel(
                        base,
                        &stroke_tile[idx],
                        base_opacity,
                        op,
                        Some((masked, src)),
                    ) {
                        out.push((x as usize, py as usize, res));
                    }
                }
                x += 1;
            }
            px = tile_end + 1;
        }
    }

    /// Re-projects previously accumulated primary stroke pixels inside `rect`
    /// (inclusive `(x0, y0, x1, y1)`) using the updated Krita masking buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn reproject_masked_rect(
        &self,
        surface: &mut dyn Surface,
        rect: (i32, i32, i32, i32),
        base_opacity: f32,
        op: crate::composite::BrushCompositeOp,
        masked: &MaskedBrush,
        mask: &super::masked::MaskingBuffer,
    ) {
        if !self.touched {
            return;
        }
        let (w, h) = (surface.width() as i32, surface.height() as i32);
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = rect.0.clamp(0, w - 1);
        let y0 = rect.1.clamp(0, h - 1);
        let x1 = rect.2.clamp(0, w - 1);
        let y1 = rect.3.clamp(0, h - 1);
        if x1 < x0 || y1 < y0 {
            return;
        }
        for ty in (y0 >> 6)..=(y1 >> 6) {
            for tx in (x0 >> 6)..=(x1 >> 6) {
                let (Some(base_tile), Some(stroke_tile)) =
                    (self.baseline.get(&(tx, ty)), self.stroke.get(&(tx, ty)))
                else {
                    continue;
                };
                let rx0 = x0.max(tx << 6);
                let rx1 = x1.min((tx << 6) + 63);
                let ry0 = y0.max(ty << 6);
                let ry1 = y1.min((ty << 6) + 63);
                for py in ry0..=ry1 {
                    for px in rx0..=rx1 {
                        let idx = local_slot(px, py);
                        if stroke_tile[idx].alpha <= f32::EPSILON {
                            continue;
                        }
                        if let Some(res) = project_texel(
                            base_tile[idx],
                            &stroke_tile[idx],
                            base_opacity,
                            op,
                            Some((masked, mask.get(px, py))),
                        ) {
                            surface.set_pixel(px as usize, py as usize, res);
                        }
                    }
                }
            }
        }
    }

    /// Like [`ensure_tiles`](Self::ensure_tiles) but fills the baseline tile
    /// from `Surface::row` (whole-row slice copy) when available, falling back
    /// to per-pixel `get` otherwise. Off-canvas tile pixels are stored as
    /// transparent — they are never read (only in-canvas span pixels compose).
    #[inline]
    fn ensure_tiles_surface<S: Surface + ?Sized>(&mut self, tx: i32, ty: i32, surface: &S) {
        if !self.baseline.contains_key(&(tx, ty)) {
            let mut tile = self
                .free_rgba
                .pop()
                .unwrap_or_else(|| Box::new([Rgba::TRANSPARENT; TILE_AREA]));
            let ox = tx * TILE as i32;
            let oy = ty * TILE as i32;
            let (iw, ih) = (surface.width(), surface.height());
            for ly in 0..TILE {
                let gy = oy + ly as i32;
                let base = ly * TILE;
                if let Some(row) = surface.row(gy.max(0) as usize) {
                    // Row-slice copy; clamp x per pixel against the row length.
                    let row_len = row.len();
                    for lx in 0..TILE {
                        let gx = ox + lx as i32;
                        tile[base + lx] = if gx >= 0 && (gx as usize) < row_len {
                            row[gx as usize]
                        } else {
                            Rgba::TRANSPARENT
                        };
                    }
                } else {
                    for lx in 0..TILE {
                        let gx = ox + lx as i32;
                        tile[base + lx] =
                            if gx >= 0 && gy >= 0 && (gx as usize) < iw && (gy as usize) < ih {
                                surface.get(gx as usize, gy as usize)
                            } else {
                                Rgba::TRANSPARENT
                            };
                    }
                }
            }
            self.baseline.insert((tx, ty), tile);
        }
        self.stroke.entry((tx, ty)).or_insert_with(|| {
            self.free_texel
                .pop()
                .unwrap_or_else(|| Box::new([WashTexel::default(); TILE_AREA]))
        });
    }

    /// Creates (and fully fills from `orig_at`) the baseline tile and the empty
    /// stroke tile for `(tx, ty)` if not yet present. Called once per tile.
    #[inline]
    fn ensure_tiles(&mut self, tx: i32, ty: i32, orig_at: &mut impl FnMut(i32, i32) -> Rgba) {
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
        self.stroke.entry((tx, ty)).or_insert_with(|| {
            self.free_texel
                .pop()
                .unwrap_or_else(|| Box::new([WashTexel::default(); TILE_AREA]))
        });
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

/// The per-texel core shared by [`WashBuffer::paint_texel_with_op`],
/// [`WashBuffer::paint_span_with_op`] and
/// [`WashBuffer::paint_span_uniform_with_op`]: accumulate the dab into the
/// stroke's indirect buffer and, if the visible pixel actually changes, return
/// the recomposed straight-alpha result (else `None` — the caller skips the
/// store).
///
/// The stroke alpha accumulates per Krita's `alpha_darken_alpha` (Creamy union
/// towards `opacity`, `flow` as the approach rate) — NOT a plain `max` — so
/// repainting the same pixel within one stroke keeps building coverage toward
/// `opacity` instead of stalling at the first dab's coverage.
#[allow(clippy::too_many_arguments)]
#[inline]
fn compose_texel(
    base: Rgba,
    st: &mut WashTexel,
    color: Rgba,
    msk: f32,
    opacity: f32,
    flow: f32,
    average_opacity: f32,
    base_opacity: f32,
    op: crate::composite::BrushCompositeOp,
) -> Option<Rgba> {
    accumulate_texel(st, color, msk, opacity, flow, average_opacity)?;
    project_texel(base, st, base_opacity, op, None)
}

/// Wash accumulation ONLY (no projection). Mirrors Krita's stroke device: each
/// dab is painted into the stroke buffer, and the visible canvas is produced by
/// `project_texel` (Krita's `updateProjection`). Returns whether the stroke
/// texel actually changed.
#[allow(clippy::too_many_arguments)]
#[inline]
fn accumulate_texel(
    st: &mut WashTexel,
    color: Rgba,
    msk: f32,
    opacity: f32,
    flow: f32,
    average_opacity: f32,
) -> Option<()> {
    let msk = msk.clamp(0.0, 1.0);
    let opacity = opacity.clamp(0.0, 1.0);
    let flow = flow.clamp(0.0, 1.0);
    if msk <= f32::EPSILON || opacity <= f32::EPSILON || flow <= f32::EPSILON {
        return None;
    }
    let src_alpha = (msk * opacity).clamp(0.0, 1.0);
    let prev_alpha = st.alpha;
    let prev_color = st.color;
    let new_alpha = crate::paintops::pixel::dynamics::alpha_darken_alpha(
        flow,
        opacity,
        average_opacity,
        src_alpha,
        st.alpha,
        msk,
    )
    .clamp(0.0, 1.0);
    // Colour mix in the indirect buffer.
    if prev_alpha <= 1e-6 {
        // First contribution: the stroke colour IS this dab's colour.
        st.color = Rgba {
            r: color.r,
            g: color.g,
            b: color.b,
            a: 1.0,
        };
    } else if color.r != st.color.r || color.g != st.color.g || color.b != st.color.b {
        // Differing colour: mix toward the new colour by the incremental weight.
        let wgt = if new_alpha > prev_alpha {
            ((new_alpha - prev_alpha) / new_alpha.max(1e-6)).clamp(0.0, 1.0)
        } else {
            (src_alpha / prev_alpha.max(1e-6)).clamp(0.0, 1.0)
        };
        st.color = Rgba {
            r: st.color.r + (color.r - st.color.r) * wgt,
            g: st.color.g + (color.g - st.color.g) * wgt,
            b: st.color.b + (color.b - st.color.b) * wgt,
            a: 1.0,
        };
    }
    st.alpha = new_alpha;
    // No visible change (alpha and colour both unchanged) → skip the store.
    if (new_alpha - prev_alpha).abs() <= 1e-6
        && (st.color.r - prev_color.r).abs() <= 1e-6
        && (st.color.g - prev_color.g).abs() <= 1e-6
        && (st.color.b - prev_color.b).abs() <= 1e-6
    {
        return None;
    }
    Some(())
}

/// Projects one wash texel onto the canvas (`KisMaskingBrushRenderer::updateProjection`):
/// - `masked = None`: `baseline` over the stroke at `alpha · base_opacity`
///   (Krita `temporaryOpacity`) — byte-identical to the previous compose.
/// - `masked = Some((mb, src))`: the Masked Brush composites the secondary
///   buffer over the stroke's alpha before the same base-opacity merge.
#[allow(clippy::too_many_arguments)]
#[inline]
fn project_texel(
    base: Rgba,
    st: &WashTexel,
    base_opacity: f32,
    op: crate::composite::BrushCompositeOp,
    masked: Option<(&MaskedBrush, f32)>,
) -> Option<Rgba> {
    let base_opacity = base_opacity.clamp(0.0, 1.0);
    if base_opacity <= f32::EPSILON || st.alpha <= f32::EPSILON {
        return None;
    }
    let a = match masked {
        Some((mb, src)) => mb.composite_op.blended(st.alpha, src).clamp(0.0, 1.0) * base_opacity,
        None => (st.alpha * base_opacity).clamp(0.0, 1.0),
    };
    let stroke = Rgba {
        r: st.color.r,
        g: st.color.g,
        b: st.color.b,
        a,
    };
    Some(if op == crate::composite::BrushCompositeOp::Normal {
        crate::blend::src_over(base, stroke)
    } else {
        let tmp = crate::blend::blend_pixel_with_op(op, base, stroke, a);
        let over = crate::blend::src_over(base, stroke);
        Rgba {
            r: tmp.r,
            g: tmp.g,
            b: tmp.b,
            a: over.a,
        }
    })
}

#[cfg(test)]
mod span_tests {
    use super::*;
    use crate::composite::BrushCompositeOp;

    /// The span path must produce exactly the same visible pixels as the
    /// per-texel path for the same per-pixel coverage/colour — it is only a
    /// tile-lookup batching, not a different composition.
    #[test]
    fn span_matches_per_texel() {
        let orig = |x: i32, y: i32| Rgba {
            r: ((x * 3 + y) as f32 % 7.0) / 7.0,
            g: 0.4,
            b: 0.6,
            a: 1.0,
        };
        let cover = |x: i32| (((x * 13) % 17) as f32) / 17.0;
        let col = Rgba {
            r: 0.9,
            g: 0.1,
            b: 0.2,
            a: 1.0,
        };
        // A span crossing a 64-px tile boundary on the same row.
        let (px0, px1, py) = (40, 100, 70);

        // Per-texel reference.
        let mut a = WashBuffer::default();
        let mut want: std::collections::BTreeMap<(i32, i32), Rgba> = Default::default();
        for x in px0..=px1 {
            if let Some(out) = a.paint_texel_with_op(
                x,
                py,
                orig,
                col,
                cover(x),
                1.0,
                1.0,
                1.0,
                1.0,
                BrushCompositeOp::Normal,
            ) {
                want.insert((x, py), out);
            }
        }

        // Span path.
        let mut b = WashBuffer::default();
        let covs: Vec<f32> = (px0..=px1).map(cover).collect();
        let cols: Vec<Rgba> = (px0..=px1).map(|_| col).collect();
        let mut got: Vec<(usize, usize, Rgba)> = Vec::new();
        b.paint_span_with_op(
            px0,
            px1,
            py,
            orig,
            &covs,
            &cols,
            1.0,
            1.0,
            1.0,
            1.0,
            BrushCompositeOp::Normal,
            &mut got,
        );

        assert_eq!(got.len(), want.len(), "mesmo número de pixels alterados");
        for (x, y, c) in got {
            let w = want[&(x as i32, y as i32)];
            assert!(
                (c.r - w.r).abs() < 1e-6
                    && (c.g - w.g).abs() < 1e-6
                    && (c.b - w.b).abs() < 1e-6
                    && (c.a - w.a).abs() < 1e-6,
                "pixel ({x},{y}) difere: span {c:?} vs per-texel {w:?}"
            );
        }
    }
}

#[cfg(test)]
mod uniform_span_tests {
    use super::*;
    use crate::composite::BrushCompositeOp;
    use crate::surface::{Image, Surface};

    /// `paint_span_uniform_with_op` must match `paint_span_with_op` (and thus
    /// `paint_texel_with_op`) bit-for-bit — it is only a colour-hoist + row-copy
    /// optimisation of the same per-texel core.
    #[test]
    fn uniform_span_matches_per_texel() {
        let cover = |x: i32| (((x * 13 + 5) % 19) as f32) / 19.0;
        let col = Rgba {
            r: 0.9,
            g: 0.1,
            b: 0.2,
            a: 1.0,
        };
        let (px0, px1, py) = (37, 105, 70);

        // Reference: a real Image, per-texel path.
        let base_img = Image::new(
            160,
            120,
            Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.8,
                a: 1.0,
            },
        );
        let orig = |x: i32, y: i32| {
            if x >= 0 && y >= 0 && (x as usize) < 160 && (y as usize) < 120 {
                base_img.get(x as usize, y as usize)
            } else {
                Rgba::TRANSPARENT
            }
        };
        let mut a = WashBuffer::default();
        let mut want: std::collections::BTreeMap<(i32, i32), Rgba> = Default::default();
        for x in px0..=px1 {
            if let Some(out) = a.paint_texel_with_op(
                x,
                py,
                orig,
                col,
                cover(x),
                1.0,
                1.0,
                1.0,
                1.0,
                BrushCompositeOp::Normal,
            ) {
                want.insert((x, py), out);
            }
        }

        // Uniform-span path with an Image (uses Surface::row for the baseline).
        let surf = Image::new(
            160,
            120,
            Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.8,
                a: 1.0,
            },
        );
        let mut b = WashBuffer::default();
        let covs: Vec<f32> = (px0..=px1).map(cover).collect();
        let mut got: Vec<(usize, usize, Rgba)> = Vec::new();
        b.paint_span_uniform_with_op(
            &surf,
            px0,
            px1,
            py,
            &covs,
            col,
            1.0,
            1.0,
            1.0,
            1.0,
            BrushCompositeOp::Normal,
            &mut got,
        );

        assert_eq!(got.len(), want.len());
        for (x, y, c) in got {
            let w = want[&(x as i32, y as i32)];
            assert!(
                (c.r - w.r).abs() < 1e-6
                    && (c.g - w.g).abs() < 1e-6
                    && (c.b - w.b).abs() < 1e-6
                    && (c.a - w.a).abs() < 1e-6,
                "pixel ({x},{y}) difere: uniform {c:?} vs per-texel {w:?}"
            );
        }
    }
}
