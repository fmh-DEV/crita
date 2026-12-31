//! Incremental tile patches over a flat `Image` canvas (ADR-0028 S1).
//!
//! Painting stays directly on `crita_brush_engine::Image` (preserving the
//! engine's contiguous `row_mut`/`rows_mut` slice fast paths and avoiding any
//! intermediate display copy). Before painting, `TileCapture` backs up only
//! the 128×128 tiles a rect touches; `finish` pairs those exact `before` tiles
//! with matching `after` tiles so undo/redo install pixels symmetrically.

use std::collections::BTreeMap;
use std::sync::Arc;

use crita_brush_engine::{
    blend_pixel_with_op, BrushCompositeOp, Image, PixelBrushParams, Rgba, SparseImage,
};

/// Tile edge in pixels.
pub const TILE: i32 = 128;

/// Inclusive pixel rectangle `[min, max]` in document pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub min: [i32; 2],
    pub max: [i32; 2],
}

impl Default for Rect {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Rect {
    pub const EMPTY: Self = Self {
        min: [i32::MAX, i32::MAX],
        max: [i32::MIN, i32::MIN],
    };

    pub fn new(min: [i32; 2], max: [i32; 2]) -> Rect {
        Rect { min, max }
    }

    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0] || self.min[1] > self.max[1]
    }

    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Rect {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }

    pub fn clamp_to(self, w: i32, h: i32) -> Rect {
        let min = [self.min[0].max(0), self.min[1].max(0)];
        let max = [self.max[0].min(w - 1), self.max[1].min(h - 1)];
        Rect { min, max }
    }
}

/// Proven upper bound (document px) on how far a Scatter dab center can land
/// from the emitted stroke point, for `PixelBrushParams`:
/// `scatter_offset` (`dynamics.rs`) computes `jitter = (2*rnd - 1) * diameter *
/// amount` where `amount = size_like_value` is clamped to `[min, max]` =
/// `[strength_min, strength_max]` by `ValueComponents::size_like_value`
/// (`sensors.rs:787`). `diameter` is the rotated dab grid extent; using a
/// generous multiple of radius keeps this conservative without affecting
/// anything when Scatter is disabled (returns 0.0).
pub fn max_scatter_reach_px(params: &PixelBrushParams) -> f32 {
    let opt = &params.scatter_option;
    if !opt.is_checked || (!params.scatter_x && !params.scatter_y) {
        return 0.0;
    }
    let max_amount = opt.strength_min.abs().max(opt.strength_max.abs()).max(0.0) as f32;
    let max_size_mult = if params.size_option.is_checked {
        let s = params
            .size_option
            .strength_min
            .abs()
            .max(params.size_option.strength_max.abs());
        (s as f32).max(1.0)
    } else {
        1.0
    };
    let max_radius = (params.size * 0.5 * max_size_mult).max(0.5);
    // Bbox diagonal of a 2D extent is <= sqrt(2)*width; 4x radius covers
    // anisotropic ratios, rotation and multi-spike tip grids conservatively.
    4.0 * max_radius * max_amount
}

/// One backed-up tile's pixels (cropped at document right/bottom edges).
#[derive(Clone, Debug)]
pub struct Tile {
    x0: usize,
    y0: usize,
    pub cols: usize,
    rows: usize,
    pixels: Vec<Rgba>,
}

impl Tile {
    pub fn read_from(img: &Image, key: usize, tw: usize) -> Self {
        let tx = key % tw;
        let ty = key / tw;
        let x0 = tx * TILE as usize;
        let y0 = ty * TILE as usize;
        let x1 = ((tx + 1) * TILE as usize).min(img.width);
        let y1 = ((ty + 1) * TILE as usize).min(img.height);
        let cols = x1.saturating_sub(x0);
        let rows = y1.saturating_sub(y0);
        let mut pixels = Vec::with_capacity(cols * rows);
        for y in y0..y1 {
            let s = y * img.width + x0;
            pixels.extend_from_slice(&img.data[s..s + cols]);
        }
        Self {
            x0,
            y0,
            cols,
            rows,
            pixels,
        }
    }

    pub fn write_transparent_at(img: &mut Image, key: usize) {
        let tw = img.width.div_ceil(TILE as usize);
        Self::fill_transparent(img, key, tw);
    }

    pub fn write_to(&self, img: &mut Image) {
        for row in 0..self.rows {
            let dst_y = self.y0 + row;
            if dst_y >= img.height || self.x0 >= img.width {
                break;
            }
            let dst_start = dst_y * img.width + self.x0;
            let count = self.cols.min(img.width - self.x0);
            let src = row * self.cols;
            img.data[dst_start..dst_start + count].copy_from_slice(&self.pixels[src..src + count]);
        }
    }

    pub fn read_from_sparse(img: &SparseImage, key: usize, tw: usize) -> Self {
        let tx = key % tw;
        let ty = key / tw;
        let ts = TILE as usize;
        let x0 = tx * ts;
        let y0 = ty * ts;
        let x1 = (x0 + ts).min(img.width());
        let y1 = (y0 + ts).min(img.height());
        let cols = x1.saturating_sub(x0);
        let rows = y1.saturating_sub(y0);
        let mut pixels = vec![Rgba::TRANSPARENT; cols * rows];
        if let Some(t) = img.tile(tx as u32, ty as u32) {
            for r in 0..rows {
                pixels[r * cols..(r + 1) * cols].copy_from_slice(&t[r * ts..r * ts + cols]);
            }
        }
        Self {
            x0,
            y0,
            cols,
            rows,
            pixels,
        }
    }

    pub fn write_to_sparse(&self, img: &mut SparseImage) {
        img.write_tile_patch(
            (self.x0 / TILE as usize) as u32,
            (self.y0 / TILE as usize) as u32,
            self.cols,
            self.rows,
            &self.pixels,
        );
    }

    fn fill_transparent(img: &mut Image, key: usize, tw: usize) {
        let x0 = (key % tw) * TILE as usize;
        let y0 = (key / tw) * TILE as usize;
        let x1 = (x0 + TILE as usize).min(img.width);
        let y1 = (y0 + TILE as usize).min(img.height);
        for y in y0..y1 {
            for x in x0..x1 {
                img.data[y * img.width + x] = Rgba::TRANSPARENT;
            }
        }
    }
}

/// Before/after snapshots for ONE shared key set of touched tiles (parallel
/// key/pixel lists so undo and redo always restore the exact same tiles).
#[derive(Clone, Debug, Default)]
pub struct TilePatch {
    tw: usize,
    keys: Vec<usize>,
    before: Vec<Option<Tile>>,
    after: Vec<Option<Tile>>,
    bounds: Rect,
}

impl TilePatch {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Approximate heap bytes held by the before/after pixel snapshots.
    pub fn byte_size(&self) -> usize {
        let px_bytes = std::mem::size_of::<Rgba>();
        let tile_bytes = |t: &Option<Tile>| t.as_ref().map_or(0, |t| t.pixels.len() * px_bytes);
        self.before.iter().map(tile_bytes).sum::<usize>()
            + self.after.iter().map(tile_bytes).sum::<usize>()
            + self.keys.len()
                * (std::mem::size_of::<usize>() + std::mem::size_of::<Option<Tile>>() * 2)
    }

    pub fn touched_tile_count(&self) -> usize {
        self.keys.len()
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn before_entries_list(&self) -> Vec<(usize, Option<Tile>)> {
        self.keys
            .iter()
            .copied()
            .zip(self.before.iter().cloned())
            .collect()
    }

    pub fn restore_before(&self, img: &mut Image) {
        for (k, tile) in self.keys.iter().zip(&self.before) {
            match tile {
                Some(t) => t.write_to(img),
                None => Tile::fill_transparent(img, *k, self.tw),
            }
        }
    }

    pub fn restore_after(&self, img: &mut Image) {
        for (k, tile) in self.keys.iter().zip(&self.after) {
            match tile {
                Some(t) => t.write_to(img),
                None => Tile::fill_transparent(img, *k, self.tw),
            }
        }
    }

    pub fn clear_patch(img: &Image) -> Option<Self> {
        let (w, h) = (img.width, img.height);
        if w == 0 || h == 0 {
            return None;
        }
        let tw = w.div_ceil(TILE as usize);
        let mut keys = Vec::new();
        let mut before = Vec::new();
        let mut bounds = Rect::EMPTY;
        // Only back up tiles that contain at least one non-transparent pixel.
        for ty in 0..h.div_ceil(TILE as usize) {
            for tx in 0..w.div_ceil(TILE as usize) {
                let key = ty * tw + tx;
                let tile = Tile::read_from(img, key, tw);
                let non_empty = tile.pixels.iter().any(|p| p.a != 0.0);
                if non_empty {
                    bounds = bounds.union(tile_rect(w, h, tw, key));
                    keys.push(key);
                    before.push(Some(tile));
                }
            }
        }
        if keys.is_empty() {
            return None;
        }
        let after = vec![None; keys.len()];
        Some(Self {
            tw,
            keys,
            before,
            after,
            bounds,
        })
    }

    /// Blends `source` in place onto `target` and builds a sparse before/after
    /// `TilePatch` containing ONLY tiles that received at least one pixel with
    /// `sa = (src.a * opacity.clamp(0.0, 1.0)).clamp(0.0, 1.0) > 0.0`.
    /// A snapshotted tile is stored as `None` only when every channel of every
    /// pixel equals `0.0` (exact `Rgba::TRANSPARENT`); non-zero RGB on alpha 0
    /// is preserved in `Some(Tile)`. Returns an empty patch if nothing merges.
    pub fn merge_layers_patch(
        target: &mut Image,
        source: &Image,
        opacity: f32,
        visible: bool,
        op: BrushCompositeOp,
    ) -> Self {
        let (w, h) = (target.width, target.height);
        let tw = w.div_ceil(TILE as usize);
        let th = h.div_ceil(TILE as usize);
        let ts = TILE as usize;
        let mut keys = Vec::new();
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut bounds = Rect::EMPTY;
        if visible {
            let op_alpha = opacity.clamp(0.0, 1.0);
            for ty in 0..th {
                for tx in 0..tw {
                    let key = ty * tw + tx;
                    let x0 = tx * ts;
                    let y0 = ty * ts;
                    let x1 = ((tx + 1) * ts).min(w).min(source.width);
                    let y1 = ((ty + 1) * ts).min(h).min(source.height);
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    let mut active = false;
                    'scan: for y in y0..y1 {
                        for x in x0..x1 {
                            let s_px = source.data[y * source.width + x];
                            if (s_px.a * op_alpha).clamp(0.0, 1.0) > 0.0 {
                                active = true;
                                break 'scan;
                            }
                        }
                    }
                    if !active {
                        continue;
                    }

                    let orig = Tile::read_from(target, key, tw);
                    let orig_zero = tile_is_all_zero(&orig);
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let s_px = source.data[y * source.width + x];
                            let sa = (s_px.a * op_alpha).clamp(0.0, 1.0);
                            if sa > 0.0 {
                                let dst = &mut target.data[y * w + x];
                                *dst = blend_pixel_with_op(op, *dst, s_px, sa);
                            }
                        }
                    }
                    let aft = Tile::read_from(target, key, tw);
                    let aft_zero = tile_is_all_zero(&aft);
                    keys.push(key);
                    before.push(if orig_zero { None } else { Some(orig) });
                    after.push(if aft_zero { None } else { Some(aft) });
                    bounds = bounds.union(tile_rect(w, h, tw, key));
                }
            }
        }
        Self {
            tw,
            keys,
            before,
            after,
            bounds,
        }
    }

    pub fn restore_before_sparse(&self, img: &mut SparseImage) {
        self.restore_sparse_inner(img, false);
    }

    pub fn restore_after_sparse(&self, img: &mut SparseImage) {
        self.restore_sparse_inner(img, true);
    }

    fn restore_sparse_inner(&self, img: &mut SparseImage, forward: bool) {
        let entries = if forward { &self.after } else { &self.before };
        let ts = TILE as usize;
        let (w, h) = (img.width(), img.height());
        for (k, slot) in self.keys.iter().zip(entries.iter()) {
            let tx = k % self.tw;
            let ty = k / self.tw;
            let x0 = tx * ts;
            let y0 = ty * ts;
            if x0 >= w || y0 >= h {
                continue;
            }
            match slot {
                Some(t) => t.write_to_sparse(img),
                None => {
                    img.remove_tile(tx as u32, ty as u32);
                }
            }
        }
    }

    pub fn clear_patch_sparse(img: &SparseImage) -> Option<Self> {
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 {
            return None;
        }
        let ts = TILE as usize;
        let tw = w.div_ceil(ts);
        let mut keys = Vec::new();
        let mut before = Vec::new();
        let mut bounds = Rect::EMPTY;
        for ty in 0..h.div_ceil(ts) {
            for tx in 0..tw {
                let key = ty * tw + tx;
                let x0 = tx * ts;
                let y0 = ty * ts;
                if img.is_region_empty(x0, y0, (x0 + ts).min(w), (y0 + ts).min(h)) {
                    continue;
                }
                let tile = Tile::read_from_sparse(img, key, tw);
                if tile.pixels.iter().any(|p| p.a != 0.0) {
                    bounds = bounds.union(tile_rect(w, h, tw, key));
                    keys.push(key);
                    before.push(Some(tile));
                }
            }
        }
        if keys.is_empty() {
            return None;
        }
        let after = vec![None; keys.len()];
        Some(Self {
            tw,
            keys,
            before,
            after,
            bounds,
        })
    }

    /// Sparse counterpart of [`TilePatch::merge_layers_patch`] over `SparseImage`
    /// layers; skips absent source tiles in O(1) without scanning blank tiles.
    pub fn merge_sparse_layers_patch(
        target: &mut SparseImage,
        source: &SparseImage,
        opacity: f32,
        visible: bool,
        op: BrushCompositeOp,
    ) -> Self {
        let (w, h) = (target.width(), target.height());
        let ts = TILE as usize;
        let tw = w.div_ceil(ts);
        let th = h.div_ceil(ts);
        let mut keys = Vec::new();
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut bounds = Rect::EMPTY;
        if visible {
            let op_alpha = opacity.clamp(0.0, 1.0);
            for ty in 0..th {
                for tx in 0..tw {
                    let x0 = tx * ts;
                    let y0 = ty * ts;
                    let x1 = ((tx + 1) * ts).min(w).min(source.width());
                    let y1 = ((ty + 1) * ts).min(h).min(source.height());
                    if x1 <= x0 || y1 <= y0 || source.is_region_empty(x0, y0, x1, y1) {
                        continue;
                    }
                    let Some(src_tile) = source.tile(tx as u32, ty as u32) else {
                        continue;
                    };
                    let cols = x1 - x0;
                    let rows = y1 - y0;
                    let mut active = false;
                    'scan: for r in 0..rows {
                        for p in &src_tile[r * ts..r * ts + cols] {
                            if (p.a * op_alpha).clamp(0.0, 1.0) > 0.0 {
                                active = true;
                                break 'scan;
                            }
                        }
                    }
                    if !active {
                        continue;
                    }
                    let key = ty * tw + tx;
                    let orig = Tile::read_from_sparse(target, key, tw);
                    let orig_zero = tile_is_all_zero(&orig);
                    let mut work = orig.pixels.clone();
                    for (r, row) in work.chunks_exact_mut(cols).enumerate().take(rows) {
                        for (d, s_px) in row.iter_mut().zip(src_tile[r * ts..r * ts + cols].iter())
                        {
                            let sa = (s_px.a * op_alpha).clamp(0.0, 1.0);
                            if sa > 0.0 {
                                *d = blend_pixel_with_op(op, *d, *s_px, sa);
                            }
                        }
                    }
                    let aft_zero = work
                        .iter()
                        .all(|p| p.r == 0.0 && p.g == 0.0 && p.b == 0.0 && p.a == 0.0);
                    target.write_tile_patch(tx as u32, ty as u32, cols, rows, &work);
                    keys.push(key);
                    before.push(if orig_zero { None } else { Some(orig) });
                    after.push(if aft_zero {
                        None
                    } else {
                        Some(Tile {
                            x0,
                            y0,
                            cols,
                            rows,
                            pixels: work,
                        })
                    });
                    bounds = bounds.union(tile_rect(w, h, tw, key));
                }
            }
        }
        Self {
            tw,
            keys,
            before,
            after,
            bounds,
        }
    }

    /// Builds a patch restoring `before` for these keys with `after` cloned
    /// from the current `img` pixels for the exact same key set.
    pub fn from_before_entries(img: &Image, entries: &[(usize, Option<Tile>)]) -> Self {
        Self::from_maps(img, entries.to_vec())
    }

    /// Sparse counterpart of [`TilePatch::from_before_entries`]: `after` tiles
    /// are read from `SparseImage` and stored as `None` when the tile is absent
    /// or all-zero, so restore uses `remove_tile` instead of zeroing allocations.
    pub fn from_before_entries_sparse(
        img: &SparseImage,
        entries: Vec<(usize, Option<Tile>)>,
    ) -> Self {
        let (w, h) = (img.width(), img.height());
        let tw = w.div_ceil(TILE as usize);
        let th = h.div_ceil(TILE as usize);
        let mut keys = Vec::with_capacity(entries.len());
        let mut before = Vec::with_capacity(entries.len());
        let mut after = Vec::with_capacity(entries.len());
        let mut bounds = Rect::EMPTY;
        for (k, orig) in entries {
            if tw == 0 || k >= tw * th {
                continue;
            }
            let (tx, ty) = ((k % tw) as u32, (k / tw) as u32);
            let aft = if !img.has_tile(tx, ty) {
                None
            } else {
                let t = Tile::read_from_sparse(img, k, tw);
                if tile_is_all_zero(&t) {
                    None
                } else {
                    Some(t)
                }
            };
            keys.push(k);
            before.push(orig);
            after.push(aft);
            bounds = bounds.union(tile_rect(w, h, tw, k));
        }
        Self {
            tw,
            keys,
            before,
            after,
            bounds,
        }
    }

    pub fn from_maps(img: &Image, entries: Vec<(usize, Option<Tile>)>) -> Self {
        let tw = img.width.div_ceil(TILE as usize);
        let mut keys = Vec::with_capacity(entries.len());
        let mut before = Vec::with_capacity(entries.len());
        let mut after = Vec::with_capacity(entries.len());
        let mut bounds = Rect::EMPTY;
        for (k, orig) in entries {
            if k >= img.width.div_ceil(128) * img.height.div_ceil(128) {
                continue;
            }
            keys.push(k);
            before.push(orig);
            after.push(Some(Tile::read_from(img, k, tw)));
            bounds = bounds.union(tile_rect(img.width, img.height, tw, k));
        }
        Self {
            tw,
            keys,
            before,
            after,
            bounds,
        }
    }
}

fn tile_is_all_zero(t: &Tile) -> bool {
    t.pixels
        .iter()
        .all(|p| p.r == 0.0 && p.g == 0.0 && p.b == 0.0 && p.a == 0.0)
}

fn tile_rect(w: usize, h: usize, tw: usize, key: usize) -> Rect {
    let tx = key % tw;
    let ty = key / tw;
    let x0 = tx * TILE as usize;
    let y0 = ty * TILE as usize;
    let x1 = ((tx + 1) * TILE as usize).min(w) as i32 - 1;
    let y1 = ((ty + 1) * TILE as usize).min(h) as i32 - 1;
    Rect::new([x0 as i32, y0 as i32], [x1, y1])
}

/// Accumulates pristine `before` tiles from `Image` BEFORE segments paint.
#[derive(Clone, Debug, Default)]
pub struct TileCapture {
    tw: usize,
    tiles: BTreeMap<usize, Tile>,
    bounds: Rect,
}

impl TileCapture {
    pub fn new() -> Self {
        Self::default()
    }

    /// Saves any tile overlapping `rect` that is not already backed up. Must
    /// be called BEFORE painting on `rect`.
    pub fn capture(&mut self, img: &Image, rect: Rect) {
        let (w, h) = (img.width, img.height);
        if w == 0 || h == 0 {
            return;
        }
        let tw = w.div_ceil(TILE as usize);
        self.tw = tw;
        let r = rect.clamp_to(w as i32, h as i32);
        if r.is_empty() {
            return;
        }
        let tx0 = r.min[0].div_euclid(TILE);
        let tx1 = r.max[0].div_euclid(TILE);
        let ty0 = r.min[1].div_euclid(TILE);
        let ty1 = r.max[1].div_euclid(TILE);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let key = ty as usize * tw + tx as usize;
                if self.tiles.contains_key(&key) {
                    continue;
                }
                let tile = Tile::read_from(img, key, tw);
                self.bounds = self.bounds.union(tile_rect(w, h, tw, key));
                self.tiles.insert(key, tile);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn into_before_entries(self) -> Vec<(usize, Option<Tile>)> {
        self.tiles.into_iter().map(|(k, t)| (k, Some(t))).collect()
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Builds the stroke's `TilePatch`: `before` from the saved originals and
    /// `after` read from `img` for the exact same tile keys. Returns an `Arc`
    /// shared by `History` and `LiveStroke` without duplicating pixel data.
    pub fn finish_patch(self, img: &Image) -> Option<Arc<TilePatch>> {
        if self.tiles.is_empty() {
            return None;
        }
        let mut keys = Vec::with_capacity(self.tiles.len());
        let mut before = Vec::with_capacity(self.tiles.len());
        let mut after = Vec::with_capacity(self.tiles.len());
        for (k, tile) in self.tiles {
            keys.push(k);
            before.push(Some(tile));
            after.push(Some(Tile::read_from(img, k, self.tw)));
        }
        Some(Arc::new(TilePatch {
            tw: self.tw,
            keys,
            before,
            after,
            bounds: self.bounds,
        }))
    }
}

/// Accumulates pristine `before` tiles from a `SparseImage` layer BEFORE
/// segments paint. Absent tiles are stored as `None` (no 256 KiB zero-tile
/// allocation per blank tile).
#[derive(Clone, Debug, Default)]
pub struct SparseTileCapture {
    tw: usize,
    tiles: BTreeMap<usize, Option<Tile>>,
    bounds: Rect,
}

impl SparseTileCapture {
    pub fn new() -> Self {
        Self::default()
    }

    /// Saves any tile overlapping `rect` not yet backed up. Must run BEFORE
    /// painting on `rect`.
    pub fn capture(&mut self, img: &SparseImage, rect: Rect) {
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 {
            return;
        }
        let tw = w.div_ceil(TILE as usize);
        self.tw = tw;
        let r = rect.clamp_to(w as i32, h as i32);
        if r.is_empty() {
            return;
        }
        let tx0 = r.min[0].div_euclid(TILE);
        let tx1 = r.max[0].div_euclid(TILE);
        let ty0 = r.min[1].div_euclid(TILE);
        let ty1 = r.max[1].div_euclid(TILE);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let key = ty as usize * tw + tx as usize;
                if self.tiles.contains_key(&key) {
                    continue;
                }
                let entry = if img.has_tile(tx as u32, ty as u32) {
                    Some(Tile::read_from_sparse(img, key, tw))
                } else {
                    None
                };
                self.bounds = self.bounds.union(tile_rect(w, h, tw, key));
                self.tiles.insert(key, entry);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn into_before_entries(self) -> Vec<(usize, Option<Tile>)> {
        self.tiles.into_iter().collect()
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Builds the stroke's `TilePatch` over `SparseImage`: `before` from the
    /// saved `Option<Tile>` originals and `after` as `None` for tiles now absent
    /// or all-zero (preserving exact undo/redo tile allocation).
    pub fn finish_patch(self, img: &SparseImage) -> Option<Arc<TilePatch>> {
        if self.tiles.is_empty() {
            return None;
        }
        let (w, h) = (img.width(), img.height());
        let tw = w.div_ceil(TILE as usize);
        let th = h.div_ceil(TILE as usize);
        let mut keys = Vec::with_capacity(self.tiles.len());
        let mut before = Vec::with_capacity(self.tiles.len());
        let mut after = Vec::with_capacity(self.tiles.len());
        let mut bounds = Rect::EMPTY;
        for (k, orig) in self.tiles {
            if tw == 0 || k >= tw * th {
                continue;
            }
            let (tx, ty) = ((k % tw) as u32, (k / tw) as u32);
            let aft = if !img.has_tile(tx, ty) {
                None
            } else {
                let t = Tile::read_from_sparse(img, k, tw);
                if tile_is_all_zero(&t) {
                    None
                } else {
                    Some(t)
                }
            };
            keys.push(k);
            before.push(orig);
            after.push(aft);
            bounds = bounds.union(tile_rect(w, h, tw, k));
        }
        Some(Arc::new(TilePatch {
            tw,
            keys,
            before,
            after,
            bounds,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::Surface;

    #[test]
    fn rect_default_is_empty_and_patch_symmetric() {
        assert!(Rect::default().is_empty());
        let mut img = Image::new(300, 200, Rgba::TRANSPARENT);
        img.set_pixel(5, 5, Rgba::WHITE);
        let mut cap = TileCapture::new();
        cap.capture(&img, Rect::new([0, 0], [40, 40]));
        cap.capture(&img, Rect::new([120, 90], [170, 130])); // overlaps later tiles
        img.set_pixel(5, 5, Rgba::BLACK);
        img.set_pixel(150, 100, Rgba::rgb(1.0, 0.0, 0.0));
        let patch = cap.finish_patch(&img).unwrap();

        patch.restore_before(&mut img);
        assert_eq!(img.get(5, 5), Rgba::WHITE);
        assert_eq!(img.get(150, 100), Rgba::TRANSPARENT);
        patch.restore_after(&mut img);
        assert_eq!(img.get(5, 5), Rgba::BLACK);
        assert_eq!(img.get(150, 100), Rgba::rgb(1.0, 0.0, 0.0));
    }

    #[test]
    fn clear_patch_restores_exact_non_empty_tiles() {
        let mut img = Image::new(256, 256, Rgba::TRANSPARENT);
        img.set_pixel(300 - 60, 20, Rgba::WHITE); // 240,20
        let p = TilePatch::clear_patch(&img).unwrap();
        img.data.fill(Rgba::TRANSPARENT);
        p.restore_before(&mut img);
        assert_eq!(img.get(240, 20), Rgba::WHITE);
        p.restore_after(&mut img);
        assert_eq!(img.get(240, 20), Rgba::TRANSPARENT);
    }

    #[test]
    fn sparse_tile_patch_methods_match_dense_bit_exact() {
        let mut target = SparseImage::new(300, 200);
        for y in 0..200 {
            for x in 0..300 {
                if (x + y) % 3 != 0 {
                    target.set_pixel(x, y, Rgba::rgb(0.2, 0.4, 0.6));
                }
            }
        }
        let mut dense = target.to_dense();
        let clear = TilePatch::clear_patch_sparse(&target).unwrap();
        clear.restore_after_sparse(&mut target);
        assert!(target.is_empty());
        clear.restore_before_sparse(&mut target);
        assert_eq!(target.to_dense().data, dense.data);

        let mut source = SparseImage::new(300, 200);
        source.set_pixel(130, 20, Rgba::rgb(1.0, 0.5, 0.25));
        for y in 140..160 {
            for x in 20..40 {
                source.set_pixel(
                    x,
                    y,
                    Rgba {
                        r: 0.5,
                        g: 0.2,
                        b: 0.8,
                        a: 0.7,
                    },
                );
            }
        }
        let dense_src = source.to_dense();
        let before_merge_dense = dense.data.clone();
        let p_dense = TilePatch::merge_layers_patch(
            &mut dense,
            &dense_src,
            0.8,
            true,
            BrushCompositeOp::Multiply,
        );
        let p_sparse = TilePatch::merge_sparse_layers_patch(
            &mut target,
            &source,
            0.8,
            true,
            BrushCompositeOp::Multiply,
        );
        assert_eq!(target.to_dense().data, dense.data);
        assert_eq!(p_sparse.byte_size(), p_dense.byte_size());
        p_sparse.restore_before_sparse(&mut target);
        assert_eq!(target.to_dense().data, before_merge_dense);
        p_sparse.restore_after_sparse(&mut target);
        assert_eq!(target.to_dense().data, dense.data);
    }

    #[test]
    fn sparse_restore_removes_absent_tiles() {
        let mut target = SparseImage::new(300, 260);
        target.set_pixel(10, 10, Rgba::rgb(0.3, 0.4, 0.5)); // tile (0, 0)
        target.set_pixel(260, 240, Rgba::rgb(0.1, 0.2, 0.3)); // partial border tile (2, 1)
        assert!(target.has_tile(0, 0) && target.has_tile(2, 1));

        let clear = TilePatch::clear_patch_sparse(&target).unwrap();
        clear.restore_after_sparse(&mut target);
        assert!(!target.has_tile(0, 0));
        assert!(!target.has_tile(2, 1));
        assert!(target.is_empty());
        clear.restore_before_sparse(&mut target);
        assert!(target.has_tile(0, 0) && target.has_tile(2, 1));

        let mut empty_target = SparseImage::new(300, 260);
        let mut source = SparseImage::new(300, 260);
        source.set_pixel(130, 20, Rgba::rgb(1.0, 0.5, 0.25)); // tile (1, 0)
        source.set_pixel(260, 240, Rgba::rgb(0.2, 0.9, 0.4)); // tile (2, 1)
        let merge = TilePatch::merge_sparse_layers_patch(
            &mut empty_target,
            &source,
            1.0,
            true,
            BrushCompositeOp::Normal,
        );
        assert!(empty_target.has_tile(1, 0) && empty_target.has_tile(2, 1));
        merge.restore_before_sparse(&mut empty_target);
        assert!(!empty_target.has_tile(1, 0));
        assert!(!empty_target.has_tile(2, 1));
        assert!(empty_target.is_empty());
        merge.restore_after_sparse(&mut empty_target);
        assert!(empty_target.has_tile(1, 0) && empty_target.has_tile(2, 1));

        assert!(empty_target.remove_tile(1, 0));
        assert!(!empty_target.remove_tile(1, 0));
    }

    #[test]
    fn sparse_tile_capture_keeps_absent_none_and_undo_redo_exact() {
        let mut img = SparseImage::new(300, 200);
        img.set_pixel(10, 10, Rgba::rgb(0.4, 0.2, 0.6)); // only tile (0,0) resident
        let before_dense = img.to_dense().data;
        let mut cap = SparseTileCapture::new();
        assert!(cap.is_empty());
        cap.capture(&img, Rect::new([0, 0], [299, 199]));
        let entries = cap.clone().into_before_entries();
        assert_eq!(entries.len(), 3 * 2);
        assert!(entries.iter().filter(|(_, t)| t.is_none()).count() >= 4);

        // Paint into previously absent tiles AND erase the originally painted one.
        img.set_pixel(200, 150, Rgba::rgb(1.0, 0.5, 0.2)); // tile (1,1) was None
        img.remove_tile(0, 0);
        let painted_dense = img.to_dense().data;

        let patch = cap.finish_patch(&img).unwrap();
        patch.restore_before_sparse(&mut img);
        assert_eq!(img.to_dense().data, before_dense);
        assert!(!img.has_tile(1, 1), "absent-before tile removed on undo");
        assert!(img.has_tile(0, 0));

        patch.restore_after_sparse(&mut img);
        assert_eq!(img.to_dense().data, painted_dense);
        assert!(img.has_tile(1, 1));
        assert!(!img.has_tile(0, 0), "removed tile stays absent on redo");

        // Re-capturing does not overwrite the original None with a painted tile.
        let mut cap2 = SparseTileCapture::new();
        cap2.capture(&img, Rect::new([128, 128], [255, 255]));
        let orig_at_200 = img.get(200, 150);
        img.remove_tile(1, 1);
        cap2.capture(&img, Rect::new([128, 128], [255, 255]));
        img.set_pixel(130, 130, Rgba::WHITE);
        let p2 = cap2.finish_patch(&img).unwrap();
        p2.restore_before_sparse(&mut img);
        assert!(img.has_tile(1, 1));
        assert_eq!(img.get(200, 150), orig_at_200);
        assert_eq!(img.get(130, 130), Rgba::TRANSPARENT);
    }

    #[test]
    fn scatter_bound_is_zero_when_off_and_scales_with_strength() {
        let mut p = PixelBrushParams::default();
        assert_eq!(max_scatter_reach_px(&p), 0.0);
        p.scatter_option.is_checked = true;
        p.scatter_x = true;
        p.scatter_option.strength = 3.0;
        p.scatter_option.strength_min = 0.0;
        p.scatter_option.strength_max = 3.0;
        p.size = 100.0;
        assert_eq!(max_scatter_reach_px(&p), 4.0 * 50.0 * 3.0);
    }
}
