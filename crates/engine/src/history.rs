//! Undo/redo journal for DOCUMENT edits (`History`, ADR-0028 §3).
//!
//! Holds ONLY document mutations (paint strokes in S1; layer tree edits in
//! S2). Brush/tool slider changes (`SetBrush`) are tool state and NEVER enter
//! document Ctrl/Cmd+Z — matching Krita/CSP/Procreate UX.
//!
//! Paint undo/redo installs before/after `Arc<TilePatch>` snapshots directly
//! into `TileStore` — it NEVER replays a stroke, so redo is exact even for
//! non-commutative engines like ColorSmudge.

use std::sync::Arc;

use crate::tile_store::{Rect, TilePatch, TileStore};

/// Maximum retained undo steps.
pub const DEFAULT_HISTORY_CAP: usize = 100;

#[derive(Clone, Debug)]
struct PaintEntry {
    id: u64,
    patch: Arc<TilePatch>,
    /// Cumulative display rect touched by this stroke and its live re-renders.
    bounds: Rect,
}

/// A single undo/redo stack with a cursor:
/// `entries[..cursor]` are applied, `entries[cursor..]` are available to redo.
#[derive(Debug)]
pub struct History {
    entries: Vec<PaintEntry>,
    cursor: usize,
    next_id: u64,
    max: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::with_cap(DEFAULT_HISTORY_CAP)
    }
}

impl History {
    pub fn with_cap(max: usize) -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
            next_id: 1,
            max: max.max(1),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor < self.entries.len()
    }

    /// Number of currently applied document edits (UI stats / assertions).
    pub fn applied_len(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.cursor = 0;
    }

    fn trim_front(&mut self) {
        while self.entries.len() > self.max {
            self.entries.remove(0);
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    /// Records a completed document pixel edit's tile patch. Cuts any redo
    /// branch after `cursor` and returns `Some(entry_id)`, or `None` without
    /// pushing when the patch touched nothing.
    pub fn record_paint(&mut self, patch: TilePatch) -> Option<u64> {
        if patch.is_empty() {
            return None;
        }
        let bounds = patch.bounds();
        self.entries.truncate(self.cursor);
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(PaintEntry {
            id,
            patch: Arc::new(patch),
            bounds,
        });
        self.cursor = self.entries.len();
        self.trim_front();
        Some(id)
    }

    /// Updates the `Paint` entry `id`'s patch IN PLACE (live preview re-render
    /// — never pushes a history entry). Only accepted when cursor is at top
    /// (`!can_redo()`); `bounds` accumulates so undo refreshes every pixel any
    /// live render touched.
    pub fn update_paint(&mut self, id: u64, patch: TilePatch) -> bool {
        if self.can_redo() {
            return false;
        }
        let Some(entry) = self
            .entries
            .iter_mut()
            .take(self.cursor)
            .find(|e| e.id == id)
        else {
            return false;
        };
        entry.bounds = entry.bounds.union(patch.bounds());
        entry.patch = Arc::new(patch);
        true
    }

    /// Undoes the last applied document edit into `store`; returns the display
    /// rect the caller must sync from `TileStore` and mark damaged.
    pub fn undo(&mut self, store: &mut TileStore) -> Option<Rect> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        let e = &self.entries[self.cursor];
        e.patch.restore_before(store);
        Some(e.bounds)
    }

    /// Redoes the next undone document edit by installing its `after` pixels.
    pub fn redo(&mut self, store: &mut TileStore) -> Option<Rect> {
        if self.cursor >= self.entries.len() {
            return None;
        }
        let e = &self.entries[self.cursor];
        e.patch.restore_after(store);
        self.cursor += 1;
        Some(e.bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::{ColorSmudgeParams, PenSample, Rgba};

    fn read_all(store: &TileStore) -> Vec<Rgba> {
        let (w, h) = (store.width(), store.height());
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| store.get(x, y))
            .collect()
    }

    fn assert_same_pixels(expected: &[Rgba], actual: &[Rgba]) {
        assert_eq!(expected.len(), actual.len());
        let diffs = expected.iter().zip(actual).filter(|(a, b)| a != b).count();
        assert_eq!(diffs, 0, "mismatching pixel count: {diffs}");
    }

    fn smudge_stroke(store: &mut TileStore, hist: &mut History, pts: &[(f32, f32)], color: Rgba) {
        let mut tool = crate::ToolState {
            engine_id: "colorsmudge".to_owned(),
            foreground: color,
            colorsmudge: Some(ColorSmudgeParams {
                krita_engine: true,
                color_rate: 0.9,
                smudge_rate: 0.6,
                ..ColorSmudgeParams::default()
            }),
            ..crate::ToolState::default()
        };
        tool.brush.size = 30.0;
        tool.brush.spacing = 0.05;
        store.begin_capture();
        let mut op = tool.build_paint_op(1.0);
        for &(x, y) in pts {
            op.line_to(store, &PenSample::mouse(x, y));
        }
        let patch = store.end_capture_patch().unwrap();
        hist.record_paint(patch);
    }

    #[test]
    fn colorsmudge_undo_redo_is_pixel_exact_without_replay() {
        let mut store = TileStore::new(300, 200);
        for y in 60..=140 {
            for x in 20..=120 {
                store.set_pixel(x, y, Rgba::rgb(1.0, 0.9, 0.0));
            }
        }
        let mut hist = History::default();
        let pristine = read_all(&store);

        smudge_stroke(
            &mut store,
            &mut hist,
            &[(40.0, 100.0), (90.0, 100.0), (140.0, 100.0)],
            Rgba::rgb(0.1, 0.2, 1.0),
        );
        let after_one = read_all(&store);
        smudge_stroke(
            &mut store,
            &mut hist,
            &[(140.0, 100.0), (190.0, 100.0), (240.0, 100.0)],
            Rgba::rgb(1.0, 0.0, 0.0),
        );
        let after_two = read_all(&store);
        assert_ne!(after_two, after_one);

        assert!(hist.undo(&mut store).is_some());
        assert_same_pixels(&after_one, &read_all(&store));
        assert!(hist.undo(&mut store).is_some());
        assert_same_pixels(&pristine, &read_all(&store));
        assert!(!hist.can_undo());

        assert!(hist.redo(&mut store).is_some());
        assert!(hist.redo(&mut store).is_some());
        assert_same_pixels(&after_two, &read_all(&store));
        assert!(hist.redo(&mut store).is_none());
    }

    #[test]
    fn undo_then_new_paint_cuts_redo_and_cap_trims() {
        let mut store = TileStore::new(64, 64);
        let mut hist = History::with_cap(2);
        for x in [10, 20, 30] {
            store.begin_capture();
            store.set_pixel(x, 10, Rgba::BLACK);
            hist.record_paint(store.end_capture_patch().unwrap());
        }
        assert_eq!(hist.applied_len(), 2, "cap 2 trims oldest");
        assert!(hist.undo(&mut store).is_some());
        assert!(hist.can_redo());
        store.begin_capture();
        store.set_pixel(50, 50, Rgba::WHITE);
        hist.record_paint(store.end_capture_patch().unwrap());
        assert!(!hist.can_redo(), "new branch cuts redo");
    }

    #[test]
    fn live_update_paint_never_pushes_and_undo_restores_pre_stroke() {
        use crate::LiveStroke;
        use crita_brush_engine::{PenSample, PixelBrushParams, StrokeSample};

        let mut store = TileStore::new(300, 64);
        let tool = crate::ToolState {
            brush: PixelBrushParams {
                size: 12.0,
                stabilization: crita_brush_engine::Stabilization::off(),
                ..PixelBrushParams::default()
            },
            ..crate::ToolState::default()
        };
        let points = vec![
            StrokeSample::new(PenSample::mouse(20.0, 32.0), 0.0, 0.0),
            StrokeSample::new(PenSample::mouse(60.0, 32.0), 0.0, 16.0),
        ];
        store.begin_capture();
        let mut op = tool.build_paint_op(1.0);
        for p in &points {
            op.line_to(&mut store, &p.pen);
        }
        let initial = store.end_capture_patch().unwrap();
        let mut hist = History::default();
        let id = hist.record_paint(initial.clone()).unwrap();
        let mut live = LiveStroke::new(&initial, points).with_history_id(id);

        let mut bigger_tool = tool.clone();
        bigger_tool.brush.size = 60.0;
        let after_patch = live.rerender_with_op(
            &mut store,
            bigger_tool.build_paint_op(1.0),
            bigger_tool.physical_smoothing(1.0),
        );
        assert!(hist.update_paint(id, after_patch.clone()));
        assert_eq!(
            hist.applied_len(),
            1,
            "live update never pushes a new entry"
        );

        hist.undo(&mut store);
        assert!(hist.can_redo(), "undo leaves redo available");
        assert!(
            !hist.update_paint(id, after_patch),
            "rejected while cursor below top"
        );
        assert_eq!(store.get(20, 32), Rgba::TRANSPARENT);
        assert_eq!(store.get(200, 32), Rgba::TRANSPARENT);
    }
}
