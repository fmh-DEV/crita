//! Lazy 128×128-tiled `OverlayMode` (`MergedPaint`) projection device.
//!
//! Instead of cloning the whole composited canvas per OverlayMode stroke, the
//! caller supplies an [`OverlayProjectionProvider`] over the pre-stroke
//! document. Dab rects ensure only the intersecting 128×128 tiles are composited
//! (at most once each). Reads are `&self` with zero locks/interior mutability, so
//! parallel row-band kernels share `&OverlayDevice` across rayon threads.

use std::collections::HashMap;
use std::sync::Arc;

use crate::sparse::SPARSE_TILE_SIZE;
use crate::surface::{Image, Rgba, Surface};

const TILE: usize = SPARSE_TILE_SIZE;
const TILE_PIXELS: usize = TILE * TILE;

pub trait OverlayProjectionProvider: Send + Sync {
    fn width(&self) -> usize;
    fn height(&self) -> usize;
    /// Fill row-major `dst` (`(x1 - x0) * (y1 - y0)` pixels) with the
    /// pre-stroke composited projection for `[x0, x1) × [y0, y1)`.
    fn render_rect(&self, x0: usize, y0: usize, x1: usize, y1: usize, dst: &mut [Rgba]);
}

pub(crate) struct LazyOverlay {
    width: usize,
    height: usize,
    provider: Arc<dyn OverlayProjectionProvider>,
    tiles: HashMap<(u32, u32), Box<[Rgba]>>,
    scratch: Vec<Rgba>,
}

pub(crate) enum OverlayDevice {
    Dense(Image),
    Lazy(LazyOverlay),
}

impl OverlayDevice {
    pub(crate) fn from_provider(provider: Arc<dyn OverlayProjectionProvider>) -> Self {
        let width = provider.width();
        let height = provider.height();
        Self::Lazy(LazyOverlay {
            width,
            height,
            provider,
            tiles: HashMap::new(),
            scratch: Vec::new(),
        })
    }

    /// Ensures every 128×128 tile overlapping inclusive-exclusive document rect
    /// `[x0, x1) × [y0, y1)` is resident (rendered once per tile). No-op on `Dense`.
    pub(crate) fn ensure_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let Self::Lazy(l) = self else {
            return;
        };
        if x1 <= x0 || y1 <= y0 || l.width == 0 || l.height == 0 {
            return;
        }
        let rx0 = x0.clamp(0, l.width as i32) as usize;
        let ry0 = y0.clamp(0, l.height as i32) as usize;
        let rx1 = x1.clamp(0, l.width as i32) as usize;
        let ry1 = y1.clamp(0, l.height as i32) as usize;
        if rx1 <= rx0 || ry1 <= ry0 {
            return;
        }
        let tx0 = rx0 / TILE;
        let ty0 = ry0 / TILE;
        let tx1 = (rx1 - 1) / TILE;
        let ty1 = (ry1 - 1) / TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let key = (tx as u32, ty as u32);
                if l.tiles.contains_key(&key) {
                    continue;
                }
                let tile_x0 = tx * TILE;
                let tile_y0 = ty * TILE;
                let tx1_t = (tile_x0 + TILE).min(l.width);
                let ty1_t = (tile_y0 + TILE).min(l.height);
                let cols = tx1_t - tile_x0;
                let rows = ty1_t - tile_y0;
                let mut tile = vec![Rgba::TRANSPARENT; TILE_PIXELS].into_boxed_slice();
                if cols == TILE && rows == TILE {
                    l.provider
                        .render_rect(tile_x0, tile_y0, tx1_t, ty1_t, &mut tile[..]);
                } else {
                    l.scratch.resize(cols * rows, Rgba::TRANSPARENT);
                    l.provider
                        .render_rect(tile_x0, tile_y0, tx1_t, ty1_t, &mut l.scratch[..]);
                    for r in 0..rows {
                        tile[r * TILE..r * TILE + cols]
                            .copy_from_slice(&l.scratch[r * cols..(r + 1) * cols]);
                    }
                }
                l.tiles.insert(key, tile);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn allocated_tiles(&self) -> usize {
        match self {
            Self::Dense(_) => 0,
            Self::Lazy(l) => l.tiles.len(),
        }
    }
}

impl Surface for OverlayDevice {
    fn width(&self) -> usize {
        match self {
            Self::Dense(img) => img.width,
            Self::Lazy(l) => l.width,
        }
    }

    fn height(&self) -> usize {
        match self {
            Self::Dense(img) => img.height,
            Self::Lazy(l) => l.height,
        }
    }

    fn get(&self, x: usize, y: usize) -> Rgba {
        match self {
            Self::Dense(img) => {
                if x >= img.width || y >= img.height {
                    Rgba::TRANSPARENT
                } else {
                    img.get(x, y)
                }
            }
            Self::Lazy(l) => {
                if x >= l.width || y >= l.height {
                    return Rgba::TRANSPARENT;
                }
                match l.tiles.get(&((x / TILE) as u32, (y / TILE) as u32)) {
                    Some(t) => t[(y % TILE) * TILE + (x % TILE)],
                    None => Rgba::TRANSPARENT,
                }
            }
        }
    }

    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        match self {
            Self::Dense(img) => {
                if x < img.width && y < img.height {
                    img.set_pixel(x, y, c);
                }
            }
            Self::Lazy(l) => {
                if x >= l.width || y >= l.height {
                    return;
                }
                let key = ((x / TILE) as u32, (y / TILE) as u32);
                if let Some(t) = l.tiles.get_mut(&key) {
                    t[(y % TILE) * TILE + (x % TILE)] = c;
                } else {
                    debug_assert!(false, "OverlayDevice write to unensured tile {key:?}");
                }
            }
        }
    }

    fn rows(&self, y0: usize, y1: usize) -> Option<(&[Rgba], usize)> {
        match self {
            Self::Dense(img) => img.rows(y0, y1),
            Self::Lazy(_) => None,
        }
    }

    fn rows_mut(&mut self, y0: usize, y1: usize) -> Option<(&mut [Rgba], usize)> {
        match self {
            Self::Dense(img) => img.rows_mut(y0, y1),
            Self::Lazy(_) => None,
        }
    }
}

/// Exclusive bounds of the widest rectangle `sample_dulling_color` can read.
pub(crate) fn dulling_sample_rect(
    src_left: i32,
    src_top: i32,
    mw: i32,
    mh: i32,
    radius: f32,
    weighted: bool,
) -> (i32, i32, i32, i32) {
    let max_rad = if weighted { 1.0 } else { 3.0 };
    let rad = radius.clamp(0.0, max_rad);
    if rad > 1.0 {
        let dx = (0.5 * (rad - 1.0) * mw as f32).round() as i32;
        let dy = (0.5 * (rad - 1.0) * mh as f32).round() as i32;
        (
            src_left - dx,
            src_top - dy,
            src_left + mw + dx,
            src_top + mh + dy,
        )
    } else {
        (src_left, src_top, src_left + mw, src_top + mh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct CountingProvider {
        w: usize,
        h: usize,
        calls: Mutex<BTreeMapShim>,
    }
    type BTreeMapShim = std::collections::BTreeMap<(usize, usize), usize>;

    impl CountingProvider {
        fn px(x: usize, y: usize) -> Rgba {
            Rgba {
                r: (x % 256) as f32 / 255.0,
                g: (y % 256) as f32 / 255.0,
                b: 0.5,
                a: 1.0,
            }
        }
    }

    impl OverlayProjectionProvider for CountingProvider {
        fn width(&self) -> usize {
            self.w
        }
        fn height(&self) -> usize {
            self.h
        }
        fn render_rect(&self, x0: usize, y0: usize, x1: usize, y1: usize, dst: &mut [Rgba]) {
            assert_eq!(dst.len(), (x1 - x0) * (y1 - y0));
            {
                let mut calls = self.calls.lock().unwrap();
                *calls.entry((x0, y0)).or_insert(0) += 1;
            }
            for y in y0..y1 {
                for x in x0..x1 {
                    dst[(y - y0) * (x1 - x0) + (x - x0)] = Self::px(x, y);
                }
            }
        }
    }

    #[test]
    fn lazy_device_partial_edge_tiles_and_single_render_per_tile() {
        let (w, h) = (200usize, 150usize);
        let provider = Arc::new(CountingProvider {
            w,
            h,
            calls: Mutex::new(BTreeMapShim::new()),
        });
        let mut dev = OverlayDevice::from_provider(provider.clone());
        assert_eq!(dev.allocated_tiles(), 0);
        dev.ensure_rect(-20, -5, 195, 145);
        assert_eq!(dev.allocated_tiles(), 4, "tiles (0,0),(1,0),(0,1),(1,1)");
        dev.ensure_rect(0, 0, 128, 128);
        dev.ensure_rect(120, 120, 190, 149);
        assert_eq!(
            dev.allocated_tiles(),
            4,
            "already resident tiles are not re-rendered"
        );
        assert_eq!(provider.calls.lock().unwrap().len(), 4);
        assert!(provider.calls.lock().unwrap().values().all(|&c| c == 1));
        for (x, y) in [
            (0usize, 0usize),
            (127, 127),
            (128, 127),
            (180, 40),
            (199, 149),
            (15, 140),
        ] {
            assert_eq!(dev.get(x, y), CountingProvider::px(x, y), "pixel ({x},{y})");
        }
        assert_eq!(dev.get(200, 10), Rgba::TRANSPARENT);
        assert_eq!(dev.get(10, 150), Rgba::TRANSPARENT);
        assert!(dev.rows(0, 10).is_none());
        assert!(dev.rows_mut(0, 10).is_none());
        dev.ensure_rect(300, 10, 350, 20); // outside canvas -> no-op
        assert_eq!(dev.allocated_tiles(), 4);
    }
}
