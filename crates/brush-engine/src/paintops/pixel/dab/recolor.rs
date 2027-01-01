use super::super::dynamics::texture_pattern_value_at;
use super::DabContext;
use crate::surface::Rgba;

#[inline]
pub(super) fn recolor_tip_pixel(
    ctx: &DabContext<'_>,
    src: Rgba,
    msk: f32,
    mx: usize,
    my: usize,
) -> Rgba {
    let tip_colored = ctx.tip_color.colored;
    let tip_color_image = ctx.tip_color.color_image;
    let tip_gradient_map = ctx.tip_color.gradient_map;
    let color_tile = ctx.tip_color.color_tile;
    let radius = ctx.bounds.radius;
    let subpixel = ctx.bounds.subpixel;
    let lightness_strength = ctx.tip_color.lightness_strength;
    let mask = ctx.mask;
    let dyn_ = ctx.dyn_;
    let params = ctx.params;
    let src = if tip_colored && msk > 0.0 {
        if let Some(tile) = color_tile {
            if let Some((u, v)) = crate::mask::sampled_tip_uv(
                tile.width,
                tile.height,
                radius,
                &dyn_.geometry,
                mask.width,
                mask.height,
                subpixel,
                mx,
                my,
            ) {
                let [tr, tg, tb, _ta] = tile.sample_bilinear(u, v);
                if tip_color_image {
                    // Tip alpha already folded into `msk`; don't
                    // multiply `src.a` twice.
                    Rgba {
                        r: tr,
                        g: tg,
                        b: tb,
                        a: src.a,
                    }
                } else if tip_gradient_map {
                    // GradientMap: adjusted tip lightness indexes
                    // the gradient; mix toward it by strength×alpha.
                    let raw_l = crate::color::get_lightness_hsl([tr, tg, tb]);
                    let adj_l = params.sampled.adjust(raw_l);
                    if let Some(grad) = params.gradient.as_ref() {
                        let gc = grad.sample(adj_l);
                        let s = (lightness_strength * gc.a).clamp(0.0, 1.0);
                        Rgba {
                            r: src.r + (gc.r - src.r) * s,
                            g: src.g + (gc.g - src.g) * s,
                            b: src.b + (gc.b - src.b) * s,
                            a: src.a,
                        }
                    } else {
                        src
                    }
                } else {
                    // LightnessMap: adjust the tip's HSL lightness,
                    // then remap the active colour via the shared
                    // primitive (uses the effective lightness strength).
                    let raw_l = crate::color::get_lightness_hsl([tr, tg, tb]);
                    let adj_l = params.sampled.adjust(raw_l);
                    let rgb = crate::color::apply_lightness_map(
                        [src.r, src.g, src.b],
                        adj_l,
                        lightness_strength,
                    );
                    Rgba {
                        r: rgb[0],
                        g: rgb[1],
                        b: rgb[2],
                        a: src.a,
                    }
                }
            } else {
                src
            }
        } else {
            src
        }
    } else {
        src
    };
    src
}

#[inline]
pub(super) fn recolor_texture_pixel(
    ctx: &DabContext<'_>,
    src: Rgba,
    msk: f32,
    px: i32,
    py: i32,
) -> Rgba {
    let texture = ctx.tex.texture;
    let texture_offset = ctx.tex.offset;
    let erase = ctx.erase;
    let tex_strength = ctx.tex.strength;
    let tex_lightness = ctx.tex.lightness;
    let tex_gradient = ctx.tex.gradient;
    let params = ctx.params;
    let src = if tex_lightness && msk > 0.0 {
        let t = texture.adjust(
            texture_pattern_value_at(texture, px as f32 + 0.5, py as f32 + 0.5, texture_offset),
            erase,
        );
        let rgb = crate::color::apply_lightness_map([src.r, src.g, src.b], t, tex_strength);
        Rgba {
            r: rgb[0],
            g: rgb[1],
            b: rgb[2],
            a: src.a,
        }
    } else {
        src
    };
    let src = if tex_gradient && msk > 0.0 {
        if let Some(grad) = params.gradient.as_ref() {
            let t = texture.adjust(
                texture_pattern_value_at(texture, px as f32 + 0.5, py as f32 + 0.5, texture_offset),
                erase,
            );
            let gc = grad.sample(t);
            let s = (tex_strength * gc.a).clamp(0.0, 1.0);
            Rgba {
                r: src.r + (gc.r - src.r) * s,
                g: src.g + (gc.g - src.g) * s,
                b: src.b + (gc.b - src.b) * s,
                a: src.a,
            }
        } else {
            src
        }
    } else {
        src
    };
    src
}
