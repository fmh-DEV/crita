//! Copy-on-write sparse tile image (`SparseImage`, ADR-0029).
//!
//! Tiles of 128×128 `Rgba` (`Arc<Box<[Rgba]>>`); tiles whose pixels are all
//! `Rgba::TRANSPARENT` are omitted (an untouched A4 layer allocates 0 pixel
//! bytes). `read_region`/`write_region` iterate intersecting tiles once and copy
//! contiguous row slices (`copy_from_slice`), never per-pixel map lookups.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::surface::{Image, Rgba, Surface};

pub const TILE_SIZE: usize = 128;
pub const SPARSE_TILE_SIZE: usize = TILE_SIZE;
const TILE_PIXELS: usize = TILE_SIZE * TILE_SIZE;

#[derive(Default)]
pub struct SparseImage {
    pub width: usize,
    pub height: usize,
    tiles: HashMap<(u32, u32), Arc<Box<[Rgba]>>>,
}

impl Clone for SparseImage {
    fn clone(&self) -> Self {
        self.clone_cow()
    }
}

impl std::fmt::Debug for SparseImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SparseImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("tile_count", &self.tiles.len())
            .field("allocated_bytes", &self.allocated_bytes())
            .finish()
    }
}

fn is_transparent(tile: &[Rgba]) -> bool {
    tile.iter().all(|p| *p == Rgba::TRANSPARENT)
}

impl SparseImage {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            tiles: HashMap::new(),
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn clear(&mut self) {
        self.tiles.clear();
    }

    pub fn remove_tile(&mut self, tx: u32, ty: u32) -> bool {
        self.tiles.remove(&(tx, ty)).is_some()
    }

    pub fn has_tile(&self, tx: u32, ty: u32) -> bool {
        self.tiles.contains_key(&(tx, ty))
    }

    pub fn tile(&self, tx: u32, ty: u32) -> Option<&[Rgba]> {
        self.tiles.get(&(tx, ty)).map(|t| t.as_ref().as_ref())
    }

    pub fn tile_keys(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.tiles.keys().copied()
    }

    /// Pixel payload bytes of resident tiles (excludes map/Arc headers).
    pub fn allocated_bytes(&self) -> usize {
        self.tiles
            .len()
            .saturating_mul(TILE_PIXELS * std::mem::size_of::<Rgba>())
    }

    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    pub fn pixel_bytes(&self) -> usize {
        self.allocated_bytes()
    }

    /// O(overlapping tile count) residency check over half-open `[x0, x1)` ×
    /// `[y0, y1)` — zero pixel scan. `true` means definitely all transparent;
    /// conservative `false` if a resident tile overlaps.
    pub fn is_region_empty(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> bool {
        if x1 <= x0 || y1 <= y0 || x0 >= self.width || y0 >= self.height {
            return true;
        }
        let cx1 = x1.min(self.width);
        let cy1 = y1.min(self.height);
        let tx0 = x0 / TILE_SIZE;
        let ty0 = y0 / TILE_SIZE;
        let tx1 = (cx1 - 1) / TILE_SIZE;
        let ty1 = (cy1 - 1) / TILE_SIZE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                if self.tiles.contains_key(&(tx as u32, ty as u32)) {
                    return false;
                }
            }
        }
        true
    }

    /// Zero-alloc row read of columns `[x0, x1)` at row `y` into `dst`: resident
    /// tile spans are `copy_from_slice`d and absent spans filled with
    /// `TRANSPARENT`. Writes `min(x1 - x0, dst.len())` elements into `dst`, filling
    /// columns past `self.width` with `TRANSPARENT` and leaving the rest untouched.
    pub fn read_row(&self, y: usize, x0: usize, x1: usize, dst: &mut [Rgba]) {
        if dst.is_empty() || x1 <= x0 || x0 >= self.width || y >= self.height {
            return;
        }
        let n = (x1 - x0).min(dst.len());
        let end_x = (x0 + n).min(self.width);
        let mut out = &mut dst[..n];
        let mut cx = x0;
        while cx < end_x {
            let tx = cx / TILE_SIZE;
            let tile_end = ((tx + 1) * TILE_SIZE).min(end_x);
            let span_len = tile_end - cx;
            let lx0 = cx % TILE_SIZE;
            if let Some(t) = self.tiles.get(&((tx) as u32, (y / TILE_SIZE) as u32)) {
                let off = (y % TILE_SIZE) * TILE_SIZE + lx0;
                out[..span_len].copy_from_slice(&t[off..off + span_len]);
            } else {
                out[..span_len].fill(Rgba::TRANSPARENT);
            }
            out = &mut out[span_len..];
            cx = tile_end;
        }
        if !out.is_empty() {
            out.fill(Rgba::TRANSPARENT);
        }
    }

    /// Copies inclusive `[x0, x1]` × `[y0, y1]` (clipped to `self` and `out`)
    /// into `out` at the same `(x, y)` coordinates via per-tile row slices.
    pub fn read_region(&self, x0: i32, y0: i32, x1: i32, y1: i32, out: &mut Image) {
        let w = self.width.min(out.width) as i32;
        let h = self.height.min(out.height) as i32;
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x0.max(0);
        let y0 = y0.max(0);
        let x1 = x1.min(w - 1);
        let y1 = y1.min(h - 1);
        if x1 < x0 || y1 < y0 {
            return;
        }
        let ty0 = (y0 as usize) / TILE_SIZE;
        let ty1 = (y1 as usize) / TILE_SIZE;
        let tx0 = (x0 as usize) / TILE_SIZE;
        let tx1 = (x1 as usize) / TILE_SIZE;
        for ty in ty0..=ty1 {
            let tile_y0 = ty * TILE_SIZE;
            let ly0 = (y0 as usize).max(tile_y0);
            let ly1 = ((y1 as usize) + 1).min((ty + 1) * TILE_SIZE);
            for tx in tx0..=tx1 {
                let tile_x0 = tx * TILE_SIZE;
                let ix0 = (x0 as usize).max(tile_x0);
                let ix1 = ((x1 as usize) + 1).min((tx + 1) * TILE_SIZE);
                let cols = ix1 - ix0;
                match self.tiles.get(&((tx) as u32, (ty) as u32)) {
                    Some(tile) => {
                        for y in ly0..ly1 {
                            let off = (y - tile_y0) * TILE_SIZE + (ix0 - tile_x0);
                            out.data[y * out.width + ix0..y * out.width + ix1]
                                .copy_from_slice(&tile[off..off + cols]);
                        }
                    }
                    None => {
                        for y in ly0..ly1 {
                            out.data[y * out.width + ix0..y * out.width + ix1]
                                .fill(Rgba::TRANSPARENT);
                        }
                    }
                }
            }
        }
    }

    /// Copies inclusive `[x0, x1]` × `[y0, y1]` from `src` at the same `(x, y)`
    /// (clipped to both bounds) into `self` via per-tile CoW + row slices.
    /// Absent tiles are not allocated when their source intersection is all
    /// `TRANSPARENT`; touched tiles that become all-`TRANSPARENT` are pruned.
    pub fn write_region(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, src: &Image) {
        let w = self.width.min(src.width) as i32;
        let h = self.height.min(src.height) as i32;
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x0.max(0);
        let y0 = y0.max(0);
        let x1 = x1.min(w - 1);
        let y1 = y1.min(h - 1);
        if x1 < x0 || y1 < y0 {
            return;
        }
        let mut touched: BTreeSet<(u32, u32)> = BTreeSet::new();
        let ty0 = (y0 as usize) / TILE_SIZE;
        let ty1 = (y1 as usize) / TILE_SIZE;
        let tx0 = (x0 as usize) / TILE_SIZE;
        let tx1 = (x1 as usize) / TILE_SIZE;
        for ty in ty0..=ty1 {
            let tile_y0 = ty * TILE_SIZE;
            let ly0 = (y0 as usize).max(tile_y0);
            let ly1 = ((y1 as usize) + 1).min((ty + 1) * TILE_SIZE);
            for tx in tx0..=tx1 {
                let tile_x0 = tx * TILE_SIZE;
                let ix0 = (x0 as usize).max(tile_x0);
                let ix1 = ((x1 as usize) + 1).min((tx + 1) * TILE_SIZE);
                let cols = ix1 - ix0;
                let key = (tx as u32, ty as u32);
                match self.tiles.entry(key) {
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        let t = Arc::make_mut(e.get_mut());
                        for y in ly0..ly1 {
                            let src_off = y * src.width + ix0;
                            let dst_off = (y - tile_y0) * TILE_SIZE + (ix0 - tile_x0);
                            t[dst_off..dst_off + cols]
                                .copy_from_slice(&src.data[src_off..src_off + cols]);
                        }
                        touched.insert(key);
                    }
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let all_trans = (ly0..ly1).all(|y| {
                            let s = y * src.width + ix0;
                            is_transparent(&src.data[s..s + cols])
                        });
                        if all_trans {
                            continue;
                        }
                        let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                        for y in ly0..ly1 {
                            let src_off = y * src.width + ix0;
                            let dst_off = (y - tile_y0) * TILE_SIZE + (ix0 - tile_x0);
                            tile[dst_off..dst_off + cols]
                                .copy_from_slice(&src.data[src_off..src_off + cols]);
                        }
                        e.insert(Arc::new(tile));
                    }
                }
            }
        }
        for key in touched {
            if let Some(t) = self.tiles.get(&key) {
                if is_transparent(t) {
                    self.tiles.remove(&key);
                }
            }
        }
    }

    /// O(overlapping-tile) helper returning the dense pixel at `(x, y)`.
    pub fn get(&self, x: usize, y: usize) -> Rgba {
        if x >= self.width || y >= self.height {
            return Rgba::TRANSPARENT;
        }
        let key = ((x / TILE_SIZE) as u32, (y / TILE_SIZE) as u32);
        match self.tiles.get(&key) {
            Some(t) => t[(y % TILE_SIZE) * TILE_SIZE + (x % TILE_SIZE)],
            None => Rgba::TRANSPARENT,
        }
    }

    pub fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        if x >= self.width || y >= self.height {
            return;
        }
        let key = ((x / TILE_SIZE) as u32, (y / TILE_SIZE) as u32);
        let idx = (y % TILE_SIZE) * TILE_SIZE + (x % TILE_SIZE);
        if let Some(t) = self.tiles.get_mut(&key) {
            Arc::make_mut(t)[idx] = c;
        } else if c != Rgba::TRANSPARENT {
            let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
            tile[idx] = c;
            self.tiles.insert(key, Arc::new(tile));
        }
    }

    /// Writes a local tile block of `cols × rows` pixels (row-major, `cols`
    /// stride) at tile coordinates `(tx, ty)` without going through a dense
    /// full-image buffer. Absent tiles are not allocated when the written block
    /// is all `TRANSPARENT`; touched tiles that become all-`TRANSPARENT` are
    /// pruned.
    pub fn write_tile_patch(
        &mut self,
        tx: u32,
        ty: u32,
        cols: usize,
        rows: usize,
        pixels: &[Rgba],
    ) {
        if cols == 0 || rows == 0 || pixels.len() < cols.saturating_mul(rows) {
            return;
        }
        let x0 = tx as usize * TILE_SIZE;
        let y0 = ty as usize * TILE_SIZE;
        if x0 >= self.width || y0 >= self.height {
            return;
        }
        let cw = cols.min(self.width - x0);
        let rh = rows.min(self.height - y0);
        let key = (tx, ty);
        match self.tiles.entry(key) {
            std::collections::hash_map::Entry::Vacant(e) => {
                let all_trans = (0..rh).all(|r| {
                    let s = r * cols;
                    is_transparent(&pixels[s..s + cw])
                });
                if all_trans {
                    return;
                }
                let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                for r in 0..rh {
                    let row = &mut tile[r * TILE_SIZE..(r + 1) * TILE_SIZE];
                    row[..cw].copy_from_slice(&pixels[r * cols..r * cols + cw]);
                }
                e.insert(Arc::new(tile));
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let t = Arc::make_mut(e.get_mut());
                for r in 0..rh {
                    let row = &mut t[r * TILE_SIZE..(r + 1) * TILE_SIZE];
                    row[..cw].copy_from_slice(&pixels[r * cols..r * cols + cw]);
                }
                if is_transparent(t) {
                    e.remove_entry();
                }
            }
        }
    }

    pub fn clone_cow(&self) -> Self {
        Self {
            width: self.width,
            height: self.height,
            tiles: self.tiles.clone(),
        }
    }

    pub fn to_dense(&self) -> Image {
        let mut out = Image::new(self.width, self.height, Rgba::TRANSPARENT);
        for (&(tx, ty), tile) in &self.tiles {
            let x0 = tx as usize * TILE_SIZE;
            let y0 = ty as usize * TILE_SIZE;
            let x1 = (x0 + TILE_SIZE).min(self.width);
            let y1 = (y0 + TILE_SIZE).min(self.height);
            for y in y0..y1 {
                let dst = &mut out.data[y * self.width + x0..y * self.width + x1];
                let src_off = (y - y0) * TILE_SIZE;
                dst.copy_from_slice(&tile[src_off..src_off + (x1 - x0)]);
            }
        }
        out
    }

    pub fn from_dense(img: &Image) -> Self {
        let mut out = Self::new(img.width, img.height);
        if img.width == 0 || img.height == 0 {
            return out;
        }
        let cols = img.width.div_ceil(TILE_SIZE);
        let rows = img.height.div_ceil(TILE_SIZE);
        for ty in 0..rows {
            for tx in 0..cols {
                let x0 = tx * TILE_SIZE;
                let y0 = ty * TILE_SIZE;
                let x1 = (x0 + TILE_SIZE).min(img.width);
                let y1 = (y0 + TILE_SIZE).min(img.height);
                if out.is_region_empty(x0, y0, x1, y1) {
                    // Check source rows once to skip allocating blank tiles.
                    let blank = (y0..y1).all(|y| {
                        let s = y * img.width + x0;
                        is_transparent(&img.data[s..s + (x1 - x0)])
                    });
                    if blank {
                        continue;
                    }
                }
                let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                for y in y0..y1 {
                    let src = &img.data[y * img.width + x0..y * img.width + x1];
                    let dst_off = (y - y0) * TILE_SIZE;
                    tile[dst_off..dst_off + (x1 - x0)].copy_from_slice(src);
                }
                out.tiles.insert((tx as u32, ty as u32), Arc::new(tile));
            }
        }
        out
    }

    pub fn prune_tile(&mut self, tx: u32, ty: u32) -> bool {
        let remove = self.tiles.get(&(tx, ty)).is_some_and(|t| is_transparent(t));
        if remove {
            self.tiles.remove(&(tx, ty));
        }
        remove
    }

    /// Copies document rows `[y_origin, y_origin + band.height)` (clipped to
    /// `self.height`) into `band` via `copy_from_slice` per resident tile.
    /// Absent tiles, rows past `self.height` and columns past `self.width` are
    /// filled with `Rgba::TRANSPARENT`.
    pub fn read_band(&self, y_origin: usize, band: &mut Image) {
        let bw = band.width;
        if bw == 0 || band.height == 0 {
            return;
        }
        let copy_w = bw.min(self.width);
        for ly in 0..band.height {
            let doc_y = y_origin + ly;
            let row = &mut band.data[ly * bw..(ly + 1) * bw];
            if doc_y >= self.height || copy_w == 0 {
                row.fill(Rgba::TRANSPARENT);
                continue;
            }
            self.read_row(doc_y, 0, copy_w, &mut row[..copy_w]);
            if copy_w < bw {
                row[copy_w..].fill(Rgba::TRANSPARENT);
            }
        }
    }

    /// Copies inclusive document rect `[x0, x1] × [y0, y1]` (clipped to `self`
    /// and to band rows `[y_origin, y_origin + band.height)`) from `band` into
    /// `self` via CoW row slices. Absent tiles with an all-transparent source
    /// block are not allocated; touched tiles left fully transparent are pruned.
    pub fn write_band(
        &mut self,
        y_origin: usize,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        band: &Image,
    ) {
        if band.width == 0 || band.height == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let band_end = y_origin.saturating_add(band.height).min(self.height);
        if y_origin >= band_end {
            return;
        }
        if x1 < x0 || y1 < y0 || x1 < 0 || y1 < 0 {
            return;
        }
        let doc_y0 = y0.max(0) as usize;
        let doc_y1 = (y1.max(0) as usize).saturating_add(1).min(band_end);
        let sy_start = doc_y0.max(y_origin);
        if doc_y1 <= sy_start {
            return;
        }
        let ix0 = x0.max(0) as usize;
        let ix1 = (x1.max(0) as usize).saturating_add(1).min(self.width);
        if ix1 <= ix0 {
            return;
        }
        let ty0 = sy_start / TILE_SIZE;
        let ty1 = (doc_y1 - 1) / TILE_SIZE;
        let tx0 = ix0 / TILE_SIZE;
        let tx1 = (ix1 - 1) / TILE_SIZE;
        let mut touched: BTreeSet<(u32, u32)> = BTreeSet::new();
        for ty in ty0..=ty1 {
            let tile_y0 = ty * TILE_SIZE;
            let ly0 = sy_start.max(tile_y0);
            let ly1 = doc_y1.min(tile_y0 + TILE_SIZE);
            for tx in tx0..=tx1 {
                let tile_x0 = tx * TILE_SIZE;
                let bx0 = ix0.max(tile_x0);
                let bx1 = ix1.min(tile_x0 + TILE_SIZE);
                let cols = bx1 - bx0;
                let key = (tx as u32, ty as u32);
                match self.tiles.entry(key) {
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        let differs = (ly0..ly1).any(|y| {
                            let src_off = (y - y_origin) * band.width + bx0;
                            let dst_off = (y - tile_y0) * TILE_SIZE + (bx0 - tile_x0);
                            e.get()[dst_off..dst_off + cols] != band.data[src_off..src_off + cols]
                        });
                        if !differs {
                            continue;
                        }
                        let t = Arc::make_mut(e.get_mut());
                        for y in ly0..ly1 {
                            let src_off = (y - y_origin) * band.width + bx0;
                            let dst_off = (y - tile_y0) * TILE_SIZE + (bx0 - tile_x0);
                            t[dst_off..dst_off + cols]
                                .copy_from_slice(&band.data[src_off..src_off + cols]);
                        }
                        touched.insert(key);
                    }
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let all_trans = (ly0..ly1).all(|y| {
                            let s = (y - y_origin) * band.width + bx0;
                            is_transparent(&band.data[s..s + cols])
                        });
                        if all_trans {
                            continue;
                        }
                        let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                        for y in ly0..ly1 {
                            let src_off = (y - y_origin) * band.width + bx0;
                            let dst_off = (y - tile_y0) * TILE_SIZE + (bx0 - tile_x0);
                            tile[dst_off..dst_off + cols]
                                .copy_from_slice(&band.data[src_off..src_off + cols]);
                        }
                        e.insert(Arc::new(tile));
                        touched.insert(key);
                    }
                }
            }
        }
        for key in touched {
            self.prune_tile(key.0, key.1);
        }
    }
}

/// Row-band staging scratch for painting directly on a `SparseImage` layer
/// (ADR-0029 Phase 2.5): only a 128-aligned horizontal strip of rows is loaded
/// from the layer into a dense `Image`, so brush kernels keep contiguous
/// `row_mut`/`rows_mut` slices and parallel row bands without a full-canvas
/// `to_dense()` copy. Sliding to a new band flushes dirty rows first.
pub struct BandScratch {
    full_w: usize,
    full_h: usize,
    y_origin: usize,
    buf: Image,
    loaded: bool,
    dirty: Option<(i32, i32, i32, i32)>,
}

impl BandScratch {
    /// Creates an empty band holder; allocates no pixel storage until the
    /// first [`BandScratch::prepare`].
    pub fn new(full_w: usize, full_h: usize) -> Self {
        Self {
            full_w,
            full_h,
            y_origin: 0,
            buf: Image::new(0, 0, Rgba::TRANSPARENT),
            loaded: false,
            dirty: None,
        }
    }

    pub fn full_width(&self) -> usize {
        self.full_w
    }

    pub fn full_height(&self) -> usize {
        self.full_h
    }

    pub fn allocated_bytes(&self) -> usize {
        self.buf.data.len() * std::mem::size_of::<Rgba>()
    }

    pub fn band_range(&self) -> Option<(usize, usize)> {
        if self.loaded {
            Some((self.y_origin, self.y_origin + self.buf.height))
        } else {
            None
        }
    }

    /// Ensures inclusive document rows `[y0, y1]` (aligned outward to
    /// `TILE_SIZE = 128`, clamped to `full_h`) are resident in `buf`. Reuses the
    /// loaded band as-is when it already covers the request.
    pub fn prepare(&mut self, layer: &mut SparseImage, y0: i32, y1: i32) {
        if self.full_w == 0 || self.full_h == 0 {
            return;
        }
        let req_y0 = (y0.max(0) as usize) / TILE_SIZE * TILE_SIZE;
        let req_y1 = ((y1.max(0) as usize + 1).div_ceil(TILE_SIZE) * TILE_SIZE).min(self.full_h);
        if req_y1 <= req_y0 {
            return;
        }
        if self.loaded && req_y0 >= self.y_origin && req_y1 <= self.y_origin + self.buf.height {
            return;
        }
        self.flush(layer);
        let new_h = req_y1 - req_y0;
        let need = self.full_w * new_h;
        self.buf.data.resize(need, Rgba::TRANSPARENT);
        self.buf.width = self.full_w;
        self.buf.height = new_h;
        self.y_origin = req_y0;
        layer.read_band(req_y0, &mut self.buf);
        self.loaded = true;
        self.dirty = None;
    }

    pub fn mark_dirty(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        if x1 < x0 || y1 < y0 {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some((dx0, dy0, dx1, dy1)) => (dx0.min(x0), dy0.min(y0), dx1.max(x1), dy1.max(y1)),
            None => (x0, y0, x1, y1),
        });
    }

    pub fn flush(&mut self, layer: &mut SparseImage) {
        if let Some((x0, y0, x1, y1)) = self.dirty.take() {
            if self.loaded {
                layer.write_band(self.y_origin, x0, y0, x1, y1, &self.buf);
            }
        }
    }

    pub fn surface<'a>(&'a mut self, layer: &'a SparseImage) -> BandSurface<'a> {
        BandSurface {
            scratch: self,
            layer,
            oob_writes: HashMap::new(),
        }
    }
}

/// `Surface` adapter over a loaded [`BandScratch`] strip. Reports full document
/// dimensions (`full_w` × `full_h`) so `OverlayMode` dimension checks and dab
/// bounds match the full canvas. Reads/writes inside the band hit the contiguous
/// `Image`; writes outside the band are queued in `oob_writes` (never mutating
/// `layer` mid-dab, so `SparseTileCapture` can back up `before` tiles first) and
/// reads outside the band check pending `oob_writes` then `layer`.
pub struct BandSurface<'a> {
    scratch: &'a mut BandScratch,
    layer: &'a SparseImage,
    oob_writes: HashMap<(usize, usize), Rgba>,
}

impl BandSurface<'_> {
    pub fn take_oob_writes(self) -> Vec<(usize, usize, Rgba)> {
        self.oob_writes
            .into_iter()
            .map(|((x, y), c)| (x, y, c))
            .collect()
    }

    #[inline]
    fn in_band(&self, y: usize) -> bool {
        self.scratch.loaded
            && y >= self.scratch.y_origin
            && y < self.scratch.y_origin + self.scratch.buf.height
    }
}

impl Surface for BandSurface<'_> {
    fn width(&self) -> usize {
        self.scratch.full_w
    }

    fn height(&self) -> usize {
        self.scratch.full_h
    }

    fn get(&self, x: usize, y: usize) -> Rgba {
        if x >= self.scratch.full_w || y >= self.scratch.full_h {
            return Rgba::TRANSPARENT;
        }
        if self.in_band(y) {
            return self.scratch.buf.get(x, y - self.scratch.y_origin);
        }
        if let Some(&c) = self.oob_writes.get(&(x, y)) {
            return c;
        }
        self.layer.get(x, y)
    }

    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        if x >= self.scratch.full_w || y >= self.scratch.full_h {
            return;
        }
        if self.in_band(y) {
            self.scratch
                .mark_dirty(x as i32, y as i32, x as i32, y as i32);
            let ly = y - self.scratch.y_origin;
            self.scratch.buf.set_pixel(x, ly, c);
        } else {
            self.oob_writes.insert((x, y), c);
        }
    }

    fn row(&self, y: usize) -> Option<&[Rgba]> {
        if !self.in_band(y) {
            return None;
        }
        self.scratch.buf.row(y - self.scratch.y_origin)
    }

    fn row_mut(&mut self, y: usize) -> Option<&mut [Rgba]> {
        if !self.in_band(y) {
            return None;
        }
        let full_w = self.scratch.full_w;
        self.scratch
            .mark_dirty(0, y as i32, full_w as i32 - 1, y as i32);
        let ly = y - self.scratch.y_origin;
        self.scratch.buf.row_mut(ly)
    }

    fn rows(&self, y0: usize, y1: usize) -> Option<(&[Rgba], usize)> {
        if y0 >= y1 || !self.in_band(y0) || !self.in_band(y1 - 1) {
            return None;
        }
        self.scratch
            .buf
            .rows(y0 - self.scratch.y_origin, y1 - self.scratch.y_origin)
    }

    fn rows_mut(&mut self, y0: usize, y1: usize) -> Option<(&mut [Rgba], usize)> {
        if y0 >= y1 || !self.in_band(y0) || !self.in_band(y1 - 1) {
            return None;
        }
        let full_w = self.scratch.full_w;
        self.scratch
            .mark_dirty(0, y0 as i32, full_w as i32 - 1, (y1 - 1) as i32);
        self.scratch
            .buf
            .rows_mut(y0 - self.scratch.y_origin, y1 - self.scratch.y_origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ColorSmudgeBrush, ColorSmudgeParams, PenSample, PixelBrush, PixelBrushParams, SmudgeMode,
        Stabilization, StrokeSample,
    };
    use std::time::Instant;

    fn clone_img(i: &Image) -> Image {
        Image {
            width: i.width,
            height: i.height,
            data: i.data.clone(),
        }
    }

    fn patterned_img(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let v = ((x * 37 + y * 53) % 251) as f32 / 255.0;
                img.data[y * w + x] = match (x + y) % 7 {
                    0 => Rgba::TRANSPARENT,
                    1 => Rgba {
                        r: v,
                        g: 0.3,
                        b: 0.7,
                        a: 0.0,
                    },
                    _ => Rgba {
                        r: v,
                        g: 1.0 - v * 0.5,
                        b: v * 0.2,
                        a: 0.4 + 0.6 * v,
                    },
                };
            }
        }
        img
    }

    fn assert_image_bits_eq(a: &Image, b: &Image) {
        assert_eq!((a.width, a.height), (b.width, b.height));
        for (i, (pa, pb)) in a.data.iter().zip(&b.data).enumerate() {
            assert_eq!(
                (
                    pa.r.to_bits(),
                    pa.g.to_bits(),
                    pa.b.to_bits(),
                    pa.a.to_bits()
                ),
                (
                    pb.r.to_bits(),
                    pb.g.to_bits(),
                    pb.b.to_bits(),
                    pb.a.to_bits()
                ),
                "pixel {i} bits differ"
            );
        }
    }

    #[test]
    fn dense_sparse_roundtrip_is_bit_exact() {
        let img = patterned_img(301, 259);
        let s = SparseImage::from_dense(&img);
        assert_image_bits_eq(&s.to_dense(), &img);
        assert_eq!(s.width(), 301);
        assert_eq!(s.height(), 259);
        let mut s3 = s.clone_cow();
        s3.clear();
        assert!(s3.is_empty() && s3.tile_count() == 0);
        assert_eq!(
            s.tile_count(),
            SparseImage::from_dense(&s.to_dense()).tile_count()
        );
    }

    #[test]
    fn empty_a4_layer_allocates_zero_pixel_bytes() {
        let mut s = SparseImage::new(2480, 3508);
        assert_eq!(s.pixel_bytes(), 0);
        s.set_pixel(10, 10, Rgba::TRANSPARENT);
        assert_eq!(s.tile_count(), 0);
        assert!(!s.has_tile(0, 0));
        assert!(s.tile(0, 0).is_none());
        assert_eq!(s.tile_keys().count(), 0);
    }

    #[test]
    fn cow_clone_shares_tiles_until_write_and_isolates_mutations() {
        let img = patterned_img(160, 160);
        let mut s = SparseImage::from_dense(&img);
        let c = s.clone_cow();
        for (k, t) in &s.tiles {
            assert!(Arc::ptr_eq(t, c.tiles.get(k).unwrap()));
        }
        let before_c = c.to_dense();
        s.set_pixel(5, 5, Rgba::rgb(1.0, 0.0, 0.0));
        assert!(!Arc::ptr_eq(&s.tiles[&(0, 0)], &c.tiles[&(0, 0)]));
        assert_image_bits_eq(&c.to_dense(), &before_c);
    }

    #[test]
    fn write_region_prunes_and_skips_absent_blank_alloc_and_row_slices() {
        let mut s = SparseImage::new(300, 200);
        let blank = Image::new(300, 200, Rgba::TRANSPARENT);
        s.write_region(0, 0, 299, 199, &blank);
        assert_eq!(
            s.tile_count(),
            0,
            "absent all-transparent region never allocates"
        );
        assert!(s.is_region_empty(0, 0, 300, 200));

        // Partial tile write from non-aligned rect: only tiles intersecting [7..190] touched.
        let src = patterned_img(300, 200);
        s.write_region(7, 13, 190, 119, &src);
        assert!(s.has_tile(0, 0) && s.has_tile(1, 0));
        assert_eq!(s.tile_count(), 2, "rect spans exactly 2x1 tiles");
        let mut got = Image::new(300, 200, Rgba::WHITE);
        s.read_region(7, 13, 190, 119, &mut got);
        for y in 13..=119usize {
            for x in 7..=190usize {
                assert_eq!(got.data[y * 300 + x], src.data[y * 300 + x]);
            }
        }
        assert_eq!(got.data[0], Rgba::WHITE);
        // Pixel outside region untouched in sparse:
        assert_eq!(s.get(0, 0), Rgba::TRANSPARENT);

        // Clear painted region via write_region -> pruned.
        s.write_region(7, 13, 190, 119, &blank);
        assert_eq!(s.tile_count(), 0);
        assert!(s.is_region_empty(0, 0, 300, 200));
    }

    #[test]
    fn write_tile_patch_local_block_prunes_and_skips_alloc() {
        let mut s = SparseImage::new(300, 150);
        s.write_tile_patch(0, 0, 16, 16, &[Rgba::TRANSPARENT; 256]);
        assert!(s.is_empty());
        let px = vec![Rgba::rgb(0.2, 0.4, 0.6); 16 * 16];
        s.write_tile_patch(0, 0, 16, 16, &px);
        assert!(s.has_tile(0, 0));
        assert_eq!(s.get(5, 5), Rgba::rgb(0.2, 0.4, 0.6));
        s.write_tile_patch(2, 1, 44, 22, &[Rgba::WHITE; 44 * 22]);
        assert_eq!(s.get(256, 128), Rgba::WHITE);
        assert_eq!(s.get(299, 149), Rgba::WHITE);
        assert_eq!(s.get(300, 149), Rgba::TRANSPARENT);
        s.write_tile_patch(0, 0, 16, 16, &[Rgba::TRANSPARENT; 256]);
        assert!(!s.has_tile(0, 0));
        s.write_tile_patch(2, 1, 44, 22, &[Rgba::TRANSPARENT; 44 * 22]);
        assert!(s.is_empty());
        assert_eq!(s.allocated_bytes(), 0);
    }

    #[test]
    fn read_row_matches_dense_and_is_region_empty_and_oob_safe() {
        let img = patterned_img(257, 193);
        let s = SparseImage::from_dense(&img);
        assert_image_bits_eq(&s.to_dense(), &img);

        for &y in &[0usize, 127, 128, 192] {
            let mut row = vec![Rgba::rgb(9.0, 9.0, 9.0); 300];
            s.read_row(y, 10, 270, &mut row);
            for x in 10..257usize {
                assert_eq!(row[x - 10], img.data[y * 257 + x], "row {y} col {x}");
            }
            for x in 257..270usize {
                assert_eq!(row[x - 10], Rgba::TRANSPARENT);
            }
            assert_eq!(row[270], Rgba::rgb(9.0, 9.0, 9.0), "outside n untouched");
        }

        let blank = SparseImage::new(257, 193);
        assert!(blank.is_region_empty(0, 0, 257, 193));
        assert_eq!(s.get(usize::MAX, 0), Rgba::TRANSPARENT);
        let mut s2 = s.clone_cow();
        s2.set_pixel(99999, 1, Rgba::rgb(1.0, 0.0, 0.0));
        assert_image_bits_eq(&s2.to_dense(), &img);
        s2.write_region(-50, -50, 500, 500, &img);
        assert_image_bits_eq(&s2.to_dense(), &img);
        let mut small = Image::new(10, 10, Rgba::WHITE);
        s.read_region(-5, -5, 100, 100, &mut small);
    }

    #[test]
    #[ignore]
    fn sparse_image_a4_ram_and_clone_bench() {
        let (w, h) = (2480usize, 3508usize);
        let dense_mib = (w * h * std::mem::size_of::<Rgba>()) as f64 / (1024.0 * 1024.0);

        let build = |frac: f64| -> SparseImage {
            let mut s = SparseImage::new(w, h);
            let cols = w.div_ceil(TILE_SIZE);
            let rows = h.div_ceil(TILE_SIZE);
            let total_tiles = cols * rows;
            let want = ((total_tiles as f64) * frac).round() as usize;
            let fill = Image::new(w, h, Rgba::rgb(0.4, 0.55, 0.75));
            let mut written = 0usize;
            'outer: for ty in 0..rows {
                for tx in 0..cols {
                    if written >= want {
                        break 'outer;
                    }
                    let x0 = (tx * TILE_SIZE) as i32;
                    let y0 = (ty * TILE_SIZE) as i32;
                    let x1 = ((tx + 1) * TILE_SIZE).min(w) as i32 - 1;
                    let y1 = ((ty + 1) * TILE_SIZE).min(h) as i32 - 1;
                    s.write_region(x0, y0, x1, y1, &fill);
                    written += 1;
                }
            }
            s
        };

        let median_ms = |mut times: Vec<f64>| {
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            times[times.len() / 2]
        };

        println!("=== A4 2480x3508 SparseImage CoW bench (TILE_SIZE=128, row-slice IO) ===");
        println!("Dense RGBA f32 layer pixel buffer = {dense_mib:.2} MiB");
        for (label, frac) in [
            ("empty layer", 0.0f64),
            ("10% painted", 0.10),
            ("full layer", 1.0),
        ] {
            let sp = build(frac);
            let dense = sp.to_dense();
            let mut cow_times = Vec::new();
            let mut dense_clone_times = Vec::new();
            for _ in 0..7 {
                let t0 = Instant::now();
                let snap = sp.clone_cow();
                cow_times.push(t0.elapsed().as_secs_f64() * 1e3);
                drop(snap);
            }
            for _ in 0..7 {
                let t0 = Instant::now();
                let snap = Image {
                    width: dense.width,
                    height: dense.height,
                    data: dense.data.clone(),
                };
                dense_clone_times.push(t0.elapsed().as_secs_f64() * 1e3);
                drop(snap);
            }

            // Row-slice IO timing over full A4 (write_region into fresh sparse, read_region into dense scratch).
            let mut io_times_w = Vec::new();
            let mut io_times_r = Vec::new();
            for _ in 0..5 {
                let mut dst = SparseImage::new(w, h);
                let t0 = Instant::now();
                dst.write_region(0, 0, w as i32 - 1, h as i32 - 1, &dense);
                io_times_w.push(t0.elapsed().as_secs_f64() * 1e3);
            }
            let mut out_dense = Image::new(w, h, Rgba::TRANSPARENT);
            for _ in 0..5 {
                let t0 = Instant::now();
                sp.read_region(0, 0, w as i32 - 1, h as i32 - 1, &mut out_dense);
                io_times_r.push(t0.elapsed().as_secs_f64() * 1e3);
            }

            println!(
                "{label:12}: tiles={:4} sparse RAM={:7.2} MiB ({:>10} B) vs dense {dense_mib:6.2} MiB | clone_cow={:.4} ms vs dense clone={:.3} ms | write_region full={:.2} ms read_region full={:.2} ms",
                sp.tile_count(),
                sp.allocated_bytes() as f64 / (1024.0 * 1024.0),
                sp.allocated_bytes(),
                median_ms(cow_times),
                median_ms(dense_clone_times),
                median_ms(io_times_w),
                median_ms(io_times_r),
            );
        }
    }

    fn assert_same_pixels(a: &Image, b: &Image, msg: &str) {
        assert_eq!((a.width, a.height), (b.width, b.height), "{msg}: dims");
        for (i, (x, y)) in a.data.iter().zip(&b.data).enumerate() {
            assert!(
                x.r.to_bits() == y.r.to_bits()
                    && x.g.to_bits() == y.g.to_bits()
                    && x.b.to_bits() == y.b.to_bits()
                    && x.a.to_bits() == y.a.to_bits(),
                "{msg}: pixel {i} differs: {x:?} vs {y:?}"
            );
        }
    }

    #[test]
    fn read_write_band_edges_alignment_skip_alloc_and_prune() {
        let src = patterned_img(257, 193);
        let s = SparseImage::from_dense(&src);

        for &(y_origin, bh) in &[(0usize, 128usize), (128, 128), (192, 64)] {
            let mut band = Image::new(280, bh, Rgba::rgb(9.0, 9.0, 9.0));
            s.read_band(y_origin, &mut band);
            for ly in 0..bh {
                let dy = y_origin + ly;
                for x in 0..280 {
                    let want = if dy < 193 && x < 257 {
                        src.data[dy * 257 + x]
                    } else {
                        Rgba::TRANSPARENT
                    };
                    assert_eq!(
                        band.data[ly * 280 + x],
                        want,
                        "band {y_origin} ly {ly} x {x}"
                    );
                }
            }
        }

        // write_band: y0 above band origin is clipped; x clamped to self.width.
        let mut dst = SparseImage::new(257, 193);
        let mut band = Image::new(257, 64, Rgba::TRANSPARENT);
        for y in 0..64 {
            for x in 0..257 {
                if x < 100 {
                    band.data[y * 257 + x] = Rgba::rgb(0.3, 0.6, 0.9);
                }
            }
        }
        dst.write_band(128, 0, 100, 256, 160, &band);
        for y in 0..128 {
            assert_eq!(
                dst.get(10, y),
                Rgba::TRANSPARENT,
                "above band origin untouched {y}"
            );
        }
        assert_eq!(dst.get(10, 128), Rgba::rgb(0.3, 0.6, 0.9));
        assert_eq!(dst.get(150, 140), Rgba::TRANSPARENT);
        // Only columns 0..100 non-transparent -> tile (0,1) allocated, tile (1,1) untouched.
        assert!(dst.has_tile(0, 1));
        assert!(!dst.has_tile(1, 1));

        // Parity with write_region for a band-sized slice.
        let full_src = patterned_img(257, 193);
        let mut via_band = SparseImage::new(257, 193);
        let mut via_region = SparseImage::new(257, 193);
        let mut b2 = Image::new(257, 128, Rgba::TRANSPARENT);
        let full_sparse = SparseImage::from_dense(&full_src);
        full_sparse.read_band(64, &mut b2);
        via_band.write_band(64, 5, 70, 250, 190, &b2);
        let mut band_shifted = Image::new(257, 193, Rgba::TRANSPARENT);
        for y in 70..=190 {
            for x in 5..=250 {
                band_shifted.data[y * 257 + x] = b2.data[(y - 64) * 257 + x];
            }
        }
        via_region.write_region(5, 70, 250, 190, &band_shifted);
        assert_image_bits_eq(&via_band.to_dense(), &via_region.to_dense());

        // Skip-alloc on absent tiles when block is all transparent.
        let count_before = dst.tile_count();
        let blank_band = Image::new(257, 64, Rgba::TRANSPARENT);
        dst.write_band(128, 110, 128, 250, 160, &blank_band);
        assert_eq!(
            dst.tile_count(),
            count_before,
            "blank write must not allocate"
        );

        // Prune touched tiles that become all transparent.
        let red = Rgba::rgb(1.0, 0.0, 0.0);
        let mut solid_band = Image::new(257, 64, red);
        dst.write_band(0, 0, 0, 256, 63, &solid_band);
        assert!(dst.tile_count() > 1);
        solid_band.data.fill(Rgba::TRANSPARENT);
        dst.write_band(0, 0, 0, 256, 63, &solid_band);
        assert!(!dst.has_tile(0, 0), "fully erased tile is pruned");
        assert!(!dst.prune_tile(0, 0));
    }

    #[test]
    fn band_scratch_read_write_and_reuse_during_shift() {
        let src = patterned_img(300, 600);
        let mut s = SparseImage::from_dense(&src);
        let mut band = BandScratch::new(300, 600);
        assert_eq!(
            band.allocated_bytes(),
            0,
            "new BandScratch allocates nothing"
        );

        band.prepare(&mut s, 10, 150);
        assert_eq!(band.band_range(), Some((0, 256)));
        let first_cap = band.buf.data.capacity();
        // Re-request inside loaded band -> zero copy, no origin change.
        band.prepare(&mut s, 50, 120);
        assert_eq!(band.band_range(), Some((0, 256)));

        // Paint inside band via row_mut, shift band -> flushes dirty rows back.
        {
            let mut surf = band.surface(&s);
            assert_eq!(surf.width(), 300);
            assert_eq!(surf.height(), 600);
            assert!(surf.row(250).is_some());
            assert!(surf.row(300).is_none());
            if let Some(r) = surf.row_mut(200) {
                r[10] = Rgba::rgb(1.0, 0.5, 0.25);
            }
            surf.set_pixel(20, 210, Rgba::rgb(0.2, 0.3, 0.4));
        }
        band.prepare(&mut s, 200, 400);
        assert_eq!(band.band_range(), Some((128, 512)));
        assert_eq!(
            s.get(10, 200),
            Rgba::rgb(1.0, 0.5, 0.25),
            "flushed on slide"
        );
        assert_eq!(s.get(20, 210), Rgba::rgb(0.2, 0.3, 0.4));
        assert_eq!(s.get(10, 10), src.data[10 * 300 + 10]);

        // Overwrite dirty rows with correct band data (shift reused capacity).
        assert!(band.buf.data.capacity() >= first_cap.min(band.buf.data.len()));
        band.flush(&mut s);
        assert_same_pixels(
            &s.to_dense(),
            &{
                let mut want = clone_img(&src);
                want.data[200 * 300 + 10] = Rgba::rgb(1.0, 0.5, 0.25);
                want.data[210 * 300 + 20] = Rgba::rgb(0.2, 0.3, 0.4);
                want
            },
            "sliding band flush matches expected pixels",
        );
    }

    #[test]
    fn band_surface_oob_writes_deferred_and_visible_to_get() {
        let mut layer = SparseImage::new(200, 400);
        let base = Rgba::rgb(0.2, 0.2, 0.2);
        layer.set_pixel(10, 20, base);
        let mut band = BandScratch::new(200, 400);
        band.prepare(&mut layer, 128, 255);
        let out_c = Rgba::rgb(0.9, 0.1, 0.2);
        {
            let mut surf = band.surface(&layer);
            surf.set_pixel(10, 20, out_c);
            surf.set_pixel(11, 20, Rgba::rgb(0.1, 0.3, 0.9));
            assert_eq!(surf.get(10, 20), out_c, "get sees pending oob write");
            surf.set_pixel(10, 20, Rgba::rgb(0.1, 0.8, 0.2));
            assert_eq!(
                surf.get(10, 20),
                Rgba::rgb(0.1, 0.8, 0.2),
                "last pending oob write wins in get"
            );
            assert_eq!(
                layer.get(10, 20),
                base,
                "layer must NOT be mutated before take_oob_writes"
            );
            surf.set_pixel(999, 20, out_c);
            surf.set_pixel(5, 999, out_c);
            assert_eq!(surf.get(999, 20), Rgba::TRANSPARENT);
        }
        let oob = band.surface(&layer).take_oob_writes();
        assert!(oob.is_empty(), "fresh surface has no oob writes");
        // Re-collect from a surface with oob
        let mut band2 = BandScratch::new(200, 400);
        band2.prepare(&mut layer, 128, 255);
        let oob = {
            let mut s = band2.surface(&layer);
            s.set_pixel(10, 20, out_c);
            s.set_pixel(10, 20, Rgba::rgb(0.1, 0.8, 0.2));
            s.take_oob_writes()
        };
        assert_eq!(oob.len(), 1);
        assert_eq!(oob[0], (10, 20, Rgba::rgb(0.1, 0.8, 0.2)));
        assert_eq!(layer.get(10, 20), base);
        for (x, y, c) in oob {
            layer.set_pixel(x, y, c);
        }
        layer.prune_tile(0, 0);
        assert_eq!(layer.get(10, 20), Rgba::rgb(0.1, 0.8, 0.2));
    }

    #[test]
    fn write_band_ignores_negative_and_inverted_rects() {
        let mut layer = SparseImage::new(256, 256);
        let known = Rgba::rgb(0.25, 0.5, 0.75);
        layer.set_pixel(0, 0, known);
        let snapshot = layer.to_dense().data;
        let tiles_before = layer.tile_count();
        let band = Image::new(256, 256, Rgba::rgb(1.0, 0.1, 0.2));

        for (x0, y0, x1, y1) in [
            (-5, -5, -1, -1),
            (0, -5, 10, -1),
            (-5, 0, -1, 10),
            (10, 5, 5, 5),
            (5, 10, 5, 5),
        ] {
            layer.write_band(0, x0, y0, x1, y1, &band);
            assert_eq!(layer.get(0, 0), known);
            assert_eq!(layer.to_dense().data, snapshot, "rect {x0},{y0},{x1},{y1}");
            assert_eq!(layer.tile_count(), tiles_before, "no new tiles allocated");
        }
    }

    #[test]
    fn write_band_skips_cow_clone_on_unchanged_occupied_tiles() {
        let w = 512usize;
        let mut layer = SparseImage::new(w, 128);
        layer.set_pixel(10, 10, Rgba::rgb(0.3, 0.4, 0.5)); // tile (0, 0)
        layer.set_pixel(200, 10, Rgba::rgb(0.6, 0.2, 0.1)); // tile (1, 0)
        let orig = layer.clone_cow();

        let mut band = Image::new(w, 128, Rgba::TRANSPARENT);
        layer.read_band(0, &mut band);
        let new_c = Rgba::rgb(0.9, 0.8, 0.1);
        band.set_pixel(0, 10, new_c);
        layer.write_band(0, 0, 10, (w - 1) as i32, 10, &band);

        assert_eq!(layer.get(0, 10), new_c);
        assert_ne!(
            layer.tile(0, 0).unwrap().as_ptr(),
            orig.tile(0, 0).unwrap().as_ptr(),
            "modified tile (0,0) must be CoW-cloned"
        );
        assert_eq!(
            layer.tile(1, 0).unwrap().as_ptr(),
            orig.tile(1, 0).unwrap().as_ptr(),
            "unchanged tile (1,0) must keep sharing the same Arc allocation"
        );
        assert_eq!(orig.get(10, 10), Rgba::rgb(0.3, 0.4, 0.5));
        assert_eq!(orig.get(0, 10), Rgba::TRANSPARENT);
    }

    #[test]
    fn band_surface_set_pixel_marks_single_pixel_dirty() {
        let mut layer = SparseImage::new(300, 300);
        let mut band = BandScratch::new(300, 300);
        let y = 140i32;
        band.prepare(&mut layer, y - 20, y + 20);
        let c = Rgba::rgb(0.4, 0.7, 0.9);
        {
            let mut surf = band.surface(&layer);
            surf.set_pixel(15, y as usize, c);
        }
        assert_eq!(band.dirty, Some((15, y, 15, y)));
        band.flush(&mut layer);
        assert_eq!(layer.get(15, y as usize), c);
        assert_eq!(layer.get(14, y as usize), Rgba::TRANSPARENT);
        assert_eq!(layer.get(16, y as usize), Rgba::TRANSPARENT);
        assert_eq!(layer.get(15, (y - 1) as usize), Rgba::TRANSPARENT);
        assert_eq!(layer.get(15, (y + 1) as usize), Rgba::TRANSPARENT);
        assert_eq!(layer.get(255, y as usize), Rgba::TRANSPARENT);
    }

    fn apply_oob(layer: &mut SparseImage, oob: Vec<(usize, usize, Rgba)>) {
        if oob.is_empty() {
            return;
        }
        let mut tiles = std::collections::BTreeSet::new();
        for &(x, y, _) in &oob {
            tiles.insert(((x / TILE_SIZE) as u32, (y / TILE_SIZE) as u32));
        }
        for (x, y, c) in oob {
            layer.set_pixel(x, y, c);
        }
        for (tx, ty) in tiles {
            layer.prune_tile(tx, ty);
        }
    }

    fn run_op_on_bands(
        layer: &mut SparseImage,
        op: Box<dyn crate::PaintOp>,
        smoothing: Stabilization,
        points: &[(f32, f32)],
        reach: i32,
    ) {
        let (w, h) = (layer.width(), layer.height());
        let mut band = BandScratch::new(w, h);
        let mut session = crate::StrokeSession::new(op, smoothing);
        let mut last = points[0];
        for &p in points.iter().skip(1) {
            let y0 = last.1.min(p.1).floor() as i32 - reach;
            let y1 = last.1.max(p.1).ceil() as i32 + reach;
            band.prepare(layer, y0, y1);
            {
                let mut surf = band.surface(layer);
                session.point_with(
                    &mut surf,
                    StrokeSample::new(
                        PenSample {
                            pressure: 0.8,
                            ..PenSample::mouse(p.0, p.1)
                        },
                        0.0,
                        0.0,
                    ),
                    |_| {},
                );
                apply_oob(layer, surf.take_oob_writes());
            }
            band.flush(layer);
            last = p;
        }
        band.prepare(
            layer,
            last.1.floor() as i32 - reach,
            last.1.ceil() as i32 + reach,
        );
        {
            let mut surf = band.surface(layer);
            session.finish_with(&mut surf, |_| {});
            apply_oob(layer, surf.take_oob_writes());
        }
        band.flush(layer);
    }

    fn run_op_on_dense(
        canvas: &mut Image,
        op: Box<dyn crate::PaintOp>,
        smoothing: Stabilization,
        points: &[(f32, f32)],
    ) {
        let mut session = crate::StrokeSession::new(op, smoothing);
        for &p in points.iter().skip(1) {
            session.point(
                canvas,
                StrokeSample::new(
                    PenSample {
                        pressure: 0.8,
                        ..PenSample::mouse(p.0, p.1)
                    },
                    0.0,
                    0.0,
                ),
            );
        }
        session.finish(canvas);
    }

    #[test]
    fn band_scratch_pixel_and_colorsmudge_diagonal_match_dense_bit_exact() {
        let (w, h) = (320usize, 920usize);
        let base_img = patterned_img(w, h);
        let points: Vec<(f32, f32)> = (0..24)
            .map(|i| {
                let t = i as f32 / 23.0;
                (
                    20.0 + t * (w as f32 - 40.0) + (i % 3) as f32 * 5.0,
                    20.0 + t * (h as f32 - 40.0),
                )
            })
            .collect();

        // 1. Pixel brush (defaultbrush) crossing 7+ bands of 128 rows.
        let p = PixelBrushParams {
            size: 48.0,
            stabilization: Stabilization::off(),
            ..PixelBrushParams::default()
        };
        let mk_pixel = || -> Box<dyn crate::PaintOp> { Box::new(PixelBrush::new(p.clone())) };
        let mut sp = SparseImage::from_dense(&base_img);
        run_op_on_bands(&mut sp, mk_pixel(), Stabilization::off(), &points, 40);
        let mut dense = clone_img(&base_img);
        run_op_on_dense(&mut dense, mk_pixel(), Stabilization::off(), &points);
        assert_image_bits_eq(&sp.to_dense(), &dense);

        // Also with Basic and Stabilizer smoothing (points emitted behind cursor).
        for mode in [
            crate::StabilizationMode::Basic,
            crate::StabilizationMode::Stabilizer,
        ] {
            let smooth = Stabilization::krita_defaults(mode);
            let mut sp2 = SparseImage::from_dense(&base_img);
            run_op_on_bands(&mut sp2, mk_pixel(), smooth.clone(), &points, 64);
            let mut dense2 = clone_img(&base_img);
            run_op_on_dense(&mut dense2, mk_pixel(), smooth, &points);
            assert_image_bits_eq(&sp2.to_dense(), &dense2);
        }

        // 2. ColorSmudge Mask Smearing Spectral on top of non-uniform paint.
        let cs_params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            color_mix_mode: crate::ColorMixMode::Spectral,
            smudge_rate: 0.65,
            color_rate: 0.45,
            color: Rgba::rgb(0.85, 0.15, 0.25),
            ..ColorSmudgeParams::default()
        };
        let mk_cs = || -> Box<dyn crate::PaintOp> { Box::new(ColorSmudgeBrush::new(cs_params)) };
        let mut scs = SparseImage::from_dense(&base_img);
        run_op_on_bands(&mut scs, mk_cs(), Stabilization::off(), &points, 32);
        let mut dcs = clone_img(&base_img);
        run_op_on_dense(&mut dcs, mk_cs(), Stabilization::off(), &points);
        assert_image_bits_eq(&scs.to_dense(), &dcs);
    }

    #[test]
    fn band_surface_overlay_mode_passes_dimension_check_and_matches_dense() {
        let (w, h) = (260usize, 520usize);
        let base_img = patterned_img(w, h);
        let proj = patterned_img(w, h);
        let cs_params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            overlay_mode: true,
            smudge_rate: 0.7,
            color_rate: 0.4,
            color: Rgba::rgb(0.2, 0.7, 0.3),
            ..ColorSmudgeParams::default()
        };
        let points: Vec<(f32, f32)> = (0..10)
            .map(|i| (30.0 + i as f32 * 20.0, 30.0 + i as f32 * 45.0))
            .collect();
        let mk = || -> Box<dyn crate::PaintOp> {
            Box::new(ColorSmudgeBrush::new(cs_params).with_overlay_source(clone_img(&proj)))
        };
        let mut sp = SparseImage::from_dense(&base_img);
        run_op_on_bands(&mut sp, mk(), Stabilization::off(), &points, 40);
        let mut dense = clone_img(&base_img);
        run_op_on_dense(&mut dense, mk(), Stabilization::off(), &points);
        assert_image_bits_eq(&sp.to_dense(), &dense);
        // overlay_buf consumed and full size: verify OverlayMode actually ran (non-noop).
        assert_ne!(sp.to_dense().data, base_img.data);
    }
}
