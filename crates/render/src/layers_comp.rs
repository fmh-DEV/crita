//! Layer-stack compositor for `Document` layers (ADR-0028 §4).
//!
//! Starts from `Rgba::TRANSPARENT` (paper white is only applied later in the
//! display adapter's over-white step), composites bottom-to-top with per-layer
//! opacity/visibility and layer blend modes (`LayerBlend`) using Krita
//! `blend_pixel_with_op` math. `composite_layers_rect` and `composite_layers`
//! share one pixel function so a region composite always equals the full
//! composite cropped to that region, and never touches pixels outside `region`.

use crita_brush_engine::{blend_pixel_with_op, BrushCompositeOp, Image, Rgba};

use crate::reduced::PixelRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LayerBlend {
    #[default]
    Normal,
    Erase,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    Burn,
    Addition,
    Divide,
    Color,
    Luminosity,
    Hue,
    Saturation,
    SoftLightSvg,
    LinearBurn,
    LinearDodge,
    HardLight,
    Subtract,
    Difference,
    Exclusion,
    Parallel,
}

impl LayerBlend {
    pub const ALL: [LayerBlend; 23] = [
        LayerBlend::Normal,
        LayerBlend::Erase,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
        LayerBlend::Darken,
        LayerBlend::Lighten,
        LayerBlend::ColorDodge,
        LayerBlend::Burn,
        LayerBlend::Addition,
        LayerBlend::Divide,
        LayerBlend::Color,
        LayerBlend::Luminosity,
        LayerBlend::Hue,
        LayerBlend::Saturation,
        LayerBlend::SoftLightSvg,
        LayerBlend::LinearBurn,
        LayerBlend::LinearDodge,
        LayerBlend::HardLight,
        LayerBlend::Subtract,
        LayerBlend::Difference,
        LayerBlend::Exclusion,
        LayerBlend::Parallel,
    ];

    #[inline]
    pub fn brush_op(self) -> BrushCompositeOp {
        match self {
            LayerBlend::Normal => BrushCompositeOp::Normal,
            LayerBlend::Erase => BrushCompositeOp::Erase,
            LayerBlend::Multiply => BrushCompositeOp::Multiply,
            LayerBlend::Screen => BrushCompositeOp::Screen,
            LayerBlend::Overlay => BrushCompositeOp::Overlay,
            LayerBlend::Darken => BrushCompositeOp::Darken,
            LayerBlend::Lighten => BrushCompositeOp::Lighten,
            LayerBlend::ColorDodge => BrushCompositeOp::ColorDodge,
            LayerBlend::Burn => BrushCompositeOp::Burn,
            LayerBlend::Addition => BrushCompositeOp::Addition,
            LayerBlend::Divide => BrushCompositeOp::Divide,
            LayerBlend::Color => BrushCompositeOp::Color,
            LayerBlend::Luminosity => BrushCompositeOp::Luminosity,
            LayerBlend::Hue => BrushCompositeOp::Hue,
            LayerBlend::Saturation => BrushCompositeOp::Saturation,
            LayerBlend::SoftLightSvg => BrushCompositeOp::SoftLightSvg,
            LayerBlend::LinearBurn => BrushCompositeOp::LinearBurn,
            LayerBlend::LinearDodge => BrushCompositeOp::LinearDodge,
            LayerBlend::HardLight => BrushCompositeOp::HardLight,
            LayerBlend::Subtract => BrushCompositeOp::Subtract,
            LayerBlend::Difference => BrushCompositeOp::Difference,
            LayerBlend::Exclusion => BrushCompositeOp::Exclusion,
            LayerBlend::Parallel => BrushCompositeOp::Parallel,
        }
    }
}

/// Borrowed view of one layer for compositing (bottom-to-top slice order).
#[derive(Clone, Copy)]
pub struct LayerView<'a> {
    pub image: &'a Image,
    pub opacity: f32,
    pub visible: bool,
    pub blend: LayerBlend,
}

/// Composites a single pixel `(x, y)` bottom-to-top using the exact same math
/// as `composite_layers_rect` with zero heap allocation (ideal for eyedropper).
#[inline]
pub fn composite_pixel_at(layers: &[LayerView<'_>], x: usize, y: usize) -> Rgba {
    let mut acc = Rgba::TRANSPARENT;
    for l in layers {
        if !l.visible || l.opacity <= 0.0 || x >= l.image.width || y >= l.image.height {
            continue;
        }
        let src = l.image.data[y * l.image.width + x];
        let sa = (src.a * l.opacity.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        if sa <= 0.0 {
            continue;
        }
        let op = l.blend.brush_op();
        acc = if op == BrushCompositeOp::Erase {
            erase_dest_out(acc, sa)
        } else {
            blend_pixel_with_op(op, acc, src, sa)
        };
    }
    acc
}

/// Composites all visible layers (bottom-to-top) into a new transparent-based image.
pub fn composite_layers(layers: &[LayerView<'_>], width: usize, height: usize) -> Image {
    let mut out = Image::new(width, height, Rgba::TRANSPARENT);
    composite_layers_rect(layers, &mut out, PixelRect::of_size(width, height));
    out
}

/// Above this region area (with `parallel`) the compositor splits rows into
/// disjoint bands on the shared global rayon pool (no OS thread spawn per pass).
#[cfg(feature = "parallel")]
const PARALLEL_MIN_PIXELS: usize = 16_384;
#[cfg(feature = "parallel")]
const MAX_PARALLEL_THREADS: usize = 8;

#[derive(Clone, Copy)]
struct ActiveLayer<'a> {
    image: &'a Image,
    opacity: f32,
    op: BrushCompositeOp,
}

/// First non-skipped layer over an all-`TRANSPARENT` row slice: exact fast path
/// of `blend_pixel_with_op` with `da == 0` (`out_a = sa`; `sa <= EPSILON` stays
/// `TRANSPARENT`, otherwise source placed as-is with `a = sa`).
#[inline(always)]
fn first_layer_row(dst: &mut [Rgba], src: &[Rgba], opacity: f32) {
    for (slot, &s) in dst.iter_mut().zip(src.iter()) {
        let sa = (s.a * opacity).clamp(0.0, 1.0);
        if sa <= f32::EPSILON {
            continue;
        }
        *slot = Rgba {
            r: s.r,
            g: s.g,
            b: s.b,
            a: sa,
        };
    }
}

macro_rules! define_blend_layer_row {
    ($name:ident, $op:expr) => {
        #[inline(always)]
        fn $name(dst: &mut [Rgba], src: &[Rgba], opacity: f32) {
            for (d, &s) in dst.iter_mut().zip(src.iter()) {
                let sa = (s.a * opacity).clamp(0.0, 1.0);
                if sa <= 0.0 {
                    continue;
                }
                *d = blend_pixel_with_op($op, *d, s, sa);
            }
        }
    };
}

define_blend_layer_row!(blend_row_normal, BrushCompositeOp::Normal);
define_blend_layer_row!(blend_row_multiply, BrushCompositeOp::Multiply);
define_blend_layer_row!(blend_row_screen, BrushCompositeOp::Screen);
define_blend_layer_row!(blend_row_overlay, BrushCompositeOp::Overlay);
define_blend_layer_row!(blend_row_darken, BrushCompositeOp::Darken);
define_blend_layer_row!(blend_row_lighten, BrushCompositeOp::Lighten);

#[inline(always)]
fn erase_dest_out(dst: Rgba, src_alpha: f32) -> Rgba {
    let sa = src_alpha.clamp(0.0, 1.0);
    let out_a = (dst.a * (1.0 - sa)).clamp(0.0, 1.0);
    if out_a <= f32::EPSILON {
        Rgba::TRANSPARENT
    } else {
        Rgba {
            r: dst.r,
            g: dst.g,
            b: dst.b,
            a: out_a,
        }
    }
}

#[inline(always)]
fn erase_row(dst: &mut [Rgba], src: &[Rgba], opacity: f32) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        let sa = (s.a * opacity).clamp(0.0, 1.0);
        if sa <= 0.0 {
            continue;
        }
        *d = erase_dest_out(*d, sa);
    }
}

#[inline]
fn apply_layer_row(op: BrushCompositeOp, dst: &mut [Rgba], src: &[Rgba], opacity: f32) {
    match op {
        BrushCompositeOp::Normal => blend_row_normal(dst, src, opacity),
        BrushCompositeOp::Multiply => blend_row_multiply(dst, src, opacity),
        BrushCompositeOp::Screen => blend_row_screen(dst, src, opacity),
        BrushCompositeOp::Overlay => blend_row_overlay(dst, src, opacity),
        BrushCompositeOp::Darken => blend_row_darken(dst, src, opacity),
        BrushCompositeOp::Lighten => blend_row_lighten(dst, src, opacity),
        BrushCompositeOp::Erase => erase_row(dst, src, opacity),
        other => {
            for (d, &s) in dst.iter_mut().zip(src.iter()) {
                let sa = (s.a * opacity).clamp(0.0, 1.0);
                if sa <= 0.0 {
                    continue;
                }
                *d = blend_pixel_with_op(other, *d, s, sa);
            }
        }
    }
}

/// Streams row-by-row over a contiguous row-major band (`rows.len()` is a
/// multiple of `stride`), touching each source row once per layer instead of
/// visiting layers inner-per-pixel.
fn composite_rows(
    layers: &[ActiveLayer<'_>],
    rows: &mut [Rgba],
    stride: usize,
    y_start: usize,
    x0: usize,
    x1: usize,
    base: Rgba,
) {
    let base_fill = if base.a <= f32::EPSILON {
        Rgba::TRANSPARENT
    } else {
        base
    };
    for (r, row) in rows.chunks_exact_mut(stride).enumerate() {
        let y = y_start + r;
        let dst_row = &mut row[x0..x1];
        dst_row.fill(base_fill);
        let mut first_drawn = base.a > f32::EPSILON;
        for l in layers {
            if y >= l.image.height {
                continue;
            }
            let cx1 = x1.min(l.image.width);
            if cx1 <= x0 {
                continue;
            }
            let lw = l.image.width;
            let src_row = &l.image.data[y * lw + x0..y * lw + cx1];
            let n = cx1 - x0;
            if !first_drawn && l.op != BrushCompositeOp::Erase {
                first_layer_row(&mut dst_row[..n], src_row, l.opacity);
                first_drawn = true;
            } else {
                apply_layer_row(l.op, &mut dst_row[..n], src_row, l.opacity);
            }
        }
    }
}

/// Recomputes `out` pixels inside `region` (exclusive `x1`/`y1`) from the layer
/// stack; pixels outside `region` are left untouched. Parallel band evaluation
/// runs the exact same per-pixel `composite_pixel_at`, so output is bit-identical
/// to the serial loop regardless of thread count.
pub fn composite_layers_rect(layers: &[LayerView<'_>], out: &mut Image, region: PixelRect) {
    composite_layers_rect_with_base(layers, out, region, Rgba::TRANSPARENT);
}

/// Same as [`composite_layers_rect`], but starting over `base` (a zero-buffer
/// opaque paper fill when `base.a == 1.0`) instead of transparent. With
/// `base == Rgba::TRANSPARENT` output is bit-identical to `composite_layers_rect`.
pub fn composite_layers_rect_with_base(
    layers: &[LayerView<'_>],
    out: &mut Image,
    region: PixelRect,
    base: Rgba,
) {
    let x0 = region.x0.max(0).min(out.width as i32) as usize;
    let y0 = region.y0.max(0).min(out.height as i32) as usize;
    let x1 = region.x1.max(0).min(out.width as i32) as usize;
    let y1 = region.y1.max(0).min(out.height as i32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let active: Vec<ActiveLayer<'_>> = layers
        .iter()
        .filter(|l| l.visible && l.opacity > 0.0 && l.image.width > x0 && l.image.height > y0)
        .map(|l| ActiveLayer {
            image: l.image,
            opacity: l.opacity.clamp(0.0, 1.0),
            op: l.blend.brush_op(),
        })
        .collect();

    let slice_h = y1 - y0;
    let w = out.width;
    let base_offset = y0 * w;
    let sub = &mut out.data[base_offset..base_offset + slice_h * w];
    let total_px = (x1 - x0).saturating_mul(slice_h);
    #[cfg(feature = "parallel")]
    {
        if total_px >= PARALLEL_MIN_PIXELS && slice_h > 1 {
            use rayon::prelude::*;
            let band_rows = slice_h.div_ceil(MAX_PARALLEL_THREADS).max(1);
            sub.par_chunks_mut(band_rows * w)
                .enumerate()
                .for_each(|(b, chunk)| {
                    let y_start = y0 + b * band_rows;
                    composite_rows(&active, chunk, w, y_start, x0, x1, base);
                });
            return;
        }
    }
    let _ = total_px;
    composite_rows(&active, sub, w, y0, x0, x1, base);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::Surface;

    fn textured(w: usize, h: usize, seed: u8) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let v = ((x * 31 + y * 17 + usize::from(seed) * 13) % 255) as f32 / 255.0;
                let a = if (x + y + usize::from(seed)) % 5 == 0 {
                    0.0
                } else {
                    0.4 + 0.6 * v
                };
                img.data[y * w + x] = Rgba {
                    r: v,
                    g: 1.0 - v * 0.7,
                    b: v * 0.4,
                    a,
                };
            }
        }
        img
    }

    #[test]
    fn rect_composite_equals_full_composite_crop_and_leaves_outside_untouched() {
        let a = textured(20, 16, 1);
        let b = textured(20, 16, 7);
        let c = textured(20, 16, 11);
        let layers = [
            LayerView {
                image: &a,
                opacity: 0.8,
                visible: true,
                blend: LayerBlend::Normal,
            },
            LayerView {
                image: &b,
                opacity: 0.5,
                visible: true,
                blend: LayerBlend::Multiply,
            },
            LayerView {
                image: &c,
                opacity: 1.0,
                visible: false,
                blend: LayerBlend::Normal,
            },
        ];
        let full = composite_layers(&layers, 20, 16);
        let sentinel = Rgba::rgb(0.12, 0.34, 0.56);
        let mut partial = Image::new(20, 16, sentinel);
        composite_layers_rect(&layers, &mut partial, PixelRect::new(5, 3, 15, 12));
        for y in 0..16 {
            for x in 0..20 {
                let want = if (5..15).contains(&x) && (3..12).contains(&y) {
                    full.data[y * 20 + x]
                } else {
                    sentinel
                };
                assert_eq!(partial.data[y * 20 + x], want, "pixel ({x},{y})");
            }
        }
    }

    #[test]
    fn multiply_opacity_and_transparent_base_behave_per_krita_formula() {
        // Opaque white bottom + opaque black 50% Multiply over transparent base.
        let white = Image::new(2, 1, Rgba::rgb(1.0, 1.0, 1.0));
        let gray = Image::new(
            2,
            1,
            Rgba {
                r: 0.2,
                g: 0.2,
                b: 0.2,
                a: 1.0,
            },
        );
        let bottom = LayerView {
            image: &white,
            opacity: 1.0,
            visible: true,
            blend: LayerBlend::Normal,
        };
        let mult = LayerView {
            image: &gray,
            opacity: 0.5,
            visible: true,
            blend: LayerBlend::Multiply,
        };
        let out = composite_layers(&[bottom, mult], 2, 1);
        assert!((out.get(0, 0).a - 1.0).abs() < 1e-6);
        // multiply(white, 0.2) = 0.2, mixed at sa=0.5 -> ~0.6 gray.
        assert!(
            (out.get(0, 0).r - 0.6).abs() < 1e-4,
            "got {}",
            out.get(0, 0).r
        );

        // Single layer at 0.5 opacity over transparent base keeps hue and alpha=0.5.
        let one = composite_layers(&[mult], 2, 1);
        assert!((one.get(0, 0).a - 0.5).abs() < 1e-6);
        assert!((one.get(0, 0).r - 0.2).abs() < 1e-6);

        // Hidden layer leaves fully transparent output.
        let hidden = LayerView {
            visible: false,
            ..mult
        };
        let none = composite_layers(&[hidden], 2, 1);
        assert_eq!(none.get(0, 0), Rgba::TRANSPARENT);
    }

    #[test]
    fn new_blend_modes_match_independent_golden_formulas_and_full_rect() {
        // Opaque base (d = 0.2, 0.6, 0.8) + opaque source (s = 0.5, 0.4, 0.25).
        let mut base = Image::new(3, 1, Rgba::TRANSPARENT);
        base.data[0] = Rgba::rgb(0.2, 0.6, 0.8);
        base.data[1] = Rgba::rgb(0.2, 0.6, 0.8);
        base.data[2] = Rgba::rgb(0.2, 0.6, 0.8);
        let mut top = Image::new(3, 1, Rgba::TRANSPARENT);
        for px in &mut top.data {
            *px = Rgba::rgb(0.5, 0.4, 0.25);
        }
        let cases = [
            (LayerBlend::Multiply, [0.1, 0.24, 0.2]),
            (LayerBlend::Screen, [0.6, 0.76, 0.85]),
            (LayerBlend::Darken, [0.2, 0.4, 0.25]),
            (LayerBlend::Lighten, [0.5, 0.6, 0.8]),
            // Krita's `composite.rs` Overlay evaluates `overlay(src, dst)`
            // (branches on src <= 0.5 here): 2*s*d per channel.
            (LayerBlend::Overlay, [0.2, 0.48, 0.4]),
        ];
        for (mode, expected) in cases {
            let layers = [
                LayerView {
                    image: &base,
                    opacity: 1.0,
                    visible: true,
                    blend: LayerBlend::Normal,
                },
                LayerView {
                    image: &top,
                    opacity: 1.0,
                    visible: true,
                    blend: mode,
                },
            ];
            let full = composite_layers(&layers, 3, 1);
            for (c, &want) in expected.iter().enumerate() {
                let got = match c {
                    0 => full.data[0].r,
                    1 => full.data[0].g,
                    _ => full.data[0].b,
                };
                assert!(
                    (got - want).abs() < 1e-4,
                    "{mode:?} channel {c}: got {got}, want {want}"
                );
            }
            let sentinel = Rgba::rgb(0.99, 0.99, 0.99);
            let mut partial = Image::new(3, 1, sentinel);
            composite_layers_rect(&layers, &mut partial, PixelRect::new(1, 0, 2, 1));
            assert_eq!(partial.data[0], sentinel);
            assert_eq!(partial.data[2], sentinel);
            assert_eq!(partial.data[1], full.data[1]);
        }
    }

    #[test]
    fn parallel_band_region_is_bit_exact_and_leaves_outside_untouched() {
        // Region (590 x 560) exceeds PARALLEL_MIN_PIXELS when `parallel` is on, exercising bands.
        let images: Vec<Image> = (0..6)
            .map(|s| textured(640, 640, (s * 5 + 3) as u8))
            .collect();
        let modes = LayerBlend::ALL;
        let layers: Vec<LayerView<'_>> = images
            .iter()
            .zip(modes.iter())
            .enumerate()
            .map(|(i, (img, &blend))| LayerView {
                image: img,
                opacity: if i == 2 { 0.0 } else { 0.6 + 0.05 * i as f32 },
                visible: i != 4,
                blend,
            })
            .collect();
        let sentinel = Rgba::rgb(0.77, 0.66, 0.55);
        let mut out = Image::new(640, 640, sentinel);
        let (x0, y0, x1, y1) = (30i32, 41i32, 620i32, 601i32);
        composite_layers_rect(&layers, &mut out, PixelRect::new(x0, y0, x1, y1));

        let full = composite_layers(&layers, 640, 640);
        for y in 0..640i32 {
            for x in 0..640i32 {
                let inside = x >= x0 && x < x1 && y >= y0 && y < y1;
                let want = if inside {
                    full.data[y as usize * 640 + x as usize]
                } else {
                    sentinel
                };
                assert_eq!(
                    out.data[y as usize * 640 + x as usize],
                    want,
                    "pixel ({x},{y})"
                );
            }
        }
    }

    fn weird_textured(w: usize, h: usize, seed: u32) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let k = (x as u32)
                    .wrapping_mul(73856093)
                    .wrapping_add((y as u32).wrapping_mul(19349663))
                    .wrapping_add(seed.wrapping_mul(83492791));
                let unit = ((k >> 8) & 0xffff) as f32 / 65535.0;
                let alpha_mode = k % 11;
                let a = match alpha_mode {
                    0 => 0.0,
                    1 => 1e-20,
                    2 => 5e-8,
                    3 => 1e-7,
                    _ => unit,
                };
                let gamut = match (k >> 4) % 7 {
                    0 => -0.15,
                    1 => 1.2,
                    _ => unit,
                };
                img.data[y * w + x] = Rgba {
                    r: gamut,
                    g: (unit * 1.3 - 0.1).clamp(-0.2, 1.2),
                    b: (1.0 - unit).clamp(0.0, 1.3),
                    a,
                };
            }
        }
        img
    }

    fn assert_px_bits_eq(got: Rgba, want: Rgba, label: &str) {
        assert!(
            got.r.to_bits() == want.r.to_bits()
                && got.g.to_bits() == want.g.to_bits()
                && got.b.to_bits() == want.b.to_bits()
                && got.a.to_bits() == want.a.to_bits(),
            "{label}: got ({:?}, {:?}, {:?}, {:?}) want ({:?}, {:?}, {:?}, {:?})",
            got.r,
            got.g,
            got.b,
            got.a,
            want.r,
            want.g,
            want.b,
            want.a
        );
    }

    #[test]
    fn row_streaming_matches_composite_pixel_bit_exact_matrix() {
        let (cw, ch) = (210usize, 130usize);
        // Partial dimensions overlap/interleave in both x and y.
        let dims = [
            (210, 130),
            (173, 97),
            (96, 130),
            (210, 61),
            (51, 39),
            (199, 120),
            (88, 70),
        ];
        let images: Vec<Image> = dims
            .iter()
            .enumerate()
            .map(|(i, &(w, h))| weird_textured(w, h, (i as u32 + 1) * 7))
            .collect();
        let modes = LayerBlend::ALL;
        let opacities = [1.0, 0.5, 0.0, 0.85, 1.0, 0.37, 1.0];

        for rotation in 0..LayerBlend::ALL.len() {
            let layers: Vec<LayerView<'_>> = images
                .iter()
                .enumerate()
                .map(|(i, img)| LayerView {
                    image: img,
                    opacity: opacities[(i + rotation) % opacities.len()],
                    visible: i != 5 || rotation.is_multiple_of(2),
                    blend: modes[(i + rotation) % modes.len()],
                })
                .collect();

            // Regions: small serial (<16,384 px), large parallel (>16,384 px),
            // odd offsets, clipped outside bounds, and full canvas.
            let regions = [
                PixelRect::new(3, 5, 41, 29),
                PixelRect::new(7, 11, 198, 121),
                PixelRect::new(-9, -4, 150, 90),
                PixelRect::new(0, 0, cw as i32, ch as i32),
            ];
            for &region in &regions {
                let sentinel = Rgba {
                    r: 0.123_456,
                    g: 0.456_789,
                    b: 0.987_654,
                    a: 0.333_333,
                };
                let mut out = Image::new(cw, ch, sentinel);
                composite_layers_rect(&layers, &mut out, region);
                let x0 = region.x0.clamp(0, cw as i32) as usize;
                let y0 = region.y0.clamp(0, ch as i32) as usize;
                let x1 = region.x1.clamp(0, cw as i32) as usize;
                let y1 = region.y1.clamp(0, ch as i32) as usize;
                for y in 0..ch {
                    for x in 0..cw {
                        let got = out.data[y * cw + x];
                        if x >= x0 && x < x1 && y >= y0 && y < y1 {
                            let want = composite_pixel_at(&layers, x, y);
                            assert_px_bits_eq(
                                got,
                                want,
                                &format!(
                                    "region {:?} rot {rotation} pixel ({x},{y})",
                                    (region.x0, region.y0, region.x1, region.y1)
                                ),
                            );
                        } else {
                            assert_px_bits_eq(got, sentinel, "outside region untouched");
                        }
                    }
                }
            }
        }

        // Empty active layers (all hidden) fills region with exact TRANSPARENT.
        let hidden = [LayerView {
            image: &images[0],
            opacity: 1.0,
            visible: false,
            blend: LayerBlend::Normal,
        }];
        let mut out = Image::new(cw, ch, Rgba::rgb(0.5, 0.4, 0.3));
        let region = PixelRect::new(5, 7, 120, 60);
        composite_layers_rect(&hidden, &mut out, region);
        for y in 0..ch {
            for x in 0..cw {
                let want = if (5..120).contains(&x) && (7..60).contains(&y) {
                    composite_pixel_at(&hidden, x, y)
                } else {
                    Rgba::rgb(0.5, 0.4, 0.3)
                };
                assert_px_bits_eq(out.data[y * cw + x], want, "hidden layer case");
            }
        }
    }

    #[test]
    fn with_white_base_matches_opaque_white_bottom_layer_bit_exact() {
        let (w, h) = (640usize, 96usize); // above parallel threshold area when large region
        let white_img = Image::new(w, h, Rgba::WHITE);
        let modes = LayerBlend::ALL;
        for &mode in &modes {
            for op in [0.0f32, 0.5, 1.0] {
                let mut top_img = textured(w, h, 42);
                for p in &mut top_img.data {
                    p.a *= 0.8;
                }
                let top = LayerView {
                    image: &top_img,
                    opacity: op,
                    visible: true,
                    blend: mode,
                };
                let bottom = LayerView {
                    image: &white_img,
                    opacity: 1.0,
                    visible: true,
                    blend: LayerBlend::Normal,
                };
                let stack = [bottom, top];
                let mut want = Image::new(w, h, Rgba::TRANSPARENT);
                composite_layers_rect(
                    &stack,
                    &mut want,
                    PixelRect::new(7, 3, w as i32 - 5, h as i32 - 2),
                );

                let only_top = [top];
                let mut got = Image::new(w, h, Rgba::TRANSPARENT);
                composite_layers_rect_with_base(
                    &only_top,
                    &mut got,
                    PixelRect::new(7, 3, w as i32 - 5, h as i32 - 2),
                    Rgba::WHITE,
                );
                for i in 0..(w * h) {
                    assert_eq!(
                        (
                            got.data[i].r.to_bits(),
                            got.data[i].g.to_bits(),
                            got.data[i].b.to_bits(),
                            got.data[i].a.to_bits()
                        ),
                        (
                            want.data[i].r.to_bits(),
                            want.data[i].g.to_bits(),
                            want.data[i].b.to_bits(),
                            want.data[i].a.to_bits()
                        ),
                        "mode {mode:?} op {op} idx {i}"
                    );
                }
            }
        }
        let _ = textured(w, h, 42);
    }

    #[test]
    fn erase_layer_is_destination_out_and_never_first_layer_row() {
        let erase_img = Image::new(
            2,
            1,
            Rgba {
                r: 0.9,
                g: 0.1,
                b: 0.3,
                a: 0.5,
            },
        );
        let opaque = Image::new(2, 1, Rgba::rgb(0.2, 0.4, 0.6));
        let semi = Image::new(
            2,
            1,
            Rgba {
                r: 0.4,
                g: 0.3,
                b: 0.2,
                a: 0.8,
            },
        );
        let erase_view = |op: f32| LayerView {
            image: &erase_img,
            opacity: op,
            visible: true,
            blend: LayerBlend::Erase,
        };
        // Single Erase over transparent stays transparent (no first_layer_row placement).
        let solo = composite_layers(&[erase_view(1.0)], 2, 1);
        assert_eq!(solo.data, vec![Rgba::TRANSPARENT; 2]);
        // Erase over opaque: out_a = 1*(1-0.5*op), straight rgb unchanged.
        for op in [0.0f32, 0.5, 1.0] {
            let base_v = LayerView {
                image: &opaque,
                opacity: 1.0,
                visible: true,
                blend: LayerBlend::Normal,
            };
            let stack = [base_v, erase_view(op)];
            let got = composite_layers(&stack, 2, 1);
            for (x, &got_px) in got.data.iter().enumerate() {
                let px = composite_pixel_at(&stack, x, 0);
                assert_px_bits_eq(got_px, px, "erase parity with composite_pixel_at");
                let expected_a = 1.0 - 0.5 * op;
                assert!(
                    (got_px.a - expected_a).abs() < 1e-6,
                    "out_a {:?} expected_a {expected_a}",
                    got_px.a
                );
            }
        }
        // Erase over semi-transparent base and with base=Rgba::WHITE.
        let base_semi_v = LayerView {
            image: &semi,
            opacity: 0.8,
            visible: true,
            blend: LayerBlend::Normal,
        };
        let stack = [base_semi_v, erase_view(0.5)];
        let out = composite_layers(&stack, 2, 1);
        for (x, &out_px) in out.data.iter().enumerate() {
            assert_px_bits_eq(out_px, composite_pixel_at(&stack, x, 0), "semi erase");
        }
        // Over an explicit white base via composite_layers_rect_with_base,
        // matches an opaque white bottom Normal layer composited over transparent.
        let white_bottom = LayerView {
            image: &Image::new(2, 1, Rgba::WHITE),
            opacity: 1.0,
            visible: true,
            blend: LayerBlend::Normal,
        };
        let white_stack = [white_bottom, erase_view(0.5)];
        let mut want = Image::new(2, 1, Rgba::TRANSPARENT);
        composite_layers_rect(&white_stack, &mut want, PixelRect::of_size(2, 1));
        let mut got_base = Image::new(2, 1, Rgba::TRANSPARENT);
        composite_layers_rect_with_base(
            &[erase_view(0.5)],
            &mut got_base,
            PixelRect::of_size(2, 1),
            Rgba::WHITE,
        );
        for x in 0..2 {
            assert_px_bits_eq(got_base.data[x], want.data[x], "erase over white base");
        }
        // Non-Erase first_layer_row path never triggers for Erase after hidden layers.
        let hidden = LayerView {
            visible: false,
            ..base_semi_v
        };
        let stack2 = [hidden, erase_view(0.75)];
        let out2 = composite_layers(&stack2, 2, 1);
        assert_eq!(out2.data, vec![Rgba::TRANSPARENT; 2]);
    }
}
