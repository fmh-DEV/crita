//! Phase 1 copy-on-write sparse tile image building block (ADR-0029).
//!
//! Standalone storage primitive over 128×128 tiles (`Arc<Box<[Rgba]>>`); dense
//! `Image` stays the paint/stroke buffer and nothing in `Document.layers` uses
//! this type yet. Tiles whose 16,384 pixels are all `Rgba::TRANSPARENT` are not
//! stored, so an untouched layer allocates zero pixel bytes.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crita_brush_engine::{Image, Rgba};

use crate::Rect;

pub const TILE_SIZE: usize = 128;
const TILE_PIXELS: usize = TILE_SIZE * TILE_SIZE;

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

    /// Pixel payload bytes allocated by resident tiles (excludes HashMap and
    /// `Arc` control blocks). Every resident tile is a full 128×128 `Rgba` box.
    pub fn allocated_bytes(&self) -> usize {
        self.tiles
            .len()
            .saturating_mul(TILE_PIXELS * std::mem::size_of::<Rgba>())
    }

    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Straight-alpha pixel at `(x, y)`; absent tiles and out-of-bounds read as
    /// `Rgba::TRANSPARENT`.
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

    /// Copy-on-write pixel write via `Arc::make_mut` (clones the tile only when
    /// its `Arc` is shared with a snapshot). Out-of-bounds writes are a no-op;
    /// writing `TRANSPARENT` to an absent tile never allocates a tile.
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

    /// Copies pixels inside inclusive `rect` (intersected with `self` and `out`
    /// bounds) into `out` at the same `(x, y)` coordinates.
    pub fn read_region(&self, rect: Rect, out: &mut Image) {
        let w = self.width.min(out.width);
        let h = self.height.min(out.height);
        if w == 0 || h == 0 || rect.is_empty() {
            return;
        }
        let r = rect.clamp_to(w as i32, h as i32);
        if r.is_empty() {
            return;
        }
        for y in (r.min[1] as usize)..=(r.max[1] as usize) {
            for x in (r.min[0] as usize)..=(r.max[0] as usize) {
                out.data[y * out.width + x] = self.get(x, y);
            }
        }
    }

    /// Copies pixels from `src` at `(x, y)` into `self` at the same `(x, y)`
    /// inside inclusive `rect` (clipped to both bounds), then prunes any touched
    /// tile that became entirely `Rgba::TRANSPARENT` with one linear scan.
    pub fn write_region(&mut self, rect: Rect, src: &Image) {
        let w = self.width.min(src.width);
        let h = self.height.min(src.height);
        if w == 0 || h == 0 || rect.is_empty() {
            return;
        }
        let r = rect.clamp_to(w as i32, h as i32);
        if r.is_empty() {
            return;
        }
        let mut touched: BTreeSet<(u32, u32)> = BTreeSet::new();
        for y in (r.min[1] as usize)..=(r.max[1] as usize) {
            for x in (r.min[0] as usize)..=(r.max[0] as usize) {
                let c = src.data[y * src.width + x];
                let key = ((x / TILE_SIZE) as u32, (y / TILE_SIZE) as u32);
                let idx = (y % TILE_SIZE) * TILE_SIZE + (x % TILE_SIZE);
                if let Some(t) = self.tiles.get_mut(&key) {
                    Arc::make_mut(t)[idx] = c;
                    touched.insert(key);
                } else if c != Rgba::TRANSPARENT {
                    let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                    tile[idx] = c;
                    self.tiles.insert(key, Arc::new(tile));
                    touched.insert(key);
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

    /// O(tile_count) snapshot: clones the HashMap of `Arc` pointers (refcount
    /// bumps only, zero pixel memcpy). Pixel copy happens per tile on first write.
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
        let cols = img.width.div_ceil(TILE_SIZE) as u32;
        let rows = img.height.div_ceil(TILE_SIZE) as u32;
        for ty in 0..rows {
            for tx in 0..cols {
                let x0 = tx as usize * TILE_SIZE;
                let y0 = ty as usize * TILE_SIZE;
                let x1 = (x0 + TILE_SIZE).min(img.width);
                let y1 = (y0 + TILE_SIZE).min(img.height);
                let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                for y in y0..y1 {
                    let src = &img.data[y * img.width + x0..y * img.width + x1];
                    let dst_off = (y - y0) * TILE_SIZE;
                    tile[dst_off..dst_off + (x1 - x0)].copy_from_slice(src);
                }
                if !is_transparent(&tile) {
                    out.tiles.insert((tx, ty), Arc::new(tile));
                }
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
        let s2 = SparseImage::from_dense(&s.to_dense());
        assert_eq!(s.tile_count(), s2.tile_count());
    }

    #[test]
    fn empty_a4_layer_allocates_zero_pixel_bytes() {
        let mut s = SparseImage::new(2480, 3508);
        assert_eq!(s.tile_count(), 0);
        assert_eq!(s.allocated_bytes(), 0);
        s.set_pixel(10, 10, Rgba::TRANSPARENT);
        assert_eq!(
            s.tile_count(),
            0,
            "writing TRANSPARENT to absent tile never allocates"
        );
        assert_eq!(s.get(10, 10), Rgba::TRANSPARENT);
    }

    #[test]
    fn cow_clone_shares_tiles_until_write_and_isolates_mutations() {
        let img = patterned_img(160, 160);
        let mut s = SparseImage::from_dense(&img);
        let c = s.clone_cow();
        assert_eq!(s.tiles.len(), c.tiles.len());
        for (k, t) in &s.tiles {
            assert!(
                Arc::ptr_eq(t, c.tiles.get(k).unwrap()),
                "tile {k:?} shares Arc before write"
            );
        }

        let before_c = c.to_dense();
        s.set_pixel(5, 5, Rgba::rgb(1.0, 0.0, 0.0));
        assert!(
            !Arc::ptr_eq(&s.tiles[&(0, 0)], &c.tiles[&(0, 0)]),
            "written tile unshared"
        );
        assert_image_bits_eq(&c.to_dense(), &before_c);

        s.set_pixel(129, 130, Rgba::TRANSPARENT);
        assert_image_bits_eq(&c.to_dense(), &before_c);
    }

    #[test]
    fn write_region_prunes_empty_tiles_and_reads_regions_symmetrically() {
        let mut s = SparseImage::new(200, 200);
        let fill = Image::new(200, 200, Rgba::rgb(0.5, 0.4, 0.3));
        s.write_region(Rect::new([5, 5], [140, 140]), &fill);
        assert!(s.tile_count() >= 4 && s.allocated_bytes() > 0);

        let clear = Image::new(200, 200, Rgba::TRANSPARENT);
        s.write_region(Rect::new([0, 0], [199, 199]), &clear);
        assert_eq!(s.tile_count(), 0, "fully cleared tiles pruned");
        assert_eq!(s.allocated_bytes(), 0);

        let src = patterned_img(200, 200);
        s.write_region(Rect::new([3, 7], [100, 88]), &src);
        let mut out = Image::new(200, 200, Rgba::WHITE);
        s.read_region(Rect::new([3, 7], [100, 88]), &mut out);
        for y in 7..=88usize {
            for x in 3..=100usize {
                assert_eq!(out.data[y * 200 + x], src.data[y * 200 + x]);
            }
        }
        assert_eq!(out.data[0], Rgba::WHITE);
    }

    #[test]
    fn partial_edge_tiles_and_out_of_bounds_are_safe() {
        let img = patterned_img(257, 193);
        let mut s = SparseImage::from_dense(&img);
        assert_image_bits_eq(&s.to_dense(), &img);

        assert_eq!(s.get(usize::MAX, 0), Rgba::TRANSPARENT);
        assert_eq!(s.get(10, 9999), Rgba::TRANSPARENT);
        let mut s2 = s.clone_cow();
        s2.set_pixel(usize::MAX, usize::MAX, Rgba::rgb(1.0, 0.0, 0.0));
        assert_image_bits_eq(&s2.to_dense(), &img);

        let rect = Rect::new([-20, -20], [300, 300]);
        s.write_region(rect, &img);
        assert_image_bits_eq(&s.to_dense(), &img);
        let mut dst = Image::new(10, 10, Rgba::WHITE);
        s.read_region(Rect::new([-5, -5], [8, 8]), &mut dst);
        for y in 0..=8usize {
            for x in 0..=8usize {
                assert_eq!(dst.data[y * dst.width + x], s.get(x, y));
            }
        }
    }

    #[test]
    #[ignore]
    fn sparse_image_a4_ram_and_clone_bench() {
        let (w, h) = (2480usize, 3508usize);
        let dense_mib = (w * h * std::mem::size_of::<Rgba>()) as f64 / (1024.0 * 1024.0);

        let build = |frac: f64| -> SparseImage {
            let mut s = SparseImage::new(w, h);
            let cols = w.div_ceil(TILE_SIZE) as u32;
            let rows = h.div_ceil(TILE_SIZE) as u32;
            let total_tiles = (cols * rows) as usize;
            let want = ((total_tiles as f64) * frac).round() as usize;
            let fill = Image::new(w, h, Rgba::rgb(0.4, 0.55, 0.75));
            let mut written = 0usize;
            'outer: for ty in 0..rows {
                for tx in 0..cols {
                    if written >= want {
                        break 'outer;
                    }
                    let x0 = (tx as usize * TILE_SIZE) as i32;
                    let y0 = (ty as usize * TILE_SIZE) as i32;
                    let x1 = ((tx as usize + 1) * TILE_SIZE).min(w) as i32 - 1;
                    let y1 = ((ty as usize + 1) * TILE_SIZE).min(h) as i32 - 1;
                    s.write_region(Rect::new([x0, y0], [x1, y1]), &fill);
                    written += 1;
                }
            }
            s
        };

        let median_ms = |mut times: Vec<f64>| {
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            times[times.len() / 2]
        };

        println!("=== A4 2480x3508 SparseImage CoW bench (TILE_SIZE=128, full Rgba tiles) ===");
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
            println!(
                "{label:12}: tiles={:4} sparse RAM={:7.2} MiB (allocated_bytes={} B) vs dense {dense_mib:6.2} MiB | clone_cow median={:.4} ms vs dense Vec clone median={:.3} ms",
                sp.tile_count(),
                sp.allocated_bytes() as f64 / (1024.0 * 1024.0),
                sp.allocated_bytes(),
                median_ms(cow_times),
                median_ms(dense_clone_times),
            );
        }
    }
}
