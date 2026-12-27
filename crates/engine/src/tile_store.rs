//! Sparse 128×128 inline-tile pixel store with exact write-tracked patches
//! (ADR-0028 S1).
//!
//! `TileStore` holds sparse `Arc<Tile>` tiles (`Vec<Option<Arc<Tile>>>`), with the
//! hot path (`get`/`set_pixel`/`blend_pixel` through `Surface`) mutating via
//! `Arc::make_mut` — which clones pixels ONLY on the first write after a tile is
//! shared with a snapshot (in a capture window that happens once per written
//! tile). Empty tiles are `None` and allocate nothing.
//!
//! During a stroke or live-preview capture window (`begin_capture` /
//! `end_capture_patch`), `TileStore` itself records **which tiles it actually
//! writes to** (via a bitset + one pre-write clone on a tile's first write).
//! Coverage is exact for Scatter of any magnitude, brush expansion and tail
//! emission — no radius estimation is involved. Undo/redo and `LiveStroke`
//! patches hold those before/after tiles as `Arc<Tile>` handles (8-byte pointer
//! clones, zero pixel copies in undo/redo/clear/LiveStroke).

use std::collections::BTreeMap;
use std::sync::Arc;

use crita_brush_engine::{Image, Rgba, Surface};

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

/// One 128-px grid tile (cropped to document bounds at right/bottom edges).
#[derive(Clone, Debug)]
pub struct Tile {
    cols: usize,
    data: Vec<Rgba>,
}

impl Tile {
    fn blank_for(tx: usize, ty: usize, width: usize, height: usize) -> Self {
        let x0 = tx * TILE as usize;
        let y0 = ty * TILE as usize;
        let x1 = ((tx + 1) * TILE as usize).min(width);
        let y1 = ((ty + 1) * TILE as usize).min(height);
        let cols = x1.saturating_sub(x0);
        let rows = y1.saturating_sub(y0);
        Self {
            cols,
            data: vec![Rgba::TRANSPARENT; cols * rows],
        }
    }

    #[inline]
    fn get(&self, lx: usize, ly: usize) -> Rgba {
        self.data[ly * self.cols + lx]
    }

    #[inline]
    fn set(&mut self, lx: usize, ly: usize, c: Rgba) {
        self.data[ly * self.cols + lx] = c;
    }
}

struct CaptureBuffer {
    bits: Vec<u64>,
    keys: Vec<usize>,
    before: Vec<Option<Arc<Tile>>>,
}

/// Sparse layer pixel store implementing `Surface` for `PaintOp`/`StrokeSession`.
pub struct TileStore {
    width: usize,
    height: usize,
    tw: usize,
    th: usize,
    grid: Vec<Option<Arc<Tile>>>,
    capture: Option<CaptureBuffer>,
}

impl std::fmt::Debug for TileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TileStore")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("allocated_tiles", &self.allocated_tile_count())
            .finish()
    }
}

impl TileStore {
    pub fn new(width: usize, height: usize) -> Self {
        let t = TILE as usize;
        let tw = width.div_ceil(t);
        let th = height.div_ceil(t);
        Self {
            width,
            height,
            tw,
            th,
            grid: vec![None; tw * th],
            capture: None,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn allocated_tile_count(&self) -> usize {
        self.grid.iter().filter(|t| t.is_some()).count()
    }

    /// Drops every tile to transparent without allocating pixel buffers.
    pub fn clear(&mut self) {
        self.grid.fill(None);
    }

    #[inline]
    fn slot_of(&self, x: usize, y: usize) -> (usize, usize, usize, usize, usize) {
        let t = TILE as usize;
        let tx = x / t;
        let ty = y / t;
        let lx = x - tx * t;
        let ly = y - ty * t;
        (ty * self.tw + tx, tx, ty, lx, ly)
    }

    fn tile_bounds_of(&self, key: usize) -> Rect {
        let tx = key % self.tw;
        let ty = key / self.tw;
        let x0 = tx * TILE as usize;
        let y0 = ty * TILE as usize;
        let x1 = ((tx + 1) * TILE as usize).min(self.width);
        let y1 = ((ty + 1) * TILE as usize).min(self.height);
        Rect::new([x0 as i32, y0 as i32], [x1 as i32 - 1, y1 as i32 - 1])
    }

    /// Starts a capture window recording every tile written from now on.
    pub fn begin_capture(&mut self) {
        let words = (self.tw * self.th).div_ceil(64);
        self.capture = Some(CaptureBuffer {
            bits: vec![0; words],
            keys: Vec::new(),
            before: Vec::new(),
        });
    }

    /// Ends the capture window and builds a before/after `TilePatch` sharing
    /// the exact same touched-tile key set. `None` when nothing was written.
    pub fn end_capture_patch(&mut self) -> Option<TilePatch> {
        let cap = self.capture.take()?;
        if cap.keys.is_empty() {
            return None;
        }
        let mut after = Vec::with_capacity(cap.keys.len());
        let mut bounds = Rect::EMPTY;
        for &k in &cap.keys {
            after.push(self.grid[k].clone());
            bounds = bounds.union(self.tile_bounds_of(k));
        }
        Some(TilePatch {
            tw: self.tw,
            th: self.th,
            keys: cap.keys,
            before: cap.before,
            after,
            bounds,
        })
    }

    /// Builds a patch for `clear_canvas` (all non-empty tiles before, None
    /// after). `None` when already empty.
    pub fn clear_patch(&self) -> Option<TilePatch> {
        let mut keys = Vec::new();
        let mut before = Vec::new();
        let mut bounds = Rect::EMPTY;
        for (idx, tile) in self.grid.iter().enumerate() {
            if tile.is_some() {
                keys.push(idx);
                before.push(tile.as_ref().map(Arc::clone));
                bounds = bounds.union(self.tile_bounds_of(idx));
            }
        }
        if keys.is_empty() {
            return None;
        }
        let after = vec![None; keys.len()];
        Some(TilePatch {
            tw: self.tw,
            th: self.th,
            keys,
            before,
            after,
            bounds,
        })
    }

    /// Writes each `(grid_key -> tile)` entry of a pristine baseline map
    /// directly into the store (used by `LiveStroke` before re-rendering).
    pub fn restore_map_to(&mut self, map: &BTreeMap<usize, Option<Arc<Tile>>>) {
        for (&k, val) in map {
            if k < self.grid.len() {
                self.grid[k] = val.clone();
            }
        }
    }

    /// Builds a new patch keeping a caller-supplied `before` map (pristine
    /// originals for all keys ever touched by a live stroke) and reading
    /// `after` from the store's current tiles.
    pub fn patch_with_before_map(
        &self,
        before_map: &BTreeMap<usize, Option<Arc<Tile>>>,
    ) -> TilePatch {
        let mut keys = Vec::with_capacity(before_map.len());
        let mut before = Vec::with_capacity(before_map.len());
        let mut after = Vec::with_capacity(before_map.len());
        let mut bounds = Rect::EMPTY;
        for (&k, orig) in before_map {
            if k >= self.grid.len() {
                continue;
            }
            keys.push(k);
            before.push(orig.clone());
            after.push(self.grid[k].clone());
            bounds = bounds.union(self.tile_bounds_of(k));
        }
        TilePatch {
            tw: self.tw,
            th: self.th,
            keys,
            before,
            after,
            bounds,
        }
    }

    /// Copies pixels inside `rect` into a flat display `Image` (display mirror
    /// sync by dirty rect — never touches untouched regions).
    pub fn copy_rect_to(&self, out: &mut Image, rect: Rect) {
        if self.width == 0 || self.height == 0 || out.width == 0 || out.height == 0 {
            return;
        }
        let r = rect.clamp_to(self.width as i32, self.height as i32);
        let r = r.clamp_to(out.width as i32, out.height as i32);
        if r.is_empty() {
            return;
        }
        for y in r.min[1]..=r.max[1] {
            let row_off = y as usize * out.width;
            for x in r.min[0]..=r.max[0] {
                out.data[row_off + x as usize] = self.get(x as usize, y as usize);
            }
        }
    }

    pub fn sync_full_into(&self, out: &mut Image) {
        self.copy_rect_to(
            out,
            Rect::new([0, 0], [self.width as i32 - 1, self.height as i32 - 1]),
        );
    }

    pub fn get(&self, x: usize, y: usize) -> Rgba {
        <Self as Surface>::get(self, x, y)
    }

    pub fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        <Self as Surface>::set_pixel(self, x, y, c);
    }
}

#[inline(always)]
fn record_first_write_in(
    capture: Option<&mut CaptureBuffer>,
    grid: &[Option<Arc<Tile>>],
    idx: usize,
) {
    if let Some(cap) = capture {
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        if cap.bits[word] & bit == 0 {
            cap.bits[word] |= bit;
            cap.keys.push(idx);
            cap.before.push(grid[idx].clone());
        }
    }
}

impl Surface for TileStore {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn get(&self, x: usize, y: usize) -> Rgba {
        if x >= self.width || y >= self.height {
            return Rgba::TRANSPARENT;
        }
        let (idx, _, _, lx, ly) = self.slot_of(x, y);
        match &self.grid[idx] {
            Some(t) => t.get(lx, ly),
            None => Rgba::TRANSPARENT,
        }
    }

    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        if x >= self.width || y >= self.height {
            return;
        }
        let (idx, tx, ty, lx, ly) = self.slot_of(x, y);
        if self.grid[idx].is_none() {
            // Writing fully transparent onto an empty tile is a no-op (and
            // must not allocate a 128x128 buffer or dirty a capture slot).
            if c == Rgba::TRANSPARENT {
                return;
            }
            record_first_write_in(self.capture.as_mut(), &self.grid, idx);
            self.grid[idx] = Some(Arc::new(Tile::blank_for(tx, ty, self.width, self.height)));
        } else {
            record_first_write_in(self.capture.as_mut(), &self.grid, idx);
        }
        if let Some(arc) = self.grid[idx].as_mut() {
            Arc::make_mut(arc).set(lx, ly, c);
        }
    }

    fn blend_pixel(&mut self, x: usize, y: usize, src: Rgba) {
        if x >= self.width || y >= self.height {
            return;
        }
        let (idx, tx, ty, lx, ly) = self.slot_of(x, y);
        if self.grid[idx].is_none() {
            if src.a <= 0.0 {
                return;
            }
            record_first_write_in(self.capture.as_mut(), &self.grid, idx);
            self.grid[idx] = Some(Arc::new(Tile::blank_for(tx, ty, self.width, self.height)));
        } else {
            record_first_write_in(self.capture.as_mut(), &self.grid, idx);
        }
        if let Some(arc) = self.grid[idx].as_mut() {
            let tile = Arc::make_mut(arc);
            let dst = tile.get(lx, ly);
            tile.set(lx, ly, crita_brush_engine::src_over(dst, src));
        }
    }
}

/// Before/after snapshots of a set of written tiles as `Arc<Tile>` handles
/// (parallel arrays indexed by `keys`, 8-byte clones, zero pixel copies on
/// undo/redo/restore). `before` and `after` always cover the exact same key set.
#[derive(Clone, Debug)]
pub struct TilePatch {
    tw: usize,
    th: usize,
    keys: Vec<usize>,
    before: Vec<Option<Arc<Tile>>>,
    after: Vec<Option<Arc<Tile>>>,
    bounds: Rect,
}

impl TilePatch {
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn touched_tile_count(&self) -> usize {
        self.keys.len()
    }

    fn restore(&self, store: &mut TileStore, vals: &[Option<Arc<Tile>>]) {
        if store.tw != self.tw || store.th != self.th {
            return;
        }
        for (&k, val) in self.keys.iter().zip(vals) {
            if k < store.grid.len() {
                store.grid[k] = val.clone();
            }
        }
    }

    pub fn restore_before(&self, store: &mut TileStore) {
        self.restore(store, &self.before);
    }

    pub fn restore_after(&self, store: &mut TileStore) {
        self.restore(store, &self.after);
    }

    /// Iterates `(grid_key, pristine_before_tile)` for constructing `LiveStroke`.
    pub fn before_entries(&self) -> impl Iterator<Item = (usize, &Option<Arc<Tile>>)> {
        self.keys.iter().copied().zip(self.before.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_default_is_truly_empty() {
        let r = Rect::default();
        assert!(r.is_empty());
        let u = r.union(Rect::new([10, 10], [20, 20]));
        assert_eq!(u, Rect::new([10, 10], [20, 20]));
    }

    #[test]
    fn capture_tracks_exact_written_tiles_and_restores_both_ways() {
        let mut store = TileStore::new(512, 512);
        store.set_pixel(10, 10, Rgba::rgb(1.0, 0.0, 0.0));
        store.begin_capture();
        // Write to an original tile AND a far-away tile (Scatter jump).
        store.set_pixel(10, 10, Rgba::rgb(0.0, 0.0, 1.0));
        store.set_pixel(480, 480, Rgba::rgb(0.0, 1.0, 0.0));
        let patch = store.end_capture_patch().unwrap();

        assert_eq!(patch.touched_tile_count(), 2, "only the two written tiles");
        assert!(patch.bounds().min[0] <= 10 && patch.bounds().max[0] >= 480);

        let mut pristine_ref = TileStore::new(512, 512);
        pristine_ref.set_pixel(10, 10, Rgba::rgb(1.0, 0.0, 0.0));
        patch.restore_before(&mut store);
        for y in [10, 480] {
            for x in [10, 480] {
                assert_eq!(store.get(x, y), pristine_ref.get(x, y));
            }
        }
        patch.restore_after(&mut store);
        assert_eq!(store.get(10, 10), Rgba::rgb(0.0, 0.0, 1.0));
        assert_eq!(store.get(480, 480), Rgba::rgb(0.0, 1.0, 0.0));
        assert_eq!(patch.before.len(), patch.after.len());
        assert_eq!(patch.before.len(), patch.keys.len());
    }

    #[test]
    fn clear_patch_roundtrip() {
        let mut store = TileStore::new(300, 300);
        store.set_pixel(5, 5, Rgba::WHITE);
        store.set_pixel(290, 290, Rgba::BLACK);
        let patch = store.clear_patch().unwrap();
        store.clear();
        patch.restore_after(&mut store);
        assert_eq!(store.allocated_tile_count(), 0);
        patch.restore_before(&mut store);
        assert_eq!(store.get(5, 5), Rgba::WHITE);
        assert_eq!(store.get(290, 290), Rgba::BLACK);
    }

    #[test]
    fn copy_rect_to_updates_only_dirty_region() {
        let mut store = TileStore::new(256, 256);
        store.set_pixel(10, 10, Rgba::BLACK);
        store.set_pixel(200, 200, Rgba::WHITE);
        let mut out = Image::new(256, 256, Rgba::rgb(0.5, 0.5, 0.5));
        store.copy_rect_to(&mut out, Rect::new([0, 0], [20, 20]));
        assert_eq!(out.get(10, 10), Rgba::BLACK);
        assert_eq!(out.get(200, 200), Rgba::rgb(0.5, 0.5, 0.5));
    }

    #[test]
    fn patches_and_undo_share_arc_handles_without_pixel_copies() {
        let mut store = TileStore::new(300, 300);
        store.begin_capture();
        store.set_pixel(10, 10, Rgba::rgb(1.0, 0.0, 0.0));
        store.set_pixel(50, 50, Rgba::rgb(0.0, 1.0, 0.0));
        let patch = store.end_capture_patch().unwrap();

        // Post-capture `after` handles share the EXACT same Arc allocation as store.
        for (i, &k) in patch.keys.iter().enumerate() {
            let a = store.grid[k].as_ref().unwrap();
            let b = patch.after[i].as_ref().unwrap();
            assert!(
                Arc::ptr_eq(a, b),
                "after handle must share Arc without pixel clone"
            );
        }

        // Undo (restore_before) installs the None handles into store directly.
        patch.restore_before(&mut store);
        assert_eq!(store.allocated_tile_count(), 0);

        // Redo installs `after` handles; writing again CoW-clones the tile so
        // the patch's `after` snapshot remains untouched.
        patch.restore_after(&mut store);
        assert_eq!(store.get(10, 10), Rgba::rgb(1.0, 0.0, 0.0));
        store.set_pixel(10, 10, Rgba::rgb(0.2, 0.3, 0.4));
        assert_eq!(store.get(10, 10), Rgba::rgb(0.2, 0.3, 0.4));

        // Transparent write into an empty tile does not allocate or dirty.
        let mut empty = TileStore::new(256, 256);
        empty.begin_capture();
        empty.set_pixel(5, 5, Rgba::TRANSPARENT);
        assert!(empty.end_capture_patch().is_none());
        assert_eq!(empty.allocated_tile_count(), 0);
    }

    /// Run explicitly: `cargo test -p crita-engine --release --lib \
    /// measure_image_vs_tilestore_hot_path -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_image_vs_tilestore_hot_path() {
        use crita_brush_engine::{
            ColorMixMode, ColorSmudgeBrush, ColorSmudgeParams, PaintOp, PenSample, PixelBrush,
            PixelBrushParams,
        };
        use std::time::Instant;

        let bench = |name: &str, mk: &dyn Fn() -> Box<dyn PaintOp>| {
            for mode in [0u8, 1] {
                let mut op = mk();
                let (mut img, mut store) = (
                    Image::new(2048, 1024, Rgba::TRANSPARENT),
                    TileStore::new(2048, 1024),
                );
                let ms = {
                    let t0 = Instant::now();
                    for i in 0..=100 {
                        let x = 60.0 + i as f32 * 18.0;
                        let y = 200.0 + (i % 7) as f32 * 90.0;
                        if mode == 0 {
                            op.line_to(&mut img, &PenSample::mouse(x, y));
                        } else {
                            op.line_to(&mut store, &PenSample::mouse(x, y));
                        }
                    }
                    t0.elapsed().as_secs_f64() * 1000.0
                };
                // Warm measurement (second run, masks/allocations warm).
                let mut op2 = mk();
                let ms2 = {
                    let t0 = Instant::now();
                    for i in 0..=100 {
                        let x = 60.0 + i as f32 * 18.0;
                        let y = 200.0 + (i % 7) as f32 * 90.0;
                        if mode == 0 {
                            op2.line_to(&mut img, &PenSample::mouse(x, y));
                        } else {
                            op2.line_to(&mut store, &PenSample::mouse(x, y));
                        }
                    }
                    t0.elapsed().as_secs_f64() * 1000.0
                };
                eprintln!(
                    "{name}: {} ms_total={ms2:.2} (warm) [first={ms:.2} ms]",
                    if mode == 0 { "Image" } else { "TileStore" }
                );
            }
        };

        bench("Pixel 200px", &|| {
            let mut p = PixelBrushParams {
                size: 200.0,
                spacing: 0.1,
                ..PixelBrushParams::default()
            };
            p.stabilization = crita_brush_engine::Stabilization::off();
            Box::new(PixelBrush::new(p))
        });
        bench("ColorSmudge 200px", &|| {
            Box::new(ColorSmudgeBrush::new(ColorSmudgeParams {
                krita_engine: true,
                size: 200.0,
                spacing: 0.1,
                color_mix_mode: ColorMixMode::None,
                ..ColorSmudgeParams::default()
            }))
        });
    }
}
