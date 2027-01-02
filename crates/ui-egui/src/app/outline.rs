//! Cached brush-tip cursor outline and Krita-contrast CPU fallback (`CritaApp`).
//!
//! The geometry cache is keyed only on tip shape/silhouette inputs — never on
//! brush `size`, `tip.angle`, position or zoom (except the boolean `force_precise`
//! threshold for procedural tips, matching Krita's `alignForZoom >= 2` rule).

use std::sync::{Arc, Weak};

use craft::behavior::CanvasView;
use crita_brush_engine::{
    tip_outline, unit_circle_outline, BrushCompositeOp, BrushOutline, BrushType, GrayTile,
    MaskType, Rgba, TipShape,
};

use super::layers::layer_views_src;
use super::state::{CritaApp, Tool};

pub(crate) const BRUSH_CURSOR_RGB: [f32; 4] = [1.0, 0.0, 1.0, 1.0];
pub(crate) const ERASER_CURSOR_RGB: [f32; 4] = [0.501961, 1.0, 0.501961, 1.0];

const MIN_OUTLINE_DIAMETER_PTS: f32 = 1.0;
const MIN_DIAMETER_TRIGGER_PTS: f32 = 2.0;
const CPU_MAX_SEGMENT_PTS: f32 = 6.0;
const GIANT_CROSS_HALF_PTS: f32 = 7.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BrushOutlineKey {
    Liquify,
    Auto {
        shape: TipShape,
        spikes: u32,
        ratio_bits: u32,
        fade_h_bits: u32,
        fade_v_bits: u32,
        mask_type: MaskType,
        force_precise: bool,
    },
    Sampled {
        ptr: usize,
        width: u32,
        height: u32,
    },
}

#[derive(Default)]
pub(crate) struct BrushOutlineCache {
    key: Option<BrushOutlineKey>,
    bitmap_weak: Option<Weak<[u8]>>,
    outline: BrushOutline,
    compute_count: usize,
}

impl BrushOutlineCache {
    pub(crate) fn get_or_compute(
        &mut self,
        key: BrushOutlineKey,
        bitmap: Option<&GrayTile>,
        compute: impl FnOnce() -> BrushOutline,
    ) -> &BrushOutline {
        let hit = self.key.as_ref() == Some(&key)
            && match &key {
                BrushOutlineKey::Sampled { .. } => {
                    match (self.bitmap_weak.as_ref().and_then(Weak::upgrade), bitmap) {
                        (Some(prev_arc), Some(tile)) => Arc::ptr_eq(&prev_arc, &tile.data),
                        _ => false,
                    }
                }
                BrushOutlineKey::Liquify | BrushOutlineKey::Auto { .. } => true,
            };
        if !hit {
            self.outline = compute();
            self.bitmap_weak = bitmap.map(|t| Arc::downgrade(&t.data));
            self.key = Some(key);
            self.compute_count += 1;
        }
        &self.outline
    }

    #[cfg(test)]
    pub(crate) fn compute_count(&self) -> usize {
        self.compute_count
    }
}

#[derive(Debug)]
pub(crate) struct BrushOutlinePlan {
    pub segments: Vec<[[f32; 2]; 2]>,
    pub color: [f32; 4],
}

pub(crate) fn krita_outline_rgb(src: [f32; 4], dst: [f32; 3]) -> [f32; 3] {
    [
        (src[0] * (1.0 - dst[0])).clamp(0.0, 1.0),
        (src[1] * (1.0 - dst[1])).clamp(0.0, 1.0),
        (src[2] * (1.0 - dst[2])).clamp(0.0, 1.0),
    ]
}

pub(crate) fn krita_outline_color32(src: [f32; 4], dst: [f32; 3]) -> eframe::egui::Color32 {
    let rgb = krita_outline_rgb(src, dst);
    let q = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    eframe::egui::Color32::from_rgb(q(rgb[0]), q(rgb[1]), q(rgb[2]))
}

fn bounds_of_segments(segs: &[[[f32; 2]; 2]]) -> (f32, f32, f32, f32) {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for seg in segs {
        for p in seg {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
    }
    (min_x, min_y, max_x, max_y)
}

impl CritaApp {
    pub(crate) fn brush_outline_key(&self, force_precise: bool) -> BrushOutlineKey {
        if self.tools.engine_id == "deformbrush" {
            return BrushOutlineKey::Liquify;
        }
        let p = &self.tools.brush;
        match p.brush_type {
            BrushType::Auto => BrushOutlineKey::Auto {
                shape: p.tip.shape,
                spikes: p.tip.spikes,
                ratio_bits: p.tip.ratio.to_bits(),
                fade_h_bits: p.tip.fade_h.to_bits(),
                fade_v_bits: p.tip.fade_v.to_bits(),
                mask_type: p.tip.mask_type,
                force_precise,
            },
            BrushType::Predefined | BrushType::Text => BrushOutlineKey::Sampled {
                ptr: Arc::as_ptr(&p.sampled.bitmap.data) as *const u8 as usize,
                width: p.sampled.bitmap.width,
                height: p.sampled.bitmap.height,
            },
        }
    }

    pub(crate) fn brush_is_eraser_color(&self) -> bool {
        self.tool == Tool::Eraser
            || self.tools.transparent_erase
            || self.tools.brush.composite_op == BrushCompositeOp::Erase
    }

    pub(crate) fn brush_outline_plan(
        &mut self,
        view: &CanvasView,
        view_rect: eframe::egui::Rect,
        pointer: eframe::egui::Pos2,
        ppp: f32,
    ) -> Option<BrushOutlinePlan> {
        if !matches!(self.tool, Tool::Brush | Tool::Eraser) {
            return None;
        }
        let is_liquify = self.tools.engine_id == "deformbrush";
        let force_precise = (view.zoom * f64::from(ppp)) >= 2.0;
        let radius_pts = (self.physical_brush_size() * 0.5 * view.zoom as f32).max(0.0);
        let angle = if is_liquify {
            0.0
        } else {
            self.tools.brush.tip.angle
        };
        let key = self.brush_outline_key(force_precise);
        let bitmap = if matches!(key, BrushOutlineKey::Sampled { .. }) {
            Some(&self.tools.brush.sampled.bitmap)
        } else {
            None
        };
        let brush_params = &self.tools.brush;
        let color = if self.brush_is_eraser_color() {
            ERASER_CURSOR_RGB
        } else {
            BRUSH_CURSOR_RGB
        };
        let center = [pointer.x, pointer.y];

        let outline = self
            .brush_outline_cache
            .get_or_compute(key, bitmap, || -> BrushOutline {
                if is_liquify {
                    unit_circle_outline()
                } else {
                    tip_outline(brush_params, force_precise)
                }
            });

        let mut segments = Vec::new();
        if 2.0 * radius_pts < MIN_DIAMETER_TRIGGER_PTS {
            unit_circle_outline().write_line_segments(
                center,
                0.5 * MIN_OUTLINE_DIAMETER_PTS,
                0.0,
                &mut segments,
            );
        } else {
            outline.write_line_segments(center, radius_pts, angle, &mut segments);
        }

        let (min_x, min_y, max_x, max_y) = bounds_of_segments(&segments);
        let (bbox_w, bbox_h) = (max_x - min_x, max_y - min_y);
        if bbox_w + bbox_h > view_rect.width() + view_rect.height() {
            let cx = (min_x + max_x) * 0.5;
            let cy = (min_y + max_y) * 0.5;
            segments.push([
                [cx, cy - GIANT_CROSS_HALF_PTS],
                [cx, cy + GIANT_CROSS_HALF_PTS],
            ]);
            segments.push([
                [cx - GIANT_CROSS_HALF_PTS, cy],
                [cx + GIANT_CROSS_HALF_PTS, cy],
            ]);
        }

        Some(BrushOutlinePlan { segments, color })
    }

    /// CPU contrast fallback: samples `Dst` through `crita_render::composite_pixel_at_src`
    /// (over `document.paper`, or pasteboard outside the document) without touching
    /// `self.canvas`. Segments longer than `6 pt` are subdivided into `<= 6 pt` pieces.
    pub(crate) fn cpu_outline_strokes(
        &self,
        plan: &BrushOutlinePlan,
        view: &CanvasView,
        pasteboard_rgb: [f32; 3],
    ) -> Vec<(
        eframe::egui::Pos2,
        eframe::egui::Pos2,
        eframe::egui::Color32,
    )> {
        let views = layer_views_src(&self.document);
        let mut out = Vec::new();
        for seg in &plan.segments {
            let (a, b) = (seg[0], seg[1]);
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len = (dx * dx + dy * dy).sqrt();
            let n = if len.is_finite() && len > 0.0 {
                ((len / CPU_MAX_SEGMENT_PTS).ceil() as usize).max(1)
            } else {
                1
            };
            let nf = n as f32;
            for k in 0..n {
                let t0 = k as f32 / nf;
                let t1 = (k + 1) as f32 / nf;
                let p0 = [a[0] + dx * t0, a[1] + dy * t0];
                let p1 = [a[0] + dx * t1, a[1] + dy * t1];
                let mid = [(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5];
                let dp = view.to_doc(eframe::egui::pos2(mid[0], mid[1]));
                let (dw, dh) = (self.document.width as f64, self.document.height as f64);
                let dst_rgb = if dp.x >= 0.0 && dp.y >= 0.0 && dp.x < dw && dp.y < dh {
                    let c: Rgba = crita_render::composite_pixel_at_src(
                        &views,
                        dp.x.floor() as usize,
                        dp.y.floor() as usize,
                    );
                    let bg = self
                        .document
                        .paper
                        .map_or(pasteboard_rgb, |p| [p.r, p.g, p.b]);
                    [
                        (c.r * c.a + bg[0] * (1.0 - c.a)).clamp(0.0, 1.0),
                        (c.g * c.a + bg[1] * (1.0 - c.a)).clamp(0.0, 1.0),
                        (c.b * c.a + bg[2] * (1.0 - c.a)).clamp(0.0, 1.0),
                    ]
                } else {
                    pasteboard_rgb
                };
                out.push((
                    eframe::egui::pos2(p0[0], p0[1]),
                    eframe::egui::pos2(p1[0], p1[1]),
                    krita_outline_color32(plan.color, dst_rgb),
                ));
            }
        }
        out
    }

    pub(crate) fn paint_cpu_brush_outline(
        &self,
        ui: &eframe::egui::Ui,
        body_rect: eframe::egui::Rect,
        plan: &BrushOutlinePlan,
        view: &CanvasView,
        pasteboard_rgb: [f32; 3],
    ) {
        let painter = ui.painter().with_clip_rect(body_rect);
        for (a, b, color) in self.cpu_outline_strokes(plan, view, pasteboard_rgb) {
            painter.line_segment([a, b], eframe::egui::Stroke::new(1.0, color));
        }
    }
}
