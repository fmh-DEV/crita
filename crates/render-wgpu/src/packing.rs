use crate::{BYTES_PER_F16_TEXEL, TILE_SIZE};
use crita_brush_engine::sparse::{SparseImage, TILE_SIZE as SPARSE_TILE};
use crita_brush_engine::{Image, Rgba};
use crita_render::PixelRect;

pub(crate) fn tile_has_alpha(img: &Image, x0: u32, y0: u32, iw: u32, ih: u32) -> bool {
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

pub(crate) fn pack_sparse_rows_f16(t: &[Rgba], y0: usize, cols: usize, rows: usize) -> Vec<u8> {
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
pub(crate) fn write_sparse_gpu_tile(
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

pub(crate) fn pack_tile_f16(img: &Image, x0: u32, y0: u32, w: u32, h: u32) -> Vec<u8> {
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

pub(crate) fn align_rows_256(raw: &[u8], tight_row: usize, h: usize, bpr: u32) -> Vec<u8> {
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
pub(crate) fn f32_to_f16_bits(x: f32) -> u16 {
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
