//! Canvas widget: renders a brush-engine `Image` as a texture with
//! dirty-rect upload, and turns pointer input into stroke events in
//! canvas pixel coordinates.
//!
//! Seeded from apps/playground. Latency contract (golden rule 3): during
//! a stroke only the painted region is uploaded, via
//! `TextureHandle::set_partial`.

use crita_brush_engine::{Image, Rgba};
use eframe::egui;

/// Inclusive pixel-space region of the canvas that changed. The caller
/// computes it: only the caller knows the stroke geometry (the engine's
/// `line_to` returns nothing; the CPU-oracle compositor will own accurate
/// dirty rects when it lands).
#[derive(Clone, Copy)]
pub struct DirtyRect {
    pub min: [usize; 2],
    pub max: [usize; 2],
}

impl DirtyRect {
    /// Region touched by a dab stroke segment from `a` to `b` with the
    /// given brush radius, clamped to the `size` of the canvas. `pad`
    /// includes the 1 px of mask anti-aliasing (brush-engine mask.rs).
    pub fn around(a: (f32, f32), b: (f32, f32), radius: f32, size: [usize; 2]) -> DirtyRect {
        let pad = radius.ceil() + 1.0;
        let min = [
            ((a.0.min(b.0) - pad).floor().max(0.0) as usize).min(size[0] - 1),
            ((a.1.min(b.1) - pad).floor().max(0.0) as usize).min(size[1] - 1),
        ];
        let max = [
            ((a.0.max(b.0) + pad).ceil().max(0.0) as usize).min(size[0] - 1),
            ((a.1.max(b.1) + pad).ceil().max(0.0) as usize).min(size[1] - 1),
        ];
        DirtyRect { min, max }
    }

    /// The smallest rect covering both.
    pub fn union(self, other: DirtyRect) -> DirtyRect {
        DirtyRect {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }
}

/// Pointer input translated to canvas pixel coordinates. Building the
/// `PenSample` (pressure/tilt from the tablet feed, ADR-0003) is the
/// caller's job; the widget only knows geometry.
pub enum CanvasEvent {
    StrokeStarted { pos: (f32, f32) },
    StrokeMoved { pos: (f32, f32) },
    StrokeEnded,
}

/// One canvas on screen: texture handle + fit-to-view drawing + input.
pub struct CanvasView {
    texture: egui::TextureHandle,
    width: usize,
    height: usize,
    /// Physical scale (Retina/HiDPI): canvas pixels = logical pixels × this.
    /// Pointer coordinates are divided by it so the brush engine works in
    /// physical pixels (sharp anti-aliasing).
    pixels_per_point: f32,
}

impl CanvasView {
    pub fn new(ctx: &egui::Context, id: &str, image: &Image, pixels_per_point: f32) -> CanvasView {
        let texture = ctx.load_texture(id, color_image(image), egui::TextureOptions::LINEAR);
        CanvasView {
            texture,
            width: image.width,
            height: image.height,
            pixels_per_point,
        }
    }

    /// Re-point the view at a canvas of a new physical size / display scale.
    /// The texture is re-uploaded by the caller (`upload_all`); here we only
    /// record the new dimensions so the fit-to-view and pointer mapping follow.
    /// `TextureHandle::set` reallocates the GPU texture when the image size
    /// changes, so no new handle is needed.
    pub fn resize(&mut self, image: &Image, pixels_per_point: f32) {
        self.width = image.width;
        self.height = image.height;
        self.pixels_per_point = pixels_per_point;
    }

    /// Re-upload one region — the only upload path during a stroke.
    pub fn upload(&mut self, image: &Image, rect: DirtyRect) {
        let w = rect.max[0] - rect.min[0] + 1;
        let h = rect.max[1] - rect.min[1] + 1;
        let mut pixels = Vec::with_capacity(w * h);
        for y in rect.min[1]..=rect.max[1] {
            for x in rect.min[0]..=rect.max[0] {
                pixels.push(over_white(image.data[y * image.width + x]));
            }
        }
        self.texture.set_partial(
            rect.min,
            egui::ColorImage::new([w, h], pixels),
            egui::TextureOptions::LINEAR,
        );
    }

    /// Full re-upload (resize, clear, undo — anything outside a stroke).
    pub fn upload_all(&mut self, image: &Image) {
        self.texture
            .set(color_image(image), egui::TextureOptions::LINEAR);
    }

    /// Draw the canvas scaled to fit and collect this frame's stroke
    /// events. Same fit-and-map logic as the playground.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<CanvasEvent> {
        let mut events = Vec::new();
        let avail = ui.available_size();
        // Logical dimensions for fit calculation
        let logical_w = self.width as f32 / self.pixels_per_point;
        let logical_h = self.height as f32 / self.pixels_per_point;
        let scale = (avail.x / logical_w)
            .min(avail.y / logical_h)
            .max(0.01);
        let size = egui::vec2(logical_w * scale, logical_h * scale);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::drag());
        ui.painter().image(
            self.texture.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );

        let to_canvas = |pos: egui::Pos2| {
            (
                (pos.x - rect.min.x) * self.width as f32 / rect.width().max(1.0),
                (pos.y - rect.min.y) * self.height as f32 / rect.height().max(1.0),
            )
        };

        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                events.push(CanvasEvent::StrokeStarted {
                    pos: to_canvas(pos),
                });
            }
        }
        if response.dragged() {
            // One point per frame makes a fast stroke a polyline: its corners
            // are the frame samples. Read every pointer move the frame
            // received (the OS rate) so the path follows the input, not the
            // frame clock.
            let moves: Vec<egui::Pos2> = ui.input(|input| {
                input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::PointerMoved(pos) => Some(*pos),
                        _ => None,
                    })
                    .collect()
            });
            let mut last = None;
            for pos in moves {
                // Keep moves slightly outside the canvas: the engine clips and
                // dropping them would cut the path at the edge.
                let canvas = to_canvas(pos);
                if last.is_some_and(|l: (f32, f32)| {
                    (l.0 - canvas.0).abs() < 0.01 && (l.1 - canvas.1).abs() < 0.01
                }) {
                    continue;
                }
                events.push(CanvasEvent::StrokeMoved { pos: canvas });
                last = Some(canvas);
            }
            // A frame with no PointerMoved still has the current pointer.
            if last.is_none() {
                if let Some(pos) = response.interact_pointer_pos() {
                    events.push(CanvasEvent::StrokeMoved {
                        pos: to_canvas(pos),
                    });
                }
            }
        }
        if response.drag_stopped() {
            events.push(CanvasEvent::StrokeEnded);
        }
        events
    }
}

/// Canvas pixels composited over white for display — makes flow build-up
/// (alpha) and the opacity ceiling visible, like the playground.
fn over_white(px: Rgba) -> egui::Color32 {
    let c = |v: f32| ((v * px.a + (1.0 - px.a)).clamp(0.0, 1.0) * 255.0) as u8;
    egui::Color32::from_rgb(c(px.r), c(px.g), c(px.b))
}

pub(crate) fn color_image(image: &Image) -> egui::ColorImage {
    let pixels = image.data.iter().map(|px| over_white(*px)).collect();
    egui::ColorImage::new([image.width, image.height], pixels)
}
