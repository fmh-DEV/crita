//! Live-stroke replay on the `Image` canvas (ADR-0028).
//!
//! Shares its initial `Arc<TilePatch>` baseline with its `History` entry (zero
//! pixel duplication) plus `extra_before` pristine tiles for any extra tiles
//! reached when re-rendering with larger parameters. Re-render restores only
//! those touched tiles to their clean pre-stroke state and replays with the
//! caller-supplied `PaintOp` on `Image` (fast native surface).

use std::collections::BTreeMap;
use std::sync::Arc;

use crita_brush_engine::{
    Image, PaintOp, PixelBrush, PixelBrushParams, Stabilization, StrokeSample, StrokeSession,
};

use crate::tile_patch::{Rect, Tile, TileCapture, TilePatch};
use crate::LayerId;

/// The last finished stroke kept editable on the canvas (live preview).
#[derive(Clone, Debug)]
pub struct LiveStroke {
    pub patch: Arc<TilePatch>,
    extra_before: BTreeMap<usize, Option<Tile>>,
    pub points: Vec<StrokeSample>,
    pub history_id: u64,
    /// Layer this stroke painted on (redo/undo/rerender target this layer).
    pub layer_id: LayerId,
}

impl LiveStroke {
    pub fn new(patch: Arc<TilePatch>, points: Vec<StrokeSample>) -> Self {
        Self {
            patch,
            extra_before: BTreeMap::new(),
            points,
            history_id: 0,
            layer_id: LayerId(0),
        }
    }

    pub fn with_history_id(mut self, id: u64) -> Self {
        self.history_id = id;
        self
    }

    pub fn with_layer_id(mut self, layer_id: LayerId) -> Self {
        self.layer_id = layer_id;
        self
    }

    pub fn rerender(
        &mut self,
        canvas: &mut Image,
        brush: PixelBrushParams,
        reach_px: f32,
    ) -> Arc<TilePatch> {
        let op = Box::new(PixelBrush::new(brush.clone()));
        self.rerender_with_op(canvas, op, brush.stabilization.clone(), reach_px)
    }

    /// Restores pristine baseline tiles and replays `points` on `canvas` with
    /// `op` and `smoothing`, returning the updated shared `TilePatch` whose
    /// `before` covers the union of all tiles ever reached and whose `after`
    /// matches that exact key set.
    pub fn rerender_with_op(
        &mut self,
        canvas: &mut Image,
        op: Box<dyn PaintOp>,
        smoothing: Stabilization,
        reach_px: f32,
    ) -> Arc<TilePatch> {
        self.patch.restore_before(canvas);
        // Restore extra_before pristine tiles directly.
        for (&k, tile) in &self.extra_before {
            write_single_tile(canvas, k, tile.as_ref());
        }

        // Capture clean originals of any tiles within the conservative reach
        // before painting (canvas is already clean at this point).
        let reach = reach_px.max(2.0).ceil() as i32;
        if let Some(path) = path_bounds(&self.points) {
            let want = Rect::new(
                [path.min[0] - reach, path.min[1] - reach],
                [path.max[0] + reach, path.max[1] + reach],
            );
            let mut rec = TileCapture::new();
            rec.capture(canvas, want);
            for (k, tile) in rec.into_before_entries() {
                self.extra_before.entry(k).or_insert(tile);
            }
        }

        let mut session = StrokeSession::new(op, smoothing);
        for &point in &self.points {
            session.point(canvas, point);
        }
        session.finish(canvas);

        // Build merged before entries for the shared patch (before + extra).
        let mut merged: BTreeMap<usize, Option<Tile>> = BTreeMap::new();
        let base_entries = self.patch.before_entries_list();
        for (k, t) in base_entries {
            merged.insert(k, t);
        }
        for (&k, t) in &self.extra_before {
            merged.entry(k).or_insert_with(|| t.clone());
        }
        let entries: Vec<(usize, Option<Tile>)> = merged.into_iter().collect();
        Arc::new(TilePatch::from_before_entries(canvas, &entries))
    }
}

fn write_single_tile(img: &mut Image, key: usize, tile: Option<&Tile>) {
    match tile {
        Some(t) => t.write_to(img),
        None => Tile::write_transparent_at(img, key),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolState;
    use crita_brush_engine::{PenSample, Rgba, Stabilization};

    fn ss(x: f32, y: f32, t: f64) -> StrokeSample {
        StrokeSample::new(PenSample::mouse(x, y), 0.0, t)
    }

    fn brush(size: f32, color: Rgba) -> PixelBrushParams {
        let mut st = ToolState::default();
        st.brush.size = size;
        st.foreground = color;
        st.brush.stabilization = Stabilization::off();
        st.physical_brush_params(1.0)
    }

    #[test]
    fn rerender_and_shrink_match_fresh_render_pixel_exactly() {
        let mut canvas = Image::new(256, 256, Rgba::TRANSPARENT);
        let points = vec![ss(120.0, 120.0, 0.0), ss(124.0, 120.0, 16.0)];
        let mut rec = TileCapture::new();
        rec.capture(&canvas, Rect::new([100, 100], [150, 150]));
        let mut first_op = crate::ToolState {
            brush: brush(16.0, Rgba::rgb(1.0, 0.0, 0.0)),
            ..ToolState::default()
        }
        .build_paint_op(1.0);
        for p in &points {
            first_op.line_to(&mut canvas, &p.pen);
        }
        let initial = rec.finish_patch(&canvas).unwrap();
        let mut live = LiveStroke::new(initial, points);

        live.rerender(&mut canvas, brush(80.0, Rgba::rgb(1.0, 0.0, 0.0)), 120.0);
        let after = live.rerender(&mut canvas, brush(16.0, Rgba::rgb(1.0, 0.0, 0.0)), 120.0);

        let mut reference = Image::new(256, 256, Rgba::TRANSPARENT);
        crita_brush_engine::StrokeCommand {
            points: vec![ss(120.0, 120.0, 0.0), ss(124.0, 120.0, 16.0)],
            brush: brush(16.0, Rgba::rgb(1.0, 0.0, 0.0)),
        }
        .play_from_brush(&mut reference);
        assert_eq!(
            canvas.data, reference.data,
            "shrink must restore outer pixels exactly"
        );
        assert!(after.bounds().min[0] <= 100);
    }
}
