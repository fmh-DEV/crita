use std::collections::BTreeSet;

use crita_render::PixelRect;

use crate::compositor::{GpuLayerCompositor, LayerTileGpu};
use crate::packing::{align_rows_256, pack_tile_f16, tile_has_alpha, write_sparse_gpu_tile};
use crate::types::{LayerPixels, LayerUpload, UploadStats};
use crate::{BYTES_PER_F16_TEXEL, TILE_SIZE};

impl GpuLayerCompositor {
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
}
