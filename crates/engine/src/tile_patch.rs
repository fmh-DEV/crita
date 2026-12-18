//! Incremental undo by 128-px tiles.
//!
//! A full-document snapshot on every `begin_stroke` is 139 MB at A4 300 dpi
//! (557 MB at 600 dpi) copied synchronously on the UI thread. Instead, an
//! [`UndoTilePatch`] backs up only the 128×128 tiles a stroke *touches*, and
//! restores just those on undo / live-preview re-render.
//!
//! `Image::data` stays a flat `Vec<Rgba>` (the public layout is unchanged); a
//! tile is just a (tx, ty) → saved-copy map over that buffer.
//!
//! Capture discipline: a tile is saved **before** the stroke paints onto it
//! (see `PaintRecorder`). Capturing after painting would bake the stroke into the
//! "original" and undo/`LiveStroke::rerender` would not be able to take it back.

use std::collections::BTreeMap;
use std::rc::Rc;

use crita_brush_engine::{Image, Rgba};

/// Tile edge in pixels (both the undo granularity and the capture unit).
pub const TILE: i32 = 128;

/// Inclusive pixel rectangle `[min, max]` in document pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub min: [i32; 2],
    pub max: [i32; 2],
}

impl Rect {
    pub fn new(min: [i32; 2], max: [i32; 2]) -> Rect {
        Rect { min, max }
    }

    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0] || self.min[1] > self.max[1]
    }

    /// Smallest rect covering both (`self` empty = `other`).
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

    /// Intersect with `[0, w) × [0, h)`; a rect entirely outside becomes empty
    /// (`min > max`), never a degenerate in-bounds pixel.
    pub fn clamp_to(self, w: i32, h: i32) -> Rect {
        let min = [self.min[0].max(0), self.min[1].max(0)];
        let max = [self.max[0].min(w - 1), self.max[1].min(h - 1)];
        Rect { min, max }
    }
}

/// One saved 128×128 tile: its grid position and the original pixels
/// (row-major, `cols × rows`, straight-alpha, copied from the buffer).
#[derive(Clone, Debug)]
struct SavedTile {
    tx: i32,
    ty: i32,
    cols: usize,
    rows: usize,
    pixels: Vec<Rgba>,
}

/// The pre-stroke originals for every tile a stroke touched. Cheap to clone
/// because it is usually shared via `Rc` (undo stack + live stroke).
#[derive(Clone, Debug, Default)]
pub struct UndoTilePatch {
    tiles: BTreeMap<(i32, i32), SavedTile>,
    /// Union of the pixel rects captured, for the display damage on undo.
    bounds: Rect,
}

impl UndoTilePatch {
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Number of tiles backed up.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// The pixel rect spanned by the backed-up tiles (empty when none).
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Backs up every 128-px tile that `rect` touches and that is not already
    /// saved, copying the current (pre-paint) pixels into `self`. Returns the
    /// clamped rect captured. MUST be called **before** painting on `rect`.
    pub fn capture(&mut self, canvas: &Image, rect: Rect) -> Rect {
        if canvas.width == 0 || canvas.height == 0 {
            return Rect::default();
        }
        let rect = rect.clamp_to(canvas.width as i32, canvas.height as i32);
        if rect.is_empty() {
            return Rect::default();
        }
        let tx0 = rect.min[0].div_euclid(TILE);
        let tx1 = rect.max[0].div_euclid(TILE);
        let ty0 = rect.min[1].div_euclid(TILE);
        let ty1 = rect.max[1].div_euclid(TILE);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                if self.tiles.contains_key(&(tx, ty)) {
                    continue;
                }
                let x0 = (tx * TILE).max(0);
                let y0 = (ty * TILE).max(0);
                let x1 = ((tx + 1) * TILE).min(canvas.width as i32);
                let y1 = ((ty + 1) * TILE).min(canvas.height as i32);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let cols = (x1 - x0) as usize;
                let rows = (y1 - y0) as usize;
                let mut pixels = Vec::with_capacity(cols * rows);
                for row in 0..rows {
                    let y = y0 as usize + row;
                    let start = y * canvas.width + x0 as usize;
                    pixels.extend_from_slice(&canvas.data[start..start + cols]);
                }
                self.bounds = self.bounds.union(Rect::new([x0, y0], [x1 - 1, y1 - 1]));
                self.tiles.insert(
                    (tx, ty),
                    SavedTile {
                        tx,
                        ty,
                        cols,
                        rows,
                        pixels,
                    },
                );
            }
        }
        rect
    }

    /// Merges another patch's tiles into `self` (skipping already-saved ones),
    /// used when a re-render captures new tiles beyond the base stroke.
    pub fn absorb(&mut self, other: &UndoTilePatch) {
        for (key, tile) in &other.tiles {
            self.tiles.entry(*key).or_insert_with(|| tile.clone());
        }
        self.bounds = self.bounds.union(other.bounds);
    }

    /// Restores every saved tile into `canvas` (in place).
    pub fn restore_into(&self, canvas: &mut Image) {
        for tile in self.tiles.values() {
            let x0 = tile.tx * TILE;
            let y0 = tile.ty * TILE;
            for row in 0..tile.rows {
                let dst_y = y0 as usize + row;
                if dst_y >= canvas.height {
                    break;
                }
                let dst_start = dst_y * canvas.width + x0 as usize;
                let dst_end = dst_start + tile.cols;
                let src_start = row * tile.cols;
                canvas.data[dst_start..dst_end]
                    .copy_from_slice(&tile.pixels[src_start..src_start + tile.cols]);
            }
        }
    }
}

/// Accumulates a stroke's original tiles *before* the paint op writes, so undo
/// and live-preview can restore exactly those pixels. Drive it by telling it the
/// rect about to be painted (`capture`), then painting, per segment / dab /
/// airbrush tick.
#[derive(Clone, Debug, Default)]
pub struct PaintRecorder {
    patch: UndoTilePatch,
}

impl PaintRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Backs up every 128-px tile that `rect` touches and that is not already
    /// saved, copying the current (pre-paint) pixels. Returns the rect actually
    /// captured (clamped to the canvas; may be empty).
    ///
    /// MUST be called **before** the paint op writes to `canvas` for that rect.
    pub fn capture(&mut self, canvas: &Image, rect: Rect) -> Rect {
        self.patch.capture(canvas, rect)
    }

    /// Finishes the stroke: closes the accumulated originals into an
    /// `Rc<UndoTilePatch>` shared with the undo stack *and* the live stroke (one
    /// copy, not two). `None` when the stroke painted nothing.
    pub fn finish(self) -> Option<Rc<UndoTilePatch>> {
        if self.patch.tiles.is_empty() {
            None
        } else {
            Some(Rc::new(self.patch))
        }
    }

    /// A shared handle to what has been captured so far (for tests/telemetry).
    pub fn patch(&self) -> &UndoTilePatch {
        &self.patch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::{Image, Rgba, Surface};

    #[test]
    fn capture_saves_only_touched_tiles_before_paint() {
        let mut canvas = Image::new(300, 300, Rgba::TRANSPARENT);
        canvas.set_pixel(10, 10, Rgba::rgb(1.0, 0.0, 0.0));
        let mut rec = PaintRecorder::new();
        // Capture the tile at (0,0) before painting.
        rec.capture(&canvas, Rect::new([0, 0], [20, 20]));
        assert_eq!(rec.patch().tile_count(), 1);
        // Now paint over that pixel (stroke writes).
        canvas.set_pixel(10, 10, Rgba::rgb(0.0, 0.0, 1.0));
        let patch = rec.finish().unwrap();
        // Restoring the patch brings the original red back.
        patch.restore_into(&mut canvas);
        assert_eq!(canvas.get(10, 10), Rgba::rgb(1.0, 0.0, 0.0));
    }

    #[test]
    fn capture_is_idempotent_per_tile() {
        let canvas = Image::new(256, 256, Rgba::TRANSPARENT);
        let mut rec = PaintRecorder::new();
        rec.capture(&canvas, Rect::new([0, 0], [10, 10]));
        rec.capture(&canvas, Rect::new([5, 5], [50, 50])); // same tile
        assert_eq!(rec.patch().tile_count(), 1);
        rec.capture(&canvas, Rect::new([130, 130], [140, 140])); // new tile
        assert_eq!(rec.patch().tile_count(), 2);
    }

    #[test]
    fn only_touched_tiles_are_restored_leaving_others_intact() {
        let mut canvas = Image::new(300, 300, Rgba::TRANSPARENT);
        canvas.set_pixel(5, 5, Rgba::rgb(0.0, 1.0, 0.0)); // tile (0,0)
        canvas.set_pixel(200, 200, Rgba::rgb(0.0, 0.0, 1.0)); // tile (1,1)
        let mut rec = PaintRecorder::new();
        // Only touch tile (0,0).
        rec.capture(&canvas, Rect::new([0, 0], [20, 20]));
        canvas.set_pixel(5, 5, Rgba::rgb(1.0, 0.0, 0.0)); // repaint
                                                          // Touch tile (1,1) too and repaint it, but do NOT capture → restore must
                                                          // not touch it.
        canvas.set_pixel(200, 200, Rgba::rgb(1.0, 1.0, 0.0));
        let patch = rec.finish().unwrap();
        patch.restore_into(&mut canvas);
        assert_eq!(
            canvas.get(5, 5),
            Rgba::rgb(0.0, 1.0, 0.0),
            "tile (0,0) restored"
        );
        assert_eq!(
            canvas.get(200, 200),
            Rgba::rgb(1.0, 1.0, 0.0),
            "tile (1,1) left as-is (not captured)"
        );
    }

    #[test]
    fn empty_capture_finishes_to_none() {
        let canvas = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut rec = PaintRecorder::new();
        rec.capture(&canvas, Rect::new([100, 100], [120, 120])); // clamped empty
        assert!(rec.finish().is_none());
    }
}
