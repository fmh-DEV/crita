//! Undo/redo journal for DOCUMENT edits (`History`, ADR-0028 §3).
//!
//! Holds ONLY document mutations: paint `TilePatch` entries bound to their
//! `LayerId` (S2) and reversible `LayerTreeEdit` entries. Brush/tool slider
//! changes (`SetBrush`) are tool state and NEVER enter document Ctrl/Cmd+Z.
//!
//! Paint undo/redo installs `before`/`after` tile pixels from a shared
//! `Arc<TilePatch>` onto the owning layer's `Image` — it NEVER replays a
//! stroke, so redo is exact even for non-commutative engines like ColorSmudge.
//! Bounded by BOTH entry count and retained heap bytes.

use std::sync::Arc;

use crita_brush_engine::Rgba;

use crate::document::{Document, LayerTreeEdit};
use crate::tile_patch::{Rect, TilePatch};
use crate::LayerId;

pub const DEFAULT_HISTORY_CAP: usize = 100;
pub const DEFAULT_HISTORY_MAX_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug)]
struct PaintEntry {
    id: u64,
    layer_id: LayerId,
    patch: Arc<TilePatch>,
    bounds: Rect,
}

enum Entry {
    Paint(PaintEntry),
    Tree { edit: LayerTreeEdit },
}

impl Entry {
    fn bytes(&self) -> usize {
        match self {
            Entry::Paint(e) => e.patch.byte_size(),
            Entry::Tree { edit } => match edit {
                LayerTreeEdit::RemoveLayer { layer, .. } => {
                    layer.image.data.len() * std::mem::size_of::<Rgba>()
                }
                _ => std::mem::size_of::<LayerTreeEdit>(),
            },
        }
    }
}

/// Dirty region after an undo/redo step. `tree_changed` tells the caller to
/// recompose the whole display mirror; otherwise `rect` suffices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryDirty {
    pub rect: Rect,
    pub tree_changed: bool,
}

pub struct History {
    entries: Vec<Entry>,
    cursor: usize,
    next_id: u64,
    max: usize,
    max_bytes: usize,
    bytes: usize,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("entries", &self.entries.len())
            .field("cursor", &self.cursor)
            .field("bytes", &self.bytes)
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
        Self::with_cap_and_bytes(max, DEFAULT_HISTORY_MAX_BYTES)
    }

    pub fn with_cap_and_bytes(max: usize, max_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
            next_id: 1,
            max: max.max(1),
            max_bytes: max_bytes.max(1),
            bytes: 0,
        }
    }

    pub fn retained_bytes(&self) -> usize {
        self.bytes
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
        self.bytes = 0;
    }

    fn trim_front(&mut self) {
        while (self.entries.len() > self.max || self.bytes > self.max_bytes)
            && !self.entries.is_empty()
        {
            let old = self.entries.remove(0);
            self.bytes = self.bytes.saturating_sub(old.bytes());
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    fn cut_redo_branch(&mut self) {
        for e in self.entries.drain(self.cursor..) {
            self.bytes = self.bytes.saturating_sub(e.bytes());
        }
    }

    pub fn record_paint(&mut self, layer_id: LayerId, patch: Arc<TilePatch>) -> Option<u64> {
        if patch.is_empty() {
            return None;
        }
        let bounds = patch.bounds();
        self.cut_redo_branch();
        let id = self.next_id;
        self.next_id += 1;
        self.bytes = self.bytes.saturating_add(patch.byte_size());
        self.entries.push(Entry::Paint(PaintEntry {
            id,
            layer_id,
            patch,
            bounds,
        }));
        self.cursor = self.entries.len();
        self.trim_front();
        Some(id)
    }

    /// Records an already-applied reversible layer tree edit.
    pub fn record_layer_edit(&mut self, edit: LayerTreeEdit) -> u64 {
        self.cut_redo_branch();
        let id = self.next_id;
        self.next_id += 1;
        let eb = match &edit {
            LayerTreeEdit::RemoveLayer { layer, .. } => {
                layer.image.data.len() * std::mem::size_of::<Rgba>()
            }
            _ => std::mem::size_of::<usize>() * 4,
        };
        self.bytes = self.bytes.saturating_add(eb);
        self.entries.push(Entry::Tree { edit });
        self.cursor = self.entries.len();
        self.trim_front();
        id
    }

    pub fn update_paint(&mut self, id: u64, patch: Arc<TilePatch>) -> bool {
        if self.can_redo() {
            return false;
        }
        let found = self
            .entries
            .iter_mut()
            .take(self.cursor)
            .find_map(|e| match e {
                Entry::Paint(pe) if pe.id == id => Some(pe),
                _ => None,
            });
        let Some(entry) = found else {
            return false;
        };
        let old_bytes = entry.patch.byte_size();
        let new_bytes = patch.byte_size();
        self.bytes = self
            .bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        entry.bounds = entry.bounds.union(patch.bounds());
        entry.patch = patch;
        self.trim_front();
        true
    }

    pub fn undo(&mut self, doc: &mut Document) -> Option<HistoryDirty> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        let d = self.apply_entry(self.cursor, false, doc);
        Some(d)
    }

    pub fn redo(&mut self, doc: &mut Document) -> Option<HistoryDirty> {
        if self.cursor >= self.entries.len() {
            return None;
        }
        let d = self.apply_entry(self.cursor, true, doc);
        self.cursor += 1;
        Some(d)
    }

    fn apply_entry(&self, idx: usize, forward: bool, doc: &mut Document) -> HistoryDirty {
        match &self.entries[idx] {
            Entry::Paint(e) => {
                if let Some(layer) = doc.layer_mut(e.layer_id) {
                    if forward {
                        e.patch.restore_after(&mut layer.image);
                    } else {
                        e.patch.restore_before(&mut layer.image);
                    }
                }
                HistoryDirty {
                    rect: e.bounds,
                    tree_changed: false,
                }
            }
            Entry::Tree { edit } => {
                if forward {
                    edit.apply(doc);
                } else {
                    edit.revert(doc);
                }
                HistoryDirty {
                    rect: doc.full_rect(),
                    tree_changed: true,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Layer, LayerBlendMode, LayerMeta};
    use crate::tile_patch::TileCapture;
    use crate::ToolState;
    use crita_brush_engine::{
        ColorSmudgeParams, Image, PaintOp, PenSample, PixelBrush, PixelBrushParams, Surface,
    };

    fn paint_into_doc_layer(
        doc: &mut Document,
        layer_id: LayerId,
        hist: &mut History,
        pts: &[(f32, f32)],
        color: Rgba,
    ) {
        let mut tool = ToolState {
            engine_id: "colorsmudge".to_owned(),
            foreground: color,
            colorsmudge: Some(ColorSmudgeParams {
                krita_engine: true,
                color_rate: 0.9,
                smudge_rate: 0.6,
                ..ColorSmudgeParams::default()
            }),
            ..ToolState::default()
        };
        tool.brush.size = 30.0;
        tool.brush.spacing = 0.05;
        let mut rec = TileCapture::new();
        {
            let img = &doc.layer_mut(layer_id).unwrap().image;
            rec.capture(
                img,
                Rect::new([0, 0], [img.width as i32 - 1, img.height as i32 - 1]),
            );
        }
        let mut op = tool.build_paint_op(1.0);
        {
            let img = &mut doc.layer_mut(layer_id).unwrap().image;
            for &(x, y) in pts {
                op.line_to(img, &PenSample::mouse(x, y));
            }
        }
        let patch = {
            let img = &doc.layer(layer_id).unwrap().image;
            rec.finish_patch(img).unwrap()
        };
        hist.record_paint(layer_id, patch);
    }

    #[test]
    fn colorsmudge_undo_redo_is_pixel_exact_without_replay() {
        let mut doc = Document::new(300, 200, 300);
        let lid = doc.active;
        {
            let img = &mut doc.layer_mut(lid).unwrap().image;
            for y in 60..=140 {
                for x in 20..=120 {
                    img.set_pixel(x, y, Rgba::rgb(1.0, 0.9, 0.0));
                }
            }
        }
        let pristine = doc.layer(lid).unwrap().image.data.clone();
        let mut hist = History::default();

        paint_into_doc_layer(
            &mut doc,
            lid,
            &mut hist,
            &[(40.0, 100.0), (90.0, 100.0), (140.0, 100.0)],
            Rgba::rgb(0.1, 0.2, 1.0),
        );
        let after_one = doc.layer(lid).unwrap().image.data.clone();
        paint_into_doc_layer(
            &mut doc,
            lid,
            &mut hist,
            &[(140.0, 100.0), (190.0, 100.0), (240.0, 100.0)],
            Rgba::rgb(1.0, 0.0, 0.0),
        );
        let after_two = doc.layer(lid).unwrap().image.data.clone();
        assert_ne!(after_two, after_one);

        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layer(lid).unwrap().image.data, after_one);
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layer(lid).unwrap().image.data, pristine);
        assert!(hist.redo(&mut doc).is_some());
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layer(lid).unwrap().image.data, after_two);
    }

    #[test]
    fn stroke_undo_on_layer_b_leaves_layer_a_and_remove_layer_restores_both() {
        let mut doc = Document::new(120, 120, 300);
        let a = doc.active;
        doc.active_layer_mut()
            .image
            .data
            .iter_mut()
            .for_each(|p| *p = Rgba::rgb(0.2, 0.3, 0.4));
        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            id: b,
            name: "B".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: Image::new(120, 120, Rgba::TRANSPARENT),
        });
        doc.active = b;
        let mut hist = History::default();
        paint_into_doc_layer(
            &mut doc,
            b,
            &mut hist,
            &[(20.0, 20.0), (80.0, 80.0)],
            Rgba::rgb(1.0, 0.0, 0.0),
        );
        let b_painted = doc.layer(b).unwrap().image.data.clone();

        // Undo stroke on B (after user conceptually switches active to A).
        doc.active = a;
        hist.undo(&mut doc);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .data
                .iter()
                .filter(|p| p.a > 0.0)
                .count(),
            0
        );
        hist.redo(&mut doc);
        assert_eq!(doc.layer(b).unwrap().image.data, b_painted);

        // Remove B with a tree edit, undo removes nothing on A and restores B pixels.
        let idx = doc.layer_index(b).unwrap();
        let removed = doc.layers.remove(idx);
        let edit = LayerTreeEdit::RemoveLayer {
            layer: removed,
            index: idx,
            prev_active: b,
            next_active: a,
        };
        edit.apply(&mut doc);
        hist.record_layer_edit(edit);
        assert_eq!(doc.layers.len(), 1);
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.active, b);
        assert_eq!(doc.layer(b).unwrap().image.data, b_painted);
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 1);
        // Undo remove once more, then undo the stroke recorded BEFORE remove:
        hist.undo(&mut doc);
        hist.undo(&mut doc);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .data
                .iter()
                .filter(|p| p.a > 0.0)
                .count(),
            0
        );
        assert!(doc
            .layer(a)
            .unwrap()
            .image
            .data
            .iter()
            .all(|p| (p.r - 0.2).abs() < 1e-6));
    }

    #[test]
    fn add_layer_redo_creates_layer_for_paint_redo_to_restore_onto() {
        let mut doc = Document::new(80, 80, 300);
        let first = doc.active;
        let mut hist = History::default();
        let id_b = doc.allocate_layer_id();
        let meta = LayerMeta {
            id: id_b,
            name: "New".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
        };
        let edit = LayerTreeEdit::AddLayer {
            meta,
            index: 1,
            prev_active: first,
        };
        edit.apply(&mut doc);
        hist.record_layer_edit(edit);
        // Paint on B then undo paint then undo AddLayer.
        paint_into_doc_layer(
            &mut doc,
            id_b,
            &mut hist,
            &[(10.0, 40.0), (70.0, 40.0)],
            Rgba::rgb(0.0, 0.0, 1.0),
        );
        let b_after = doc.layer(id_b).unwrap().image.data.clone();
        assert!(hist.undo(&mut doc).is_some());
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 1);
        // Redo AddLayer then redo paint patch restores painted pixels on B.
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 2);
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layer(id_b).unwrap().image.data, b_after);
    }

    #[test]
    fn byte_budget_and_entry_cap_trim_consistently() {
        let mut doc = Document::new(64, 64, 300);
        let lid = doc.active;
        let mk_patch = |x: usize| {
            let mut c = Image::new(64, 64, Rgba::TRANSPARENT);
            let mut cap = TileCapture::new();
            cap.capture(&c, Rect::new([x as i32, 0], [x as i32 + 63, 63]));
            for p in &mut c.data {
                p.a = 1.0;
            }
            cap.finish_patch(&c).unwrap()
        };
        let full_bytes = mk_patch(0).byte_size();
        let mut hist = History::with_cap_and_bytes(10, full_bytes * 2);
        hist.record_paint(lid, mk_patch(0)).unwrap();
        hist.record_paint(lid, mk_patch(0)).unwrap();
        hist.record_paint(lid, mk_patch(0)).unwrap();
        assert_eq!(hist.applied_len(), 2);
        assert!(hist.retained_bytes() <= full_bytes * 2);
        assert!(hist.undo(&mut doc).is_some());
        hist.record_paint(lid, mk_patch(0)).unwrap();
        assert!(!hist.can_redo());
        assert!(hist.retained_bytes() <= full_bytes * 2);
        hist.clear();
        assert_eq!(hist.retained_bytes(), 0);
    }

    #[test]
    fn high_scatter_undo_leaves_no_scattered_dabs() {
        let mut doc = Document::new(600, 600, 300);
        let lid = doc.active;
        let pristine = doc.layer(lid).unwrap().image.data.clone();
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
        let reach = p.size * 0.5 + crate::max_scatter_reach_px(&p) + 4.0;
        cap.capture(
            &doc.layer(lid).unwrap().image,
            Rect::new(
                [300 - reach as i32, 300 - reach as i32],
                [300 + reach as i32, 300 + reach as i32],
            ),
        );
        {
            let img = &mut doc.layer_mut(lid).unwrap().image;
            let mut brush = PixelBrush::new(p);
            for i in 0..25 {
                brush.line_to(img, &PenSample::mouse(280.0 + i as f32 * 2.0, 300.0));
            }
        }
        let patch = cap.finish_patch(&doc.layer(lid).unwrap().image).unwrap();
        hist.record_paint(lid, patch);
        assert_ne!(doc.layer(lid).unwrap().image.data, pristine);
        hist.undo(&mut doc);
        let diffs = doc
            .layer(lid)
            .unwrap()
            .image
            .data
            .iter()
            .zip(&pristine)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(diffs, 0);
    }
}
