use crita_render::LayerBlend;

use crate::compositor::GpuLayerCompositor;
use crate::types::{GpuFrame, GpuLayerDesc, GpuOffscreenPass, GpuViewParams};
use crate::{F32_EPSILON, MAX_GPU_LAYERS};

impl GpuLayerCompositor {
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

pub(crate) fn op_code(blend: LayerBlend) -> u32 {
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
