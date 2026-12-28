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
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
}

impl LayerBlend {
    fn brush_op(self) -> BrushCompositeOp {
        match self {
            LayerBlend::Normal => BrushCompositeOp::Normal,
            LayerBlend::Multiply => BrushCompositeOp::Multiply,
            LayerBlend::Screen => BrushCompositeOp::Screen,
            LayerBlend::Overlay => BrushCompositeOp::Overlay,
            LayerBlend::Darken => BrushCompositeOp::Darken,
            LayerBlend::Lighten => BrushCompositeOp::Lighten,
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

fn composite_pixel(layers: &[LayerView<'_>], x: usize, y: usize) -> Rgba {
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
        acc = blend_pixel_with_op(l.blend.brush_op(), acc, src, sa);
    }
    acc
}

/// Composites all visible layers (bottom-to-top) into a new transparent-based image.
pub fn composite_layers(layers: &[LayerView<'_>], width: usize, height: usize) -> Image {
    let mut out = Image::new(width, height, Rgba::TRANSPARENT);
    composite_layers_rect(layers, &mut out, PixelRect::of_size(width, height));
    out
}

/// Recomputes `out` pixels inside `region` (exclusive `x1`/`y1`) from the layer
/// stack; pixels outside `region` are left untouched.
pub fn composite_layers_rect(layers: &[LayerView<'_>], out: &mut Image, region: PixelRect) {
    let x0 = region.x0.max(0).min(out.width as i32) as usize;
    let y0 = region.y0.max(0).min(out.height as i32) as usize;
    let x1 = region.x1.max(0).min(out.width as i32) as usize;
    let y1 = region.y1.max(0).min(out.height as i32) as usize;
    for y in y0..y1 {
        let row = y * out.width;
        for x in x0..x1 {
            out.data[row + x] = composite_pixel(layers, x, y);
        }
    }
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
}
