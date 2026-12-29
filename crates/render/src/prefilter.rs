//! Box-prefilter for minified canvas reads (CPU reference oracle, ADR-0016).
//!
//! Separable box blur in premultiplied space with clamped edges and straight
//! RGB output (`alpha > 1e-8` unpremultiply). Lives in `crita-render` (dev
//! `opt-level = 3`, `parallel` optional) so large A4 reads never run this inner
//! loop at UI `opt-level = 1`.

use crita_brush_engine::{Image, Rgba};

use crate::reduced::PixelRect;
#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// `COL_TILE` columns per vertical-pass block so reads/writes into `image.data`
/// and prefix buffers stay row-major inside each row (no stride-`w` column walk
/// cache misses). Each column's prefix sums are still accumulated in exact `y`
/// order, so output is bit-identical to a column-at-a-time prefix-sum pass.
const COL_TILE: usize = 32;

/// Crops `padded` (clamped to image bounds) into a fresh `Image` with row-slice
/// copies and applies `box_blur_premultiplied` in place.
pub fn prefilter_padded_region(image: &Image, padded: PixelRect, window: u32) -> Image {
    let (iw, ih) = (image.width as i32, image.height as i32);
    let p = padded.intersect(PixelRect::new(0, 0, iw, ih));
    if p.is_empty() {
        return Image::new(1, 1, Rgba::TRANSPARENT);
    }
    let (pw, ph) = (p.width() as usize, p.height() as usize);
    let mut data = Vec::with_capacity(pw * ph);
    for y in 0..ph {
        let sy = p.y0 as usize + y;
        let src_start = sy * image.width + p.x0 as usize;
        data.extend_from_slice(&image.data[src_start..src_start + pw]);
    }
    let mut sub = Image {
        width: pw,
        height: ph,
        data,
    };
    box_blur_premultiplied(&mut sub, window);
    sub
}

/// Separable box blur of `image` by `window` (clamped to `>=1`), done **in
/// place** in premultiplied space with edges clamped. Keeps dimensions (a
/// low-pass prefilter, not a downsample), with only `O(max(w, h)*COL_TILE)`
/// scratch buffers (reused across blocks; premultiply fused into horizontal pass).
pub fn box_blur_premultiplied(image: &mut Image, window: u32) {
    let r = (window.max(1) as i32 / 2).max(1);
    let (w, h) = (image.width, image.height);
    if w == 0 || h == 0 {
        return;
    }
    // Horizontal pass: row-major prefix sums, one row at a time. Disjoint rows
    // via `par_chunks_mut` when `parallel` (per-worker prefix/line scratch).
    #[cfg(feature = "parallel")]
    if w * h >= PARALLEL_BLUR_MIN_PIXELS {
        image.data.par_chunks_mut(w).for_each_init(
            || (vec![[0.0f32; 4]; w + 1], vec![[0.0f32; 4]; w]),
            |(prefix, line), row| {
                prefix[0] = [0.0; 4];
                for x in 0..w {
                    let p = row[x];
                    let prev = prefix[x];
                    prefix[x + 1] = [
                        prev[0] + p.r * p.a,
                        prev[1] + p.g * p.a,
                        prev[2] + p.b * p.a,
                        prev[3] + p.a,
                    ];
                }
                for (x, slot) in line.iter_mut().enumerate().take(w) {
                    let lo = (x as i32 - r).max(0) as usize;
                    let hi = ((x as i32 + r) as usize).min(w - 1);
                    let n = (hi - lo + 1) as f32;
                    let (a, b) = (prefix[hi + 1], prefix[lo]);
                    *slot = [
                        (a[0] - b[0]) / n,
                        (a[1] - b[1]) / n,
                        (a[2] - b[2]) / n,
                        (a[3] - b[3]) / n,
                    ];
                }
                for (x, dst) in row.iter_mut().enumerate() {
                    let v = line[x];
                    *dst = Rgba {
                        r: v[0],
                        g: v[1],
                        b: v[2],
                        a: v[3],
                    };
                }
            },
        );
    } else {
        horizontal_blur_serial(&mut image.data, w, h, r);
    }
    #[cfg(not(feature = "parallel"))]
    horizontal_blur_serial(&mut image.data, w, h, r);

    // Vertical pass: parallel column bisection on disjoint row sub-slices
    // (`rayon::join`), each leaf a contiguous row-major `COL_TILE` block. Per
    // column prefix sums stay in exact ascending `y` order -> bit-identical.
    #[cfg(feature = "parallel")]
    if w * h >= PARALLEL_BLUR_MIN_PIXELS && w > 1 {
        let rows: Vec<&mut [Rgba]> = image.data.chunks_exact_mut(w).collect();
        vertical_blur_parallel(rows, r, rayon::current_num_threads().max(1));
    } else {
        vertical_blur_serial(image, w, h, r);
    }
    #[cfg(not(feature = "parallel"))]
    vertical_blur_serial(image, w, h, r);
}

#[cfg(feature = "parallel")]
const PARALLEL_BLUR_MIN_PIXELS: usize = 65_536;

fn horizontal_blur_serial(data: &mut [Rgba], w: usize, h: usize, r: i32) {
    let mut prefix = vec![[0.0f32; 4]; w + 1];
    let mut line = vec![[0.0f32; 4]; w];
    for y in 0..h {
        prefix[0] = [0.0; 4];
        let row_base = y * w;
        for x in 0..w {
            let p = data[row_base + x];
            let prev = prefix[x];
            prefix[x + 1] = [
                prev[0] + p.r * p.a,
                prev[1] + p.g * p.a,
                prev[2] + p.b * p.a,
                prev[3] + p.a,
            ];
        }
        for (x, slot) in line.iter_mut().enumerate().take(w) {
            let lo = (x as i32 - r).max(0) as usize;
            let hi = ((x as i32 + r) as usize).min(w - 1);
            let n = (hi - lo + 1) as f32;
            let (a, b) = (prefix[hi + 1], prefix[lo]);
            *slot = [
                (a[0] - b[0]) / n,
                (a[1] - b[1]) / n,
                (a[2] - b[2]) / n,
                (a[3] - b[3]) / n,
            ];
        }
        for (x, dst) in data[row_base..row_base + w].iter_mut().enumerate() {
            let v = line[x];
            *dst = Rgba {
                r: v[0],
                g: v[1],
                b: v[2],
                a: v[3],
            };
        }
    }
}

fn vertical_blur_serial(image: &mut Image, w: usize, h: usize, r: i32) {
    let mut prefix = vec![[0.0f32; 4]; (h + 1) * COL_TILE];
    let mut line = [[0.0f32; 4]; COL_TILE];
    let mut acc = [[0.0f32; 4]; COL_TILE];
    for tx0 in (0..w).step_by(COL_TILE) {
        let tw = COL_TILE.min(w - tx0);
        acc[..tw].fill([0.0; 4]);
        prefix[..tw].fill([0.0; 4]);
        for y in 0..h {
            let row_base = y * w + tx0;
            let next_base = (y + 1) * tw;
            for (dx, slot) in prefix[next_base..next_base + tw].iter_mut().enumerate() {
                let p = image.data[row_base + dx];
                let prev = acc[dx];
                let next = [prev[0] + p.r, prev[1] + p.g, prev[2] + p.b, prev[3] + p.a];
                acc[dx] = next;
                *slot = next;
            }
        }
        for y in 0..h {
            let lo = (y as i32 - r).max(0) as usize;
            let hi = ((y as i32 + r) as usize).min(h - 1);
            let n = (hi - lo + 1) as f32;
            for (dx, slot) in line.iter_mut().enumerate().take(tw) {
                let a = prefix[(hi + 1) * tw + dx];
                let b = prefix[lo * tw + dx];
                *slot = [
                    (a[0] - b[0]) / n,
                    (a[1] - b[1]) / n,
                    (a[2] - b[2]) / n,
                    (a[3] - b[3]) / n,
                ];
            }
            let row_base = y * w + tx0;
            for dx in 0..tw {
                let a = line[dx];
                let alpha = a[3];
                let (rr, gg, bb) = if alpha > 1e-8 {
                    (a[0] / alpha, a[1] / alpha, a[2] / alpha)
                } else {
                    (0.0, 0.0, 0.0)
                };
                image.data[row_base + dx] = Rgba {
                    r: rr,
                    g: gg,
                    b: bb,
                    a: alpha,
                };
            }
        }
    }
}

#[cfg(feature = "parallel")]
struct ParallelTileScratch {
    prefix: Vec<[f32; 4]>,
    line: [[f32; 4]; COL_TILE],
    acc: [[f32; 4]; COL_TILE],
}

#[cfg(feature = "parallel")]
fn vertical_tile_block_range(
    rows: &mut [&mut [Rgba]],
    tx0: usize,
    tw: usize,
    r: i32,
    s: &mut ParallelTileScratch,
) {
    let h = rows.len();
    if h == 0 || tw == 0 {
        return;
    }
    s.prefix.resize((h + 1) * tw, [0.0; 4]);
    s.acc[..tw].fill([0.0; 4]);
    s.prefix[..tw].fill([0.0; 4]);
    for (y, row) in rows.iter().enumerate() {
        let next_base = (y + 1) * tw;
        for (dx, slot) in s.prefix[next_base..next_base + tw].iter_mut().enumerate() {
            let p = row[tx0 + dx];
            let prev = s.acc[dx];
            let next = [prev[0] + p.r, prev[1] + p.g, prev[2] + p.b, prev[3] + p.a];
            s.acc[dx] = next;
            *slot = next;
        }
    }
    for (y, row) in rows.iter_mut().enumerate() {
        let lo = (y as i32 - r).max(0) as usize;
        let hi = ((y as i32 + r) as usize).min(h - 1);
        let n = (hi - lo + 1) as f32;
        for (dx, slot) in s.line.iter_mut().enumerate().take(tw) {
            let a = s.prefix[(hi + 1) * tw + dx];
            let b = s.prefix[lo * tw + dx];
            *slot = [
                (a[0] - b[0]) / n,
                (a[1] - b[1]) / n,
                (a[2] - b[2]) / n,
                (a[3] - b[3]) / n,
            ];
        }
        for (dx, dst) in row[tx0..tx0 + tw].iter_mut().enumerate() {
            let a = s.line[dx];
            let alpha = a[3];
            let (rr, gg, bb) = if alpha > 1e-8 {
                (a[0] / alpha, a[1] / alpha, a[2] / alpha)
            } else {
                (0.0, 0.0, 0.0)
            };
            *dst = Rgba {
                r: rr,
                g: gg,
                b: bb,
                a: alpha,
            };
        }
    }
}

#[cfg(feature = "parallel")]
fn vertical_blur_parallel(mut rows: Vec<&mut [Rgba]>, r: i32, max_leaves: usize) {
    if rows.is_empty() || rows[0].is_empty() {
        return;
    }
    let row_w = rows[0].len();
    if max_leaves <= 1 || row_w <= COL_TILE {
        let mut s = ParallelTileScratch {
            prefix: Vec::new(),
            line: [[0.0; 4]; COL_TILE],
            acc: [[0.0; 4]; COL_TILE],
        };
        for tx0 in (0..row_w).step_by(COL_TILE) {
            let tw = COL_TILE.min(row_w - tx0);
            vertical_tile_block_range(&mut rows, tx0, tw, r, &mut s);
        }
        return;
    }
    let mid = row_w / 2;
    let mut left = Vec::with_capacity(rows.len());
    let mut right = Vec::with_capacity(rows.len());
    for row in rows {
        let (l, rt) = row.split_at_mut(mid);
        left.push(l);
        right.push(rt);
    }
    let l_leaves = max_leaves / 2;
    let r_leaves = max_leaves - max_leaves / 2;
    rayon::join(
        || vertical_blur_parallel(left, r, l_leaves),
        || vertical_blur_parallel(right, r, r_leaves),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference: column-at-a-time prefix sums (the previous implementation's
    // exact arithmetic order).
    fn old_box_blur(image: &mut Image, window: u32) {
        let r = (window.max(1) as i32 / 2).max(1);
        let (w, h) = (image.width, image.height);
        if w == 0 || h == 0 {
            return;
        }
        for px in image.data.iter_mut() {
            px.r *= px.a;
            px.g *= px.a;
            px.b *= px.a;
        }
        let n_max = w.max(h) + 1;
        let mut prefix = vec![[0.0f32; 4]; n_max];
        let mut line = vec![[0.0f32; 4]; n_max];
        for y in 0..h {
            prefix[0] = [0.0; 4];
            for x in 0..w {
                let p = image.data[y * w + x];
                let prev = prefix[x];
                prefix[x + 1] = [prev[0] + p.r, prev[1] + p.g, prev[2] + p.b, prev[3] + p.a];
            }
            for (x, slot) in line.iter_mut().enumerate().take(w) {
                let lo = (x as i32 - r).max(0) as usize;
                let hi = ((x as i32 + r) as usize).min(w - 1);
                let n = (hi - lo + 1) as f32;
                let (a, b) = (prefix[hi + 1], prefix[lo]);
                *slot = [
                    (a[0] - b[0]) / n,
                    (a[1] - b[1]) / n,
                    (a[2] - b[2]) / n,
                    (a[3] - b[3]) / n,
                ];
            }
            for x in 0..w {
                let v = line[x];
                image.data[y * w + x] = Rgba {
                    r: v[0],
                    g: v[1],
                    b: v[2],
                    a: v[3],
                };
            }
        }
        for x in 0..w {
            prefix[0] = [0.0; 4];
            for y in 0..h {
                let p = image.data[y * w + x];
                let prev = prefix[y];
                prefix[y + 1] = [prev[0] + p.r, prev[1] + p.g, prev[2] + p.b, prev[3] + p.a];
            }
            for (y, slot) in line.iter_mut().enumerate().take(h) {
                let lo = (y as i32 - r).max(0) as usize;
                let hi = ((y as i32 + r) as usize).min(h - 1);
                let n = (hi - lo + 1) as f32;
                let (a, b) = (prefix[hi + 1], prefix[lo]);
                *slot = [
                    (a[0] - b[0]) / n,
                    (a[1] - b[1]) / n,
                    (a[2] - b[2]) / n,
                    (a[3] - b[3]) / n,
                ];
            }
            for y in 0..h {
                let acc = line[y];
                let alpha = acc[3];
                let (rr, gg, bb) = if alpha > 1e-8 {
                    (acc[0] / alpha, acc[1] / alpha, acc[2] / alpha)
                } else {
                    (0.0, 0.0, 0.0)
                };
                image.data[y * w + x] = Rgba {
                    r: rr,
                    g: gg,
                    b: bb,
                    a: alpha,
                };
            }
        }
    }

    #[test]
    fn tiled_vertical_blur_is_bit_identical_to_column_major_reference() {
        let mut base = Image::new(333, 220, Rgba::TRANSPARENT); // > PARALLEL_BLUR_MIN_PIXELS and non-multiple of COL_TILE
        for (i, px) in base.data.iter_mut().enumerate() {
            let v = ((i * 37 + i / 7) % 251) as f32 / 255.0;
            *px = Rgba {
                r: v,
                g: 1.0 - v * 0.6,
                b: v * 0.4,
                a: (0.1 + v * 0.9).clamp(0.0, 1.0),
            };
        }
        for window in [1u32, 2, 4, 8] {
            let mut a = Image::new(base.width, base.height, Rgba::TRANSPARENT);
            a.data.copy_from_slice(&base.data);
            let mut b = Image::new(base.width, base.height, Rgba::TRANSPARENT);
            b.data.copy_from_slice(&base.data);
            box_blur_premultiplied(&mut a, window);
            old_box_blur(&mut b, window);
            for (x, y) in a.data.iter().zip(&b.data) {
                assert_eq!(x.r.to_bits(), y.r.to_bits(), "r window={window}");
                assert_eq!(x.g.to_bits(), y.g.to_bits(), "g window={window}");
                assert_eq!(x.b.to_bits(), y.b.to_bits(), "b window={window}");
                assert_eq!(x.a.to_bits(), y.a.to_bits(), "a window={window}");
            }
        }
    }

    #[test]
    fn padded_prefilter_windows_1_2_4_8_matches_naive_box_reference() {
        let (iw, ih) = (60usize, 48usize);
        let mut img = Image::new(iw, ih, Rgba::TRANSPARENT);
        for y in 0..ih {
            for x in 0..iw {
                img.data[y * iw + x] = Rgba {
                    r: (x % 9) as f32 / 9.0,
                    g: (y % 7) as f32 / 7.0,
                    b: 0.5,
                    a: 0.8,
                };
            }
        }
        let doc = PixelRect::new(0, 0, iw as i32, ih as i32);
        // Regions partially outside the document and entirely inside.
        for region in [
            PixelRect::new(-12, -9, 45, 36),
            PixelRect::new(40, 35, 75, 62),
            PixelRect::new(5, 5, 40, 30),
        ] {
            for window in [1u32, 2, 4, 8] {
                let r = (window.max(1) as i32 / 2).max(1);
                let inside = region.intersect(doc);
                let padded = PixelRect::new(
                    (inside.x0 - r).max(0),
                    (inside.y0 - r).max(0),
                    (inside.x1 + r).min(iw as i32),
                    (inside.y1 + r).min(ih as i32),
                );
                let sub = prefilter_padded_region(&img, padded, window);
                // Naive reference computed from full-image blurred pixels at inside coords.
                let mut full_blur = Image::new(iw, ih, Rgba::TRANSPARENT);
                full_blur.data.copy_from_slice(&img.data);
                old_box_blur(&mut full_blur, window);
                for y in 0..inside.height() as usize {
                    for x in 0..inside.width() as usize {
                        let got = sub.data[((inside.y0 - padded.y0) as usize + y) * sub.width
                            + (inside.x0 - padded.x0) as usize
                            + x];
                        let want =
                            full_blur.data[(inside.y0 as usize + y) * iw + inside.x0 as usize + x];
                        assert!(
                            (got.r - want.r).abs() < 1e-5 && (got.a - want.a).abs() < 1e-5,
                            "window={window}"
                        );
                    }
                }
            }
        }
    }
}
