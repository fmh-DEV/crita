//! Area-average reduction for display textures (Engine First).
//!
//! A canvas shown zoomed out needs a **reduced** texture: the widget cannot
//! fix a minified full-resolution texture, because no bilinear read can bring
//! back detail that falls between texels (the egui wgpu backend has no
//! mipmaps either). The reduction is a compositor job, so it lives here — the
//! future wgpu compositor must produce the same pixels and be tested against
//! this CPU oracle.
//!
//! The rule mirrors Krita's `render_reduced_by` / the craft `RasterSource`:
//! output texel `t` is the premultiplied average of the source cells
//! `[region.origin + t·factor, region.origin + (t+1)·factor)`, clipped to the
//! region, so a region need not start on a multiple of `factor`. Averaging in
//! premultiplied space keeps anti-aliased/transparent edges from darkening or
//! desaturating when the result is composited over white.

#[cfg(test)]
use crita_brush_engine::Surface;
use crita_brush_engine::{Image, Rgba};
#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// A half-open pixel rectangle, `[x0, x1) × [y0, y1)`, in canvas pixels.
/// `x0 > x1` or `y0 > y1` is empty. Signed so a region may extend past the
/// document (crop/margin previews), as in the craft raster source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PixelRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl PixelRect {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> PixelRect {
        PixelRect { x0, y0, x1, y1 }
    }

    /// The whole `width × height` image.
    pub fn of_size(width: usize, height: usize) -> PixelRect {
        PixelRect::new(0, 0, width as i32, height as i32)
    }

    pub fn width(self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    pub fn height(self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    pub fn is_empty(self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    pub fn intersect(self, other: PixelRect) -> PixelRect {
        PixelRect {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }
}

/// `ceil(a / b)` for `b > 0`, rounding towards positive infinity for negatives.
fn ceil_div(a: i32, b: i32) -> i32 {
    -((-a).div_euclid(b))
}

/// The whole cells of `origin` that `rect` touches. A dirty rect reduced for a
/// texture update must be widened to these cells, or the texels at its border
/// would average a different set of source pixels than a full reduction.
pub fn snap_to_cells(rect: PixelRect, origin: PixelRect, factor: u32) -> PixelRect {
    let f = factor.max(1) as i32;
    let lo = |v: i32, o: i32| o + (v - o).div_euclid(f) * f;
    let hi = |v: i32, o: i32| o + ceil_div(v - o, f) * f;
    PixelRect {
        x0: lo(rect.x0, origin.x0),
        y0: lo(rect.y0, origin.y0),
        x1: hi(rect.x1, origin.x0),
        y1: hi(rect.y1, origin.y0),
    }
    .intersect(origin)
}

/// Area-averages `region` of `image` by the whole integer `factor` (1 = copy).
///
/// Output texel `(tx, ty)` averages the source cells starting at
/// `region.x0 + tx·factor`, `region.y0 + ty·factor`; the last cells are
/// clipped to `region`, and the divisor is the number of source pixels that
/// were actually inside it (not `factor²`), matching Krita's `render_reduced_by`.
/// Pixels outside `image` count as transparent, so a region that reaches past
/// the document gets the expected empty margin. The result is straight-alpha
/// RGBA; the averaging itself is premultiplied.
fn reduce_row(image: &Image, region: PixelRect, f: i32, ty: i32, dst: &mut [Rgba]) {
    let (iw, ih) = (image.width as i32, image.height as i32);
    let out_w = dst.len() as i32;
    let cy0 = region.y0 + ty * f;
    let sy0 = cy0.max(region.y0);
    let sy1 = (cy0 + f).min(region.y1);
    for tx in 0..out_w {
        let cx0 = region.x0 + tx * f;
        let sx0 = cx0.max(region.x0);
        let sx1 = (cx0 + f).min(region.x1);
        let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for sy in sy0..sy1 {
            for sx in sx0..sx1 {
                // Pixels outside the image are transparent but still part of
                // the region: they are counted, not skipped.
                let p = if sx >= 0 && sy >= 0 && sx < iw && sy < ih {
                    image.data[sy as usize * image.width + sx as usize]
                } else {
                    Rgba::TRANSPARENT
                };
                r += p.r * p.a;
                g += p.g * p.a;
                b += p.b * p.a;
                a += p.a;
            }
        }
        let count = ((sx1 - sx0).max(0) * (sy1 - sy0).max(0)) as f32;
        let inv = if count > 0.0 { 1.0 / count } else { 0.0 };
        let a = a * inv;
        let (r, g, b) = if a > 1e-8 {
            (r * inv / a, g * inv / a, b * inv / a)
        } else {
            (0.0, 0.0, 0.0)
        };
        dst[tx as usize] = Rgba { r, g, b, a };
    }
}

pub fn reduce_by_factor(image: &Image, region: PixelRect, factor: u32) -> Image {
    let f = factor.max(1) as i32;
    if region.is_empty() {
        return Image::new(1, 1, Rgba::TRANSPARENT);
    }
    let out_w = ((region.width() + f - 1) / f) as usize;
    let out_h = ((region.height() + f - 1) / f) as usize;
    let mut out = Image::new(out_w, out_h, Rgba::TRANSPARENT);

    #[cfg(feature = "parallel")]
    if out_w * out_h >= 65_536 && out_h > 1 {
        out.data
            .par_chunks_mut(out_w)
            .enumerate()
            .for_each(|(ty, row)| reduce_row(image, region, f, ty as i32, row));
        return out;
    }

    for ty in 0..out_h as i32 {
        let row = &mut out.data[ty as usize * out_w..(ty as usize + 1) * out_w];
        reduce_row(image, region, f, ty, row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(r: f32, g: f32, b: f32, a: f32) -> Rgba {
        Rgba { r, g, b, a }
    }

    #[test]
    fn factor_one_is_a_copy() {
        let mut img = Image::new(3, 2, Rgba::TRANSPARENT);
        img.set_pixel(1, 1, px(0.25, 0.5, 0.75, 0.5));
        let out = reduce_by_factor(&img, PixelRect::of_size(3, 2), 1);
        assert_eq!((out.width(), out.height()), (3, 2));
        assert_eq!(out.get(1, 1), img.get(1, 1));
    }

    #[test]
    fn averages_blocks_in_premultiplied_space() {
        // Two opaque pixels, red and blue, in one 2×1 cell: the average keeps
        // the colour and full alpha.
        let mut img = Image::new(2, 1, Rgba::TRANSPARENT);
        img.set_pixel(0, 0, px(1.0, 0.0, 0.0, 1.0));
        img.set_pixel(1, 0, px(0.0, 0.0, 1.0, 1.0));
        let out = reduce_by_factor(&img, PixelRect::of_size(2, 1), 2);
        assert_eq!((out.width(), out.height()), (1, 1));
        let c = out.get(0, 0);
        assert!(
            (c.r - 0.5).abs() < 1e-6 && (c.b - 0.5).abs() < 1e-6 && (c.a - 1.0).abs() < 1e-6,
            "{c:?}"
        );
    }

    #[test]
    fn transparent_neighbours_do_not_darken() {
        // Opaque red beside transparency: straight-alpha averaging would give
        // (0.5, 0, 0, 0.5) — darker over white. Premultiplied gives red at
        // half alpha, which composites to the correct mid-pink.
        let img = {
            let mut i = Image::new(2, 1, Rgba::TRANSPARENT);
            i.set_pixel(0, 0, px(1.0, 0.0, 0.0, 1.0));
            i
        };
        let out = reduce_by_factor(&img, PixelRect::of_size(2, 1), 2);
        let c = out.get(0, 0);
        assert!((c.r - 1.0).abs() < 1e-6, "r deve continuar 1.0: {c:?}");
        assert!((c.a - 0.5).abs() < 1e-6, "alpha 0.5: {c:?}");
        // over white: (1, 0.5, 0.5)
        let over_white = |v: f32, a: f32| v * a + (1.0 - a);
        assert!((over_white(c.g, c.a) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn edge_cell_divides_by_pixels_inside_the_region() {
        // Width 5, factor 2: the last cell holds one column, so it must equal
        // that column, not be diluted by a transparent column outside it.
        let mut img = Image::new(5, 1, Rgba::TRANSPARENT);
        for x in 0..5 {
            img.set_pixel(x, 0, px(0.2 * x as f32, 0.0, 0.0, 1.0));
        }
        let out = reduce_by_factor(&img, PixelRect::of_size(5, 1), 2);
        assert_eq!(out.width(), 3);
        let last = out.get(2, 0);
        assert!(
            (last.r - 0.8).abs() < 1e-6,
            "última célula = coluna 4: {last:?}"
        );
    }

    #[test]
    fn region_outside_the_image_is_a_transparent_margin() {
        let img = Image::new(2, 2, px(1.0, 1.0, 1.0, 1.0));
        let out = reduce_by_factor(&img, PixelRect::new(-2, 0, 2, 2), 2);
        assert_eq!(out.width(), 2);
        let left = out.get(0, 0);
        assert!(
            (left.r).abs() < 1e-6 && (left.a).abs() < 1e-6,
            "margem transparente: {left:?}"
        );
        let right = out.get(1, 0);
        assert!(
            (right.r - 1.0).abs() < 1e-6 && (right.a - 1.0).abs() < 1e-6,
            "{right:?}"
        );
    }

    #[test]
    fn dirty_region_snapped_to_cells_equals_the_full_reduction() {
        let (w, h, factor) = (23usize, 17usize, 4u32);
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let v = ((x * 31 + y * 17) % 97) as f32 / 97.0;
                img.set_pixel(x, y, px(v, 1.0 - v, 0.5, 0.25 + 0.75 * v));
            }
        }
        let origin = PixelRect::of_size(w, h);
        let full = reduce_by_factor(&img, origin, factor);
        let damage = PixelRect::new(5, 6, 14, 15);
        let snapped = snap_to_cells(damage, origin, factor);
        let part = reduce_by_factor(&img, snapped, factor);
        // The part's texels are the full reduction's texels at the cell offset.
        let ox = ((snapped.x0 - origin.x0) / factor as i32) as usize;
        let oy = ((snapped.y0 - origin.y0) / factor as i32) as usize;
        assert_eq!(
            (part.width(), part.height()),
            (
                snapped.width() as usize / factor as usize,
                snapped.height() as usize / factor as usize
            )
        );
        for y in 0..part.height() {
            for x in 0..part.width() {
                let a = part.get(x, y);
                let b = full.get(ox + x, oy + y);
                assert!(
                    (a.r - b.r).abs() < 1e-6
                        && (a.g - b.g).abs() < 1e-6
                        && (a.b - b.b).abs() < 1e-6
                        && (a.a - b.a).abs() < 1e-6,
                    "({x},{y}): {a:?} != {b:?}"
                );
            }
        }
    }

    #[test]
    fn snap_to_cells_widens_and_clamps() {
        let origin = PixelRect::new(0, 0, 10, 10);
        assert_eq!(
            snap_to_cells(PixelRect::new(5, 6, 7, 8), origin, 4),
            PixelRect::new(4, 4, 8, 8)
        );
        assert_eq!(
            snap_to_cells(PixelRect::new(-3, -3, 2, 2), origin, 4),
            PixelRect::new(0, 0, 4, 4)
        );
        assert!(snap_to_cells(PixelRect::new(20, 20, 22, 22), origin, 4).is_empty());
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_reduce_by_factor_matches_reduce_row_bit_exact_on_odd_and_outside_regions() {
        let mut img = Image::new(1024, 1024, Rgba::TRANSPARENT);
        for y in 0..1024 {
            for x in 0..1024 {
                img.data[y * 1024 + x] = Rgba {
                    r: ((x * 13 + y * 7) % 255) as f32 / 255.0,
                    g: ((x * 3 + y * 11) % 255) as f32 / 255.0,
                    b: ((x ^ y) % 255) as f32 / 255.0,
                    a: (((x * y) % 251) as f32) / 255.0,
                };
            }
        }
        for (region, factor) in [
            (PixelRect::new(-33, -21, 1067, 1031), 2u32), // ~550*527 > 65_536, outside image + odd dims
            (PixelRect::new(17, 23, 1045, 987), 4u32),    // outside right/bottom + odd cells
            (PixelRect::new(5, 7, 105, 95), 3u32),        // small serial path check
        ] {
            let out = reduce_by_factor(&img, region, factor);
            let ow = out.width;
            let oh = out.height;
            let mut expected = Image::new(ow, oh, Rgba::TRANSPARENT);
            for ty in 0..oh as i32 {
                reduce_row(
                    &img,
                    region,
                    factor as i32,
                    ty,
                    &mut expected.data[ty as usize * ow..(ty as usize + 1) * ow],
                );
            }
            for (a, b) in out.data.iter().zip(&expected.data) {
                assert_eq!(a.r.to_bits(), b.r.to_bits());
                assert_eq!(a.g.to_bits(), b.g.to_bits());
                assert_eq!(a.b.to_bits(), b.b.to_bits());
                assert_eq!(a.a.to_bits(), b.a.to_bits());
            }
        }
    }
}
