//! Optional tiled `wgpu` canvas display path (`crita-render-wgpu` via `egui_wgpu::CallbackTrait`).
//!
//! Active ONLY when `cc.wgpu_render_state` is `Some` and `CRITA_CPU_COMPOSITOR` is
//! not set to `1`. Headless `egui_kittest` / CPU environments keep the existing
//! `CanvasSource` display path untouched. CPU `self.canvas` is synced lazily only
//! for callers that genuinely read the CPU mirror (`OverlayMode` projection
//! snapshot, eyedropper `pick_at`, diagnostic dumps).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use craft::behavior::kurbo::Point;
use craft::behavior::PixelSize;
use craft::ui::canvas::RasterDisplay;
use craft::ui::contract::Show as _;
use crita_engine::Document;
use crita_render_wgpu::{
    GpuFrame, GpuLayerCompositor, GpuLayerDesc, GpuViewParams, LayerPixels, LayerUpload,
};
use eframe::{egui, egui_wgpu, wgpu};

use crate::app::layers::LayersUiState;
use crate::canvas::DirtyRect;

static RUNTIME_GPU_TOGGLE: AtomicBool = AtomicBool::new(true);

/// `GpuFrame` handles are `Clone` wgpu handles, so `paint` needs no mutex.
struct GpuCanvasCallback {
    frame: GpuFrame,
}

impl egui_wgpu::CallbackTrait for GpuCanvasCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        self.frame.offscreen_buffers(device)
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _callback_resources: &egui_wgpu::CallbackResources,
    ) {
        self.frame.draw(render_pass);
    }
}

struct OutlineCallback {
    frame: crita_render_wgpu::GpuOutlineFrame,
}

impl egui_wgpu::CallbackTrait for OutlineCallback {
    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _callback_resources: &egui_wgpu::CallbackResources,
    ) {
        // egui-wgpu resets the pass viewport to full surface between callbacks
        // (`needs_reset`), so set this outline callback's exact viewport and clip.
        let vp = info.viewport_in_pixels();
        render_pass.set_viewport(
            vp.left_px.max(0) as f32,
            vp.top_px.max(0) as f32,
            vp.width_px.max(0) as f32,
            vp.height_px.max(0) as f32,
            0.0,
            1.0,
        );
        let ppp = info.pixels_per_point;
        let clip_rect = info.clip_rect.intersect(info.viewport);
        let tw = info.screen_size_px[0];
        let th = info.screen_size_px[1];
        let x0 = ((ppp * clip_rect.min.x).round().max(0.0) as u32).clamp(0, tw);
        let y0 = ((ppp * clip_rect.min.y).round().max(0.0) as u32).clamp(0, th);
        let x1 = ((ppp * clip_rect.max.x).round().max(0.0) as u32).clamp(x0, tw);
        let y1 = ((ppp * clip_rect.max.y).round().max(0.0) as u32).clamp(y0, th);
        render_pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
        if x1 > x0 && y1 > y0 {
            self.frame.draw(render_pass);
        }
    }
}

pub(crate) struct CanvasGpuState {
    device: Option<wgpu::Device>,
    queue: Option<wgpu::Queue>,
    target_format: wgpu::TextureFormat,
    pub(crate) enabled_env: bool,
    compositor: Option<GpuLayerCompositor>,
    outline_renderer: Option<crita_render_wgpu::GpuOutlineRenderer>,
    pending_pixel_dirty: Option<DirtyRect>,
    pending_full_check: bool,
    pub(crate) cpu_stale: bool,
    pub(crate) cpu_stale_full: bool,
    pub(crate) cpu_stale_rect: Option<DirtyRect>,
    uploaded_thumb_revs: HashMap<u64, u64>,
    last_doc_size: (usize, usize),
    pub(crate) last_upload_tiles: usize,
    #[cfg(test)]
    force_gpu_for_test: bool,
}

fn dirty_union(a: Option<DirtyRect>, b: DirtyRect) -> DirtyRect {
    match a {
        Some(prev) => DirtyRect {
            min: [prev.min[0].min(b.min[0]), prev.min[1].min(b.min[1])],
            max: [prev.max[0].max(b.max[0]), prev.max[1].max(b.max[1])],
        },
        None => b,
    }
}

fn dirty_to_pixel_rect(d: DirtyRect) -> crita_render::PixelRect {
    crita_render::PixelRect::new(
        d.min[0] as i32,
        d.min[1] as i32,
        d.max[0] as i32 + 1,
        d.max[1] as i32 + 1,
    )
}

impl CanvasGpuState {
    pub(crate) fn new(rs: Option<&egui_wgpu::RenderState>, initial_size: (usize, usize)) -> Self {
        let enabled_env = !std::env::var_os("CRITA_CPU_COMPOSITOR").is_some_and(|v| v == "1");
        let Some(rs) = rs else {
            return Self {
                device: None,
                queue: None,
                target_format: wgpu::TextureFormat::Bgra8Unorm,
                enabled_env: false,
                compositor: None,
                outline_renderer: None,
                pending_pixel_dirty: None,
                pending_full_check: false,
                cpu_stale: false,
                cpu_stale_full: false,
                cpu_stale_rect: None,
                uploaded_thumb_revs: HashMap::new(),
                last_doc_size: initial_size,
                last_upload_tiles: 0,
                #[cfg(test)]
                force_gpu_for_test: false,
            };
        };
        let device = rs.device.clone();
        let queue = rs.queue.clone();
        let target_format = rs.target_format;
        let compositor = GpuLayerCompositor::new(&device, target_format);
        let outline_renderer = crita_render_wgpu::GpuOutlineRenderer::new(&device);
        Self {
            device: Some(device),
            queue: Some(queue),
            target_format,
            enabled_env,
            compositor: Some(compositor),
            outline_renderer: Some(outline_renderer),
            pending_pixel_dirty: None,
            pending_full_check: true,
            cpu_stale: false,
            cpu_stale_full: false,
            cpu_stale_rect: None,
            uploaded_thumb_revs: HashMap::new(),
            last_doc_size: initial_size,
            last_upload_tiles: 0,
            #[cfg(test)]
            force_gpu_for_test: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_force_gpu_for_test(&mut self, on: bool) {
        self.force_gpu_for_test = on;
    }

    pub(crate) fn is_gpu_enabled(&self) -> bool {
        #[cfg(test)]
        if self.force_gpu_for_test {
            return true;
        }
        self.enabled_env && RUNTIME_GPU_TOGGLE.load(Ordering::Relaxed) && self.compositor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn set_runtime_enabled(&mut self, on: bool) {
        RUNTIME_GPU_TOGGLE.store(on, Ordering::Relaxed);
    }

    /// Can GPU draw this frame (`>12` layers use multi-pass ping-pong chunking)?
    pub(crate) fn gpu_usable_for_doc(&self, _doc: &Document) -> bool {
        self.is_gpu_enabled()
    }

    pub(crate) fn mark_rect(&mut self, r: DirtyRect) {
        self.pending_pixel_dirty = Some(dirty_union(self.pending_pixel_dirty, r));
        self.cpu_stale = true;
        if !self.cpu_stale_full {
            self.cpu_stale_rect = Some(dirty_union(self.cpu_stale_rect, r));
        }
    }

    pub(crate) fn mark_full(&mut self) {
        self.pending_full_check = true;
        self.cpu_stale = true;
        self.cpu_stale_full = true;
        self.cpu_stale_rect = None;
    }

    pub(crate) fn invalidate_for_document(&mut self, w: usize, h: usize) {
        if let Some(c) = self.compositor.as_mut() {
            c.clear_all_layer_caches();
        }
        self.uploaded_thumb_revs.clear();
        self.pending_pixel_dirty = None;
        self.pending_full_check = false;
        self.cpu_stale = false;
        self.cpu_stale_full = false;
        self.cpu_stale_rect = None;
        self.last_doc_size = (w, h);
    }

    /// Uploads queued dirty layer tiles once per frame and updates `uploaded_thumb_revs`.
    /// Returns upload duration in ms for telemetry (`comp` window).
    pub(crate) fn sync_uploads_for_frame(
        &mut self,
        doc: &Document,
        layers_ui: &LayersUiState,
    ) -> f64 {
        let t0 = Instant::now();
        let (dw, dh) = (doc.width, doc.height);
        if self.last_doc_size != (dw, dh) {
            self.invalidate_for_document(dw, dh);
            self.pending_full_check = true;
        }
        let Some(comp) = self.compositor.as_mut() else {
            return 0.0;
        };
        let Some(device) = self.device.as_ref() else {
            return 0.0;
        };
        let Some(queue) = self.queue.as_ref() else {
            return 0.0;
        };

        // Layer removal drops stale rev entries immediately; GPU cache pruning
        // runs inside `upload_dirty_tiles` / `prepare_frame`.
        self.uploaded_thumb_revs
            .retain(|id, _| doc.layers.iter().any(|l| l.id.0 == *id));

        let active_layer = doc.active;
        let dirty_pixel_rect = self.pending_pixel_dirty.take();
        let full_check = self.pending_full_check;
        self.pending_full_check = false;

        if dirty_pixel_rect.is_some() || full_check {
            for l in &doc.layers {
                let rev = layers_ui.thumb_rev(l.id);
                let rev_changed = self.uploaded_thumb_revs.get(&l.id.0).copied() != Some(rev);
                if full_check && rev_changed {
                    comp.mark_layer_dirty(
                        l.id.0,
                        crita_render::PixelRect::of_size(l.image.width(), l.image.height()),
                    );
                } else if let Some(pr) = dirty_pixel_rect {
                    if l.id == active_layer {
                        comp.mark_layer_dirty(l.id.0, dirty_to_pixel_rect(pr));
                    } else if rev_changed {
                        // A non-active layer's rev may reflect edits outside `pr`.
                        comp.mark_layer_dirty(
                            l.id.0,
                            crita_render::PixelRect::of_size(l.image.width(), l.image.height()),
                        );
                    }
                }
            }
        }

        let uploads: Vec<LayerUpload<'_>> = doc
            .layers
            .iter()
            .map(|l| LayerUpload {
                id: l.id.0,
                image: LayerPixels::Sparse(&l.image),
            })
            .collect();
        comp.upload_dirty_tiles(device, queue, &uploads);
        self.last_upload_tiles = comp.last_upload_stats().tiles_uploaded;

        self.uploaded_thumb_revs.clear();
        for l in &doc.layers {
            self.uploaded_thumb_revs
                .insert(l.id.0, layers_ui.thumb_rev(l.id));
        }
        t0.elapsed().as_secs_f64() * 1000.0
    }

    pub(crate) fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }
}

/// Computes `frag_to_doc` and `footprint` for a `CanvasView` at `pixels_per_point`.
fn view_params_for_canvas_view(
    target_format: wgpu::TextureFormat,
    view: &craft::behavior::CanvasView,
    doc_w: u32,
    doc_h: u32,
    ppp: f32,
) -> Option<GpuViewParams> {
    let p0 = view.to_screen(Point::new(0.0, 0.0));
    let px = view.to_screen(Point::new(1.0, 0.0));
    let py = view.to_screen(Point::new(0.0, 1.0));
    let p0x = p0.x * ppp;
    let p0y = p0.y * ppp;
    let ax = (px.x - p0.x) * ppp;
    let ay = (px.y - p0.y) * ppp;
    let bx = (py.x - p0.x) * ppp;
    let by = (py.y - p0.y) * ppp;
    let det = ax * by - bx * ay;
    if !det.is_finite() || det.abs() < 1e-9 {
        return None;
    }
    let m00 = by / det;
    let m01 = -bx / det;
    let m10 = -ay / det;
    let m11 = ax / det;
    let tx = -(m00 * p0x + m01 * p0y);
    let ty = -(m10 * p0x + m11 * p0y);
    let scale_px_per_doc = (ax * ax + ay * ay).sqrt();
    let footprint = if scale_px_per_doc > 1e-6 {
        (1.0 / scale_px_per_doc).max(1.0)
    } else {
        1.0
    };
    Some(
        GpuViewParams {
            target_format,
            doc_w,
            doc_h,
            frag_to_doc: [m00, m01, m10, m11, tx, ty],
            footprint,
            tap_n: 1,
            paper: Some(crita_brush_engine::Rgba::WHITE),
            clip_rect: Some([
                (view.rect.min.x * ppp).floor(),
                (view.rect.min.y * ppp).floor(),
                (view.rect.max.x * ppp).ceil(),
                (view.rect.max.y * ppp).ceil(),
            ]),
        }
        .area_filter(),
    )
}

/// Draws the GPU-composited canvas via craft's `RasterDisplay::painted` so
/// craft keeps checkerboard/border/canvas overlays and exact view placement,
/// and brush cursors/controls still paint on top of the picture.
pub(crate) fn paint_gpu_canvas_display(
    ui: &mut egui::Ui,
    body_rect: egui::Rect,
    doc: &Document,
    gpu: &mut CanvasGpuState,
    ppp: f32,
    outline: Option<crita_render_wgpu::OutlineDrawData>,
) {
    let target_format = gpu.target_format();
    let Some(compositor) = gpu.compositor.as_mut() else {
        return;
    };
    let (Some(device), Some(queue)) = (gpu.device.as_ref(), gpu.queue.as_ref()) else {
        return;
    };

    let size = PixelSize::new(doc.width as u32, doc.height as u32);
    let display = RasterDisplay::painted(
        "",
        size,
        craft::ui::canvas::AppPaint::new(move |painter, view| {
            let Some(mut vparams) = view_params_for_canvas_view(
                target_format,
                &view,
                doc.width as u32,
                doc.height as u32,
                ppp,
            ) else {
                return;
            };
            vparams.paper = doc.paper;
            let descs: Vec<GpuLayerDesc<'_>> = doc
                .layers
                .iter()
                .map(|l| GpuLayerDesc {
                    id: l.id.0,
                    image: LayerPixels::Sparse(&l.image),
                    opacity: l.opacity,
                    visible: l.visible,
                    blend: crate::app::layers::layer_blend_to_render(l.blend_mode),
                })
                .collect();
            if let Ok(frame) = compositor.prepare_frame(device, queue, &descs, &vparams) {
                let cb =
                    egui_wgpu::Callback::new_paint_callback(view.rect, GpuCanvasCallback { frame });
                painter.painter.add(cb);
            }
        }),
    );
    let _ = display.show_at(ui, body_rect);

    // Draw outline after the pasteboard, picture and page border, clipped to
    // `body_rect` (Krita `widgetRect & canvasWidget->rect()`), so it extends
    // across the pasteboard and never leaks into side panels.
    if let (Some(or), Some(data)) = (gpu.outline_renderer.as_mut(), outline.as_ref()) {
        let od = crita_render_wgpu::OutlineDrawData {
            vertices: data.vertices.clone(),
            color: data.color,
            viewport_rect: [
                body_rect.min.x,
                body_rect.min.y,
                body_rect.width(),
                body_rect.height(),
            ],
        };
        let o_frame = or.prepare_draw(device, queue, target_format, &od);
        let o_cb =
            egui_wgpu::Callback::new_paint_callback(body_rect, OutlineCallback { frame: o_frame });
        ui.painter().with_clip_rect(body_rect).add(o_cb);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn headless_fallback_and_lazy_cpu_mirror_sync_work() {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        // `_new_kittest` has no wgpu_render_state -> GPU compositor is inactive.
        let mut app = crate::app::CritaApp::with_decision(&cc, crate::window::decide());
        assert!(!app.gpu_canvas.is_gpu_enabled());
        app.gpu_canvas.set_runtime_enabled(false);
        assert!(!app.gpu_canvas.is_gpu_enabled());
        app.gpu_canvas.set_runtime_enabled(true);
        assert!(!app.gpu_canvas.is_gpu_enabled());

        // Simulate a layer pixel change with GPU-skipped mirror update, then verify lazy sync.
        let w = app.document.width;
        app.document.active_layer_mut().image =
            crita_brush_engine::SparseImage::from_dense(&crita_brush_engine::Image::new(
                w,
                app.document.height,
                crita_brush_engine::Rgba {
                    r: 0.8,
                    g: 0.2,
                    b: 0.4,
                    a: 1.0,
                },
            ));
        app.gpu_canvas.mark_rect(crate::canvas::DirtyRect {
            min: [0, 0],
            max: [w - 1, app.document.height - 1],
        });
        assert!(app.gpu_canvas.cpu_stale);
        let expected = app.compute_cpu_projection();
        app.sync_cpu_canvas_mirror();
        assert!(!app.gpu_canvas.cpu_stale);
        let canvas = app.canvas.as_ref().expect("synced mirror");
        assert_eq!(canvas.data.len(), expected.data.len());
        for (a, b) in canvas.data.iter().zip(&expected.data) {
            assert_eq!(
                (a.r.to_bits(), a.g.to_bits(), a.b.to_bits(), a.a.to_bits()),
                (b.r.to_bits(), b.g.to_bits(), b.b.to_bits(), b.a.to_bits())
            );
        }
        // OverlayMode projection snapshot also returns fresh projection when stale.
        app.gpu_canvas.mark_full();
        assert!(app.gpu_canvas.cpu_stale);
    }

    #[test]
    fn pick_at_reads_fresh_pixel_when_stale_without_clearing_stale_flag() {
        use crita_brush_engine::Rgba;
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = crate::app::CritaApp::with_decision(&cc, crate::window::decide());
        let w = app.document.width;
        let h = app.document.height;
        let (ix, iy) = (w / 2, h / 2);
        // Layer 0 bottom and active layer: modify active layer AFTER dirty mark so
        // `self.canvas` mirror is stale relative to document.
        app.gpu_canvas.mark_rect(crate::canvas::DirtyRect {
            min: [0, 0],
            max: [w - 1, h - 1],
        });
        assert!(app.gpu_canvas.cpu_stale);
        let target = Rgba {
            r: 0.8,
            g: 0.3,
            b: 0.2,
            a: 1.0,
        };
        app.document
            .active_layer_mut()
            .image
            .set_pixel(ix, iy, target);
        app.pick_at((ix as f32 + 0.5, iy as f32 + 0.5));
        assert!(
            app.gpu_canvas.cpu_stale,
            "pick_at must not trigger full mirror sync when stale"
        );
        let over = |v: f32| (v * target.a + (1.0 - target.a)).clamp(0.0, 1.0);
        assert_eq!(app.brush_color.r.to_bits(), over(target.r).to_bits());
        assert_eq!(app.brush_color.g.to_bits(), over(target.g).to_bits());
        assert_eq!(app.brush_color.b.to_bits(), over(target.b).to_bits());
    }

    #[test]
    fn prepare_overlay_projection_mirror_only_syncs_when_overlay_mode_on() {
        let ctx = eframe::egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = crate::app::CritaApp::with_decision(&cc, crate::window::decide());
        let w = app.document.width;
        app.gpu_canvas.mark_rect(crate::canvas::DirtyRect {
            min: [0, 0],
            max: [w - 1, app.document.height - 1],
        });
        app.prepare_overlay_projection_mirror();
        assert!(
            app.gpu_canvas.cpu_stale,
            "OverlayMode OFF must leave cpu_stale untouched"
        );

        app.tools.engine_id = "colorsmudge".to_owned();
        app.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
            overlay_mode: true,
            ..Default::default()
        });
        app.prepare_overlay_projection_mirror();
        assert!(
            !app.gpu_canvas.cpu_stale,
            "OverlayMode ON must sync and clear cpu_stale"
        );
        // Subsequent snapshot reads clean self.canvas without dirty work: over
        // default white paper it is opaque; with paper = None it is an exact clone.
        let snap = app
            .overlay_projection_snapshot_for(&app.tools)
            .expect("overlay snapshot");
        let canvas = app.canvas.as_ref().expect("synced mirror");
        assert_eq!(snap.data.len(), canvas.data.len());
        assert!(snap.data.iter().all(|p| p.a.to_bits() == 1.0f32.to_bits()));
        app.document.paper = None;
        let transparent_snap = app
            .overlay_projection_snapshot_for(&app.tools)
            .expect("overlay snapshot");
        let canvas = app.canvas.as_ref().expect("synced mirror");
        for (a, b) in transparent_snap.data.iter().zip(&canvas.data) {
            assert_eq!(
                (a.r.to_bits(), a.a.to_bits()),
                (b.r.to_bits(), b.a.to_bits())
            );
        }
    }
}
