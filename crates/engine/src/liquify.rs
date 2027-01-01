//! Multi-stroke non-destructive `LiquifySession` (CSP Liquify session model).
//!
//! Holds an O(1) CoW snapshot of the layer at session start and a sparse
//! inverse displacement field. Brush input only mutates the field and dirty
//! rects; `flush_preview` re-samples `Bilinear` from the intact snapshot, and
//! `commit` re-samples `Bicubic` (or `Nearest` without AA) from that same intact
//! snapshot into a single `TilePatch` recorded in `History` for document undo.

use crita_brush_engine::{
    apply_liquify_dab, resample_rect, DisplacementField, LiquifyParams, SparseImage,
};

use crate::{Document, History, LayerId, Rect, SparseTileCapture};

fn excl_to_rect(b: [i32; 4]) -> Option<Rect> {
    if b[2] <= b[0] || b[3] <= b[1] {
        None
    } else {
        Some(Rect::new([b[0], b[1]], [b[2] - 1, b[3] - 1]))
    }
}

fn rect_to_excl(r: Rect) -> [i32; 4] {
    [
        r.min[0],
        r.min[1],
        r.max[0].saturating_add(1),
        r.max[1].saturating_add(1),
    ]
}

fn union_opt(acc: &mut Option<Rect>, next: Rect) {
    *acc = Some(match *acc {
        Some(r) => r.union(next),
        None => next,
    });
}

/// Stateful CSP-style Liquify session over one document layer.
pub struct LiquifySession {
    layer_id: LayerId,
    original: SparseImage,
    field: DisplacementField,
    pending_dirty: Option<Rect>,
    session_dirty: Option<Rect>,
}

impl LiquifySession {
    /// Starts a session on an unlocked, existing layer with an O(1) CoW snapshot.
    pub fn begin(doc: &Document, layer_id: LayerId) -> Option<Self> {
        let layer = doc.layer(layer_id)?;
        if layer.locked {
            return None;
        }
        let (w, h) = (layer.image.width(), layer.image.height());
        Some(Self {
            layer_id,
            original: layer.image.clone_cow(),
            field: DisplacementField::new(w, h),
            pending_dirty: None,
            session_dirty: None,
        })
    }

    /// Target layer id.
    pub fn layer_id(&self) -> LayerId {
        self.layer_id
    }

    /// Whether the displacement field is still exact identity.
    pub fn is_empty(&self) -> bool {
        self.field.is_empty()
    }

    /// Bytes allocated by field node tiles.
    pub fn field_allocated_bytes(&self) -> usize {
        self.field.allocated_bytes()
    }

    /// Number of allocated field node tiles.
    pub fn field_tile_count(&self) -> usize {
        self.field.tile_count()
    }

    /// Coalesced session dirty rect (inclusive document coordinates).
    pub fn session_dirty(&self) -> Option<Rect> {
        self.session_dirty
    }

    /// Whether unflushed dabs are waiting for `flush_preview`.
    pub fn has_pending_preview(&self) -> bool {
        self.pending_dirty.is_some()
    }

    /// Accumulates a dab into the field only (no pixel resampling); coalesces
    /// `pending_dirty` and `session_dirty` clamped to the document.
    pub fn push_dab(
        &mut self,
        params: &LiquifyParams,
        center: [f32; 2],
        delta: [f32; 2],
        pressure: f32,
    ) -> bool {
        let Some(b) = apply_liquify_dab(&mut self.field, params, center, delta, pressure) else {
            return false;
        };
        let (w, h) = (self.original.width(), self.original.height());
        let clamped = excl_to_rect(b).map(|r| {
            r.clamp_to(
                w.min(i32::MAX as usize) as i32,
                h.min(i32::MAX as usize) as i32,
            )
        });
        if let Some(c) = clamped.filter(|r| !r.is_empty()) {
            union_opt(&mut self.pending_dirty, c);
            union_opt(&mut self.session_dirty, c);
        }
        true
    }

    /// Re-samples the coalesced pending region from `original` with the preview
    /// filter (`Bilinear` with AA) and restores all deferred work to `None` dirty.
    pub fn flush_preview(
        &mut self,
        doc: &mut Document,
        params: &LiquifyParams,
        editing_bounds: Option<[i32; 4]>,
    ) -> Option<Rect> {
        let dirty = self.pending_dirty?;
        let layer = doc.layer_mut(self.layer_id).filter(|l| !l.locked)?;
        resample_rect(
            &self.original,
            &self.field,
            &mut layer.image,
            rect_to_excl(dirty),
            params.preview_filter(),
            editing_bounds,
        );
        self.pending_dirty = None;
        Some(dirty)
    }

    /// Restores the intact snapshot in O(1), clears the field and pending dirty,
    /// and returns the session dirty rect without touching `History`.
    pub fn reset(&mut self, doc: &mut Document) -> Option<Rect> {
        if let Some(layer) = doc.layer_mut(self.layer_id) {
            layer.image = self.original.clone_cow();
        }
        self.field.clear();
        self.pending_dirty = None;
        self.session_dirty.take()
    }

    /// Cancels the session restoring the snapshot with zero `History` entries.
    pub fn cancel(self, doc: &mut Document) -> Option<Rect> {
        if let Some(layer) = doc.layer_mut(self.layer_id) {
            layer.image = self.original;
        }
        self.session_dirty
    }

    /// Commits the whole session as at most one `TilePatch` undo entry.
    pub fn commit(
        self,
        doc: &mut Document,
        history: &mut History,
        params: &LiquifyParams,
        editing_bounds: Option<[i32; 4]>,
    ) -> Option<Rect> {
        let dirty = self.session_dirty?;
        let layer = doc.layer_mut(self.layer_id).filter(|l| !l.locked)?;
        if self.field.is_empty() {
            layer.image = self.original;
            return Some(dirty);
        }

        let mut capture = SparseTileCapture::new();
        capture.capture(&self.original, dirty);
        resample_rect(
            &self.original,
            &self.field,
            &mut layer.image,
            rect_to_excl(dirty),
            params.commit_filter(),
            editing_bounds,
        );
        if let Some(patch) = capture.finish_patch(&layer.image) {
            history.record_paint(self.layer_id, patch);
        }
        Some(dirty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::{LiquifyMode, ResampleFilter, Rgba};

    fn seeded_doc(w: usize, h: usize) -> (Document, LayerId, SparseImage) {
        let mut doc = Document::new(w, h, 300);
        let id = doc.layers[0].id;
        let mut dense = crita_brush_engine::Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let a = if (x / 9 + y / 13) % 4 == 0 { 0.55 } else { 1.0 };
                dense.data[y * w + x] = Rgba {
                    r: ((x * 13 + y * 7) % 251) as f32 / 250.0,
                    g: ((x * 5 + y * 17) % 249) as f32 / 248.0,
                    b: ((x * 3 + y * 11) % 245) as f32 / 244.0,
                    a,
                };
            }
        }
        let sparse = SparseImage::from_dense(&dense);
        doc.layer_mut(id).unwrap().image = sparse.clone_cow();
        (doc, id, sparse)
    }

    fn push_seq(
        session: &mut LiquifySession,
        params: &LiquifyParams,
        n: usize,
    ) -> DisplacementField {
        let mut ref_field =
            DisplacementField::new(session.original.width(), session.original.height());
        for i in 0..n {
            let c = [90.0 + i as f32 * 4.0, 90.0 + (i as f32 * 0.5).sin() * 20.0];
            let d = [6.0, -3.0];
            assert!(session.push_dab(params, c, d, 1.0));
            apply_liquify_dab(&mut ref_field, params, c, d, 1.0);
        }
        ref_field
    }

    fn assert_sparse_bit_exact(a: &SparseImage, b: &SparseImage) {
        assert_eq!(a.to_dense().data, b.to_dense().data);
    }

    #[test]
    fn begin_refuses_locked_and_missing_layer() {
        let (mut doc, id, _) = seeded_doc(120, 120);
        assert!(LiquifySession::begin(&doc, LayerId(999)).is_none());
        doc.layer_mut(id).unwrap().locked = true;
        assert!(LiquifySession::begin(&doc, id).is_none());
        doc.layer_mut(id).unwrap().locked = false;
        assert!(LiquifySession::begin(&doc, id).is_some());
    }

    #[test]
    fn push_dab_coalesces_without_mutating_layer_until_flush_preview() {
        let (mut doc, id, original) = seeded_doc(300, 260);
        let params = LiquifyParams {
            size: 60.0,
            ..Default::default()
        };
        let mut s = LiquifySession::begin(&doc, id).unwrap();
        assert!(s.is_empty() && !s.has_pending_preview());
        let ref_field = push_seq(&mut s, &params, 5);
        assert!(s.has_pending_preview() && !s.is_empty());
        assert!(
            s.field_tile_count() > 0 && s.field_allocated_bytes() == s.field_tile_count() * 8192
        );
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &original);

        let pending = s.pending_dirty.expect("pending rect");
        assert_eq!(s.flush_preview(&mut doc, &params, None), Some(pending));
        assert!(!s.has_pending_preview());
        assert_eq!(s.session_dirty(), Some(pending));

        let mut expected = original.clone_cow();
        resample_rect(
            &original,
            &ref_field,
            &mut expected,
            rect_to_excl(pending),
            ResampleFilter::Bilinear,
            None,
        );
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected);
        assert!(doc.layer(id).unwrap().image.to_dense().data != original.to_dense().data);
    }

    #[test]
    fn commit_records_single_undo_with_bicubic_and_exact_roundtrip() {
        let (mut doc, id, original) = seeded_doc(320, 280);
        let params = LiquifyParams {
            size: 70.0,
            anti_aliasing: true,
            ..Default::default()
        };
        let mut s = LiquifySession::begin(&doc, id).unwrap();
        let mut ref_field = push_seq(&mut s, &params, 6);
        s.flush_preview(&mut doc, &params, None)
            .expect("preview flushed");

        // Extra unflushed dab after preview, to mix committed preview + pending state.
        assert!(s.push_dab(&params, [150.0, 120.0], [8.0, 5.0], 1.0));
        apply_liquify_dab(&mut ref_field, &params, [150.0, 120.0], [8.0, 5.0], 1.0);

        let mut history = History::default();
        let dirty = s
            .commit(&mut doc, &mut history, &params, None)
            .expect("committed");
        assert_eq!(history.applied_len(), 1, "exactly one History entry");
        assert!(history.retained_bytes() > 0);

        let mut expected = original.clone_cow();
        resample_rect(
            &original,
            &ref_field,
            &mut expected,
            rect_to_excl(dirty),
            ResampleFilter::Bicubic,
            None,
        );
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected);
        assert!(params.commit_filter() == ResampleFilter::Bicubic);

        assert!(history.undo(&mut doc).is_some());
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &original);
        assert!(history.redo(&mut doc).is_some());
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected);
        assert_eq!(
            history.applied_len(),
            1,
            "undo/redo cycles the single entry"
        );
    }

    #[test]
    fn commit_with_unflushed_pending_dabs_still_applies() {
        let (mut doc, id, original) = seeded_doc(300, 260);
        let params = LiquifyParams {
            size: 50.0,
            strength: 80.0,
            ..Default::default()
        };
        let mut s = LiquifySession::begin(&doc, id).unwrap();
        let ref_field = push_seq(&mut s, &params, 4);
        assert!(s.has_pending_preview(), "no preview was flushed");

        let mut history = History::default();
        let dirty = s
            .commit(&mut doc, &mut history, &params, None)
            .expect("committed");
        let mut expected = original.clone_cow();
        resample_rect(
            &original,
            &ref_field,
            &mut expected,
            rect_to_excl(dirty),
            params.commit_filter(),
            None,
        );
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected);
        assert!(expected.to_dense().data != original.to_dense().data);
        assert_eq!(history.applied_len(), 1);
    }

    #[test]
    fn commit_after_full_reconstruct_records_zero_history_bytes() {
        let (mut doc, id, original) = seeded_doc(260, 240);
        let p = LiquifyParams {
            size: 40.0,
            strength: 100.0,
            ..Default::default()
        };
        let mut s = LiquifySession::begin(&doc, id).unwrap();
        s.push_dab(&p, [120.0, 120.0], [20.0, 8.0], 1.0);
        s.flush_preview(&mut doc, &p, None);

        let recon = LiquifyParams {
            mode: LiquifyMode::Reconstruct,
            size: 400.0,
            strength: 100.0,
            hardness: 80.0,
            ..Default::default()
        };
        for _ in 0..50 {
            if s.is_empty() {
                break;
            }
            s.push_dab(&recon, [120.0, 120.0], [0.0, 0.0], 1.0);
        }
        assert!(s.is_empty(), "field fully reconstructed");

        let mut history = History::default();
        assert!(s.commit(&mut doc, &mut history, &p, None).is_some());
        assert!(history.is_empty() && history.retained_bytes() == 0);
        assert_eq!(history.applied_len(), 0);
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &original);
    }

    #[test]
    fn cancel_and_reset_restore_original_without_history() {
        let (mut doc, id, original) = seeded_doc(240, 220);
        let params = LiquifyParams {
            size: 50.0,
            ..Default::default()
        };
        let history = History::default();

        let mut s = LiquifySession::begin(&doc, id).unwrap();
        s.push_dab(&params, [100.0, 100.0], [15.0, 5.0], 1.0);
        s.flush_preview(&mut doc, &params, None);
        assert!(doc.layer(id).unwrap().image.to_dense().data != original.to_dense().data);
        let dirty = s.session_dirty();
        assert_eq!(s.reset(&mut doc), dirty);
        assert!(s.is_empty() && !s.has_pending_preview() && s.session_dirty().is_none());
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &original);

        s.push_dab(&params, [100.0, 100.0], [10.0, -8.0], 1.0);
        s.flush_preview(&mut doc, &params, None);
        let dirty2 = s.session_dirty();
        assert_eq!(s.cancel(&mut doc), dirty2);
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &original);
        assert!(history.is_empty() && history.retained_bytes() == 0);
    }

    #[test]
    fn only_refer_to_editing_area_honored_in_session() {
        let (mut doc, id, _) = seeded_doc(160, 100);
        // Red outside editing area (x < 32), blue inside (x >= 32).
        for y in 0..100 {
            for x in 0..160 {
                let c = if x < 32 {
                    Rgba::rgb(1.0, 0.0, 0.0)
                } else {
                    Rgba::rgb(0.0, 0.0, 1.0)
                };
                doc.layer_mut(id).unwrap().image.set_pixel(x, y, c);
            }
        }
        let original = doc.layer(id).unwrap().image.clone_cow();
        let params = LiquifyParams {
            size: 40.0,
            strength: 100.0,
            ..Default::default()
        };
        let mut s = LiquifySession::begin(&doc, id).unwrap();
        s.push_dab(&params, [40.0, 50.0], [40.0, 0.0], 1.0);
        let dirty = s.session_dirty().unwrap();
        let bounds = Some([32, 0, 160, 100]);

        s.flush_preview(&mut doc, &params, bounds);
        let mut expected = original.clone_cow();
        resample_rect(
            &original,
            &s.field,
            &mut expected,
            rect_to_excl(dirty),
            params.preview_filter(),
            bounds,
        );
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected);
        for y in 0..100 {
            for x in 32..160 {
                assert_eq!(
                    doc.layer(id).unwrap().image.get(x, y).r,
                    0.0,
                    "no red leak at {x},{y}"
                );
            }
        }

        let mut expected_commit = original.clone_cow();
        resample_rect(
            &original,
            &s.field,
            &mut expected_commit,
            rect_to_excl(dirty),
            params.commit_filter(),
            bounds,
        );
        let mut history = History::default();
        s.commit(&mut doc, &mut history, &params, bounds);
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected_commit);
        assert!(history.undo(&mut doc).is_some());
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &original);
        assert!(history.redo(&mut doc).is_some());
        assert_sparse_bit_exact(&doc.layer(id).unwrap().image, &expected_commit);
    }
}
