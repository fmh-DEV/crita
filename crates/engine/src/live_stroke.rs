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

use crita_brush_engine::{
    Image, PaintOp, PixelBrush, PixelBrushParams, Stabilization, StrokeSample, StrokeSession,
};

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

    /// Re-renders the stroke onto `canvas` with a fresh Pixel Brush op built
    /// from `brush`. Pixel-specific convenience wrapper for `rerender_with_op`.
    pub fn rerender(&mut self, canvas: &mut Image, brush: PixelBrushParams) -> Rect {
        let op = Box::new(PixelBrush::new(brush.clone()));
        self.rerender_with_op(canvas, op, brush.stabilization.clone(), brush.size)
    }

    /// Re-renders the stroke with the caller-supplied fresh `PaintOp` and
    /// `smoothing` (e.g. `ToolState::build_paint_op` for Pixel or ColorSmudge),
    /// so live preview replays the SAME engine that painted the stroke instead
    /// of forcing a Pixel Brush stamp over smudged paint. `brush_size` (document
    /// px) only sizes the extra-tile capture reach and dirty bounds.
    ///
    /// Order matters: restore the base originals and any extra originals first
    /// (so the canvas is back to the pre-stroke state), capture any *new* tiles
    /// the replay will reach (before painting them), then replay. New tiles are
    /// captured **after** the full restore, so they hold the clean original, not
    /// a previous render's ink.
    pub fn rerender_with_op(
        &mut self,
        canvas: &mut Image,
        op: Box<dyn PaintOp>,
        smoothing: Stabilization,
        brush_size: f32,
    ) -> Rect {
        // 1. Restore the pre-stroke canvas (both the base patch and any tiles a
        //    previous, larger re-render had to capture).
        self.patch.restore_into(canvas);
        self.extra.restore_into(canvas);

        // 2. Capture tiles the replay can reach that we do not back up yet,
        //    NOW (canvas is clean), so they hold the pristine original.
        let reach = (brush_size.max(1.0) * 0.5 + 2.0).ceil() as i32;
        if let Some(path) = path_bounds(&self.points) {
            let want = Rect::new(
                [path.min[0] - reach, path.min[1] - reach],
                [path.max[0] + reach, path.max[1] + reach],
            );
            let mut to_capture = UndoTilePatch::default();
            to_capture.capture(canvas, want);
            self.extra.absorb(&to_capture);
        }

        // 3. Replay the recorded path through the stroke filter into `op`.
        let mut session = StrokeSession::new(op, smoothing);
        for &point in &self.points {
            session.point(canvas, point);
        }
        session.finish(canvas);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolState;
    use crita_brush_engine::{Image, PenSample, Rgba, Stabilization, StrokeSample, Surface};
    use std::rc::Rc;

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
    fn rerender_changes_color_and_restores_previous_ink() {
        let mut canvas = Image::new(128, 128, Rgba::rgb(1.0, 1.0, 1.0));
        let points = vec![
            ss(60.0, 64.0, 0.0),
            ss(64.0, 64.0, 16.0),
            ss(68.0, 64.0, 32.0),
        ];
        // Capture the pre-stroke originals (the white canvas under the red stroke).
        let mut patch = UndoTilePatch::default();
        patch.capture(&canvas, Rect::new([52, 56], [76, 72]));
        let mut live = LiveStroke::new(
            Rc::new(patch),
            points.clone(),
            Rect::new([52, 56], [76, 72]),
        );

        live.rerender(&mut canvas, brush(16.0, Rgba::rgb(1.0, 0.0, 0.0)));
        let red = canvas.get(64, 64);
        assert!(
            red.r > 0.6 && red.b < 0.3,
            "centro deve ficar vermelho: {red:?}"
        );

        live.rerender(&mut canvas, brush(16.0, Rgba::rgb(0.0, 0.0, 1.0)));
        let blue = canvas.get(64, 64);
        assert!(
            blue.b > 0.6 && blue.r < 0.3,
            "centro deve virar azul (não roxo/vermelho residual): {blue:?}"
        );
        // Outside the brush reach stays the untouched white background.
        assert!(
            is_white(canvas.get(8, 8)),
            "fora do alcance permanece branco"
        );
    }

    #[test]
    fn rerender_grow_then_shrink_restores_outer_pixels() {
        // 256x256 = 2x2 tiles of 128. Path near x=140,y=200 sits inside tile
        // (1,1) for a small brush, but a big brush reaches into tile (0,1).
        let mut canvas = Image::new(256, 256, Rgba::rgb(1.0, 1.0, 1.0));
        let points = vec![ss(140.0, 200.0, 0.0), ss(144.0, 200.0, 16.0)];
        let mut patch = UndoTilePatch::default();
        // Small-brush reach (size 12 -> 8): rect 132..152 stays in tile (1,1).
        patch.capture(&canvas, Rect::new([132, 192], [152, 208]));
        let mut live = LiveStroke::new(
            Rc::new(patch),
            points.clone(),
            Rect::new([132, 192], [152, 208]),
        );

        // Big brush (size 120 -> reach 62) reaches tile (0,1): (100,200) painted.
        live.rerender(&mut canvas, brush(120.0, Rgba::rgb(1.0, 0.0, 0.0)));
        assert!(
            !is_white(canvas.get(100, 200)),
            "brush grande pinta o pixel distante (100,200)"
        );

        // Small brush: the distant pixel returns to white via `extra` restore.
        live.rerender(&mut canvas, brush(12.0, Rgba::rgb(1.0, 0.0, 0.0)));
        assert!(
            is_white(canvas.get(100, 200)),
            "encolher restaura o pixel externo a branco"
        );
        assert!(
            !is_white(canvas.get(140, 200)),
            "o centro continua pintado com o brush pequeno"
        );
        // dirty_bounds keeps the union (the larger area) from the grow pass.
        assert!(
            live.dirty_bounds.min[0] <= 80 && live.dirty_bounds.max[0] >= 200,
            "dirty_bounds deve conter a área maior (união): {:?}",
            live.dirty_bounds
        );
    }

    #[test]
    fn rerender_with_empty_points_keeps_dirty_bounds_and_restores_canvas() {
        // 64x64 = a single 128 tile; capture the clean original white.
        let mut canvas = Image::new(64, 64, Rgba::rgb(1.0, 1.0, 1.0));
        let mut patch = UndoTilePatch::default();
        patch.capture(&canvas, Rect::new([0, 0], [63, 63]));
        let initial = Rect::new([10, 10], [40, 40]);
        let mut live = LiveStroke::new(Rc::new(patch), Vec::new(), initial);

        // Dirty a pixel manually (simulating leftover ink) before rerender.
        canvas.set_pixel(20, 20, Rgba::rgb(0.0, 0.0, 1.0));
        assert!(
            !is_white(canvas.get(20, 20)),
            "pixel sujado antes do rerender"
        );

        live.rerender(&mut canvas, brush(16.0, Rgba::rgb(1.0, 0.0, 0.0)));
        assert!(
            is_white(canvas.get(20, 20)),
            "pixel sujo restaurado para o branco original"
        );
        assert_eq!(
            live.dirty_bounds, initial,
            "dirty_bounds inicial preservado (sem pontos)"
        );
    }
}
