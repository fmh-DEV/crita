//! Phase 1 tiled `wgpu` layer compositor (ADR-0016/0020/0021).
//!
//! Pure GPU/display crate: depends only on `crita-brush-engine`, `crita-render`
//! and `wgpu` (zero GUI/egui dependencies). Core crates never depend on this crate.
//!
//! - Per-layer tile textures are `Texture2DArray` of `512x512` tiles in
//!   `Rgba16Float` (8 bytes/texel: half the VRAM of `Rgba32Float`, filterable and
//!   `textureLoad`-able on every wgpu target with no float-filtering features).
//!   Precision vs the f32 CPU oracle is verified `<= 2e-3` per channel.
//! - GPU tile arrays are allocated lazily only when a layer has dirty pixels with
//!   non-zero alpha; fully empty layers never allocate GPU textures. Untouched
//!   tiles inside an allocated array stay zero-initialized (`TRANSPARENT`).
//! - Dirty uploads write only the `512x512` tiles intersecting dirty rects.
//! - Layer opacity / visibility / blend / z-order changes update ONLY uniform
//!   buffers (`prepare_frame`) — zero texture uploads.
//! - Up to [`MAX_GPU_LAYERS`] (12) visible layers are composited in one pass (binds
//!   12 `texture_2d_array` textures, under the default 16-texture stage limit).
//!   More active layers run as ordered chunks of 12 in an intermediate ping-pong
//!   pass chain (`Rgba16Float` offscreen textures, lazily allocated only when
//!   `active.len() > MAX_GPU_LAYERS`) followed by the final pass on the target.

use std::collections::{BTreeSet, HashMap};

use crita_brush_engine::sparse::{SparseImage, TILE_SIZE as SPARSE_TILE};
use crita_brush_engine::{Image, Rgba};
use crita_render::{LayerBlend, PixelRect};

pub mod wgpu_types_reexport {
    pub use wgpu::{Device, Queue, RenderPass, Texture, TextureFormat};
}

pub const TILE_SIZE: u32 = 512;
pub const MAX_GPU_LAYERS: usize = 12;
const BYTES_PER_F16_TEXEL: usize = 8;
const F32_EPSILON: f32 = f32::EPSILON;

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
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    offscreen: Vec<GpuOffscreenPass>,
}

#[derive(Clone)]
struct GpuOffscreenPass {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    target_view: wgpu::TextureView,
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

struct PingPongGpu {
    w: u32,
    h: u32,
    _textures: [wgpu::Texture; 2],
    views: [wgpu::TextureView; 2],
}

struct LayerTileGpu {
    image_w: u32,
    image_h: u32,
    tile_cols: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

pub struct GpuLayerCompositor {
    format_cache_key: wgpu::TextureFormat,
    module: wgpu::ShaderModule,
    bgl: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    bgl_multi: wgpu::BindGroupLayout,
    pipeline_layout_multi: wgpu::PipelineLayout,
    pipelines_multi: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    base_dummy_view: wgpu::TextureView,
    pingpong: Option<PingPongGpu>,
    globals_buffer: wgpu::Buffer,
    layers_buffer: wgpu::Buffer,
    _dummy_texture: wgpu::Texture,
    dummy_view: wgpu::TextureView,
    layer_tiles: HashMap<u64, LayerTileGpu>,
    dirty: HashMap<u64, Vec<PixelRect>>,
    stats: UploadStats,
    pub last_error: Option<String>,
}

impl GpuLayerCompositor {
    pub fn new(device: &wgpu::Device, initial_target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("crita-layer-composite-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let mut entries = vec![
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ];
        for b in 2..(2 + MAX_GPU_LAYERS as u32) {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: b,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            });
        }
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crita-layer-composite-bgl"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("crita-layer-composite-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let mut multi_entries = Vec::new();
        multi_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        multi_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        for b in 2..(2 + MAX_GPU_LAYERS as u32) {
            multi_entries.push(wgpu::BindGroupLayoutEntry {
                binding: b,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            });
        }
        multi_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 14,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        let bgl_multi = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crita-layer-composite-bgl-multi"),
            entries: &multi_entries,
        });
        let pipeline_layout_multi =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("crita-layer-composite-pl-multi"),
                bind_group_layouts: &[Some(&bgl_multi)],
                immediate_size: 0,
            });

        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("crita-layer-composite-globals"),
            size: 96,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layers_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("crita-layer-composite-layers"),
            size: (MAX_GPU_LAYERS * 48) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let dummy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("crita-layer-composite-dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_view = dummy_texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("crita-layer-composite-dummy-view"),
            format: Some(wgpu::TextureFormat::Rgba16Float),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            usage: None,
            aspect: wgpu::TextureAspect::All,
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: 0,
            array_layer_count: Some(1),
        });

        let mut comp = Self {
            format_cache_key: initial_target_format,
            module,
            bgl,
            pipeline_layout,
            pipelines: HashMap::new(),
            bgl_multi,
            pipeline_layout_multi,
            pipelines_multi: HashMap::new(),
            base_dummy_view: device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("crita-layer-composite-base-dummy"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor {
                    label: Some("crita-layer-composite-base-dummy-view"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    ..Default::default()
                }),
            pingpong: None,
            globals_buffer,
            layers_buffer,
            _dummy_texture: dummy_texture,
            dummy_view,
            layer_tiles: HashMap::new(),
            dirty: HashMap::new(),
            stats: UploadStats::default(),
            last_error: None,
        };
        comp.pipeline_for(device, initial_target_format);
        comp
    }

    pub fn tile_format() -> wgpu::TextureFormat {
        wgpu::TextureFormat::Rgba16Float
    }

    pub fn initial_target_format(&self) -> wgpu::TextureFormat {
        self.format_cache_key
    }

    pub fn last_upload_stats(&self) -> UploadStats {
        self.stats
    }

    pub fn allocated_layer_tile_arrays(&self) -> usize {
        self.layer_tiles.len()
    }

    pub fn has_layer_cache(&self, layer_id: u64) -> bool {
        self.layer_tiles.contains_key(&layer_id)
    }

    /// Size of the lazily allocated multi-pass ping-pong textures (`None` when
    /// multi-pass has never allocated them).
    pub fn pingpong_size(&self) -> Option<(u32, u32)> {
        self.pingpong.as_ref().map(|pp| (pp.w, pp.h))
    }

    pub fn drop_layer_cache(&mut self, layer_id: u64) {
        self.layer_tiles.remove(&layer_id);
        self.dirty.remove(&layer_id);
    }

    pub fn clear_all_layer_caches(&mut self) {
        self.layer_tiles.clear();
        self.dirty.clear();
    }

    fn pipeline_for(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        if let Some(p) = self.pipelines.get(&format) {
            return p.clone();
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("crita-layer-composite-pipeline"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(format, pipeline.clone());
        pipeline
    }

    fn pipeline_multi_for(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        if let Some(p) = self.pipelines_multi.get(&format) {
            return p.clone();
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("crita-layer-composite-pipeline-multi"),
            layout: Some(&self.pipeline_layout_multi),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("fs_main_multi"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines_multi.insert(format, pipeline.clone());
        pipeline
    }

    fn ensure_pingpong(&mut self, device: &wgpu::Device, w: u32, h: u32) -> [wgpu::TextureView; 2] {
        let need_new = match &self.pingpong {
            Some(pp) => pp.w != w || pp.h != h,
            None => true,
        };
        if need_new {
            let make_tex = |label: &str| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
            };
            let t0 = make_tex("crita-pingpong-0");
            let t1 = make_tex("crita-pingpong-1");
            let v0 = t0.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                ..Default::default()
            });
            let v1 = t1.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                ..Default::default()
            });
            self.pingpong = Some(PingPongGpu {
                w,
                h,
                _textures: [t0, t1],
                views: [v0, v1],
            });
        }
        let pp = self.pingpong.as_ref().expect("pingpong just ensured");
        [pp.views[0].clone(), pp.views[1].clone()]
    }

    /// Queues dirty rect (`PixelRect` exclusive `x1`/`y1`, document pixels) for a layer.
    pub fn mark_layer_dirty(&mut self, layer_id: u64, rect: PixelRect) {
        let entry = self.dirty.entry(layer_id).or_default();
        entry.push(rect);
        if entry.len() > 16 {
            // Coalesce into a single bounding box to bound per-frame CPU work.
            let mut x0 = i32::MAX;
            let mut y0 = i32::MAX;
            let mut x1 = i32::MIN;
            let mut y1 = i32::MIN;
            for r in &*entry {
                x0 = x0.min(r.x0);
                y0 = y0.min(r.y0);
                x1 = x1.max(r.x1);
                y1 = y1.max(r.y1);
            }
            entry.clear();
            entry.push(PixelRect::new(x0, y0, x1, y1));
        }
    }

    /// Uploads only dirty `512x512` tiles intersecting queued dirty rects.
    /// Removes cached GPU textures of layers absent from `layers` immediately.
    pub fn upload_dirty_tiles(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layers: &[LayerUpload<'_>],
    ) {
        self.stats = UploadStats::default();
        self.last_error = None;
        let ids: Vec<u64> = layers.iter().map(|l| l.id).collect();
        self.layer_tiles.retain(|id, _| ids.contains(id));
        self.dirty.retain(|id, _| ids.contains(id));

        let max_array_layers = device.limits().max_texture_array_layers;
        for l in layers {
            let rects = match self.dirty.remove(&l.id) {
                Some(r) if !r.is_empty() => r,
                _ => continue,
            };
            let (iw, ih) = (l.image.width() as u32, l.image.height() as u32);
            if iw == 0 || ih == 0 {
                continue;
            }
            let tile_cols = iw.div_ceil(TILE_SIZE);
            let tile_rows = ih.div_ceil(TILE_SIZE);
            let layer_slots = tile_cols.saturating_mul(tile_rows);
            if layer_slots > max_array_layers {
                self.last_error = Some(format!(
                    "layer {} tile count {} exceeds device max_texture_array_layers {}",
                    l.id, layer_slots, max_array_layers
                ));
                continue;
            }

            let mut tiles: BTreeSet<(u32, u32)> = BTreeSet::new();
            for r in &rects {
                let rx0 = r.x0.clamp(0, iw as i32) as u32;
                let ry0 = r.y0.clamp(0, ih as i32) as u32;
                let rx1 = r.x1.clamp(0, iw as i32) as u32;
                let ry1 = r.y1.clamp(0, ih as i32) as u32;
                if rx1 <= rx0 || ry1 <= ry0 {
                    continue;
                }
                let tx0 = rx0 / TILE_SIZE;
                let tx1 = (rx1 - 1) / TILE_SIZE;
                let ty0 = ry0 / TILE_SIZE;
                let ty1 = (ry1 - 1) / TILE_SIZE;
                for ty in ty0..=ty1 {
                    for tx in tx0..=tx1 {
                        tiles.insert((tx, ty));
                    }
                }
            }
            if tiles.is_empty() {
                continue;
            }

            let needs_new = match self.layer_tiles.get(&l.id) {
                Some(g) => g.image_w != iw || g.image_h != ih,
                None => true,
            };
            let mut upload_all_nonempty = false;
            if needs_new {
                // Only allocate a texture array when at least one dirty tile has alpha > 0.
                let any_alpha = match l.image {
                    LayerPixels::Dense(img) => tiles.iter().any(|&(tx, ty)| {
                        tile_has_alpha(img, tx * TILE_SIZE, ty * TILE_SIZE, iw, ih)
                    }),
                    LayerPixels::Sparse(s) => {
                        !s.is_empty()
                            && tiles.iter().any(|&(tx, ty)| {
                                let x0 = (tx * TILE_SIZE) as usize;
                                let y0 = (ty * TILE_SIZE) as usize;
                                !s.is_region_empty(
                                    x0,
                                    y0,
                                    (x0 + TILE_SIZE as usize).min(iw as usize),
                                    (y0 + TILE_SIZE as usize).min(ih as usize),
                                )
                            })
                    }
                };
                if !any_alpha {
                    continue;
                }
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("crita-layer-tile-array"),
                    size: wgpu::Extent3d {
                        width: TILE_SIZE,
                        height: TILE_SIZE,
                        depth_or_array_layers: layer_slots,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: Self::tile_format(),
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("crita-layer-tile-array-view"),
                    format: Some(Self::tile_format()),
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    usage: None,
                    aspect: wgpu::TextureAspect::All,
                    base_mip_level: 0,
                    mip_level_count: Some(1),
                    base_array_layer: 0,
                    array_layer_count: Some(layer_slots),
                });
                self.layer_tiles.insert(
                    l.id,
                    LayerTileGpu {
                        image_w: iw,
                        image_h: ih,
                        tile_cols,
                        texture,
                        view,
                    },
                );
                self.stats.tile_arrays_created += 1;
                upload_all_nonempty = true;
            }

            if upload_all_nonempty {
                // On first texture creation, also upload non-empty tiles outside the dirty rect.
                for ty in 0..tile_rows {
                    for tx in 0..tile_cols {
                        tiles.insert((tx, ty));
                    }
                }
            }

            let gpu = match self.layer_tiles.get(&l.id) {
                Some(g) => g,
                None => continue,
            };
            let mut zero_sub_cache: Option<Vec<u8>> = None;
            let dirty_filter = if upload_all_nonempty {
                None
            } else {
                Some(rects.as_slice())
            };
            for (tx, ty) in tiles {
                if let LayerPixels::Sparse(s) = l.image {
                    let (wcnt, wbytes) = write_sparse_gpu_tile(
                        queue,
                        &gpu.texture,
                        gpu.tile_cols,
                        s,
                        tx,
                        ty,
                        iw,
                        ih,
                        upload_all_nonempty,
                        dirty_filter,
                        &mut zero_sub_cache,
                    );
                    self.stats.tiles_uploaded += wcnt;
                    self.stats.bytes_uploaded += wbytes;
                    continue;
                }
                let LayerPixels::Dense(img) = l.image else {
                    continue;
                };
                let x0 = tx * TILE_SIZE;
                let y0 = ty * TILE_SIZE;
                let w = (iw - x0).min(TILE_SIZE);
                let h = (ih - y0).min(TILE_SIZE);
                if upload_all_nonempty && !tile_has_alpha(img, x0, y0, iw, ih) {
                    // Fresh array textures are zero-initialized (transparent), so skip empty tiles.
                    continue;
                }
                let raw_bytes = pack_tile_f16(img, x0, y0, w, h);
                let bpr = (w as usize * BYTES_PER_F16_TEXEL).div_ceil(256) as u32 * 256;
                let data = align_rows_256(
                    &raw_bytes,
                    w as usize * BYTES_PER_F16_TEXEL,
                    h as usize,
                    bpr,
                );
                let z = ty * gpu.tile_cols + tx;
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &gpu.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: 0, y: 0, z },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bpr),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
                self.stats.tiles_uploaded += 1;
                self.stats.bytes_uploaded += (w as u64) * (h as u64) * (BYTES_PER_F16_TEXEL as u64);
            }
        }
    }

    /// Writes uniforms and builds per-frame draw handles for active visible layers.
    /// Layer opacity / blend / visibility / z-order changes only update uniforms
    /// here — zero texture uploads.
    pub fn prepare_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layers: &[GpuLayerDesc<'_>],
        view: &GpuViewParams,
    ) -> Result<GpuFrame, String> {
        let ids: Vec<u64> = layers.iter().map(|l| l.id).collect();
        self.layer_tiles.retain(|id, _| ids.contains(id));
        self.dirty.retain(|id, _| ids.contains(id));

        let active: Vec<&GpuLayerDesc<'_>> = layers
            .iter()
            .filter(|l| l.visible && l.opacity > 0.0)
            .collect();
        if active.len() > MAX_GPU_LAYERS {
            return self.prepare_frame_multi(device, queue, &active, view);
        }

        let is_srgb = view.target_format.is_srgb();
        let flags: u32 = u32::from(is_srgb);
        let mut gb = Vec::with_capacity(96);
        push_u32(&mut gb, view.doc_w);
        push_u32(&mut gb, view.doc_h);
        push_u32(&mut gb, active.len() as u32);
        push_u32(&mut gb, flags);
        push_u32(&mut gb, view.tap_n.max(1));
        push_u32(&mut gb, 0);
        push_u32(&mut gb, 0);
        push_u32(&mut gb, 0);
        push_f32(&mut gb, view.footprint.max(0.001));
        push_f32(&mut gb, F32_EPSILON);
        push_f32(&mut gb, 0.0);
        push_f32(&mut gb, 0.0);
        for &m in &view.frag_to_doc[..4] {
            push_f32(&mut gb, m);
        }
        push_f32(&mut gb, view.frag_to_doc[4]);
        push_f32(&mut gb, view.frag_to_doc[5]);
        push_f32(&mut gb, 0.0);
        push_f32(&mut gb, 0.0);
        if let Some(p) = view.paper {
            push_f32(&mut gb, p.r);
            push_f32(&mut gb, p.g);
            push_f32(&mut gb, p.b);
            push_f32(&mut gb, 1.0);
        } else {
            push_f32(&mut gb, 0.0);
            push_f32(&mut gb, 0.0);
            push_f32(&mut gb, 0.0);
            push_f32(&mut gb, 0.0);
        }
        debug_assert_eq!(gb.len(), 96);
        queue.write_buffer(&self.globals_buffer, 0, &gb);

        let mut lb = Vec::with_capacity(MAX_GPU_LAYERS * 48);
        let mut texture_views: Vec<wgpu::TextureView> = Vec::with_capacity(MAX_GPU_LAYERS);
        for i in 0..MAX_GPU_LAYERS {
            if let Some(l) = active.get(i) {
                let lw = l.image.width() as u32;
                let lh = l.image.height() as u32;
                if let Some(g) = self.layer_tiles.get(&l.id) {
                    push_u32(&mut lb, lw);
                    push_u32(&mut lb, lh);
                    push_u32(&mut lb, g.tile_cols);
                    push_u32(&mut lb, 0);
                    texture_views.push(g.view.clone());
                } else {
                    // Unallocated (fully empty) layer: zero width/height skips every sample.
                    push_u32(&mut lb, 0);
                    push_u32(&mut lb, 0);
                    push_u32(&mut lb, 1);
                    push_u32(&mut lb, 0);
                    texture_views.push(self.dummy_view.clone());
                }
                push_u32(&mut lb, op_code(l.blend));
                push_u32(&mut lb, 0);
                push_u32(&mut lb, 0);
                push_u32(&mut lb, 0);
                push_f32(&mut lb, l.opacity.clamp(0.0, 1.0));
                push_f32(&mut lb, 0.0);
                push_f32(&mut lb, 0.0);
                push_f32(&mut lb, 0.0);
            } else {
                for _ in 0..8 {
                    push_u32(&mut lb, 0);
                }
                for _ in 0..4 {
                    push_f32(&mut lb, 0.0);
                }
                texture_views.push(self.dummy_view.clone());
            }
        }
        debug_assert_eq!(lb.len(), MAX_GPU_LAYERS * 48);
        queue.write_buffer(&self.layers_buffer, 0, &lb);

        let mut entries = Vec::with_capacity(2 + MAX_GPU_LAYERS);
        entries.push(wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.globals_buffer,
                offset: 0,
                size: None,
            }),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.layers_buffer,
                offset: 0,
                size: None,
            }),
        });
        for (i, tv) in texture_views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: (2 + i) as u32,
                resource: wgpu::BindingResource::TextureView(tv),
            });
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("crita-layer-composite-bg"),
            layout: &self.bgl,
            entries: &entries,
        });
        let pipeline = self.pipeline_for(device, view.target_format);
        Ok(GpuFrame {
            pipeline,
            bind_group,
            offscreen: Vec::new(),
        })
    }

    fn prepare_frame_multi(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        active: &[&GpuLayerDesc<'_>],
        view: &GpuViewParams,
    ) -> Result<GpuFrame, String> {
        // Map document corners into target `@builtin(position)` space via inverse of `frag_to_doc`.
        let f = view.frag_to_doc;
        let det = f[0] * f[3] - f[1] * f[2];
        let (origin_x, origin_y, tw, th) = if det.abs() > 1e-12 {
            let (a, b, c, d) = (f[3] / det, -f[1] / det, -f[2] / det, f[0] / det);
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for (dx, dy) in [
                (0.0, 0.0),
                (view.doc_w as f32, 0.0),
                (0.0, view.doc_h as f32),
                (view.doc_w as f32, view.doc_h as f32),
            ] {
                let rx = a * (dx - f[4]) + b * (dy - f[5]);
                let ry = c * (dx - f[4]) + d * (dy - f[5]);
                min_x = min_x.min(rx);
                max_x = max_x.max(rx);
                min_y = min_y.min(ry);
                max_y = max_y.max(ry);
            }
            if let Some([cx0, cy0, cx1, cy1]) = view.clip_rect {
                min_x = min_x.max(cx0.max(0.0));
                min_y = min_y.max(cy0.max(0.0));
                max_x = max_x.min(cx1.max(0.0));
                max_y = max_y.min(cy1.max(0.0));
            }
            if max_x <= min_x || max_y <= min_y {
                // Outside viewport: no ping-pong allocation; caller skips draw cleanly.
                return Err("multi-pass document bounds outside viewport".to_owned());
            }
            let ox = min_x.floor();
            let oy = min_y.floor();
            let w = (max_x.ceil() - ox).max(1.0) as u32;
            let h = (max_y.ceil() - oy).max(1.0) as u32;
            (ox, oy, w, h)
        } else {
            if let Some([cx0, cy0, cx1, cy1]) = view.clip_rect {
                let w = (cx1 - cx0).floor().max(1.0) as u32;
                let h = (cy1 - cy0).floor().max(1.0) as u32;
                (cx0.floor(), cy0.floor(), w, h)
            } else {
                (0.0, 0.0, view.doc_w.max(1), view.doc_h.max(1))
            }
        };

        let max_dim = device.limits().max_texture_dimension_2d;
        if tw > max_dim || th > max_dim {
            return Err(format!(
                "multi-pass target {tw}x{th} exceeds max_texture_dimension_2d {max_dim}"
            ));
        }

        let ping_views = self.ensure_pingpong(device, tw, th);
        let dummy_base = self.base_dummy_view.clone();
        let chunk_count = active.len().div_ceil(MAX_GPU_LAYERS);
        let last_idx = chunk_count - 1;
        let is_srgb = view.target_format.is_srgb();
        let off_pipe = self.pipeline_multi_for(device, wgpu::TextureFormat::Rgba16Float);
        let final_pipe = self.pipeline_multi_for(device, view.target_format);

        let mut offscreen = Vec::with_capacity(last_idx);
        let mut final_bg = None;

        for p in 0..chunk_count {
            let chunk = &active[p * MAX_GPU_LAYERS..((p + 1) * MAX_GPU_LAYERS).min(active.len())];
            let is_final = p == last_idx;
            let has_base = p > 0;

            let mut flags = u32::from(is_srgb);
            if has_base {
                flags |= 2;
            }
            if !is_final {
                flags |= 4;
            }

            let mut gb = Vec::with_capacity(96);
            push_u32(&mut gb, view.doc_w);
            push_u32(&mut gb, view.doc_h);
            push_u32(&mut gb, chunk.len() as u32);
            push_u32(&mut gb, flags);
            push_u32(&mut gb, view.tap_n.max(1));
            push_u32(&mut gb, 0);
            push_u32(&mut gb, 0);
            push_u32(&mut gb, 0);
            push_f32(&mut gb, view.footprint.max(0.001));
            push_f32(&mut gb, F32_EPSILON);
            push_f32(&mut gb, 0.0);
            push_f32(&mut gb, 0.0);
            for &m in &view.frag_to_doc[..4] {
                push_f32(&mut gb, m);
            }
            if is_final {
                push_f32(&mut gb, view.frag_to_doc[4]);
                push_f32(&mut gb, view.frag_to_doc[5]);
            } else {
                // Offscreen frag_pos is local (origin 0): doc = M * (frag_local + origin) + t
                let ox = origin_x;
                let oy = origin_y;
                push_f32(&mut gb, view.frag_to_doc[4] + f[0] * ox + f[1] * oy);
                push_f32(&mut gb, view.frag_to_doc[5] + f[2] * ox + f[3] * oy);
            }
            if is_final {
                // Final pass reads base texel at (frag_pos - origin).
                push_f32(&mut gb, origin_x);
                push_f32(&mut gb, origin_y);
            } else {
                push_f32(&mut gb, 0.0);
                push_f32(&mut gb, 0.0);
            }
            if let Some(pr) = view.paper {
                push_f32(&mut gb, pr.r);
                push_f32(&mut gb, pr.g);
                push_f32(&mut gb, pr.b);
                push_f32(&mut gb, 1.0);
            } else {
                push_f32(&mut gb, 0.0);
                push_f32(&mut gb, 0.0);
                push_f32(&mut gb, 0.0);
                push_f32(&mut gb, 0.0);
            }
            debug_assert_eq!(gb.len(), 96);

            let mut lb = Vec::with_capacity(MAX_GPU_LAYERS * 48);
            let mut texture_views: Vec<wgpu::TextureView> = Vec::with_capacity(MAX_GPU_LAYERS);
            for i in 0..MAX_GPU_LAYERS {
                if let Some(l) = chunk.get(i) {
                    let lw = l.image.width() as u32;
                    let lh = l.image.height() as u32;
                    if let Some(g) = self.layer_tiles.get(&l.id) {
                        push_u32(&mut lb, lw);
                        push_u32(&mut lb, lh);
                        push_u32(&mut lb, g.tile_cols);
                        push_u32(&mut lb, 0);
                        texture_views.push(g.view.clone());
                    } else {
                        push_u32(&mut lb, 0);
                        push_u32(&mut lb, 0);
                        push_u32(&mut lb, 1);
                        push_u32(&mut lb, 0);
                        texture_views.push(self.dummy_view.clone());
                    }
                    push_u32(&mut lb, op_code(l.blend));
                    push_u32(&mut lb, 0);
                    push_u32(&mut lb, 0);
                    push_u32(&mut lb, 0);
                    push_f32(&mut lb, l.opacity.clamp(0.0, 1.0));
                    push_f32(&mut lb, 0.0);
                    push_f32(&mut lb, 0.0);
                    push_f32(&mut lb, 0.0);
                } else {
                    for _ in 0..8 {
                        push_u32(&mut lb, 0);
                    }
                    for _ in 0..4 {
                        push_f32(&mut lb, 0.0);
                    }
                    texture_views.push(self.dummy_view.clone());
                }
            }
            debug_assert_eq!(lb.len(), MAX_GPU_LAYERS * 48);

            let gb_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("crita-multi-globals"),
                size: gb.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&gb_buf, 0, &gb);
            let lb_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("crita-multi-layers"),
                size: lb.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&lb_buf, 0, &lb);

            let base_view = if !has_base {
                dummy_base.clone()
            } else {
                ping_views[(p - 1) % 2].clone()
            };

            let mut entries = Vec::with_capacity(3 + MAX_GPU_LAYERS);
            entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &gb_buf,
                    offset: 0,
                    size: None,
                }),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &lb_buf,
                    offset: 0,
                    size: None,
                }),
            });
            for (i, tv) in texture_views.iter().enumerate() {
                entries.push(wgpu::BindGroupEntry {
                    binding: (2 + i) as u32,
                    resource: wgpu::BindingResource::TextureView(tv),
                });
            }
            entries.push(wgpu::BindGroupEntry {
                binding: 14,
                resource: wgpu::BindingResource::TextureView(&base_view),
            });
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("crita-layer-composite-bg-multi"),
                layout: &self.bgl_multi,
                entries: &entries,
            });

            if is_final {
                final_bg = Some(bg);
            } else {
                // Pass p writes ping texture p % 2; next pass reads it.
                let target_view = ping_views[p % 2].clone();
                let pipe = off_pipe.clone();
                offscreen.push(GpuOffscreenPass {
                    pipeline: pipe,
                    bind_group: bg,
                    target_view,
                });
            }
        }

        Ok(GpuFrame {
            pipeline: final_pipe,
            bind_group: final_bg.expect("chunk_count >= 2 always has final pass"),
            offscreen,
        })
    }
}

fn op_code(blend: LayerBlend) -> u32 {
    match blend {
        LayerBlend::Normal => 0,
        LayerBlend::Multiply => 1,
        LayerBlend::Screen => 2,
        LayerBlend::Overlay => 3,
        LayerBlend::Darken => 4,
        LayerBlend::Lighten => 5,
        LayerBlend::Erase => 6,
        LayerBlend::ColorDodge => 7,
        LayerBlend::Burn => 8,
        LayerBlend::Addition => 9,
        LayerBlend::Divide => 10,
        LayerBlend::Color => 11,
        LayerBlend::Luminosity => 12,
        LayerBlend::Hue => 13,
        LayerBlend::Saturation => 14,
        LayerBlend::SoftLightSvg => 15,
        LayerBlend::LinearBurn => 16,
        LayerBlend::LinearDodge => 17,
        LayerBlend::HardLight => 18,
        LayerBlend::Subtract => 19,
        LayerBlend::Difference => 20,
        LayerBlend::Exclusion => 21,
        LayerBlend::Parallel => 22,
    }
}

fn push_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_ne_bytes());
}

fn push_f32(v: &mut Vec<u8>, x: f32) {
    v.extend_from_slice(&x.to_ne_bytes());
}

fn tile_has_alpha(img: &Image, x0: u32, y0: u32, iw: u32, ih: u32) -> bool {
    let x1 = (x0 + TILE_SIZE).min(iw) as usize;
    let y1 = (y0 + TILE_SIZE).min(ih) as usize;
    for y in (y0 as usize)..y1 {
        let row = &img.data[y * img.width + (x0 as usize)..y * img.width + x1];
        if row.iter().any(|p| p.a > 0.0) {
            return true;
        }
    }
    false
}

fn pack_sparse_rows_f16(t: &[Rgba], y0: usize, cols: usize, rows: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(cols * rows * BYTES_PER_F16_TEXEL);
    for y in 0..rows {
        for p in &t[(y0 + y) * SPARSE_TILE..(y0 + y) * SPARSE_TILE + cols] {
            push_u16(&mut out, f32_to_f16_bits(p.r));
            push_u16(&mut out, f32_to_f16_bits(p.g));
            push_u16(&mut out, f32_to_f16_bits(p.b));
            push_u16(&mut out, f32_to_f16_bits(p.a));
        }
    }
    out
}

/// Uploads only the resident 128×128 sub-tiles inside a dirty 512×512 GPU tile
/// via `queue.write_texture` into the matching slice region (zero full 512×512
/// staging buffer). Absent 128 sub-tiles are skipped on a fresh texture and
/// zeroed on an existing texture so erased pixels never survive.
#[allow(clippy::too_many_arguments)]
fn write_sparse_gpu_tile(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    tile_cols: u32,
    s: &SparseImage,
    tx: u32,
    ty: u32,
    iw: u32,
    ih: u32,
    skip_absent: bool,
    dirty_rects: Option<&[PixelRect]>,
    zero_sub_cache: &mut Option<Vec<u8>>,
) -> (usize, u64) {
    let mut written_count = 0usize;
    let mut written_bytes = 0u64;
    let gx0 = tx * TILE_SIZE;
    let gy0 = ty * TILE_SIZE;
    if skip_absent
        && s.is_region_empty(
            gx0 as usize,
            gy0 as usize,
            gx0 as usize + TILE_SIZE as usize,
            gy0 as usize + TILE_SIZE as usize,
        )
    {
        return (0, 0);
    }
    let sub_per_gpu = (TILE_SIZE / SPARSE_TILE as u32).max(1);
    let z = ty * tile_cols + tx;
    for ly in 0..sub_per_gpu {
        for lx in 0..sub_per_gpu {
            let ux0 = gx0 + lx * SPARSE_TILE as u32;
            let uy0 = gy0 + ly * SPARSE_TILE as u32;
            if ux0 >= iw || uy0 >= ih {
                continue;
            }
            let sw = (iw - ux0).min(SPARSE_TILE as u32);
            let sh = (ih - uy0).min(SPARSE_TILE as u32);
            if let Some(rects) = dirty_rects {
                let ux1 = (ux0 + sw) as i32;
                let uy1 = (uy0 + sh) as i32;
                let hits = rects
                    .iter()
                    .any(|r| r.x0 < ux1 && r.x1 > ux0 as i32 && r.y0 < uy1 && r.y1 > uy0 as i32);
                if !hits {
                    continue;
                }
            }
            let key_x = ux0 / SPARSE_TILE as u32;
            let key_y = uy0 / SPARSE_TILE as u32;
            let origin = wgpu::Origin3d {
                x: ux0 - gx0,
                y: uy0 - gy0,
                z,
            };
            if let Some(t) = s.tile(key_x, key_y) {
                let raw = pack_sparse_rows_f16(t, 0, sw as usize, sh as usize);
                let tight = (sw as usize) * BYTES_PER_F16_TEXEL;
                let bpr = tight.div_ceil(256) as u32 * 256;
                let data = align_rows_256(&raw, tight, sh as usize, bpr);
                write_sub_f16(queue, texture, origin, &data, sw, sh, bpr);
                written_count += 1;
                written_bytes += (sw as u64) * (sh as u64) * (BYTES_PER_F16_TEXEL as u64);
            } else {
                if skip_absent {
                    continue;
                }
                if sw as usize == SPARSE_TILE {
                    let zero = zero_sub_cache.get_or_insert_with(|| {
                        let bpr = (SPARSE_TILE * BYTES_PER_F16_TEXEL).div_ceil(256) as u32 * 256;
                        align_rows_256(
                            &vec![0u8; SPARSE_TILE * SPARSE_TILE * BYTES_PER_F16_TEXEL],
                            SPARSE_TILE * BYTES_PER_F16_TEXEL,
                            SPARSE_TILE,
                            bpr,
                        )
                    });
                    let bpr = (SPARSE_TILE * BYTES_PER_F16_TEXEL).div_ceil(256) as u32 * 256;
                    let need = (bpr as usize) * sh as usize;
                    write_sub_f16(queue, texture, origin, &zero[..need], sw, sh, bpr);
                    written_count += 1;
                    written_bytes += (sw as u64) * (sh as u64) * (BYTES_PER_F16_TEXEL as u64);
                } else {
                    let tight = (sw as usize) * BYTES_PER_F16_TEXEL;
                    let bpr = tight.div_ceil(256) as u32 * 256;
                    let zeros = vec![0u8; tight * sh as usize];
                    let data = align_rows_256(&zeros, tight, sh as usize, bpr);
                    write_sub_f16(queue, texture, origin, &data, sw, sh, bpr);
                    written_count += 1;
                    written_bytes += (sw as u64) * (sh as u64) * (BYTES_PER_F16_TEXEL as u64);
                }
            }
        }
    }
    (written_count, written_bytes)
}

fn write_sub_f16(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    origin: wgpu::Origin3d,
    data: &[u8],
    w: u32,
    h: u32,
    bpr: u32,
) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bpr),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

fn pack_tile_f16(img: &Image, x0: u32, y0: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((w as usize) * (h as usize) * BYTES_PER_F16_TEXEL);
    for y in (y0 as usize)..(y0 as usize + h as usize) {
        for x in (x0 as usize)..(x0 as usize + w as usize) {
            let p = img.data[y * img.width + x];
            push_u16(&mut out, f32_to_f16_bits(p.r));
            push_u16(&mut out, f32_to_f16_bits(p.g));
            push_u16(&mut out, f32_to_f16_bits(p.b));
            push_u16(&mut out, f32_to_f16_bits(p.a));
        }
    }
    out
}

fn push_u16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_ne_bytes());
}

fn align_rows_256(raw: &[u8], tight_row: usize, h: usize, bpr: u32) -> Vec<u8> {
    let bpr = bpr as usize;
    if tight_row == bpr {
        return raw.to_vec();
    }
    let mut out = vec![0u8; bpr * h];
    for y in 0..h {
        out[y * bpr..y * bpr + tight_row].copy_from_slice(&raw[y * tight_row..(y + 1) * tight_row]);
    }
    out
}

/// IEEE-754 binary32 -> binary16 round-to-nearest-even.
fn f32_to_f16_bits(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x7f_ffff;
    if exp == 255 {
        return sign | if mant != 0 { 0x7e00 } else { 0x7c00 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = mant | 0x80_0000;
        let shift = (14 - e) as u32;
        let half_m = m >> shift;
        let rem = m & ((1u32 << shift) - 1);
        let halfway = 1u32 << (shift - 1);
        let rounded = if rem > halfway || (rem == halfway && (half_m & 1) != 0) {
            half_m + 1
        } else {
            half_m
        };
        return sign | (rounded as u16);
    }
    let rounded_mant = mant.wrapping_add(0x0fff).wrapping_add((mant >> 13) & 1);
    if (rounded_mant & 0x80_0000) != 0 {
        let e2 = e + 1;
        if e2 >= 31 {
            return sign | 0x7c00;
        }
        return sign | ((e2 as u16) << 10);
    }
    sign | ((e as u16) << 10) | ((rounded_mant >> 13) as u16 & 0x3ff)
}

#[cfg(test)]
mod tests;
