use std::collections::HashMap;

use crita_render::PixelRect;

use crate::types::UploadStats;
use crate::MAX_GPU_LAYERS;

pub(crate) struct PingPongGpu {
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) _textures: [wgpu::Texture; 2],
    pub(crate) views: [wgpu::TextureView; 2],
}

pub(crate) struct LayerTileGpu {
    pub(crate) image_w: u32,
    pub(crate) image_h: u32,
    pub(crate) tile_cols: u32,
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
}

pub struct GpuLayerCompositor {
    pub(crate) format_cache_key: wgpu::TextureFormat,
    pub(crate) module: wgpu::ShaderModule,
    pub(crate) bgl: wgpu::BindGroupLayout,
    pub(crate) pipeline_layout: wgpu::PipelineLayout,
    pub(crate) pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    pub(crate) bgl_multi: wgpu::BindGroupLayout,
    pub(crate) pipeline_layout_multi: wgpu::PipelineLayout,
    pub(crate) pipelines_multi: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    pub(crate) base_dummy_view: wgpu::TextureView,
    pub(crate) pingpong: Option<PingPongGpu>,
    pub(crate) globals_buffer: wgpu::Buffer,
    pub(crate) layers_buffer: wgpu::Buffer,
    pub(crate) _dummy_texture: wgpu::Texture,
    pub(crate) dummy_view: wgpu::TextureView,
    pub(crate) layer_tiles: HashMap<u64, LayerTileGpu>,
    pub(crate) dirty: HashMap<u64, Vec<PixelRect>>,
    pub(crate) stats: UploadStats,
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

    pub(crate) fn pipeline_for(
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

    pub(crate) fn pipeline_multi_for(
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

    pub(crate) fn ensure_pingpong(
        &mut self,
        device: &wgpu::Device,
        w: u32,
        h: u32,
    ) -> [wgpu::TextureView; 2] {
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
}
