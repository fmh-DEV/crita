//! Stroke lifecycle for [`CritaApp`] (begin/continue/end, live re-render, airbrush).
//!
//! Split out of `state.rs` (mechanical, no behaviour change). A second
//! `impl CritaApp` block — Rust allows multiple impls in the same crate/module
//! tree, and the methods keep the exact same visibility and bodies.

use std::time::Instant;

use crita_brush_engine::SPARSE_TILE_SIZE;
use crita_brush_engine::{
    BandScratch, PenSample, Rgba, Stabilization, StrokeSample, StrokeSession,
};
use crita_engine::{LayerId, LiveStroke, SparseTileCapture};
use eframe::egui;

use crate::canvas::DirtyRect;

use super::diagnostics::{dump_canvas, request_window_dump};
use super::state::dirty_to_rect;
use super::*;

fn ensure_stroke_band(
    slot: &mut Option<(LayerId, BandScratch)>,
    layer_id: LayerId,
    w: usize,
    h: usize,
) -> &mut BandScratch {
    let recreate = match slot.as_ref() {
        Some((id, band)) => *id != layer_id || band.full_width() != w || band.full_height() != h,
        None => true,
    };
    if recreate {
        *slot = Some((layer_id, BandScratch::new(w, h)));
    }
    &mut slot.as_mut().expect("just ensured").1
}

/// Applies deferred out-of-band pixel writes onto `layer` after capturing the
/// affected `before` tiles in `rec` (never touched during the dab itself), and
/// unions them into the display `dirty` rect. Prunes tiles left all transparent.
fn apply_stroke_oob(
    layer: &mut crita_brush_engine::SparseImage,
    oob: Vec<(usize, usize, Rgba)>,
    rec: Option<&mut SparseTileCapture>,
    dirty: &mut Option<DirtyRect>,
) {
    if oob.is_empty() {
        return;
    }
    let (w, h) = (layer.width(), layer.height());
    if w == 0 || h == 0 {
        return;
    }
    let mut tile_keys = std::collections::BTreeSet::new();
    for &(x, y, _) in &oob {
        if x < w && y < h {
            tile_keys.insert(((x / SPARSE_TILE_SIZE) as u32, (y / SPARSE_TILE_SIZE) as u32));
        }
    }
    if let Some(rec) = rec {
        for &(tx, ty) in &tile_keys {
            let x0 = (tx as usize * SPARSE_TILE_SIZE) as i32;
            let y0 = (ty as usize * SPARSE_TILE_SIZE) as i32;
            let x1 = ((tx as usize + 1) * SPARSE_TILE_SIZE - 1).min(w - 1) as i32;
            let y1 = ((ty as usize + 1) * SPARSE_TILE_SIZE - 1).min(h - 1) as i32;
            rec.capture(layer, crita_engine::Rect::new([x0, y0], [x1, y1]));
        }
    }
    for &(x, y, _) in &oob {
        if x < w && y < h {
            let r = DirtyRect {
                min: [x, y],
                max: [x, y],
            };
            *dirty = Some(dirty.map_or(r, |d| d.union(r)));
        }
    }
    for (x, y, c) in oob {
        layer.set_pixel(x, y, c);
    }
    for (tx, ty) in tile_keys {
        layer.prune_tile(tx, ty);
    }
}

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

    fn mark_stroke_dirty(&mut self, rect: DirtyRect) {
        if self.defer_stroke_recompose {
            self.pending_stroke_dirty =
                Some(self.pending_stroke_dirty.map_or(rect, |d| d.union(rect)));
            self.layers_ui.mark_thumb_dirty(self.document.active);
        } else {
            self.recompose_display_dirty(rect);
            self.layers_ui.mark_thumb_dirty(self.document.active);
        }
    }

    pub(crate) fn flush_stroke_dirty(&mut self) {
        if let Some(rect) = self.pending_stroke_dirty.take() {
            self.recompose_display_dirty(rect);
        }
    }

    pub(crate) fn begin_stroke(&mut self, pos: (f32, f32), time_s: f64) {
        if self.document.active_layer().locked {
            self.doc_io.status = Some(crate::i18n::t("Layer is locked"));
            return;
        }
        self.doc_io.pending_discard = None;
        self.sync_tools_color();
        // Start the incremental undo recorder for this stroke (no full-buffer
        // snapshot): the tiles this segment touches are backed up *before* they
        // are painted, in the callbacks below.
        self.stroke_recorder = Some(SparseTileCapture::new());
        // A new stroke takes over the live-preview role. The previous live
        // stroke is already baked into the canvas (and into this snapshot), so
        // it is safe to drop its baseline now; `end_stroke` re-establishes the
        // live state for the stroke starting here.
        self.live_stroke = None;
        if self.tool != super::state::Tool::Eraser && !self.tools.transparent_erase {
            let c = self.brush_color;
            self.color_history.retain(|h| *h != c);
            self.color_history.insert(0, c);
            self.color_history.truncate(16);
        }
        self.prepare_overlay_projection_mirror();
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
        let size = [self.document.width, self.document.height];
        let layer_idx = self.document.active_index();
        let layer_id = self.document.layers[layer_idx].id;
        ensure_stroke_band(&mut self.stroke_band, layer_id, size[0], size[1]);
        let mut dirty: Option<DirtyRect> = None;
        let mut last = pos;
        let seg = DirtyRect::around(pos, pos, radius, size);
        {
            let layer = &mut self.document.layers[layer_idx].image;
            if let Some(r) = self.stroke_recorder.as_mut() {
                r.capture(layer, dirty_to_rect(seg));
            }
            let band = &mut self.stroke_band.as_mut().expect("just ensured").1;
            band.prepare(layer, seg.min[1] as i32, seg.max[1] as i32);
            let mut surf = band.surface(layer);
            session.point_with(&mut surf, input, |p| {
                let rect = DirtyRect::around(last, p.pos, radius, size);
                dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
                last = p.pos;
            });
            let oob = surf.take_oob_writes();
            apply_stroke_oob(layer, oob, self.stroke_recorder.as_mut(), &mut dirty);
            band.flush(layer);
        }
        self.stroke = Some(session);
        self.stroke_sample = Some(sample);
        self.last_input = Some((pos.0, pos.1, time_ms));
        self.last_pos = Some(pos);
        if let Some(rect) = dirty {
            self.mark_stroke_dirty(rect);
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
        let size = [self.document.width, self.document.height];
        let layer_idx = self.document.active_index();
        let last = self.last_pos.unwrap_or(pos);
        self.move_events_window = self.move_events_window.saturating_add(1);
        self.moves_this_frame = self.moves_this_frame.saturating_add(1);
        self.move_dist_window += f64::from((pos.0 - last.0).hypot(pos.1 - last.1));
        let mut dirty: Option<DirtyRect> = None;
        let layer_id = self.document.layers[layer_idx].id;
        ensure_stroke_band(&mut self.stroke_band, layer_id, size[0], size[1]);
        let seg = DirtyRect::around(last, pos, radius, size);
        let (ms, oob) = {
            let layer = &mut self.document.layers[layer_idx].image;
            if let Some(rec) = self.stroke_recorder.as_mut() {
                rec.capture(layer, dirty_to_rect(seg));
            }
            let band = &mut self.stroke_band.as_mut().expect("just ensured").1;
            band.prepare(layer, seg.min[1] as i32, seg.max[1] as i32);
            let mut surf = band.surface(layer);
            let mut painted = last;
            let session = self.stroke.as_mut().expect("checked above");
            let t0 = Instant::now();
            session.point_with(&mut surf, input, |p| {
                let rect = DirtyRect::around(painted, p.pos, radius, size);
                dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
                painted = p.pos;
            });
            let ms = t0.elapsed().as_secs_f32() * 1000.0;
            (ms, surf.take_oob_writes())
        };
        {
            let layer = &mut self.document.layers[layer_idx].image;
            apply_stroke_oob(layer, oob, self.stroke_recorder.as_mut(), &mut dirty);
            if let Some((_, band)) = self.stroke_band.as_mut() {
                band.flush(layer);
            }
        }
        self.line_ms_sum += ms;
        self.line_n += 1;
        if ms > self.line_ms_worst {
            self.line_ms_worst = ms;
        }
        self.stroke_sample = Some(sample);
        self.last_input = Some((pos.0, pos.1, time_ms));
        self.last_pos = Some(pos);
        if let Some(rect) = dirty {
            self.mark_stroke_dirty(rect);
        }
    }

    pub(crate) fn end_stroke(&mut self, ctx: &egui::Context) {
        let radius = self.dirty_radius();
        let size = [self.document.width, self.document.height];
        let layer_idx = self.document.active_index();
        let layer_id = self.document.active;
        let mut dirty: Option<DirtyRect> = None;
        let last_pos = self.last_pos.unwrap_or((0.0, 0.0));
        ensure_stroke_band(&mut self.stroke_band, layer_id, size[0], size[1]);
        let seg = DirtyRect::around(last_pos, last_pos, radius, size);
        {
            let layer = &mut self.document.layers[layer_idx].image;
            if let Some(rec) = self.stroke_recorder.as_mut() {
                rec.capture(layer, dirty_to_rect(seg));
            }
            let band = &mut self.stroke_band.as_mut().expect("just ensured").1;
            band.prepare(layer, seg.min[1] as i32, seg.max[1] as i32);
            let mut surf = band.surface(layer);
            if let Some(session) = self.stroke.as_mut() {
                let mut painted = last_pos;
                session.finish_with(&mut surf, |p| {
                    let rect = DirtyRect::around(painted, p.pos, radius, size);
                    dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
                    painted = p.pos;
                });
            }
            let oob = surf.take_oob_writes();
            apply_stroke_oob(layer, oob, self.stroke_recorder.as_mut(), &mut dirty);
            band.flush(layer);
        }
        self.stroke_band = None;
        let finish_patch = if !self.stroke_points.is_empty() {
            self.stroke_recorder
                .take()
                .and_then(|r| r.finish_patch(&self.document.layers[layer_idx].image))
        } else {
            None
        };
        if let Some(rect) = dirty {
            self.mark_stroke_dirty(rect);
        }
        if !self.stroke_points.is_empty() {
            let points = std::mem::take(&mut self.stroke_points);
            self.stroke_brush = None;
            let patch = finish_patch;
            if let Some(patch) = patch {
                let live = LiveStroke::new(patch.clone(), points).with_layer_id(layer_id);
                match self.history.record_paint(layer_id, patch) {
                    Some(id) => {
                        self.live_stroke = Some(live.with_history_id(id));
                        self.doc_io.dirty = true;
                    }
                    None => self.live_stroke = None,
                }
                // Os dirty rects de begin_stroke/continue_stroke/finish_with já
                // cobrem todos os dabs pintados; não recompor a bounding box
                // inteira de tiles (em traço diagonal vira quase o canvas todo).
                self.layers_ui.mark_thumb_dirty(layer_id);
            } else {
                self.live_stroke = None;
            }
            self.live_render_for_color = Some(self.brush_color);
        }
        if std::env::var_os("CRITA_DUMP").is_some() {
            self.sync_cpu_canvas_mirror();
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
        self.prepare_overlay_projection_mirror();
        let op = self.current_brush();
        let smoothing = self.physical_smoothing();
        let reach = self.dirty_radius();
        let Some((id, target_layer_id)) = self
            .live_stroke
            .as_ref()
            .map(|l| (l.history_id, l.layer_id))
        else {
            return;
        };
        let after_patch = {
            let (live_slot, doc) = (&mut self.live_stroke, &mut self.document);
            let Some(live) = live_slot.as_mut() else {
                return;
            };
            let lidx = doc
                .layer_index(live.layer_id)
                .unwrap_or_else(|| doc.active_index());
            let layer_img = &mut doc.layers[lidx].image;
            let mut band = BandScratch::new(layer_img.width(), layer_img.height());
            live.rerender_with_op_sparse(layer_img, &mut band, op, smoothing, reach)
        };
        let bounds = after_patch.bounds();
        if !bounds.is_empty() {
            self.recompose_display_rect(bounds);
            self.layers_ui.mark_thumb_dirty(target_layer_id);
            self.doc_io.dirty = true;
        }
        if !self.history.update_paint(id, after_patch) {
            self.live_stroke = None;
        }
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
        let size = [self.document.width, self.document.height];
        let layer_idx = self.document.active_index();
        let layer_id = self.document.layers[layer_idx].id;
        ensure_stroke_band(&mut self.stroke_band, layer_id, size[0], size[1]);
        let last = self.last_pos.unwrap_or((0.0, 0.0));
        let seg = DirtyRect::around(last, last, radius, size);
        let mut air_dirty: Option<DirtyRect> = None;
        let mut extra_dirty: Option<DirtyRect> = None;
        {
            let layer = &mut self.document.layers[layer_idx].image;
            if let Some(rec) = self.stroke_recorder.as_mut() {
                rec.capture(layer, dirty_to_rect(seg));
            }
            let band = &mut self.stroke_band.as_mut().expect("just ensured").1;
            band.prepare(layer, seg.min[1] as i32, seg.max[1] as i32);
            let (res, oob) = {
                let mut surf = band.surface(layer);
                let res = match self.stroke.as_mut() {
                    Some(session) => session.tick_airbrush(&mut surf, dt),
                    None => None,
                };
                (res, surf.take_oob_writes())
            };
            apply_stroke_oob(layer, oob, self.stroke_recorder.as_mut(), &mut extra_dirty);
            band.flush(layer);
            if let Some((min, max)) = res {
                air_dirty = Some(DirtyRect { min, max });
            }
        }
        if let Some(ed) = extra_dirty {
            air_dirty = Some(air_dirty.map_or(ed, |d| d.union(ed)));
        }
        if let Some(d) = air_dirty {
            let lid = self.document.layers[layer_idx].id;
            self.recompose_display_dirty(d);
            self.layers_ui.mark_thumb_dirty(lid);
        }
        // Keep animating while the stroke is alive (the pointer may be still).
        ctx.request_repaint();
    }
}
