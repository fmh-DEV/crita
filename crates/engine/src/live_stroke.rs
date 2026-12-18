//! Live-stroke replay: the last finished stroke kept editable.
//!
//! The last stroke is stored as the original **tiles** it touched (an
//! [`UndoTilePatch`], shared via `Rc` with the undo stack — no full-buffer copy)
//! plus the recorded input points and the dirty bounds of the last render.
//! Re-rendering restores only those original tiles, replays the points with the
//! CURRENT brush, and — if the (possibly larger) brush now reaches tiles not in
//! the base patch — captures those tiles' clean originals into `extra` first, so
//! a later smaller-size re-render still restores them correctly. Deterministic,
//! and the same path as undo/`paint.stroke`. The UI decides *when* to re-render
//! (checkbox + colour change) and re-uploads only the returned union rect.

use std::rc::Rc;

use crita_brush_engine::{Image, PixelBrushParams, StrokeCommand, StrokeSample};

use crate::tile_patch::{Rect, UndoTilePatch};

/// The last finished stroke kept editable on the canvas (live preview).
#[derive(Clone, Debug)]
pub struct LiveStroke {
    /// Pre-stroke originals of the tiles this stroke touches. Shared with the
    /// `undo_stack` entry via `Rc` (one copy, not two).
    pub patch: Rc<UndoTilePatch>,
    pub points: Vec<StrokeSample>,
    /// Extra clean originals captured when a re-render (with a larger brush)
    /// reached tiles beyond `patch`; kept so a later re-render restores them.
    extra: UndoTilePatch,
    /// The pixel rect the last render actually dirtied (for a tight re-upload).
    pub dirty_bounds: Rect,
}

impl LiveStroke {
    pub fn new(patch: Rc<UndoTilePatch>, points: Vec<StrokeSample>, dirty_bounds: Rect) -> Self {
        LiveStroke {
            patch,
            points,
            extra: UndoTilePatch::default(),
            dirty_bounds,
        }
    }

    /// Re-renders the stroke onto `canvas` with `brush`. Returns the union pixel
    /// rect that changed (the caller uploads only that).
    ///
    /// Order matters: restore the base originals and any extra originals first
    /// (so the canvas is back to the pre-stroke state), capture any *new* tiles
    /// the replay will reach (before painting them), then replay. New tiles are
    /// captured **after** the full restore, so they hold the clean original, not
    /// a previous render's ink.
    pub fn rerender(&mut self, canvas: &mut Image, brush: PixelBrushParams) -> Rect {
        // 1. Restore the pre-stroke canvas (both the base patch and any tiles a
        //    previous, larger re-render had to capture).
        self.patch.restore_into(canvas);
        self.extra.restore_into(canvas);

        // 2. Capture tiles the replay can reach that we do not back up yet,
        //    NOW (canvas is clean), so they hold the pristine original.
        let reach = (brush.size.max(1.0) * 0.5 + 2.0).ceil() as i32;
        if let Some(path) = path_bounds(&self.points) {
            let want = Rect::new(
                [path.min[0] - reach, path.min[1] - reach],
                [path.max[0] + reach, path.max[1] + reach],
            );
            let mut to_capture = UndoTilePatch::default();
            to_capture.capture(canvas, want);
            self.extra.absorb(&to_capture);
        }

        // 3. Replay the recorded path with the current brush.
        let command = StrokeCommand {
            points: self.points.clone(),
            brush,
        };
        command.play_from_brush(canvas);

        // 4. The dirty bounds: the path bounds expanded by the brush reach.
        let dirty = match path_bounds(&self.points) {
            Some(p) => Rect::new(
                [p.min[0] - reach, p.min[1] - reach],
                [p.max[0] + reach, p.max[1] + reach],
            )
            .clamp_to(canvas.width as i32, canvas.height as i32),
            None => self.dirty_bounds,
        };
        self.dirty_bounds = self.dirty_bounds.union(dirty);
        self.dirty_bounds
    }

    /// Total tiles this live stroke has captured (base + extra).
    pub fn tile_count(&self) -> usize {
        self.patch.tile_count() + self.extra.tile_count()
    }
}

/// Pixel bounds of the recorded points (empty when no points).
fn path_bounds(points: &[StrokeSample]) -> Option<Rect> {
    let first = points.first()?;
    let (x, y) = (first.pen.pos.0, first.pen.pos.1);
    let mut min = [x.floor() as i32, y.floor() as i32];
    let mut max = [x.ceil() as i32, y.ceil() as i32];
    for s in points.iter().skip(1) {
        let (x, y) = (s.pen.pos.0, s.pen.pos.1);
        min[0] = min[0].min(x.floor() as i32);
        min[1] = min[1].min(y.floor() as i32);
        max[0] = max[0].max(x.ceil() as i32);
        max[1] = max[1].max(y.ceil() as i32);
    }
    Some(Rect::new(min, max))
}
