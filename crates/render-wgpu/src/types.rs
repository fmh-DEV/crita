use crita_brush_engine::sparse::SparseImage;
use crita_brush_engine::{Image, Rgba};
use crita_render::LayerBlend;

/// Layer metadata + image reference for uniform preparation.
/// Layer pixel reference for GPU composition (dense `Image` or `SparseImage`).
#[derive(Clone, Copy)]
pub enum LayerPixels<'a> {
    Dense(&'a Image),
    Sparse(&'a SparseImage),
}

impl<'a> LayerPixels<'a> {
    pub fn width(self) -> usize {
        match self {
            LayerPixels::Dense(i) => i.width,
            LayerPixels::Sparse(s) => s.width(),
        }
    }

    pub fn height(self) -> usize {
        match self {
            LayerPixels::Dense(i) => i.height,
            LayerPixels::Sparse(s) => s.height(),
        }
    }

    pub fn as_dense(self) -> Option<&'a Image> {
        match self {
            LayerPixels::Dense(i) => Some(i),
            LayerPixels::Sparse(_) => None,
        }
    }
}

impl<'a> From<&'a Image> for LayerPixels<'a> {
    fn from(v: &'a Image) -> Self {
        LayerPixels::Dense(v)
    }
}

impl<'a> From<&'a SparseImage> for LayerPixels<'a> {
    fn from(v: &'a SparseImage) -> Self {
        LayerPixels::Sparse(v)
    }
}

#[derive(Clone, Copy)]
pub struct GpuLayerDesc<'a> {
    pub id: u64,
    pub image: LayerPixels<'a>,
    pub opacity: f32,
    pub visible: bool,
    pub blend: LayerBlend,
}

/// Layer pixel reference for dirty tile upload.
#[derive(Clone, Copy)]
pub struct LayerUpload<'a> {
    pub id: u64,
    pub image: LayerPixels<'a>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadStats {
    pub tiles_uploaded: usize,
    pub bytes_uploaded: u64,
    pub tile_arrays_created: usize,
}

/// Per-frame fragment->document mapping and sampling parameters.
#[derive(Clone, Copy, Debug)]
pub struct GpuViewParams {
    pub target_format: wgpu::TextureFormat,
    pub doc_w: u32,
    pub doc_h: u32,
    /// `[m00, m01, m10, m11, tx, ty]` mapping `@builtin(position).xy` to document px.
    pub frag_to_doc: [f32; 6],
    /// Document pixels per target pixel (1.0 for 1:1 sampling, >1 for minified area filter).
    pub footprint: f32,
    pub tap_n: u32,
    /// Document paper: `Some` opaque color fill, `None` checkerboard preview.
    pub paper: Option<Rgba>,
    /// Optional target-space clip rect `[min_x, min_y, max_x, max_y]` in
    /// physical `@builtin(position)` pixels (bounds multi-pass ping-pong size
    /// to the visible viewport at high zoom).
    pub clip_rect: Option<[f32; 4]>,
}

impl GpuViewParams {
    /// Identity 1:1 mapping for a `width x height` offscreen target covering document `(0..doc_w, 0..doc_h)`.
    pub fn for_1to1_target(target_format: wgpu::TextureFormat, doc_w: u32, doc_h: u32) -> Self {
        Self {
            target_format,
            doc_w,
            doc_h,
            // frag_pos is pixel center (x + 0.5): subtract 0.5 so floor(doc) == x.
            frag_to_doc: [1.0, 0.0, 0.0, 1.0, -0.5, -0.5],
            footprint: 1.0,
            tap_n: 1,
            paper: Some(Rgba::WHITE),
            clip_rect: None,
        }
    }

    /// Area-reduction parameters for minified zoom (ADR-0016).
    pub fn area_filter(mut self) -> Self {
        let fp = self.footprint.max(1.0);
        self.tap_n = if fp <= 1.05 {
            1
        } else if fp <= 2.5 {
            2
        } else {
            4
        };
        self
    }
}

/// Render handles for one frame; `wgpu` handles are `Clone` so passing this into
/// an `egui` callback is cheap and lock-free during `paint`.
#[derive(Clone)]
pub struct GpuFrame {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) offscreen: Vec<GpuOffscreenPass>,
}

#[derive(Clone)]
pub(crate) struct GpuOffscreenPass {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) target_view: wgpu::TextureView,
}

impl GpuFrame {
    /// Draws ONLY the final pass into the caller's render pass (intermediate
    /// passes run beforehand via `encode_offscreen` / `offscreen_buffers`).
    pub fn draw(&self, render_pass: &mut wgpu::RenderPass<'_>) {
        render_pass.set_pipeline(&self.pipeline);
        render_pass.set_bind_group(0, &self.bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }

    /// Encodes intermediate ping-pong passes (`0` commands for `<= 12` layers).
    pub fn encode_offscreen(&self, encoder: &mut wgpu::CommandEncoder) {
        for p in &self.offscreen {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("crita-layer-composite-pingpong"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &p.target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&p.pipeline);
            pass.set_bind_group(0, &p.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Ready-to-submit command buffers for all intermediate passes (`egui_wgpu`
    /// `CallbackTrait::prepare` contract). Empty when single-pass.
    pub fn offscreen_buffers(&self, device: &wgpu::Device) -> Vec<wgpu::CommandBuffer> {
        if self.offscreen.is_empty() {
            return Vec::new();
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("crita-layer-composite-pingpong-enc"),
        });
        self.encode_offscreen(&mut encoder);
        vec![encoder.finish()]
    }

    pub fn offscreen_pass_count(&self) -> usize {
        self.offscreen.len()
    }
}
