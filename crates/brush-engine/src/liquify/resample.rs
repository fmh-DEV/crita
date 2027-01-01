//! Sampling an intact `SparseImage` through a `DisplacementField` (ADR-0030).
//!
//! `Rgba` in this crate is straight-alpha; interpolation is performed in
//! premultiplied alpha (Catmull-Rom clamped against negative overshoot) and
//! unpremultiplied on output so transparent neighbours never bleed hidden RGB.

#[cfg(feature = "parallel")]
use rayon::prelude::*;

use crate::sparse::{SparseImage, SPARSE_TILE_SIZE};
use crate::surface::Rgba;

use super::field::{DisplacementField, FIELD_CELL_SIZE, FIELD_TILE_NODES};
use super::params::ResampleFilter;

/// Lattice nodes per axis in a tile's local preloaded block: the tile's 32 nodes
/// plus 1 halo node on each of the 4 sides (`34 × 34`, never `HashMap` per pixel).
const HALO_GRID_NODES: usize = FIELD_TILE_NODES + 2;

type Premul = [f32; 4];

fn to_premul(c: Rgba) -> Premul {
    [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
}

fn from_premul(p: Premul) -> Rgba {
    let a = p[3].clamp(0.0, 1.0);
    if !a.is_finite() || a <= 1e-7 {
        return Rgba::TRANSPARENT;
    }
    let ch: [f32; 3] = std::array::from_fn(|i| {
        let v = p[i] / a;
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    Rgba {
        r: ch[0],
        g: ch[1],
        b: ch[2],
        a,
    }
}

fn fetch(src: &SparseImage, x: i32, y: i32, editing_bounds: Option<[i32; 4]>) -> Rgba {
    let w = src.width() as i32;
    let h = src.height() as i32;
    if w <= 0 || h <= 0 {
        return Rgba::TRANSPARENT;
    }
    if let Some([bx0, by0, bx1, by1]) = editing_bounds {
        if bx1 <= bx0 || by1 <= by0 {
            return Rgba::TRANSPARENT;
        }
        let (lx, hx) = (bx0.max(0), (bx1 - 1).min(w - 1));
        let (ly, hy) = (by0.max(0), (by1 - 1).min(h - 1));
        if lx > hx || ly > hy {
            return Rgba::TRANSPARENT;
        }
        return src.get(x.clamp(lx, hx) as usize, y.clamp(ly, hy) as usize);
    }
    if x < 0 || y < 0 || x >= w || y >= h {
        return Rgba::TRANSPARENT;
    }
    src.get(x as usize, y as usize)
}

fn sample_filtered(
    src: &SparseImage,
    mut sx: f32,
    mut sy: f32,
    filter: ResampleFilter,
    editing_bounds: Option<[i32; 4]>,
) -> Rgba {
    if !sx.is_finite() || !sy.is_finite() {
        return Rgba::TRANSPARENT;
    }
    if let Some([bx0, by0, bx1, by1]) = editing_bounds {
        if bx1 <= bx0 || by1 <= by0 {
            return Rgba::TRANSPARENT;
        }
        sx = sx.clamp(bx0 as f32, (bx1 - 1).max(bx0) as f32);
        sy = sy.clamp(by0 as f32, (by1 - 1).max(by0) as f32);
    }
    if sx < 0.0 || sy < 0.0 || sx >= src.width() as f32 || sy >= src.height() as f32 {
        return Rgba::TRANSPARENT;
    }
    // At exact texel centres every interpolating filter equals the source texel.
    if sx.fract() == 0.0 && sy.fract() == 0.0 {
        return fetch(src, sx as i32, sy as i32, editing_bounds);
    }
    match filter {
        ResampleFilter::Nearest => fetch(src, sx.round() as i32, sy.round() as i32, editing_bounds),
        ResampleFilter::Bilinear => {
            let x0 = sx.floor() as i32;
            let y0 = sy.floor() as i32;
            let tx = sx - x0 as f32;
            let ty = sy - y0 as f32;
            let p00 = to_premul(fetch(src, x0, y0, editing_bounds));
            let p10 = to_premul(fetch(src, x0 + 1, y0, editing_bounds));
            let p01 = to_premul(fetch(src, x0, y0 + 1, editing_bounds));
            let p11 = to_premul(fetch(src, x0 + 1, y0 + 1, editing_bounds));
            let out: [f32; 4] = std::array::from_fn(|i| {
                let top = p00[i] + (p10[i] - p00[i]) * tx;
                let bot = p01[i] + (p11[i] - p01[i]) * tx;
                top + (bot - top) * ty
            });
            from_premul(out)
        }
        ResampleFilter::Bicubic => {
            let x0 = sx.floor() as i32;
            let y0 = sy.floor() as i32;
            let wx = catmull_rom_weights(sx - x0 as f32);
            let wy = catmull_rom_weights(sy - y0 as f32);
            let mut acc = [0.0f32; 4];
            for (j, wy_j) in wy.iter().enumerate() {
                let yy = y0 - 1 + j as i32;
                let mut row = [0.0f32; 4];
                for (i, wx_i) in wx.iter().enumerate() {
                    let xx = x0 - 1 + i as i32;
                    let p = to_premul(fetch(src, xx, yy, editing_bounds));
                    for (rc, pc) in row.iter_mut().zip(p.iter()) {
                        *rc += pc * wx_i;
                    }
                }
                for (a, r) in acc.iter_mut().zip(row.iter()) {
                    *a += r * wy_j;
                }
            }
            from_premul(acc)
        }
    }
}

fn catmull_rom_weights(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t + t2 - 0.5 * t3,
        1.0 - 2.5 * t2 + 1.5 * t3,
        0.5 * t + 2.0 * t2 - 1.5 * t3,
        -0.5 * t2 + 0.5 * t3,
    ]
}

type TilePatch = (u32, u32, Option<(usize, usize, Vec<Rgba>)>);

fn compute_tile(
    src: &SparseImage,
    field: &DisplacementField,
    tx: u32,
    ty: u32,
    filter: ResampleFilter,
    editing_bounds: Option<[i32; 4]>,
) -> TilePatch {
    let x0 = tx as usize * SPARSE_TILE_SIZE;
    let y0 = ty as usize * SPARSE_TILE_SIZE;
    if x0 >= src.width() || y0 >= src.height() {
        return (tx, ty, None);
    }
    if editing_bounds.is_none() && !field.affects_pixel_tile(tx, ty) {
        return match src.tile(tx, ty) {
            Some(tile) => (
                tx,
                ty,
                Some((SPARSE_TILE_SIZE, SPARSE_TILE_SIZE, tile.to_vec())),
            ),
            None => (tx, ty, None),
        };
    }
    let cw = SPARSE_TILE_SIZE.min(src.width() - x0);
    let rh = SPARSE_TILE_SIZE.min(src.height() - y0);

    // Preload the (32 + 2) × (32 + 2) lattice block (1-node halo on all 4 sides)
    // once per tile. Pixels read only this contiguous stack buffer; the fallback
    // branch is only reachable for degenerate grids outside the halo window.
    let base_gx = x0 / FIELD_CELL_SIZE;
    let base_gy = y0 / FIELD_CELL_SIZE;
    let mut halo = [[0.0f32; 2]; HALO_GRID_NODES * HALO_GRID_NODES];
    field.fill_node_window(
        base_gx as i32 - 1,
        base_gy as i32 - 1,
        HALO_GRID_NODES,
        HALO_GRID_NODES,
        &mut halo,
    );
    let (grid_w, grid_h) = field.grid_dims();

    let mut pixels = vec![Rgba::TRANSPARENT; cw * rh];
    for ly in 0..rh {
        let y = (y0 + ly) as f32;
        for lx in 0..cw {
            let x = (x0 + lx) as f32;
            let fx = (x / FIELD_CELL_SIZE as f32).clamp(0.0, (grid_w - 1) as f32);
            let fy = (y / FIELD_CELL_SIZE as f32).clamp(0.0, (grid_h - 1) as f32);
            let gx0 = fx.floor() as usize;
            let gy0 = fy.floor() as usize;
            let gx1 = (gx0 + 1).min(grid_w - 1);
            let gy1 = (gy0 + 1).min(grid_h - 1);
            let ix0 = gx0 as isize - base_gx as isize + 1;
            let ix1 = gx1 as isize - base_gx as isize + 1;
            let iy0 = gy0 as isize - base_gy as isize + 1;
            let iy1 = gy1 as isize - base_gy as isize + 1;
            let d: [f32; 2] = if ix0 >= 0
                && iy0 >= 0
                && (ix1 as usize) < HALO_GRID_NODES
                && (iy1 as usize) < HALO_GRID_NODES
            {
                let (ix0, ix1) = (ix0 as usize, ix1 as usize);
                let (iy0, iy1) = (iy0 as usize, iy1 as usize);
                let n00 = halo[iy0 * HALO_GRID_NODES + ix0];
                let n10 = halo[iy0 * HALO_GRID_NODES + ix1];
                let n01 = halo[iy1 * HALO_GRID_NODES + ix0];
                let n11 = halo[iy1 * HALO_GRID_NODES + ix1];
                let tx_f = fx - gx0 as f32;
                let ty_f = fy - gy0 as f32;
                std::array::from_fn(|i| {
                    let top = n00[i] + (n10[i] - n00[i]) * tx_f;
                    let bot = n01[i] + (n11[i] - n01[i]) * ty_f;
                    top + (bot - top) * ty_f
                })
            } else {
                field.sample(x, y)
            };
            let out = if d == [0.0, 0.0] {
                fetch(src, x as i32, y as i32, editing_bounds)
            } else {
                sample_filtered(src, x - d[0], y - d[1], filter, editing_bounds)
            };
            pixels[ly * cw + lx] = out;
        }
    }
    (tx, ty, Some((cw, rh, pixels)))
}

fn apply_patches(dst: &mut SparseImage, patches: Vec<TilePatch>) {
    for (tx, ty, patch) in patches {
        match patch {
            Some((cols, rows, pixels)) => {
                dst.write_tile_patch(tx, ty, cols, rows, &pixels);
                dst.prune_tile(tx, ty);
            }
            None => {
                dst.remove_tile(tx, ty);
            }
        }
    }
}

/// Resamples `src` through `field` into `dst` over the exclusive pixel `rect`
/// `[x0, y0, x1, y1)`. Reads are per-pixel pure; serial and parallel builds run
/// the same `compute_tile` kernel and write tiles in identical order.
pub fn resample_rect(
    src: &SparseImage,
    field: &DisplacementField,
    dst: &mut SparseImage,
    rect: [i32; 4],
    filter: ResampleFilter,
    editing_bounds: Option<[i32; 4]>,
) {
    resample_rect_inner(src, field, dst, rect, filter, editing_bounds, true);
}

pub(crate) fn resample_rect_inner(
    src: &SparseImage,
    field: &DisplacementField,
    dst: &mut SparseImage,
    rect: [i32; 4],
    filter: ResampleFilter,
    editing_bounds: Option<[i32; 4]>,
    parallel: bool,
) {
    let w = src.width().min(dst.width()) as i32;
    let h = src.height().min(dst.height()) as i32;
    let x0 = rect[0].clamp(0, w);
    let y0 = rect[1].clamp(0, h);
    let x1 = rect[2].clamp(0, w);
    let y1 = rect[3].clamp(0, h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let tx0 = x0 as usize / SPARSE_TILE_SIZE;
    let tx1 = (x1 as usize - 1) / SPARSE_TILE_SIZE;
    let ty0 = y0 as usize / SPARSE_TILE_SIZE;
    let ty1 = (y1 as usize - 1) / SPARSE_TILE_SIZE;

    let mut keys = Vec::new();
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            keys.push((tx as u32, ty as u32));
        }
    }

    #[cfg(feature = "parallel")]
    if parallel {
        let patches: Vec<TilePatch> = keys
            .par_iter()
            .map(|&(tx, ty)| compute_tile(src, field, tx, ty, filter, editing_bounds))
            .collect();
        apply_patches(dst, patches);
        return;
    }
    let _ = parallel;

    let mut patches = Vec::with_capacity(keys.len());
    for (tx, ty) in keys {
        patches.push(compute_tile(src, field, tx, ty, filter, editing_bounds));
    }
    apply_patches(dst, patches);
}

/// Resamples `src` through `field` straight into a `Surface` over the tiles
/// intersecting `rect`, reusing the exact `compute_tile` kernel (no destination
/// read, no intermediate `SparseImage` allocation).
pub(crate) fn resample_rect_into_surface(
    src: &SparseImage,
    field: &DisplacementField,
    dst: &mut dyn crate::surface::Surface,
    rect: [i32; 4],
    filter: ResampleFilter,
    editing_bounds: Option<[i32; 4]>,
) {
    let w = src.width().min(dst.width()) as i32;
    let h = src.height().min(dst.height()) as i32;
    let x0 = rect[0].clamp(0, w);
    let y0 = rect[1].clamp(0, h);
    let x1 = rect[2].clamp(0, w);
    let y1 = rect[3].clamp(0, h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let tx0 = x0 as usize / SPARSE_TILE_SIZE;
    let tx1 = (x1 as usize - 1) / SPARSE_TILE_SIZE;
    let ty0 = y0 as usize / SPARSE_TILE_SIZE;
    let ty1 = (y1 as usize - 1) / SPARSE_TILE_SIZE;

    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let (_, _, patch) =
                compute_tile(src, field, tx as u32, ty as u32, filter, editing_bounds);
            let base_x = tx * SPARSE_TILE_SIZE;
            let base_y = ty * SPARSE_TILE_SIZE;
            let cw = SPARSE_TILE_SIZE
                .min(src.width() - base_x)
                .min(dst.width() - base_x);
            let rh = SPARSE_TILE_SIZE
                .min(src.height() - base_y)
                .min(dst.height() - base_y);
            match patch {
                Some((cols, _, pixels)) => {
                    for r in 0..rh {
                        let src_row = r * cols;
                        let dy = base_y + r;
                        if let Some(row) = dst.row_mut(dy) {
                            row[base_x..base_x + cw]
                                .copy_from_slice(&pixels[src_row..src_row + cw]);
                        } else {
                            for (c, &px) in pixels[src_row..src_row + cw].iter().enumerate() {
                                dst.set_pixel(base_x + c, dy, px);
                            }
                        }
                    }
                }
                None => {
                    for r in 0..rh {
                        let dy = base_y + r;
                        if let Some(row) = dst.row_mut(dy) {
                            row[base_x..base_x + cw].fill(Rgba::TRANSPARENT);
                        } else {
                            for c in 0..cw {
                                dst.set_pixel(base_x + c, dy, Rgba::TRANSPARENT);
                            }
                        }
                    }
                }
            }
        }
    }
}
