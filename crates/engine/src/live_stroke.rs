//! Live-stroke replay: the last finished stroke kept editable (ADR-0028).
//!
//! Holds the pristine pre-stroke tiles of every grid slot reached so far
//! (`before_map`), the recorded input points and `history_id` of its `Paint`
//! entry in `History`. Re-rendering restores those tiles onto the `TileStore`,
//! replays the points with the caller-supplied `PaintOp` under a store write
//! capture window, and returns a fresh `TilePatch` with the exact same merged
//! key set on both `before` and `after` sides. No brush-radius or Scatter
//! estimation is involved.

use std::collections::BTreeMap;
use std::sync::Arc;

use crita_brush_engine::{
    PaintOp, PixelBrush, PixelBrushParams, Stabilization, StrokeSample, StrokeSession,
};

use crate::tile_store::{Tile, TilePatch, TileStore};

/// The last finished stroke kept editable on the canvas (live preview).
#[derive(Clone, Debug)]
pub struct LiveStroke {
    before_map: BTreeMap<usize, Option<Arc<Tile>>>,
    pub points: Vec<StrokeSample>,
    pub history_id: u64,
}

impl LiveStroke {
    /// Builds from the `TilePatch` of the stroke's initial capture window.
    pub fn new(initial: &TilePatch, points: Vec<StrokeSample>) -> Self {
        Self {
            before_map: initial
                .before_entries()
                .map(|(k, t)| (k, t.clone()))
                .collect(),
            points,
            history_id: 0,
        }
    }

    pub fn with_history_id(mut self, id: u64) -> Self {
        self.history_id = id;
        self
    }

    /// Re-renders with a fresh Pixel Brush op built from `brush`.
    pub fn rerender(&mut self, store: &mut TileStore, brush: PixelBrushParams) -> TilePatch {
        let op = Box::new(PixelBrush::new(brush.clone()));
        self.rerender_with_op(store, op, brush.stabilization.clone())
    }

    /// Restores the pristine baseline tiles to `store` and replays `points`
    /// with `op` + `smoothing` inside a write-capture window, returning the
    /// updated `TilePatch` covering the union of all keys ever touched.
    pub fn rerender_with_op(
        &mut self,
        store: &mut TileStore,
        op: Box<dyn PaintOp>,
        smoothing: Stabilization,
    ) -> TilePatch {
        store.restore_map_to(&self.before_map);
        store.begin_capture();
        let mut session = StrokeSession::new(op, smoothing);
        for &point in &self.points {
            session.point(store, point);
        }
        session.finish(store);
        let live_captured = store.end_capture_patch();

        // Merge pristine before entries for newly reached keys (store was
        // restored to clean baseline above, so these are pristine values).
        if let Some(cap) = live_captured {
            for (k, orig) in cap.before_entries() {
                self.before_map.entry(k).or_insert_with(|| orig.clone());
            }
        }
        store.patch_with_before_map(&self.before_map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolState;
    use crita_brush_engine::{Image, PenSample, Rgba, Stabilization, StrokeCommand};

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

    fn is_white(px: Rgba) -> bool {
        px.r > 0.97 && px.g > 0.97 && px.b > 0.97
    }

    #[test]
    fn rerender_changes_color_without_residual() {
        let mut store = TileStore::new(128, 128);
        let points = vec![
            ss(60.0, 64.0, 0.0),
            ss(64.0, 64.0, 16.0),
            ss(68.0, 64.0, 32.0),
        ];
        store.begin_capture();
        let mut op = ToolState {
            brush: brush(16.0, Rgba::rgb(1.0, 0.0, 0.0)),
            ..ToolState::default()
        }
        .build_paint_op(1.0);
        for p in &points {
            op.line_to(&mut store, &p.pen);
        }
        let initial = store.end_capture_patch().unwrap();
        let mut live = LiveStroke::new(&initial, points);

        live.rerender(&mut store, brush(16.0, Rgba::rgb(0.0, 0.0, 1.0)));
        let blue = store.get(64, 64);
        assert!(
            blue.b > 0.6 && blue.r < 0.3,
            "blue without purple residual: {blue:?}"
        );
        assert_eq!(store.get(8, 8), Rgba::TRANSPARENT);
    }

    #[test]
    fn grow_shrink_matches_fresh_render_on_image_exactly() {
        let mut store = TileStore::new(160, 80);
        let points: Vec<StrokeSample> = (0..=8)
            .map(|i| ss(20.0 + i as f32 * 8.0, 40.0, i as f64 * 16.0))
            .collect();
        let small = brush(10.0, Rgba::rgb(1.0, 0.0, 0.0));
        let big = brush(48.0, Rgba::rgb(1.0, 0.0, 0.0));

        store.begin_capture();
        let mut first_op = ToolState {
            brush: small.clone(),
            ..ToolState::default()
        }
        .build_paint_op(1.0);
        for p in &points {
            first_op.line_to(&mut store, &p.pen);
        }
        let initial = store.end_capture_patch().unwrap();
        let mut live = LiveStroke::new(&initial, points.clone());

        live.rerender(&mut store, big);
        live.rerender(&mut store, small.clone());

        let mut reference = Image::new(160, 80, Rgba::TRANSPARENT);
        StrokeCommand {
            points: points.clone(),
            brush: small,
        }
        .play_from_brush(&mut reference);
        let mut out = Image::new(160, 80, Rgba::TRANSPARENT);
        store.sync_full_into(&mut out);
        assert_eq!(
            out.data, reference.data,
            "grow/shrink must leave zero residual pixels"
        );

        assert!(!is_white(store.get(20, 40)));
    }

    #[test]
    fn empty_points_replay_restores_clean_baseline_without_panic() {
        let mut store = TileStore::new(64, 64);
        store.set_pixel(10, 10, Rgba::rgb(0.3, 0.6, 0.9));
        store.begin_capture();
        store.set_pixel(20, 20, Rgba::WHITE);
        let initial = store.end_capture_patch().unwrap();
        let mut live = LiveStroke::new(&initial, Vec::new());
        store.set_pixel(40, 40, Rgba::BLACK);
        let patch = live.rerender(&mut store, brush(20.0, Rgba::BLACK));
        assert_eq!(store.get(10, 10), Rgba::rgb(0.3, 0.6, 0.9));
        assert_eq!(store.get(40, 40), Rgba::TRANSPARENT);
        assert!(patch.touched_tile_count() >= 1);
    }
}
