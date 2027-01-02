//! Krita OpenGL-equivalent brush cursor outline pipeline (`KisOpenGLCanvasRenderer`).
//!
//! Draws 1-physical-pixel `LineList` segments in a single draw call with exact
//! Krita blend `out.rgb = Src * (1 - Dst)` (`Subtract`, `One`, `Src`) and
//! `out.a = Dst.a` (`Add`, `Zero`, `One`). Shader writes `u.color` directly in
//! the target format (sRGB targets linearize/blend/encode in hardware).

use std::collections::HashMap;

pub const BRUSH_OUTLINE_COLOR: [f32; 4] = [1.0, 0.0, 1.0, 1.0];
pub const ERASER_OUTLINE_COLOR: [f32; 4] = [0.501961, 1.0, 0.501961, 1.0];

const UNIFORM_BYTES: u64 = 32;
const VERTEX_STRIDE_BYTES: u64 = 8;

fn f32_slice_to_bytes(vals: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 4);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Per-draw data for the outline pass.
/// - `vertices`: pairs of points forming independent line segments (`LineList`).
/// - `color`: linear shader color (`Src`).
/// - `viewport_rect`: `[min_x, min_y, width, height]` of the projection viewport
///   in the same coordinate units as `vertices` (NDC `[-1,1]` maps to this rect).
#[derive(Clone, Debug, Default)]
pub struct OutlineDrawData {
    pub vertices: Vec<[f32; 2]>,
    pub color: [f32; 4],
    pub viewport_rect: [f32; 4],
}

pub struct GpuOutlineFrame {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
}

impl GpuOutlineFrame {
    pub fn draw(&self, render_pass: &mut wgpu::RenderPass<'_>) {
        if self.vertex_count == 0 {
            return;
        }
        render_pass.set_pipeline(&self.pipeline);
        render_pass.set_bind_group(0, &self.bind_group, &[]);
        render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        render_pass.draw(0..self.vertex_count, 0..1);
    }
}

pub struct GpuOutlineRenderer {
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    vertex_buffer: Option<wgpu::Buffer>,
    vertex_capacity: u64,
}

impl GpuOutlineRenderer {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("crita-outline-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("outline.wgsl").into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crita-outline-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("crita-outline-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("crita-outline-uniform"),
            size: UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("crita-outline-bg"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: None,
                }),
            }],
        });
        Self {
            module,
            pipeline_layout,
            pipelines: HashMap::new(),
            uniform_buffer,
            bind_group,
            vertex_buffer: None,
            vertex_capacity: 0,
        }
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
            label: Some("crita-outline-pipeline"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERTEX_STRIDE_BYTES,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[wgpu::VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: wgpu::VertexFormat::Float32x2,
                    }],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::Src,
                            operation: wgpu::BlendOperation::Subtract,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(format, pipeline.clone());
        pipeline
    }

    pub fn prepare_draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        data: &OutlineDrawData,
    ) -> GpuOutlineFrame {
        let pipeline = self.pipeline_for(device, target_format);
        let mut uvals = [0.0f32; 8];
        uvals[..4].copy_from_slice(&data.color);
        uvals[4..].copy_from_slice(&data.viewport_rect);
        queue.write_buffer(&self.uniform_buffer, 0, &f32_slice_to_bytes(&uvals));

        let vertex_count = ((data.vertices.len() / 2) * 2) as u32;
        let byte_len = data.vertices.len() as u64 * VERTEX_STRIDE_BYTES;
        if byte_len > 0 {
            if self.vertex_buffer.is_none() || self.vertex_capacity < byte_len {
                let cap = byte_len.next_power_of_two().max(4096);
                self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("crita-outline-vertices"),
                    size: cap,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
                self.vertex_capacity = cap;
            }
            if let Some(buf) = &self.vertex_buffer {
                let floats: Vec<f32> = data.vertices.iter().flat_map(|p| [p[0], p[1]]).collect();
                queue.write_buffer(buf, 0, &f32_slice_to_bytes(&floats));
            }
        }

        let vertex_buffer = self
            .vertex_buffer
            .clone()
            .unwrap_or_else(|| self.uniform_buffer.clone());
        GpuOutlineFrame {
            pipeline,
            bind_group: self.bind_group.clone(),
            vertex_buffer,
            vertex_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .ok()?;
        let desc = wgpu::DeviceDescriptor {
            label: Some("crita-outline-test-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            ..Default::default()
        };
        pollster::block_on(adapter.request_device(&desc)).ok()
    }

    fn render_background_rects(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        target: &wgpu::Texture,
        h: u32,
    ) {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("outline-test-bg-wgsl"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
struct BgU { rect: vec4<f32>, color: vec4<f32> };
@group(0) @binding(0) var<uniform> bg: BgU;
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0)
    );
    let p = bg.rect.xy + corners[i] * bg.rect.zw;
    return vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
}
@fragment fn fs_main() -> @location(0) vec4<f32> { return bg.color; }
"#
                .into(),
            ),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("outline-test-bg-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("outline-test-bg-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("outline-test-bg-pipe"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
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
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("outline-test-bg-buf"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bg_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("outline-test-bg-bg"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buf,
                    offset: 0,
                    size: None,
                }),
            }],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let hf = h as f32;
        let rects = [
            ([0.0f32, 40.0 / hf, 1.0, 40.0 / hf], [0.0f32, 0.0, 0.0, 1.0]),
            ([0.0f32, 80.0 / hf, 1.0, 48.0 / hf], [0.5, 0.5, 0.5, 1.0]),
        ];
        for (pass_idx, (rect, col)) in rects.into_iter().enumerate() {
            let vals = [
                rect[0], rect[1], rect[2], rect[3], col[0], col[1], col[2], col[3],
            ];
            queue.write_buffer(&buf, 0, &f32_slice_to_bytes(&vals));
            let load = if pass_idx == 0 {
                wgpu::LoadOp::Clear(wgpu::Color {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                })
            } else {
                wgpu::LoadOp::Load
            };
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("outline-test-bg-enc"),
            });
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("outline-test-bg-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bg_bg, &[]);
                pass.draw(0..6, 0..1);
            }
            queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
    }

    fn read_target(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
        let w = target.width();
        let h = target.height();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("outline-test-readback"),
            size: u64::from(w * h * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("outline-test-copy-enc"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().expect("map channel").expect("map ok");
        let data = slice.get_mapped_range().expect("map range").to_vec();
        buffer.unmap();
        data
    }

    fn check_outline_blending(format: wgpu::TextureFormat) {
        let Some((device, queue)) = init_gpu() else {
            eprintln!("no GPU adapter; skipping outline GPU blend test");
            return;
        };
        let (w, h) = (64u32, 128u32);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("outline-test-target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        render_background_rects(&device, &queue, format, &target, h);

        let mut renderer = GpuOutlineRenderer::new(&device);
        let data = OutlineDrawData {
            vertices: vec![
                [4.0, 20.5],
                [60.0, 20.5],
                [4.0, 60.5],
                [60.0, 60.5],
                [4.0, 100.5],
                [60.0, 100.5],
            ],
            color: BRUSH_OUTLINE_COLOR,
            viewport_rect: [0.0, 0.0, w as f32, h as f32],
        };
        let frame = renderer.prepare_draw(&device, &queue, format, &data);

        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("outline-test-enc"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("outline-test-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            frame.draw(&mut pass);
        }
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let px = read_target(&device, &queue, &target);
        let at = |x: usize, y: usize| {
            let o = (y * w as usize + x) * 4;
            [px[o], px[o + 1], px[o + 2], px[o + 3]]
        };
        let white_px = at(32, 20);
        let black_px = at(32, 60);
        let gray_px = at(32, 100);

        let eraser_data = OutlineDrawData {
            vertices: vec![[4.0, 60.5], [60.0, 60.5]],
            color: ERASER_OUTLINE_COLOR,
            viewport_rect: [0.0, 0.0, w as f32, h as f32],
        };
        render_background_rects(&device, &queue, format, &target, h);
        let eframe = renderer.prepare_draw(&device, &queue, format, &eraser_data);
        {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("outline-test-enc2"),
            });
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("outline-test-pass2"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                eframe.draw(&mut pass);
            }
            queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        let eraser_px = {
            let bytes = read_target(&device, &queue, &target);
            let o = (60 * w as usize + 32) * 4;
            [bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]
        };
        eprintln!(
            "outline GPU blend {format:?}: over_white={white_px:?} over_black={black_px:?} over_gray={gray_px:?} eraser_over_black={eraser_px:?}"
        );

        let f = |v: u8| v as f32 / 255.0;
        for &c in &white_px[..3] {
            assert!(f(c) <= 0.02, "over white must be black: {white_px:?}");
        }
        assert!(
            f(black_px[0]) >= 0.98 && f(black_px[1]) <= 0.02 && f(black_px[2]) >= 0.98,
            "over black must be magenta: {black_px:?}"
        );
        assert!(
            f(gray_px[1]) <= 0.02 && f(gray_px[0]) > 0.25 && f(gray_px[2]) > 0.25,
            "over gray must be visible magenta: {gray_px:?}"
        );
        for p in [white_px, black_px, gray_px, eraser_px] {
            assert_eq!(p[3], 255, "alpha must be preserved: {p:?}");
        }
        assert!(
            f(eraser_px[1]) >= 0.98 && f(eraser_px[0]) > 0.25 && f(eraser_px[2]) > 0.25,
            "eraser over black must be visible light green: {eraser_px:?}"
        );
    }

    #[test]
    fn outline_blend_rgba8_unorm() {
        check_outline_blending(wgpu::TextureFormat::Rgba8Unorm);
    }

    #[test]
    fn outline_blend_rgba8_unorm_srgb() {
        check_outline_blending(wgpu::TextureFormat::Rgba8UnormSrgb);
    }
}
