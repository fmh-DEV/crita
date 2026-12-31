//! Copy-on-write sparse tile image (`SparseImage`, ADR-0029).
//!
//! Tiles of 128×128 `Rgba` (`Arc<Box<[Rgba]>>`); tiles whose pixels are all
//! `Rgba::TRANSPARENT` are omitted (an untouched A4 layer allocates 0 pixel
//! bytes). `read_region`/`write_region` iterate intersecting tiles once and copy
//! contiguous row slices (`copy_from_slice`), never per-pixel map lookups.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::surface::{Image, Rgba};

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
}
