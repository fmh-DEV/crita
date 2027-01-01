//! Pluggable `deformbrush` paint op (`Deform / Liquify`, ADR-0030).
//!
//! Backed entirely by `crate::liquify`: accumulates a sparse inverse
//! displacement field over the stroke and resamples from an immutable per-tile
//! snapshot of the canvas (captured lazily, only for tiles the stroke touches).
//! Nothing here re-samples pixels into the already-deformed canvas buffer.

use std::collections::HashSet;

use crate::liquify::{
    apply_liquify_dab, resample_rect_into_surface, DisplacementField, LiquifyMode, LiquifyParams,
};
use crate::pen::PenSample;
use crate::sparse::{SparseImage, SPARSE_TILE_SIZE};
use crate::surface::{Rgba, Surface};

use super::{PaintOp, PaintOpFactory, StrokeState};

/// Factory of the deform / liquify engine (`paintopid` `"deformbrush"`).
pub const FACTORY: PaintOpFactory = PaintOpFactory {
    id: "deformbrush",
    name: "Deform / Liquify",
    create: || Box::new(DeformBrush::new(LiquifyParams::default())),
};

fn union_rect(acc: &mut Option<[i32; 4]>, next: [i32; 4]) {
    match acc {
        Some(r) => {
            r[0] = r[0].min(next[0]);
            r[1] = r[1].min(next[1]);
            r[2] = r[2].max(next[2]);
            r[3] = r[3].max(next[3]);
        }
        None => *acc = Some(next),
    }
}

/// Deform / liquify paint op. Non-destructive within a stroke via an immutable
/// sparse source snapshot plus the liquify `DisplacementField`.
pub struct DeformBrush {
    params: LiquifyParams,
    stroke: StrokeState,
    last_pos: Option<[f32; 2]>,
    field: Option<DisplacementField>,
    snapshot: Option<SparseImage>,
    captured_tiles: HashSet<(u32, u32)>,
}

impl DeformBrush {
    /// Builds a deform brush with the given liquify parameters (no allocation yet).
    pub fn new(params: LiquifyParams) -> Self {
        Self {
            params,
            stroke: StrokeState::default(),
            last_pos: None,
            field: None,
            snapshot: None,
            captured_tiles: HashSet::new(),
        }
    }

    /// Current liquify parameters.
    pub fn params(&self) -> &LiquifyParams {
        &self.params
    }

    /// Replaces liquify parameters (applies to subsequent dabs of the stroke).
    pub fn set_params(&mut self, params: LiquifyParams) {
        self.params = params;
    }

    fn clear_stroke_buffers(&mut self) {
        self.stroke.reset();
        self.last_pos = None;
        self.field = None;
        self.snapshot = None;
        self.captured_tiles.clear();
    }

    /// Maximum absolute field displacement over the lattice nodes that can be
    /// interpolated inside `rect`.
    fn max_displacement_margin(&self, rect: [i32; 4]) -> (i32, i32) {
        let Some(field) = self.field.as_ref() else {
            return (0, 0);
        };
        let cell = crate::liquify::FIELD_CELL_SIZE as i32;
        let gx0 = (rect[0] / cell - 1).max(0);
        let gx1 = (rect[2] / cell + 2).max(gx0 + 1);
        let gy0 = (rect[1] / cell - 1).max(0);
        let gy1 = (rect[3] / cell + 2).max(gy0 + 1);
        let (mut mx, mut my) = (0.0f32, 0.0f32);
        for gy in gy0..gy1 {
            for gx in gx0..gx1 {
                let n = field.node(gx as usize, gy as usize);
                mx = mx.max(n[0].abs());
                my = my.max(n[1].abs());
            }
        }
        (mx.ceil() as i32 + 6, my.ceil() as i32 + 6)
    }

    /// Captures (once per stroke, from `surface` before it is written) every
    /// source tile that `resample_rect` over `rect` can read, including the
    /// displacement halo so lookups never sample already-deformed pixels.
    fn ensure_tiles_captured(&mut self, surface: &dyn Surface, rect: [i32; 4]) {
        let w = surface.width();
        let h = surface.height();
        if w == 0 || h == 0 || rect[2] <= rect[0] || rect[3] <= rect[1] {
            return;
        }
        if self
            .snapshot
            .as_ref()
            .is_none_or(|s| s.width() != w || s.height() != h)
        {
            self.snapshot = Some(SparseImage::new(w, h));
            self.captured_tiles.clear();
        }
        let (mx, my) = self.max_displacement_margin(rect);
        let w_i = w.min(i32::MAX as usize) as i32;
        let h_i = h.min(i32::MAX as usize) as i32;
        let cx0 = (rect[0] - mx).clamp(0, w_i);
        let cy0 = (rect[1] - my).clamp(0, h_i);
        let cx1 = (rect[2] + mx).clamp(0, w_i);
        let cy1 = (rect[3] + my).clamp(0, h_i);
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let ts = SPARSE_TILE_SIZE as i32;
        let tx0 = (cx0 / ts) as u32;
        let tx1 = ((cx1 - 1) / ts) as u32;
        let ty0 = (cy0 / ts) as u32;
        let ty1 = ((cy1 - 1) / ts) as u32;

        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                if self.captured_tiles.contains(&(tx, ty)) {
                    continue;
                }
                let x0 = tx as usize * SPARSE_TILE_SIZE;
                let y0 = ty as usize * SPARSE_TILE_SIZE;
                let cw = SPARSE_TILE_SIZE.min(w - x0);
                let rh = SPARSE_TILE_SIZE.min(h - y0);
                let mut pixels = vec![Rgba::TRANSPARENT; cw * rh];
                for r in 0..rh {
                    for c in 0..cw {
                        pixels[r * cw + c] = surface.get(x0 + c, y0 + r);
                    }
                }
                if let Some(snap) = self.snapshot.as_mut() {
                    snap.write_tile_patch(tx, ty, cw, rh, &pixels);
                }
                self.captured_tiles.insert((tx, ty));
            }
        }
    }
}

impl PaintOp for DeformBrush {
    fn id(&self) -> &'static str {
        "deformbrush"
    }

    fn reset_stroke(&mut self) {
        self.clear_stroke_buffers();
    }

    fn line_to(&mut self, surface: &mut dyn Surface, sample: &PenSample) {
        let (w, h) = (surface.width(), surface.height());
        if w == 0 || h == 0 {
            return;
        }
        let size_changed = self
            .field
            .as_ref()
            .is_some_and(|f| f.width() != w || f.height() != h);
        if size_changed {
            self.clear_stroke_buffers();
        }
        if self.field.is_none() {
            self.field = Some(DisplacementField::new(w, h));
        }
        if self.snapshot.is_none() {
            self.snapshot = Some(SparseImage::new(w, h));
        }

        let step = (self.params.size * 0.15).max(1.0);
        let mut dabs = Vec::new();
        self.stroke
            .line_to(step, sample.pos.0, sample.pos.1, |px, py| {
                dabs.push((px, py))
            });
        if dabs.is_empty() {
            return;
        }

        let mut dirty: Option<[i32; 4]> = None;
        let is_drag_mode = matches!(
            self.params.mode,
            LiquifyMode::Push | LiquifyMode::PushLeft | LiquifyMode::PushRight
        );
        if let Some(field) = self.field.as_mut() {
            for (px, py) in dabs {
                let Some(prev) = self.last_pos else {
                    self.last_pos = Some([px, py]);
                    if !is_drag_mode {
                        if let Some(r) = apply_liquify_dab(
                            field,
                            &self.params,
                            [px, py],
                            [0.0, 0.0],
                            sample.pressure,
                        ) {
                            union_rect(&mut dirty, r);
                        }
                    }
                    continue;
                };
                let delta = [px - prev[0], py - prev[1]];
                self.last_pos = Some([px, py]);
                if let Some(r) =
                    apply_liquify_dab(field, &self.params, [px, py], delta, sample.pressure)
                {
                    union_rect(&mut dirty, r);
                }
            }
        }

        if let Some(dirty_rect) = dirty {
            // Capture every source tile BEFORE writing any deformed tile to `surface`.
            self.ensure_tiles_captured(&*surface, dirty_rect);
            if let (Some(field), Some(snapshot)) = (self.field.as_ref(), self.snapshot.as_ref()) {
                resample_rect_into_surface(
                    snapshot,
                    field,
                    surface,
                    dirty_rect,
                    self.params.preview_filter(),
                    None,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::liquify::resample_rect;
    use crate::paintops::{factory_for, StrokeState};
    use crate::surface::Image;

    fn checkerboard(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, Rgba::BLACK);
        for y in 0..h {
            for x in 0..w {
                img.data[y * w + x] = if (x + y) % 2 == 0 {
                    Rgba::WHITE
                } else {
                    Rgba::BLACK
                };
            }
        }
        img
    }

    fn stroke_samples(size: f32) -> Vec<PenSample> {
        let step = (size * 0.15).max(1.0);
        let arc_step = step * 1.05;
        let radius = 36.0f32;
        // dtheta such that chord >= arc_step
        let dtheta = (arc_step / radius).max(0.08);
        let mut out = Vec::new();
        for i in 0..30 {
            let a = i as f32 * dtheta;
            out.push(PenSample {
                pos: (160.0 + a.cos() * radius, 160.0 + a.sin() * radius),
                pressure: 1.0,
                ..PenSample::mouse(160.0, 160.0)
            });
        }
        out
    }

    #[test]
    fn registry_exposes_deformbrush_factory() {
        let f = factory_for("deformbrush").expect("deformbrush registered");
        assert_eq!(f.id, "deformbrush");
        assert_eq!((f.create)().id(), "deformbrush");
    }

    #[test]
    fn deformbrush_stroke_is_non_destructive_and_lazy() {
        let mut canvas = checkerboard(512, 512);
        let original = SparseImage::from_dense(&canvas);
        let params = LiquifyParams {
            size: 40.0,
            strength: 40.0,
            ..Default::default()
        };
        let step = (params.size * 0.15).max(1.0);
        let samples = stroke_samples(params.size);
        let mut op = DeformBrush::new(params.clone());
        assert!(
            op.field.is_none() && op.snapshot.is_none(),
            "lazily allocated"
        );

        for s in &samples {
            op.line_to(&mut canvas, s);
        }

        let field = op.field.as_ref().expect("field built on stroke");
        let snapshot = op.snapshot.as_ref().expect("snapshot built on stroke");
        assert!(
            !snapshot.has_tile(3, 3) && !snapshot.has_tile(3, 1),
            "distant tiles outside stroke never allocated in snapshot"
        );
        assert!(!op.captured_tiles.contains(&(3, 3)));

        let dense_bytes = 512 * 512 * std::mem::size_of::<Rgba>();
        assert!(
            snapshot.allocated_bytes() < dense_bytes / 2,
            "snapshot sparse ({} bytes) well under dense ({} bytes)",
            snapshot.allocated_bytes(),
            dense_bytes
        );

        // Independent reference: same dab sequence applied to an independent
        // DisplacementField, resampled once from the intact original source.
        let mut ref_field = DisplacementField::new(512, 512);
        let mut ref_stroke = StrokeState::default();
        let mut ref_last: Option<[f32; 2]> = None;
        let mut ref_dirty: Option<[i32; 4]> = None;
        for s in &samples {
            let mut dabs = Vec::new();
            ref_stroke.line_to(step, s.pos.0, s.pos.1, |px, py| dabs.push((px, py)));
            for (px, py) in dabs {
                let prev = match ref_last {
                    Some(p) => p,
                    None => {
                        ref_last = Some([px, py]);
                        continue;
                    }
                };
                ref_last = Some([px, py]);
                if let Some(r) = apply_liquify_dab(
                    &mut ref_field,
                    &params,
                    [px, py],
                    [px - prev[0], py - prev[1]],
                    s.pressure,
                ) {
                    union_rect(&mut ref_dirty, r);
                }
            }
        }
        let r = ref_dirty.expect("reference dirty");
        let mut expected = original.clone_cow();
        resample_rect(
            &original,
            &ref_field,
            &mut expected,
            r,
            params.preview_filter(),
            None,
        );

        // Field state and full-canvas output match bit-exact: zero accumulated blur.
        for gy in 0..128 {
            for gx in 0..128 {
                assert_eq!(
                    field.node(gx, gy),
                    ref_field.node(gx, gy),
                    "field matches at node ({gx},{gy})"
                );
            }
        }
        for y in 0..512 {
            for x in 0..512 {
                assert_eq!(
                    canvas.get(x, y),
                    expected.get(x, y),
                    "pixel ({x},{y}) differs from single-shot original resample"
                );
            }
        }
    }

    #[test]
    fn deformbrush_reset_stroke_clears_state() {
        let mut canvas = checkerboard(512, 512);
        let mut op = DeformBrush::new(LiquifyParams::default());
        for s in stroke_samples(80.0).into_iter().take(4) {
            op.line_to(&mut canvas, &s);
        }
        assert!(op.field.is_some() && !op.captured_tiles.is_empty());
        op.reset_stroke();
        assert!(op.field.is_none() && op.snapshot.is_none() && op.captured_tiles.is_empty());
        assert!(op.last_pos.is_none() && op.stroke.last().is_none());
    }

    #[test]
    fn deformbrush_handles_surface_resize_without_panic() {
        let mut canvas = checkerboard(512, 512);
        let mut op = DeformBrush::new(LiquifyParams::default());
        for s in stroke_samples(80.0).into_iter().take(4) {
            op.line_to(&mut canvas, &s);
        }
        let mut resized = Image::new(320, 400, Rgba::WHITE);
        op.line_to(&mut resized, &PenSample::mouse(150.0, 150.0));
        op.line_to(&mut resized, &PenSample::mouse(180.0, 170.0));
        assert_eq!(op.field.as_ref().map(DisplacementField::width), Some(320));
        assert_eq!(op.field.as_ref().map(DisplacementField::height), Some(400));

        let mut tiny = Image::new(0, 0, Rgba::TRANSPARENT);
        op.line_to(&mut tiny, &PenSample::mouse(10.0, 10.0));
        op.reset_stroke();
        assert!(op.field.is_none() && op.snapshot.is_none());
    }
}
