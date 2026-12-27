//! Stroke lifecycle for [`CritaApp`] (begin/continue/end, live re-render, airbrush).
//!
//! Split out of `state.rs` (mechanical, no behaviour change). A second
//! `impl CritaApp` block — Rust allows multiple impls in the same crate/module
//! tree, and the methods keep the exact same visibility and bodies.

use std::rc::Rc;
use std::time::Instant;

use crita_brush_engine::{
    PenSample, Rgba, Stabilization, StrokeCommand, StrokeSample, StrokeSession,
};
use crita_engine::{LiveStroke, PaintRecorder};
use eframe::egui;

use crate::canvas::DirtyRect;

use super::diagnostics::{dump_canvas, request_window_dump};
use super::state::{dirty_to_rect, UndoEntry};
use super::*;

impl CritaApp {
    /// Stabilization of the current brush (per brush, CSP-style), in the
    /// engine's units. The backing buffer IS the physical document (A4 at its
    /// dpi), so distances are already in document px — no `pixels_per_point`
    /// scaling (that was only needed when the buffer was doc×ppp).
    pub(crate) fn physical_smoothing(&self) -> Stabilization {
        self.tools.physical_smoothing(1.0)
    }

    pub(crate) fn stroke_input(&self, pen: PenSample, time_ms: f64) -> StrokeSample {
        let speed = match self.last_input {
            Some((x, y, t)) => {
                let dt = (time_ms - t).max(1.0);
                let d = ((pen.pos.0 - x).powi(2) + (pen.pos.1 - y).powi(2)).sqrt();
                (f64::from(d) / dt / 2.0).clamp(0.0, 1.0) as f32
            }
            None => 0.0,
        };
        StrokeSample::new(pen, speed, time_ms)
    }

    /// Starts a brush stroke at a physical canvas position. `time_s` is the
    /// pass time; samples carry it into the smoother.
    /// Copies the colour panel's current paint state into the core `ToolState`
    /// (the single source of truth). Called before any painting/replay so the
    /// engine always sees the up-to-date foreground/background/erase flag.
    pub(crate) fn sync_tools_color(&mut self) {
        self.tools.foreground = Rgba {
            r: self.brush_color.r,
            g: self.brush_color.g,
            b: self.brush_color.b,
            a: 1.0,
        };
        let bg = self.color_ctx.background();
        self.tools.background = Rgba {
            r: bg.r,
            g: bg.g,
            b: bg.b,
            a: 1.0,
        };
        self.tools.transparent_erase = self.color_ctx.no_color();
    }

    pub(crate) fn begin_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        self.sync_tools_color();
        // Start the incremental undo recorder for this stroke (no full-buffer
        // snapshot): the tiles this segment touches are backed up *before* they
        // are painted, in the callbacks below.
        self.stroke_recorder = Some(PaintRecorder::new());
        // A new stroke takes over the live-preview role. The previous live
        // stroke is already baked into the canvas (and into this snapshot), so
        // it is safe to drop its baseline now; `end_stroke` re-establishes the
        // live state for the stroke starting here.
        self.live_stroke = None;
        let c = self.brush_color;
        self.color_history.retain(|h| *h != c);
        self.color_history.insert(0, c);
        self.color_history.truncate(16);
        let brush = self.current_brush();
        // The recorded command carries the PHYSICAL brush (size/device_scale/
        // stabilization), so replay is deterministic regardless of DPI.
        self.stroke_brush = Some(self.physical_brush_params());
        let smoothing = self.physical_smoothing();
        let mut session = StrokeSession::new(brush, smoothing);
        self.stroke_sample = None;
        self.last_input = None;
        // Arm the Airbrush timer for this stroke (dt is measured from here).
        self.airbrush_clock = Some(Instant::now());
        let sample = self.sample(pos.0, pos.1);
        let time_ms = time_s * 1000.0;
        let input = self.stroke_input(sample, time_ms);
        self.stroke_points.clear();
        self.stroke_points.push(input);
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let mut dirty: Option<DirtyRect> = None;
        let mut last = pos;
        // Take the recorder out of `self` so the capture closure can borrow the
        // canvas immutably while the session borrows it mutably (the recorder is
        // independent memory): put it back after.
        // Back up the tiles this segment can paint BEFORE the engine paints.
        // The stabilization filter only emits points on the raw-input segment,
        // so a radius-padded bbox around it is a safe superset.
        if let Some(rec) = self.stroke_recorder.as_mut() {
            let seg = DirtyRect::around(pos, pos, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(seg));
        }
        session.point_with(&mut self.canvas, input, |p| {
            let rect = DirtyRect::around(last, p.pos, radius, size);
            dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
            last = p.pos;
        });
        self.stroke = Some(session);
        self.stroke_sample = Some(sample);
        self.last_input = Some((pos.0, pos.1, time_ms));
        self.last_pos = Some(pos);
        if let Some(rect) = dirty {
            self.canvas_damage.mark(rect);
        }
    }

    pub(crate) fn continue_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        if self.stroke.is_none() {
            return;
        }
        let tablet_current = *self
            .tablet
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(t) = tablet_current {
            if t.pressure <= 0.0 {
                return;
            }
        }
        let sample = self.sample(pos.0, pos.1);
        let time_ms = time_s * 1000.0;
        let input = self.stroke_input(sample, time_ms);
        self.stroke_points.push(input);
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let last = self.last_pos.unwrap_or(pos);
        let mut dirty: Option<DirtyRect> = None;
        // Back up the tiles the segment [last, pos] can paint BEFORE the engine
        // paints (radius-padded bbox is a safe superset of the filtered points).
        if let Some(rec) = self.stroke_recorder.as_mut() {
            let seg = DirtyRect::around(last, pos, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(seg));
        }
        let mut painted = last;
        let session = self.stroke.as_mut().expect("checked above");
        let t0 = Instant::now();
        session.point_with(&mut self.canvas, input, |p| {
            let rect = DirtyRect::around(painted, p.pos, radius, size);
            dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
            painted = p.pos;
        });
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.line_ms_sum += ms;
        self.line_n += 1;
        if ms > self.line_ms_worst {
            self.line_ms_worst = ms;
        }
        self.stroke_sample = Some(sample);
        self.last_input = Some((pos.0, pos.1, time_ms));
        self.last_pos = Some(pos);
        if let Some(rect) = dirty {
            self.canvas_damage.mark(rect);
        }
    }

    pub(crate) fn end_stroke(&mut self, ctx: &egui::Context) {
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        let mut dirty: Option<DirtyRect> = None;
        let last_pos = self.last_pos.unwrap_or((0.0, 0.0));
        // Back up the tiles the finishing tail can paint BEFORE it paints.
        if let Some(rec) = self.stroke_recorder.as_mut() {
            let seg = DirtyRect::around(last_pos, last_pos, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(seg));
        }
        if let Some(session) = self.stroke.as_mut() {
            let mut painted = last_pos;
            session.finish_with(&mut self.canvas, |p| {
                let rect = DirtyRect::around(painted, p.pos, radius, size);
                dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
                painted = p.pos;
            });
        }
        if let Some(rect) = dirty {
            self.canvas_damage.mark(rect);
        }
        if !self.stroke_points.is_empty() {
            let points = std::mem::take(&mut self.stroke_points);
            let brush = self
                .stroke_brush
                .take()
                .unwrap_or_else(|| self.physical_brush_params());
            self.journal.paint_stroke(StrokeCommand {
                points: points.clone(),
                brush,
            });
            // Close the recorder into an `Rc<UndoTilePatch>` shared by the undo
            // stack AND the live stroke (one copy). The patch holds the tiles'
            // pre-stroke originals, captured before painting.
            let dirty_bounds = dirty.map(dirty_to_rect).unwrap_or_default();
            let recorder = self.stroke_recorder.take();
            match recorder.and_then(PaintRecorder::finish) {
                Some(patch) => {
                    self.undo_stack.push(UndoEntry::Tiles(Rc::clone(&patch)));
                    while self.undo_stack.len() > 8 {
                        self.undo_stack.remove(0);
                    }
                    self.live_stroke = Some(LiveStroke::new(patch, points, dirty_bounds));
                }
                None => {
                    // Nothing was captured (e.g. a zero-area stroke): no undo.
                    self.live_stroke = None;
                }
            }
            // Remember the colour this stroke was painted with, so a colour
            // change on the wheel is detected and re-renders it.
            self.live_render_for_color = Some(self.brush_color);
        }
        if std::env::var_os("CRITA_DUMP").is_some() {
            dump_canvas(&self.canvas);
            request_window_dump(ctx);
        }
        self.stroke = None;
        self.stroke_recorder = None;
        self.last_pos = None;
        self.stroke_sample = None;
        self.last_input = None;
        self.airbrush_clock = None;
    }

    /// Re-renders the live (last) stroke in place with the CURRENT tool/engine
    /// (`ToolState::build_paint_op`): restores its pre-stroke baseline, replays
    /// the recorded path, and marks the document dirty. The result is
    /// pixel-identical to having painted the stroke with the current engine
    /// and parameters (Pixel or ColorSmudge). No-op when idle/none.
    pub(crate) fn rerender_live_stroke(&mut self) {
        self.sync_tools_color();
        let op = self.tools.build_paint_op(1.0);
        let smoothing = self.physical_smoothing();
        let brush_size = self.physical_brush_size();
        let Some(live) = self.live_stroke.as_mut() else {
            return;
        };
        // `rerender_with_op` restores only the stroke's original tiles, replays
        // the points, and returns the union rect that changed — so we re-upload
        // only that rect instead of the whole document.
        let dirty = live.rerender_with_op(&mut self.canvas, op, smoothing, brush_size);
        if !dirty.is_empty() {
            self.canvas_damage.mark(DirtyRect {
                min: [dirty.min[0].max(0) as usize, dirty.min[1].max(0) as usize],
                max: [dirty.max[0].max(0) as usize, dirty.max[1].max(0) as usize],
            });
        }
        // Remember the colour this render used so the wheel check is stable.
        self.live_render_for_color = Some(self.brush_color);
    }

    /// Gated live-preview step used by the per-frame hook: re-render the last
    /// stroke only when the editor's "Live Preview" checkbox is on and no
    /// stroke is in flight. Off = edits change the current brush only, the
    /// canvas is left untouched.
    pub(crate) fn maybe_rerender_live_stroke(&mut self) {
        if self.brush_editor.live_preview && self.stroke.is_none() {
            self.rerender_live_stroke();
        }
    }

    /// Airbrush timer step: while a stroke is active on a brush with Airbrush
    /// enabled, feed the frame's elapsed time to the engine, which paints the
    /// time-based dabs (even with the pointer still) and returns the dirty
    /// bbox. The UI only re-uploads that rect — no painting logic here.
    pub(crate) fn airbrush_step(&mut self, ctx: &egui::Context) {
        if self.stroke.is_none() {
            self.airbrush_clock = None;
            return;
        }
        // Fast path: only the Pixel engine has Airbrush, and only when the
        // brush captured for THIS stroke enabled it (editing mid-stroke must
        // not change the active op's behaviour).
        let airbrush_on = self.tools.engine_id == "defaultbrush"
            && self
                .stroke_brush
                .as_ref()
                .is_some_and(|b| b.airbrush.enabled);
        if !airbrush_on {
            return;
        }
        let now = Instant::now();
        let dt = match self.airbrush_clock {
            Some(prev) => (now - prev).as_secs_f32(),
            None => 0.0,
        };
        self.airbrush_clock = Some(now);
        // Capture the tiles the airbrush dabs can reach (around the last pointer
        // position, within the brush radius) BEFORE the engine paints them, so
        // undo/live-preview can restore them.
        let radius = self.dirty_radius();
        let size = [self.canvas.width, self.canvas.height];
        if let (Some(rec), Some(last)) = (self.stroke_recorder.as_mut(), self.last_pos) {
            let rect = DirtyRect::around(last, last, radius, size);
            rec.capture(&self.canvas, dirty_to_rect(rect));
        }
        let Some(session) = self.stroke.as_mut() else {
            return;
        };
        if let Some((min, max)) = session.tick_airbrush(&mut self.canvas, dt) {
            self.canvas_damage.mark(DirtyRect { min, max });
        }
        // Keep animating while the stroke is alive (the pointer may be still).
        ctx.request_repaint();
    }
}
