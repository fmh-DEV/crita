//! Live-stroke replay: the last finished stroke kept editable.
//!
//! The last stroke is stored as its pre-stroke `baseline` canvas (shared with
//! the undo snapshot via `Rc`, so no extra full-buffer copy) plus the recorded
//! input points. Re-rendering copies `baseline` back and replays the points with
//! the CURRENT brush — deterministic, the same path as undo/`paint.stroke`. The
//! UI only decides *when* to re-render (checkbox + colour change) and re-uploads
//! the damaged rect; the replay itself lives here in the core.

use std::rc::Rc;

use crita_brush_engine::{Image, PixelBrushParams, Rgba, StrokeCommand, StrokeSample};

/// The last finished stroke kept editable on the canvas (live preview).
///
/// `baseline` is the canvas state *before* this stroke (shared with the
/// `undo_stack` entry via `Rc`, so it costs no extra full-buffer copy).
#[derive(Clone, Debug)]
pub struct LiveStroke {
    pub baseline: Rc<Vec<Rgba>>,
    pub points: Vec<StrokeSample>,
}

impl LiveStroke {
    pub fn new(baseline: Rc<Vec<Rgba>>, points: Vec<StrokeSample>) -> Self {
        LiveStroke { baseline, points }
    }

    /// Re-renders the stroke onto `canvas` with `brush`: restores the
    /// pre-stroke baseline (undoing the previous render, so it never doubles),
    /// then replays the recorded path. Deterministic and allocation-light (the
    /// replay is the same `StrokeCommand` path used for undo/journals).
    pub fn rerender(&self, canvas: &mut Image, brush: PixelBrushParams) {
        // `baseline` and `canvas.data` must have the same length (the canvas
        // was created from this baseline); guard so a mismatched document is a
        // no-op rather than a panic.
        if canvas.data.len() != self.baseline.len() {
            return;
        }
        canvas.data.clone_from_slice(&self.baseline);
        let command = StrokeCommand {
            points: self.points.clone(),
            brush,
        };
        command.play_from_brush(canvas);
    }
}
