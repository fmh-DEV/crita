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
    BandScratch, Image, PaintOp, PixelBrush, PixelBrushParams, Rgba, SparseImage, Stabilization,
    StrokeSample, StrokeSession,
};

use crate::tile_patch::{Rect, SparseTileCapture, Tile, TileCapture, TilePatch, TILE};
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

    /// Sparse counterpart of [`LiveStroke::rerender_with_op`] using a
    /// 128-aligned [`BandScratch`] band instead of a full-canvas dense clone.
    pub fn rerender_with_op_sparse(
        &mut self,
        layer: &mut SparseImage,
        band: &mut BandScratch,
        op: Box<dyn PaintOp>,
        smoothing: Stabilization,
        reach_px: f32,
    ) -> Arc<TilePatch> {
        self.patch.restore_before_sparse(layer);
        let grid_tw = layer.width().div_ceil(TILE as usize).max(1);
        for (&k, tile) in &self.extra_before {
            let (tx, ty) = ((k % grid_tw) as u32, (k / grid_tw) as u32);
            match tile {
                Some(t) => t.write_to_sparse(layer),
                None => {
                    layer.remove_tile(tx, ty);
                }
            }
        }

        let reach = reach_px.max(2.0).ceil() as i32;
        if let Some(path) = path_bounds(&self.points) {
            let want = Rect::new(
                [path.min[0] - reach, path.min[1] - reach],
                [path.max[0] + reach, path.max[1] + reach],
            );
            let mut rec = SparseTileCapture::new();
            rec.capture(layer, want);
            for (k, tile) in rec.into_before_entries() {
                self.extra_before.entry(k).or_insert(tile);
            }
        }

        let mut session = StrokeSession::new(op, smoothing);
        let mut prev_pos = self.points.first().map(|p| p.pen.pos).unwrap_or((0.0, 0.0));
        for &point in &self.points {
            let y_min = prev_pos.1.min(point.pen.pos.1).floor() as i32 - reach;
            let y_max = prev_pos.1.max(point.pen.pos.1).ceil() as i32 + reach;
            band.prepare(layer, y_min, y_max);
            {
                let mut surf = band.surface(layer);
                session.point_with(&mut surf, point, |_| {});
                let oob = surf.take_oob_writes();
                apply_oob_sparse(layer, &oob, &mut self.extra_before);
            }
            band.flush(layer);
            prev_pos = point.pen.pos;
        }
        band.prepare(
            layer,
            prev_pos.1.floor() as i32 - reach,
            prev_pos.1.ceil() as i32 + reach,
        );
        {
            let mut surf = band.surface(layer);
            session.finish_with(&mut surf, |_| {});
            let oob = surf.take_oob_writes();
            apply_oob_sparse(layer, &oob, &mut self.extra_before);
        }
        band.flush(layer);

        let mut merged: BTreeMap<usize, Option<Tile>> = BTreeMap::new();
        for (k, t) in self.patch.before_entries_list() {
            merged.insert(k, t);
        }
        for (&k, t) in &self.extra_before {
            merged.entry(k).or_insert_with(|| t.clone());
        }
        let entries: Vec<(usize, Option<Tile>)> = merged.into_iter().collect();
        Arc::new(TilePatch::from_before_entries_sparse(layer, entries))
    }
}

fn apply_oob_sparse(
    layer: &mut SparseImage,
    oob: &[(usize, usize, Rgba)],
    extra_before: &mut BTreeMap<usize, Option<Tile>>,
) {
    if oob.is_empty() {
        return;
    }
    let (w, h) = (layer.width(), layer.height());
    if w == 0 || h == 0 {
        return;
    }
    let tw = w.div_ceil(TILE as usize);
    let mut keys = std::collections::BTreeSet::new();
    for &(x, y, _) in oob {
        if x < w && y < h {
            keys.insert((y / TILE as usize) * tw + (x / TILE as usize));
        }
    }
    for &k in &keys {
        extra_before.entry(k).or_insert_with(|| {
            let tx = (k % tw) as u32;
            let ty = (k / tw) as u32;
            if layer.has_tile(tx, ty) {
                Some(Tile::read_from_sparse(layer, k, tw))
            } else {
                None
            }
        });
    }
    for &(x, y, c) in oob {
        layer.set_pixel(x, y, c);
    }
    for k in keys {
        let (tx, ty) = ((k % tw) as u32, (k / tw) as u32);
        layer.prune_tile(tx, ty);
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

    fn clone_img(i: &Image) -> Image {
        Image {
            width: i.width,
            height: i.height,
            data: i.data.clone(),
        }
    }

    fn textured_base(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 37 + y * 11) % 255) as f32 / 255.0;
                let g = ((x * 13 + y * 29) % 255) as f32 / 255.0;
                img.data[y * w + x] = Rgba {
                    r: 0.2 + 0.6 * r,
                    g: 0.2 + 0.6 * g,
                    b: 0.4,
                    a: 0.85,
                };
            }
        }
        img
    }

    fn paint_first_on_sparse(
        layer: &mut SparseImage,
        op: &mut dyn PaintOp,
        points: &[StrokeSample],
        reach: i32,
    ) {
        let mut band = BandScratch::new(layer.width(), layer.height());
        let mut prev = points[0].pen.pos;
        for &p in points {
            let y0 = prev.1.min(p.pen.pos.1).floor() as i32 - reach;
            let y1 = prev.1.max(p.pen.pos.1).ceil() as i32 + reach;
            band.prepare(layer, y0, y1);
            {
                let mut surf = band.surface(layer);
                op.line_to(&mut surf, &p.pen);
                let oob = surf.take_oob_writes();
                let mut dummy = BTreeMap::new();
                apply_oob_sparse(layer, &oob, &mut dummy);
            }
            band.flush(layer);
            prev = p.pen.pos;
        }
    }

    #[test]
    fn rerender_sparse_matches_dense_grow_shrink_and_colorsmudge() {
        use crita_brush_engine::{ColorMixMode, ColorSmudgeBrush, ColorSmudgeParams, SmudgeMode};

        let (w, h) = (360usize, 900usize);
        let base = textured_base(w, h);
        let points: Vec<StrokeSample> = (0..16)
            .map(|i| {
                let t = i as f32 / 15.0;
                ss(30.0 + t * 300.0, 30.0 + t * 840.0, i as f64 * 16.0)
            })
            .collect();

        for kind in 0..2 {
            let mk_op = |size: f32| -> Box<dyn PaintOp> {
                if kind == 0 {
                    Box::new(PixelBrush::new(brush(size, Rgba::rgb(0.9, 0.25, 0.15))))
                } else {
                    Box::new(ColorSmudgeBrush::new(ColorSmudgeParams {
                        krita_engine: true,
                        use_new_engine: true,
                        mode: SmudgeMode::Smearing,
                        color_mix_mode: ColorMixMode::Spectral,
                        smudge_rate: 0.7,
                        color_rate: 0.6,
                        color: Rgba::rgb(0.15, 0.85, 0.35),
                        ..ColorSmudgeParams::default()
                    }))
                }
            };

            let mut dense = clone_img(&base);
            let mut sparse = SparseImage::from_dense(&base);
            let mut cap_d = crate::tile_patch::TileCapture::new();
            cap_d.capture(&dense, Rect::new([0, 0], [w as i32 - 1, h as i32 - 1]));
            let mut cap_s = SparseTileCapture::new();
            cap_s.capture(&sparse, Rect::new([0, 0], [w as i32 - 1, h as i32 - 1]));

            let mut init_op_d = mk_op(24.0);
            for p in &points {
                init_op_d.line_to(&mut dense, &p.pen);
            }
            paint_first_on_sparse(&mut sparse, &mut *mk_op(24.0), &points, 40);

            let live_d = LiveStroke::new(cap_d.finish_patch(&dense).unwrap(), points.clone());
            let live_s = LiveStroke::new(cap_s.finish_patch(&sparse).unwrap(), points.clone());
            let mut live_d = live_d;
            let mut live_s = live_s;
            assert_eq!(
                dense.data,
                sparse.to_dense().data,
                "initial paint identical"
            );

            let mut band = BandScratch::new(w, h);
            for &size in &[90.0f32, 14.0, 130.0, 32.0] {
                let pd = live_d.rerender_with_op(
                    &mut dense,
                    mk_op(size),
                    Stabilization::off(),
                    size + 32.0,
                );
                let ps = live_s.rerender_with_op_sparse(
                    &mut sparse,
                    &mut band,
                    mk_op(size),
                    Stabilization::off(),
                    size + 32.0,
                );
                assert_eq!(
                    sparse.to_dense().data,
                    dense.data,
                    "kind={kind} size={size}: sparse rerender must match dense bit-exact"
                );
                assert_eq!(ps.bounds(), pd.bounds(), "patch bounds match");

                // Patch undo/redo round-trip on SparseImage.
                let saved = sparse.to_dense().data;
                ps.restore_before_sparse(&mut sparse);
                let before_img = sparse.to_dense().data;
                ps.restore_after_sparse(&mut sparse);
                assert_eq!(sparse.to_dense().data, saved, "redo restores exact pixels");
                ps.restore_before_sparse(&mut sparse);
                assert_eq!(sparse.to_dense().data, before_img);
                ps.restore_after_sparse(&mut sparse);
                assert_eq!(sparse.to_dense().data, dense.data);
            }
        }
    }
}
