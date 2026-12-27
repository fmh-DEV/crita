//! Undo/redo journal for DOCUMENT edits (`History`, ADR-0028 §3).
//!
//! Holds ONLY document mutations (paint strokes in S1; layer tree edits in
//! S2). Brush/tool slider changes (`SetBrush`) are tool state and NEVER enter
//! document Ctrl/Cmd+Z — matching Krita/CSP/Procreate UX.
//!
//! Paint undo/redo installs before/after tile pixels from a shared
//! `Arc<TilePatch>` directly onto the `Image` canvas (line-by-line slice
//! copies of touched tiles only) — it NEVER replays a stroke, so redo is exact
//! even for non-commutative engines like ColorSmudge.

use std::sync::Arc;

use crita_brush_engine::Image;

use crate::tile_patch::{Rect, TilePatch};

/// Maximum retained undo steps (each patch stores only touched tiles' pixels).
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
pub struct History {
    entries: Vec<PaintEntry>,
    cursor: usize,
    next_id: u64,
    max: usize,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("entries", &self.entries.len())
            .field("cursor", &self.cursor)
            .finish()
    }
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

    /// Records a completed document pixel edit. Cuts any redo branch after
    /// `cursor` and returns `Some(entry_id)`, or `None` when empty.
    pub fn record_paint(&mut self, patch: Arc<TilePatch>) -> Option<u64> {
        if patch.is_empty() {
            return None;
        }
        let bounds = patch.bounds();
        self.entries.truncate(self.cursor);
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(PaintEntry { id, patch, bounds });
        self.cursor = self.entries.len();
        self.trim_front();
        Some(id)
    }

    /// Updates the entry `id`'s patch IN PLACE (live preview — never pushes a
    /// new history entry). Only accepted with cursor at top (`!can_redo()`).
    pub fn update_paint(&mut self, id: u64, patch: Arc<TilePatch>) -> bool {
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
        entry.patch = patch;
        true
    }

    /// Undoes the last applied document edit into `canvas` (which IS the
    /// display image) and returns the dirty rect to mark for upload.
    pub fn undo(&mut self, canvas: &mut Image) -> Option<Rect> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        let e = &self.entries[self.cursor];
        e.patch.restore_before(canvas);
        Some(e.bounds)
    }

    pub fn redo(&mut self, canvas: &mut Image) -> Option<Rect> {
        if self.cursor >= self.entries.len() {
            return None;
        }
        let e = &self.entries[self.cursor];
        e.patch.restore_after(canvas);
        self.cursor += 1;
        Some(e.bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile_patch::TileCapture;
    use crita_brush_engine::PaintOp;
    use crita_brush_engine::{
        ColorSmudgeParams, PenSample, PixelBrush, PixelBrushParams, Rgba, Surface,
    };

    fn smudge_stroke(canvas: &mut Image, hist: &mut History, pts: &[(f32, f32)], color: Rgba) {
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
        let mut rec = TileCapture::new();
        rec.capture(
            canvas,
            Rect::new([0, 0], [canvas.width as i32 - 1, canvas.height as i32 - 1]),
        );
        let mut op = tool.build_paint_op(1.0);
        for &(x, y) in pts {
            op.line_to(canvas, &PenSample::mouse(x, y));
        }
        hist.record_paint(rec.finish_patch(canvas).unwrap());
    }

    #[test]
    fn colorsmudge_undo_redo_is_pixel_exact_without_replay() {
        let mut canvas = Image::new(300, 200, Rgba::TRANSPARENT);
        for y in 60..=140 {
            for x in 20..=120 {
                canvas.set_pixel(x, y, Rgba::rgb(1.0, 0.9, 0.0));
            }
        }
        let pristine = canvas.data.clone();
        let mut hist = History::default();

        smudge_stroke(
            &mut canvas,
            &mut hist,
            &[(40.0, 100.0), (90.0, 100.0), (140.0, 100.0)],
            Rgba::rgb(0.1, 0.2, 1.0),
        );
        let after_one = canvas.data.clone();
        smudge_stroke(
            &mut canvas,
            &mut hist,
            &[(140.0, 100.0), (190.0, 100.0), (240.0, 100.0)],
            Rgba::rgb(1.0, 0.0, 0.0),
        );
        let after_two = canvas.data.clone();
        assert_ne!(after_two, after_one);

        assert!(hist.undo(&mut canvas).is_some());
        assert_eq!(canvas.data, after_one);
        assert!(hist.undo(&mut canvas).is_some());
        assert_eq!(canvas.data, pristine);
        assert!(hist.redo(&mut canvas).is_some());
        assert!(hist.redo(&mut canvas).is_some());
        assert_eq!(canvas.data, after_two);
    }

    #[test]
    fn high_scatter_undo_leaves_no_scattered_dabs() {
        let mut canvas = Image::new(600, 600, Rgba::TRANSPARENT);
        let pristine = canvas.data.clone();
        let mut p = PixelBrushParams {
            size: 24.0,
            spacing: 0.2,
            ..PixelBrushParams::default()
        };
        p.stabilization = crate::Stabilization::off();
        p.scatter_option.is_checked = true;
        p.scatter_option.strength = 3.0;
        p.scatter_option.strength_max = 3.0;
        p.scatter_x = true;
        p.scatter_y = true;

        let mut hist = History::default();
        let mut cap = TileCapture::new();
        // Simulate what CritaApp does with max_scatter_reach_px in dirty_radius.
        let reach = p.size * 0.5 + crate::max_scatter_reach_px(&p) + 4.0;
        cap.capture(
            &canvas,
            Rect::new(
                [300 - reach as i32, 300 - reach as i32],
                [300 + reach as i32, 300 + reach as i32],
            ),
        );
        let mut brush = PixelBrush::new(p);
        for i in 0..25 {
            brush.line_to(
                &mut canvas,
                &PenSample::mouse(280.0 + i as f32 * 2.0, 300.0),
            );
        }
        let patch = cap.finish_patch(&canvas).unwrap();
        hist.record_paint(patch);
        assert_ne!(canvas.data, pristine, "scatter painted");

        hist.undo(&mut canvas);
        let diffs = canvas
            .data
            .iter()
            .zip(&pristine)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(
            diffs, 0,
            "undo must leave zero scattered dabs ({diffs} differ)"
        );
    }

    #[test]
    fn undo_then_new_cuts_redo_and_cap_trims() {
        let mut canvas = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut hist = History::with_cap(2);
        for x in [10usize, 20, 30] {
            let mut cap = TileCapture::new();
            cap.capture(&canvas, Rect::new([x as i32 - 2, 8], [x as i32 + 2, 12]));
            canvas.set_pixel(x, 10, Rgba::BLACK);
            hist.record_paint(cap.finish_patch(&canvas).unwrap());
        }
        assert_eq!(hist.applied_len(), 2);
        hist.undo(&mut canvas);
        assert!(hist.can_redo());
        let mut cap = TileCapture::new();
        cap.capture(&canvas, Rect::new([48, 48], [52, 52]));
        canvas.set_pixel(50, 50, Rgba::WHITE);
        hist.record_paint(cap.finish_patch(&canvas).unwrap());
        assert!(!hist.can_redo());
    }
}
