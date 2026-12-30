//! Undo/redo journal for DOCUMENT edits (`History`, ADR-0028 §3).
//!
//! Holds ONLY document mutations: paint `TilePatch` entries bound to their
//! `LayerId` (S2) and reversible `LayerTreeEdit` entries. Brush/tool slider
//! changes (`SetBrush`) are tool state and NEVER enter document Ctrl/Cmd+Z.
//!
//! Paint undo/redo installs `before`/`after` tile pixels from a shared
//! `Arc<TilePatch>` onto the owning layer's `SparseImage` — it NEVER replays a
//! stroke, so redo is exact even for non-commutative engines like ColorSmudge.
//! Bounded by entry count AND derived retained bytes (`entries` sum; no
//! separately mutated byte counter that could drift). The newest entry is
//! never evicted by byte pressure so its own Ctrl+Z always survives.

use std::sync::Arc;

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
    /// Bytes retained by this entry right now (derived, never cached).
    fn bytes(&self) -> usize {
        match self {
            Entry::Paint(e) => e.patch.byte_size(),
            Entry::Tree { edit } => match edit {
                LayerTreeEdit::RemoveLayer { layer: Some(l), .. }
                | LayerTreeEdit::DuplicateLayer { layer: Some(l), .. } => {
                    l.image.allocated_bytes() + l.name.len()
                }
                LayerTreeEdit::SetLayerName { before, after, .. } => {
                    before.len() + after.len() + std::mem::size_of::<usize>() * 4
                }
                LayerTreeEdit::MergeDown {
                    target_patch,
                    source,
                    ..
                } => {
                    let mut n = target_patch
                        .as_ref()
                        .map_or(0, TilePatch::byte_size)
                        .saturating_add(std::mem::size_of::<usize>() * 8);
                    if let Some(l) = source {
                        n = n.saturating_add(l.image.allocated_bytes() + l.name.len());
                    }
                    n
                }
                _ => std::mem::size_of::<usize>() * 4,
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
    /// Layer whose raw pixels changed (`Some` for Paint and MergeDown entries,
    /// `None` for metadata-only or pure stack edits).
    pub layer_id: Option<LayerId>,
}

pub struct History {
    entries: Vec<Entry>,
    cursor: usize,
    next_id: u64,
    max: usize,
    max_bytes: usize,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("entries", &self.entries.len())
            .field("cursor", &self.cursor)
            .field("bytes", &self.total_bytes())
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
        }
    }

    pub fn retained_bytes(&self) -> usize {
        self.total_bytes()
    }

    fn total_bytes(&self) -> usize {
        self.entries.iter().map(Entry::bytes).sum()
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
        let mut bytes = self.total_bytes();
        while (self.entries.len() > self.max || bytes > self.max_bytes) && self.entries.len() > 1 {
            let old = self.entries.remove(0);
            bytes = bytes.saturating_sub(old.bytes());
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    fn cut_redo_branch(&mut self) {
        self.entries.truncate(self.cursor);
    }

    pub fn record_paint(&mut self, layer_id: LayerId, patch: Arc<TilePatch>) -> Option<u64> {
        if patch.is_empty() {
            return None;
        }
        let bounds = patch.bounds();
        self.cut_redo_branch();
        let id = self.next_id;
        self.next_id += 1;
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

    /// Records an already-applied reversible layer tree edit. Consecutive
    /// `SetLayerOpacity` edits of the SAME `layer_id` at the stack top merge
    /// into one entry (`before` from first edit, `after` from latest).
    pub fn record_layer_edit(&mut self, edit: LayerTreeEdit) {
        if let LayerTreeEdit::SetLayerOpacity {
            layer_id, after, ..
        } = &edit
        {
            if self.cursor == self.entries.len() {
                let mut merged = false;
                let mut net_zero = false;
                if let Some(Entry::Tree {
                    edit:
                        LayerTreeEdit::SetLayerOpacity {
                            layer_id: last_id,
                            before,
                            after: last_after,
                        },
                }) = self.entries.last_mut()
                {
                    if last_id == layer_id {
                        *last_after = *after;
                        net_zero = (*before - *last_after).abs() <= f32::EPSILON;
                        merged = true;
                    }
                }
                if merged {
                    if net_zero {
                        self.entries.pop();
                        // Keep cursor == entries.len() at stack top after pop.
                        self.cursor = self.entries.len();
                    }
                    return;
                }
            }
        }
        if let LayerTreeEdit::MoveLayer {
            layer_id, to_index, ..
        } = &edit
        {
            if self.cursor == self.entries.len() {
                let mut merged = false;
                let mut net_zero = false;
                if let Some(Entry::Tree {
                    edit:
                        LayerTreeEdit::MoveLayer {
                            layer_id: last_id,
                            from_index,
                            to_index: last_to,
                        },
                }) = self.entries.last_mut()
                {
                    if last_id == layer_id {
                        *last_to = *to_index;
                        net_zero = *from_index == *last_to;
                        merged = true;
                    }
                }
                if merged {
                    if net_zero {
                        self.entries.pop();
                        self.cursor = self.entries.len();
                    }
                    return;
                }
            }
        }
        self.cut_redo_branch();
        self.entries.push(Entry::Tree { edit });
        self.cursor = self.entries.len();
        self.trim_front();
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
        Some(self.apply_entry(self.cursor, false, doc))
    }

    pub fn redo(&mut self, doc: &mut Document) -> Option<HistoryDirty> {
        if self.cursor >= self.entries.len() {
            return None;
        }
        let d = self.apply_entry(self.cursor, true, doc);
        self.cursor += 1;
        Some(d)
    }

    fn apply_entry(&mut self, idx: usize, forward: bool, doc: &mut Document) -> HistoryDirty {
        match &mut self.entries[idx] {
            Entry::Paint(e) => {
                if let Some(layer) = doc.layer_mut(e.layer_id) {
                    if forward {
                        e.patch.restore_after_sparse(&mut layer.image);
                    } else {
                        e.patch.restore_before_sparse(&mut layer.image);
                    }
                }
                HistoryDirty {
                    rect: e.bounds,
                    tree_changed: false,
                    layer_id: Some(e.layer_id),
                }
            }
            Entry::Tree { edit } => {
                let pixels_layer = match edit {
                    LayerTreeEdit::MergeDown { target_id, .. } => Some(*target_id),
                    _ => None,
                };
                if forward {
                    edit.apply(doc);
                } else {
                    edit.revert(doc);
                }
                HistoryDirty {
                    rect: doc.full_rect(),
                    tree_changed: true,
                    layer_id: pixels_layer,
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
        ColorSmudgeParams, Image, PaintOp, PenSample, PixelBrush, PixelBrushParams, Rgba,
        SparseImage,
    };

    fn fill_layer(img: &mut SparseImage, c: Rgba) {
        *img = SparseImage::from_dense(&Image::new(img.width(), img.height(), c));
    }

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
        let mut dense = doc.layer(layer_id).unwrap().image.to_dense();
        rec.capture(
            &dense,
            Rect::new([0, 0], [dense.width as i32 - 1, dense.height as i32 - 1]),
        );
        let mut op = tool.build_paint_op(1.0);
        for &(x, y) in pts {
            op.line_to(&mut dense, &PenSample::mouse(x, y));
        }
        let patch = rec.finish_patch(&dense).unwrap();
        doc.layer_mut(layer_id).unwrap().image = SparseImage::from_dense(&dense);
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
        let pristine = doc.layer(lid).unwrap().image.to_dense().data.clone();
        let mut hist = History::default();

        paint_into_doc_layer(
            &mut doc,
            lid,
            &mut hist,
            &[(40.0, 100.0), (90.0, 100.0), (140.0, 100.0)],
            Rgba::rgb(0.1, 0.2, 1.0),
        );
        let after_one = doc.layer(lid).unwrap().image.to_dense().data.clone();
        paint_into_doc_layer(
            &mut doc,
            lid,
            &mut hist,
            &[(140.0, 100.0), (190.0, 100.0), (240.0, 100.0)],
            Rgba::rgb(1.0, 0.0, 0.0),
        );
        let after_two = doc.layer(lid).unwrap().image.to_dense().data.clone();
        assert_ne!(after_two, after_one);

        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layer(lid).unwrap().image.to_dense().data, after_one);
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layer(lid).unwrap().image.to_dense().data, pristine);
        assert!(hist.redo(&mut doc).is_some());
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layer(lid).unwrap().image.to_dense().data, after_two);
    }

    #[test]
    fn stroke_undo_on_layer_b_leaves_layer_a_and_remove_layer_restores_both() {
        let mut doc = Document::new(120, 120, 300);
        let a = doc.active;
        fill_layer(
            &mut doc.layer_mut(a).unwrap().image,
            Rgba::rgb(0.2, 0.3, 0.4),
        );
        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            locked: false,
            id: b,
            name: "B".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: SparseImage::new(120, 120),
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
        let b_painted = doc.layer(b).unwrap().image.to_dense().data.clone();

        doc.active = a;
        hist.undo(&mut doc);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .to_dense()
                .data
                .iter()
                .filter(|p| p.a > 0.0)
                .count(),
            0
        );
        hist.redo(&mut doc);
        assert_eq!(doc.layer(b).unwrap().image.to_dense().data, b_painted);

        let idx = doc.layer_index(b).unwrap();
        let mut edit = LayerTreeEdit::RemoveLayer {
            layer_id: b,
            layer: None,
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
        assert_eq!(doc.layer(b).unwrap().image.to_dense().data, b_painted);
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 1);
        hist.undo(&mut doc);
        hist.undo(&mut doc);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .to_dense()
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
            .to_dense()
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
            locked: false,
            id: id_b,
            name: "New".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
        };
        let mut edit = LayerTreeEdit::AddLayer {
            meta,
            index: 1,
            prev_active: first,
        };
        edit.apply(&mut doc);
        hist.record_layer_edit(edit);
        paint_into_doc_layer(
            &mut doc,
            id_b,
            &mut hist,
            &[(10.0, 40.0), (70.0, 40.0)],
            Rgba::rgb(0.0, 0.0, 1.0),
        );
        let b_after = doc.layer(id_b).unwrap().image.to_dense().data.clone();
        assert!(hist.undo(&mut doc).is_some());
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 1);
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 2);
        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(doc.layer(id_b).unwrap().image.to_dense().data, b_after);
    }

    #[test]
    fn set_layer_opacity_drag_coalesces_into_single_undo_step() {
        let mut doc = Document::new(80, 80, 300);
        let lid = doc.active;
        let mut hist = History::default();
        // Existing stroke in History BEFORE the slider gesture.
        paint_into_doc_layer(
            &mut doc,
            lid,
            &mut hist,
            &[(10.0, 10.0), (50.0, 10.0)],
            Rgba::rgb(1.0, 0.0, 0.0),
        );
        let base_len = hist.applied_len();
        assert_eq!(base_len, 1);

        let before = doc.layer(lid).unwrap().opacity;
        for step in 1..=50u32 {
            let after = before - step as f32 * 0.01;
            let mut e = LayerTreeEdit::SetLayerOpacity {
                layer_id: lid,
                before,
                after,
            };
            e.apply(&mut doc);
            hist.record_layer_edit(e);
        }
        assert_eq!(
            hist.applied_len(),
            base_len + 1,
            "50 drag ticks merge into ONE undo entry"
        );
        assert!((doc.layer(lid).unwrap().opacity - (before - 0.5)).abs() < 1e-4);
        hist.undo(&mut doc);
        assert!(
            (doc.layer(lid).unwrap().opacity - before).abs() < 1e-6,
            "one undo restores pre-drag opacity"
        );
        hist.redo(&mut doc);
        assert!((doc.layer(lid).unwrap().opacity - (before - 0.5)).abs() < 1e-4);

        // Interleaving another layer or another edit kind starts a new entry.
        let other = LayerId(99);
        for op_after in [0.2f32, 0.3] {
            let mut e = LayerTreeEdit::SetLayerOpacity {
                layer_id: other,
                before: 0.8,
                after: op_after,
            };
            e.apply(&mut doc);
            hist.record_layer_edit(e);
        }
        assert_eq!(hist.applied_len(), base_len + 2);

        // Coalescing disabled mid-stack after undo (cuts redo instead of merging).
        hist.undo(&mut doc);
        assert!(hist.can_redo());
        let mut cut = LayerTreeEdit::SetLayerOpacity {
            layer_id: lid,
            before: 0.5,
            after: 0.4,
        };
        cut.apply(&mut doc);
        hist.record_layer_edit(cut);
        assert!(!hist.can_redo());
    }

    #[test]
    fn remove_layer_oversized_keeps_own_undo_and_moves_bytes_between_slot_and_doc() {
        let mut doc = Document::new(64, 64, 300);
        let lid = doc.active;
        fill_layer(&mut doc.active_layer_mut().image, Rgba::rgb(0.5, 0.2, 0.1));
        doc.layers.push(Layer {
            locked: false,
            id: LayerId(2),
            name: "B".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: SparseImage::new(64, 64),
        });
        let b = LayerId(2);
        fill_layer(
            &mut doc.layer_mut(b).unwrap().image,
            Rgba::rgb(0.2, 0.6, 0.9),
        );
        doc.active = b;
        let ptr_before = doc
            .layer(b)
            .unwrap()
            .image
            .tile(0, 0)
            .expect("tile 0,0")
            .as_ptr();
        let layer_bytes = 128 * 128 * 16; // one resident 128x128 sparse tile

        // Budget smaller than the removed layer's pixels: newest entry must still survive.
        let mut hist = History::with_cap_and_bytes(100, layer_bytes / 4);
        let idx = doc.layer_index(b).unwrap();
        let mut edit = LayerTreeEdit::RemoveLayer {
            layer_id: b,
            layer: None,
            index: idx,
            prev_active: b,
            next_active: lid,
        };
        edit.apply(&mut doc);
        hist.record_layer_edit(edit);
        assert!(
            hist.can_undo(),
            "RemoveLayer bigger than budget keeps its own undo"
        );
        assert_eq!(hist.applied_len(), 1);
        assert_eq!(
            hist.retained_bytes(),
            layer_bytes + 1,
            "removed layer pixels + 1-byte name live in History slot now"
        );

        // Undo moves pixels back into doc (entry slot None -> retained bytes ~0).
        hist.undo(&mut doc);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .tile(0, 0)
                .expect("tile 0,0")
                .as_ptr(),
            ptr_before,
            "no pixel clone"
        );
        assert!(hist.retained_bytes() < layer_bytes / 4);

        // Redo moves back into slot and undo once more works repeatedly.
        hist.redo(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        hist.undo(&mut doc);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .tile(0, 0)
                .expect("tile 0,0")
                .as_ptr(),
            ptr_before
        );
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
        let pristine = doc.layer(lid).unwrap().image.to_dense().data.clone();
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
        let mut dense = doc.layer(lid).unwrap().image.to_dense();
        cap.capture(
            &dense,
            Rect::new(
                [300 - reach as i32, 300 - reach as i32],
                [300 + reach as i32, 300 + reach as i32],
            ),
        );
        {
            let mut brush = PixelBrush::new(p);
            for i in 0..25 {
                brush.line_to(&mut dense, &PenSample::mouse(280.0 + i as f32 * 2.0, 300.0));
            }
        }
        let patch = cap.finish_patch(&dense).unwrap();
        doc.layer_mut(lid).unwrap().image = SparseImage::from_dense(&dense);
        hist.record_paint(lid, patch);
        assert_ne!(doc.layer(lid).unwrap().image.to_dense().data, pristine);
        hist.undo(&mut doc);
        let diffs = doc
            .layer(lid)
            .unwrap()
            .image
            .to_dense()
            .data
            .iter()
            .zip(&pristine)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(diffs, 0);
    }

    #[test]
    fn set_layer_opacity_net_zero_pop_keeps_cursor_valid_for_undo_and_redo() {
        let mut doc = Document::new(120, 120, 300);
        let lid = doc.active;
        let pristine = doc.layer(lid).unwrap().image.to_dense().data.clone();
        let mut hist = History::default();
        paint_into_doc_layer(
            &mut doc,
            lid,
            &mut hist,
            &[(20.0, 60.0), (100.0, 60.0)],
            Rgba::rgb(0.2, 0.4, 1.0),
        );
        assert_eq!(hist.applied_len(), 1);
        let after_stroke = doc.layer(lid).unwrap().image.to_dense().data.clone();

        // Drag 1.0 -> 0.5 (pushes entry) then back 0.5 -> 1.0 (net-zero pops it).
        let mut e1 = LayerTreeEdit::SetLayerOpacity {
            layer_id: lid,
            before: 1.0,
            after: 0.5,
        };
        e1.apply(&mut doc);
        hist.record_layer_edit(e1);
        assert_eq!(hist.applied_len(), 2);

        let mut e2 = LayerTreeEdit::SetLayerOpacity {
            layer_id: lid,
            before: 0.5,
            after: 1.0,
        };
        e2.apply(&mut doc);
        hist.record_layer_edit(e2);
        assert_eq!(
            hist.applied_len(),
            1,
            "net-zero opacity gesture removed its entry"
        );
        assert_eq!(
            hist.applied_len(),
            hist.cursor,
            "cursor matches entries.len() after pop"
        );

        // Next undo MUST target the paint entry at index 0 (previously indexed OOB).
        let d = hist
            .undo(&mut doc)
            .expect("undo after net-zero pop must not fail or panic");
        assert!(!d.tree_changed, "undo targets the preceding paint entry");
        assert_eq!(
            doc.layer(lid).unwrap().image.to_dense().data,
            pristine,
            "paint undone cleanly after net-zero pop"
        );
        assert!(hist.can_redo());
        hist.redo(&mut doc);
        assert_eq!(doc.layer(lid).unwrap().image.to_dense().data, after_stroke);
    }

    #[test]
    fn move_coalesces_and_net_zero_undo_never_panics() {
        let mut doc = Document::new(8, 8, 300);
        let a = doc.active;
        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            locked: false,
            id: b,
            name: "B".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: SparseImage::new(8, 8),
        });
        let mut hist = History::default();

        // Two cancelling moves at stack top net to zero and leave an empty log.
        let mut e1 = LayerTreeEdit::MoveLayer {
            layer_id: b,
            from_index: 1,
            to_index: 0,
        };
        e1.apply(&mut doc);
        hist.record_layer_edit(e1);
        let mut e2 = LayerTreeEdit::MoveLayer {
            layer_id: b,
            from_index: 0,
            to_index: 1,
        };
        e2.apply(&mut doc);
        hist.record_layer_edit(e2);
        assert!(hist.is_empty());
        assert_eq!(hist.applied_len(), 0);
        assert!(hist.undo(&mut doc).is_none());
        assert_eq!(doc.layer_index(b), Some(1));
        assert_eq!(doc.layer_index(a), Some(0));

        // Non-zero merges of the same layer collapse to a single undo step.
        let mut e3 = LayerTreeEdit::MoveLayer {
            layer_id: b,
            from_index: 1,
            to_index: 0,
        };
        e3.apply(&mut doc);
        hist.record_layer_edit(e3);
        assert_eq!(hist.applied_len(), 1);
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layer_index(b), Some(1));
        assert!(!hist.can_undo());
    }

    #[test]
    fn duplicate_undo_redo_reuses_slot_pixels_without_cloning() {
        let mut doc = Document::new(8, 8, 300);
        let a = doc.active;
        doc.active_layer_mut()
            .image
            .set_pixel(1, 1, Rgba::rgb(0.8, 0.1, 0.2));
        let b = doc.allocate_layer_id();
        let dup = doc.layer(a).unwrap().duplicated_with(b, "copy".into());
        let ptr = dup.image.tile(0, 0).expect("tile 0,0").as_ptr();
        let mut edit = LayerTreeEdit::DuplicateLayer {
            layer_id: b,
            layer: Some(dup),
            index: 1,
            prev_active: a,
        };
        edit.apply(&mut doc);
        let mut hist = History::default();
        hist.record_layer_edit(edit);
        let bytes_when_applied = hist.retained_bytes();

        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.active, a);
        assert!(
            hist.retained_bytes() > bytes_when_applied,
            "pixels moved from doc into History slot add retained bytes"
        );
        let parked_bytes = hist.retained_bytes();

        assert!(hist.redo(&mut doc).is_some());
        assert_eq!(hist.retained_bytes(), bytes_when_applied);
        assert!(parked_bytes > hist.retained_bytes());
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.active, b);
        assert_eq!(
            doc.layer(b)
                .unwrap()
                .image
                .tile(0, 0)
                .expect("tile 0,0")
                .as_ptr(),
            ptr
        );
    }

    #[test]
    fn merge_down_history_bytes_track_sparse_patch_and_undo_redo_bit_exact() {
        let mut doc = Document::new(512, 512, 300);
        let a = doc.active;
        fill_layer(
            &mut doc.layer_mut(a).unwrap().image,
            Rgba::rgb(0.2, 0.3, 0.4),
        );
        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            id: b,
            name: "Sparse top".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            locked: false,
            image: SparseImage::new(512, 512),
        });
        doc.layer_mut(b)
            .unwrap()
            .image
            .set_pixel(20, 20, Rgba::rgb(1.0, 0.0, 0.0));
        doc.active = b;

        let mut edit = LayerTreeEdit::MergeDown {
            target_id: a,
            source_id: b,
            target_patch: None,
            source: None,
            source_index: 1,
            prev_active: b,
        };
        edit.apply(&mut doc);
        let after_pixels = doc.layer(a).unwrap().image.to_dense().data.clone();
        let patch_bytes = match &edit {
            LayerTreeEdit::MergeDown {
                target_patch: Some(p),
                ..
            } => p.byte_size(),
            _ => panic!("expected target_patch"),
        };
        eprintln!(
            "MEASURE sparse MergeDown 1-tile patch bytes = {patch_bytes} (single 128x128 before+after tile would be {} B)",
            2 * 128 * 128 * 16
        );
        let mut hist = History::default();
        hist.record_layer_edit(edit);
        let applied_bytes = hist.retained_bytes();
        let source_layer_bytes = 128 * 128 * std::mem::size_of::<Rgba>();
        assert_eq!(
            applied_bytes,
            patch_bytes
                + source_layer_bytes
                + "Sparse top".len()
                + std::mem::size_of::<usize>() * 8,
            "History bytes = sparse patch + source slot pixels/name + fixed overhead"
        );

        let d_undo = hist.undo(&mut doc).expect("undo merge");
        assert_eq!(d_undo.layer_id, Some(a));
        assert!(d_undo.tree_changed);
        let undone_bytes = hist.retained_bytes();
        assert_eq!(
            undone_bytes,
            applied_bytes - source_layer_bytes - "Sparse top".len(),
            "after undo source pixels/name leave History slot, leaving only the patch"
        );
        assert!(doc
            .layer(a)
            .unwrap()
            .image
            .to_dense()
            .data
            .iter()
            .all(|p| *p == Rgba::rgb(0.2, 0.3, 0.4)));

        let d_redo = hist.redo(&mut doc).expect("redo merge");
        assert_eq!(d_redo.layer_id, Some(a));
        assert_eq!(hist.retained_bytes(), applied_bytes);
        assert_eq!(doc.layer(a).unwrap().image.to_dense().data, after_pixels);
    }
}
