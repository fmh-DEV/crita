use super::super::coverage::dab_coverage_at;
use super::super::dynamics::{
    alpha_darken_alpha, dither_level, hsv_to_rgb, rgb_to_hsv, source_pixel_color,
};
use super::super::params::SourceMode;
use super::super::wash::WashBuffer;
use super::recolor::{recolor_texture_pixel, recolor_tip_pixel};
use super::DabContext;
use crate::surface::{Rgba, Surface};
#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// Per-pixel math shared by parallel (`rows_mut`) and serial (`get`/`set_pixel`)
/// non-Wash `paint_generic_loop` paths; `None` = no write (`continue`), `Some` =
/// pixel value to store at `(px, py)` (`dst_at` read lazily, matching original).
#[inline]
fn generic_pixel_out(
    ctx: &DabContext<'_>,
    mx: usize,
    my: usize,
    dst_at: impl FnOnce() -> Rgba,
) -> Option<Rgba> {
    let params = ctx.params;
    let dyn_ = ctx.dyn_;
    let mask = ctx.mask;
    let left = ctx.bounds.left;
    let top = ctx.bounds.top;
    let opacity = ctx.opacity;
    let flow = ctx.flow;
    let average_opacity = ctx.average_opacity;
    let erase = ctx.erase;
    let dither = ctx.dither;
    let per_pixel_source = ctx.per_pixel_source;
    let blend_colour = ctx.seg.enabled;
    let src = ctx.src;
    let color_prev = ctx.seg.color_prev;
    let h_prev = ctx.seg.h_prev;
    let h_cur = ctx.seg.h_cur;
    let seg_start = ctx.seg.seg_start;
    let seg_dir = ctx.seg.seg_dir;
    let seg_len = ctx.seg.seg_len;
    let masked = ctx.mask_ctx.masked;
    let mask_buffer = ctx.mask_ctx.mask_buffer;
    let masked_in_coverage = ctx.mask_ctx.masked_in_coverage;
    let mask_opacity = ctx.mask_ctx.mask_opacity;
    let texture = ctx.tex.texture;
    let tex_active = ctx.tex.active;
    let tex_strength = ctx.tex.strength;
    let texture_offset = ctx.tex.offset;
    let px = left + mx as i32;
    let py = top + my as i32;
    let mx = mx as i32;
    let my = my as i32;
    let msk = dab_coverage_at(
        mask,
        mx,
        my,
        px,
        py,
        dyn_.sharpness,
        params.sharpness_softness,
        masked,
        mask_buffer,
        masked_in_coverage,
        mask_opacity,
        None,
        None,
        texture,
        tex_active,
        erase,
        tex_strength,
        texture_offset,
    );
    // Modo por-pixel (Total/Pattern/Locked): cor varia por pixel.
    // `pattern` usa coords de canvas; `locked`/`total` usam coords
    // locais do dab (textura acompanha a ponta).
    let src = if per_pixel_source {
        let (wx, wy) = match dyn_.source_mode {
            SourceMode::Pattern => (px.max(0) as u32, py.max(0) as u32),
            _ => (mx as u32, my as u32),
        };
        source_pixel_color(dyn_.source_mode, src, dyn_.source_seed, wx, wy)
    } else {
        src
    };
    // Hue CONTÍNUO por posição: o valor da curva de Hue é
    // interpolado por pixel entre as extremidades do segmento
    // (h_prev → h_cur pela projeção `t` no eixo). Qualquer dab que
    // cubra o mesmo pixel enxerga o mesmo `t`/`h`, então a
    // sobreposição de dabs não salta de matiz — era a causa do
    // degrau/faceta quando o Hue variava. Ancorado na cor base
    // (`src`, que leva só darken/mix; sem ler o canvas).
    let src = if blend_colour {
        let dxp = (px as f32 + 0.5) - seg_start.0;
        let dyp = (py as f32 + 0.5) - seg_start.1;
        let along = dxp * seg_dir.0 + dyp * seg_dir.1;
        let t = (along / seg_len).clamp(0.0, 1.0);
        if params.color_dynamics.hsv.is_checked {
            // HUE: rotação de matiz por PIXEL pela posição absoluta
            // no segmento (mesmo t/h p/ qualquer dab que cubra o
            // pixel → sem banda na sobreposição). Interpola a
            // rotação (-1..1, Krita: rotationLikeValue) entre dabs;
            // ±1 = ±180°.
            let rot = h_prev + (h_cur - h_prev) * t;
            let (h0, s0, v0) = rgb_to_hsv([src.r, src.g, src.b]);
            let hh = (h0 + rot.clamp(-1.0, 1.0) * 0.5).rem_euclid(1.0);
            let cc = hsv_to_rgb(hh, s0, v0);
            Rgba {
                r: cc[0],
                g: cc[1],
                b: cc[2],
                a: src.a,
            }
        } else {
            // MIX/DARKEN: interpolação prev→src (RGB) por posição,
            // como antes, para suavizar a cor entre dabs.
            Rgba {
                r: color_prev.r + (src.r - color_prev.r) * t,
                g: color_prev.g + (src.g - color_prev.g) * t,
                b: color_prev.b + (src.b - color_prev.b) * t,
                a: src.a,
            }
        }
    } else {
        src
    };
    if msk * opacity * src.a <= f32::EPSILON {
        return None;
    }
    // Cor: lerp(dst, src, msk·opacity·src.a)
    let src_alpha = (msk * opacity * src.a).clamp(0.0, 1.0);
    if erase {
        let dst = dst_at();
        // Transparent color (CSP): destination-out. Subtract coverage
        // by `src_alpha`; keep the destination colour (straight alpha
        // surface, so only `a` shrinks). Nothing on empty canvas.
        let a = (dst.a * (1.0 - src_alpha)).clamp(0.0, 1.0);
        return Some(Rgba {
            r: dst.r,
            g: dst.g,
            b: dst.b,
            a,
        });
    }
    // Colour tips (`ColorImage`/`LightnessMap`): recolour the dab
    // from the tip's straight-RGBA bitmap at this texel, before the
    // texture-lightness remap. `msk`/alpha are untouched.
    let src = recolor_tip_pixel(ctx, src, msk, mx as usize, my as usize);
    // Krita TexturingMode::Lightness: remap the dab RGB via the
    // adjusted texture sample while leaving alpha/msk untouched.
    let src = recolor_texture_pixel(ctx, src, msk, px, py);
    // Krita TexturingMode::Gradient: adjusted texture sample indexes
    // the gradient; mix toward it by strength×alpha, alpha untouched.
    // Wash: indirect painting — accumulate the pure stroke colour
    // (`src`, no `dst` lerp) into the stroke channel and recompose
    // the visible pixel over the untouched baseline. Mixing with
    // `dst` here (which already holds the composite of earlier dabs
    // + baseline) would feed the accumulated alpha back in and
    // darken anti-aliased edges each dab; the stroke channel is the
    // single source of truth. Only the sub-level dither, if any, is
    // applied here, directly on `src`.
    let dst = dst_at();
    // Alfa + cor por modo. `Normal` mantém o caminho anterior
    // bit-a-bit: lerp `dst -> src` por cobertura, alfa por
    // alpha-darken Creamy (união). Os demais modos usam o blend
    // funcional + Porter-Duff completo — inclusive `out.a` — para que
    // o alfa reflita a composição real do modo (não só a união), como
    // no Krita. (O caminho Normal NÃO muda.)
    let (r, g, b, a) = if params.composite_op == crate::composite::BrushCompositeOp::Normal {
        let a = alpha_darken_alpha(flow, opacity, average_opacity, src_alpha, dst.a, msk)
            .clamp(0.0, 1.0);
        let (r, g, b) = if dst.a > f32::EPSILON {
            (
                dst.r + (src.r - dst.r) * src_alpha,
                dst.g + (src.g - dst.g) * src_alpha,
                dst.b + (src.b - dst.b) * src_alpha,
            )
        } else {
            (src.r, src.g, src.b)
        };
        (r, g, b, a)
    } else {
        let out = crate::blend::blend_pixel_with_op(params.composite_op, dst, src, src_alpha);
        (out.r, out.g, out.b, out.a)
    };
    // Dithering sub-nível da cor (só com dinâmica ativa) para
    // matar o banding de 8-bit no zoom; ±0.5 nível hashed/pixel.
    let (r, g, b) = if dither {
        const L: f32 = 1.0 / 255.0;
        let (ux, uy) = (px as u32, py as u32);
        (
            (r + dither_level(ux, uy, 0) * L).clamp(0.0, 1.0),
            (g + dither_level(ux, uy, 1) * L).clamp(0.0, 1.0),
            (b + dither_level(ux, uy, 2) * L).clamp(0.0, 1.0),
        )
    } else {
        (r, g, b)
    };
    Some(Rgba { r, g, b, a })
}

pub(in super::super) fn paint_generic_loop<S: ?Sized + Surface>(
    ctx: &DabContext<'_>,
    surface: &mut S,
    wash: Option<&mut WashBuffer>,
) {
    if wash.is_some() {
        paint_generic_loop_wash_only(ctx, surface, wash);
        return;
    }
    let top = ctx.bounds.top;
    let my0 = ctx.bounds.my0;
    let my1 = ctx.bounds.my1;
    let left = ctx.bounds.left;
    let mx0 = ctx.bounds.mx0;
    let mx1 = ctx.bounds.mx1;

    #[cfg(feature = "parallel")]
    let use_par = (mx1 - mx0).max(0) as usize * (my1 - my0).max(0) as usize
        >= crate::mask::PARALLEL_PIXEL_THRESHOLD;
    #[cfg(not(feature = "parallel"))]
    let use_par = false;

    #[cfg(feature = "parallel")]
    if use_par {
        let y0 = (top + my0).max(0) as usize;
        let y1 = (top + my1).min(surface.height() as i32) as usize;
        if y0 < y1 {
            if let Some((dst_rows, stride)) = surface.rows_mut(y0, y1) {
                if stride > 0 {
                    let row_count = y1 - y0;
                    dst_rows[..row_count * stride]
                        .par_chunks_mut(stride)
                        .enumerate()
                        .for_each(|(r, dst_row)| {
                            let my = (y0 + r) as i32 - top;
                            let my_us = my as usize;
                            for mx in mx0..mx1 {
                                let px = left + mx;
                                if px < 0 || (px as usize) >= dst_row.len() {
                                    continue;
                                }
                                let p = px as usize;
                                if let Some(out) =
                                    generic_pixel_out(ctx, mx as usize, my_us, || dst_row[p])
                                {
                                    dst_row[p] = out;
                                }
                            }
                        });
                    return;
                }
            }
        }
    }
    let _ = use_par;

    for my in my0..my1 {
        let py = top + my;
        for mx in mx0..mx1 {
            let px = left + mx;
            if px < 0
                || py < 0
                || (px as usize) >= surface.width()
                || (py as usize) >= surface.height()
            {
                continue;
            }
            if let Some(out) = generic_pixel_out(ctx, mx as usize, my as usize, || {
                surface.get(px as usize, py as usize)
            }) {
                surface.set_pixel(px as usize, py as usize, out);
            }
        }
    }
}

fn paint_generic_loop_wash_only<S: ?Sized + Surface>(
    ctx: &DabContext<'_>,
    surface: &mut S,
    mut wash: Option<&mut WashBuffer>,
) {
    let params = ctx.params;
    let dyn_ = ctx.dyn_;
    let mask = ctx.mask;
    let left = ctx.bounds.left;
    let top = ctx.bounds.top;
    let opacity = ctx.opacity;
    let flow = ctx.flow;
    let average_opacity = ctx.average_opacity;
    let wash_mode = ctx.wash_mode;
    let erase = ctx.erase;
    let dither = ctx.dither;
    let per_pixel_source = ctx.per_pixel_source;
    let blend_colour = ctx.seg.enabled;
    let src = ctx.src;
    let color_prev = ctx.seg.color_prev;
    let h_prev = ctx.seg.h_prev;
    let h_cur = ctx.seg.h_cur;
    let seg_start = ctx.seg.seg_start;
    let seg_dir = ctx.seg.seg_dir;
    let seg_len = ctx.seg.seg_len;
    let masked = ctx.mask_ctx.masked;
    let mask_buffer = ctx.mask_ctx.mask_buffer;
    let masked_in_coverage = ctx.mask_ctx.masked_in_coverage;
    let mask_opacity = ctx.mask_ctx.mask_opacity;
    let wash_krita_mask = ctx.mask_ctx.wash_krita_mask;
    let texture = ctx.tex.texture;
    let tex_active = ctx.tex.active;
    let tex_strength = ctx.tex.strength;
    let texture_offset = ctx.tex.offset;
    let mx0 = ctx.bounds.mx0;
    let my0 = ctx.bounds.my0;
    let mx1 = ctx.bounds.mx1;
    let my1 = ctx.bounds.my1;
    for my in my0..my1 {
        let py = top + my;
        for mx in mx0..mx1 {
            let px = left + mx;
            let msk = dab_coverage_at(
                mask,
                mx,
                my,
                px,
                py,
                dyn_.sharpness,
                params.sharpness_softness,
                masked,
                mask_buffer,
                masked_in_coverage,
                mask_opacity,
                None,
                None,
                texture,
                tex_active,
                erase,
                tex_strength,
                texture_offset,
            );
            // Modo por-pixel (Total/Pattern/Locked): cor varia por pixel.
            // `pattern` usa coords de canvas; `locked`/`total` usam coords
            // locais do dab (textura acompanha a ponta).
            let src = if per_pixel_source {
                let (wx, wy) = match dyn_.source_mode {
                    SourceMode::Pattern => (px.max(0) as u32, py.max(0) as u32),
                    _ => (mx as u32, my as u32),
                };
                source_pixel_color(dyn_.source_mode, src, dyn_.source_seed, wx, wy)
            } else {
                src
            };
            // Hue CONTÍNUO por posição: o valor da curva de Hue é
            // interpolado por pixel entre as extremidades do segmento
            // (h_prev → h_cur pela projeção `t` no eixo). Qualquer dab que
            // cubra o mesmo pixel enxerga o mesmo `t`/`h`, então a
            // sobreposição de dabs não salta de matiz — era a causa do
            // degrau/faceta quando o Hue variava. Ancorado na cor base
            // (`src`, que leva só darken/mix; sem ler o canvas).
            let src = if blend_colour {
                let dxp = (px as f32 + 0.5) - seg_start.0;
                let dyp = (py as f32 + 0.5) - seg_start.1;
                let along = dxp * seg_dir.0 + dyp * seg_dir.1;
                let t = (along / seg_len).clamp(0.0, 1.0);
                if params.color_dynamics.hsv.is_checked {
                    // HUE: rotação de matiz por PIXEL pela posição absoluta
                    // no segmento (mesmo t/h p/ qualquer dab que cubra o
                    // pixel → sem banda na sobreposição). Interpola a
                    // rotação (-1..1, Krita: rotationLikeValue) entre dabs;
                    // ±1 = ±180°.
                    let rot = h_prev + (h_cur - h_prev) * t;
                    let (h0, s0, v0) = rgb_to_hsv([src.r, src.g, src.b]);
                    let hh = (h0 + rot.clamp(-1.0, 1.0) * 0.5).rem_euclid(1.0);
                    let cc = hsv_to_rgb(hh, s0, v0);
                    Rgba {
                        r: cc[0],
                        g: cc[1],
                        b: cc[2],
                        a: src.a,
                    }
                } else {
                    // MIX/DARKEN: interpolação prev→src (RGB) por posição,
                    // como antes, para suavizar a cor entre dabs.
                    Rgba {
                        r: color_prev.r + (src.r - color_prev.r) * t,
                        g: color_prev.g + (src.g - color_prev.g) * t,
                        b: color_prev.b + (src.b - color_prev.b) * t,
                        a: src.a,
                    }
                }
            } else {
                src
            };
            if msk * opacity * src.a <= f32::EPSILON {
                continue;
            }
            // Cor: lerp(dst, src, msk·opacity·src.a)
            let src_alpha = (msk * opacity * src.a).clamp(0.0, 1.0);
            if erase {
                let dst = surface.get(px as usize, py as usize);
                // Transparent color (CSP): destination-out. Subtract coverage
                // by `src_alpha`; keep the destination colour (straight alpha
                // surface, so only `a` shrinks). Nothing on empty canvas.
                let a = (dst.a * (1.0 - src_alpha)).clamp(0.0, 1.0);
                surface.set_pixel(
                    px as usize,
                    py as usize,
                    Rgba {
                        r: dst.r,
                        g: dst.g,
                        b: dst.b,
                        a,
                    },
                );
                continue;
            }
            // Colour tips (`ColorImage`/`LightnessMap`): recolour the dab
            // from the tip's straight-RGBA bitmap at this texel, before the
            // texture-lightness remap. `msk`/alpha are untouched.
            let src = recolor_tip_pixel(ctx, src, msk, mx as usize, my as usize);
            // Krita TexturingMode::Lightness: remap the dab RGB via the
            // adjusted texture sample while leaving alpha/msk untouched.
            let src = recolor_texture_pixel(ctx, src, msk, px, py);
            // Krita TexturingMode::Gradient: adjusted texture sample indexes
            // the gradient; mix toward it by strength×alpha, alpha untouched.
            // Wash: indirect painting — accumulate the pure stroke colour
            // (`src`, no `dst` lerp) into the stroke channel and recompose
            // the visible pixel over the untouched baseline. Mixing with
            // `dst` here (which already holds the composite of earlier dabs
            // + baseline) would feed the accumulated alpha back in and
            // darken anti-aliased edges each dab; the stroke channel is the
            // single source of truth. Only the sub-level dither, if any, is
            // applied here, directly on `src`.
            if let Some(w) = wash.as_deref_mut() {
                let (r, g, b) = if dither {
                    const L: f32 = 1.0 / 255.0;
                    let (ux, uy) = (px as u32, py as u32);
                    (
                        (src.r + dither_level(ux, uy, 0) * L).clamp(0.0, 1.0),
                        (src.g + dither_level(ux, uy, 1) * L).clamp(0.0, 1.0),
                        (src.b + dither_level(ux, uy, 2) * L).clamp(0.0, 1.0),
                    )
                } else {
                    (src.r, src.g, src.b)
                };
                let (iw, ih) = (surface.width(), surface.height());
                let eff_opacity = if wash_mode {
                    src.a.clamp(0.0, 1.0)
                } else {
                    (opacity * src.a).clamp(0.0, 1.0)
                };
                let orig = |qx: i32, qy: i32| {
                    let x = (qx.max(0) as usize).min(iw - 1);
                    let y = (qy.max(0) as usize).min(ih - 1);
                    surface.get(x, y)
                };
                let out = if let Some(mb) = mask_buffer.filter(|_| wash_krita_mask) {
                    w.paint_texel_masked(
                        px,
                        py,
                        orig,
                        Rgba { r, g, b, a: 1.0 },
                        msk,
                        eff_opacity,
                        flow,
                        average_opacity,
                        params.opacity,
                        params.composite_op,
                        masked,
                        mb,
                    )
                } else {
                    w.paint_texel_with_op(
                        px,
                        py,
                        orig,
                        Rgba { r, g, b, a: 1.0 },
                        msk,
                        eff_opacity,
                        flow,
                        average_opacity,
                        params.opacity,
                        params.composite_op,
                    )
                };
                // `None` = the composed pixel is byte-identical to what is
                // already on the canvas (a dab overlapping a saturated area):
                // skip the store entirely — the exact, cheap fast path for
                // Wash, whose dabs overlap heavily.
                if let Some(out) = out {
                    surface.set_pixel(px as usize, py as usize, out);
                }
                continue;
            }
            let dst = surface.get(px as usize, py as usize);
            // Alfa + cor por modo. `Normal` mantém o caminho anterior
            // bit-a-bit: lerp `dst -> src` por cobertura, alfa por
            // alpha-darken Creamy (união). Os demais modos usam o blend
            // funcional + Porter-Duff completo — inclusive `out.a` — para que
            // o alfa reflita a composição real do modo (não só a união), como
            // no Krita. (O caminho Normal NÃO muda.)
            let (r, g, b, a) = if params.composite_op == crate::composite::BrushCompositeOp::Normal
            {
                let a = alpha_darken_alpha(flow, opacity, average_opacity, src_alpha, dst.a, msk)
                    .clamp(0.0, 1.0);
                let (r, g, b) = if dst.a > f32::EPSILON {
                    (
                        dst.r + (src.r - dst.r) * src_alpha,
                        dst.g + (src.g - dst.g) * src_alpha,
                        dst.b + (src.b - dst.b) * src_alpha,
                    )
                } else {
                    (src.r, src.g, src.b)
                };
                (r, g, b, a)
            } else {
                let out =
                    crate::blend::blend_pixel_with_op(params.composite_op, dst, src, src_alpha);
                (out.r, out.g, out.b, out.a)
            };
            // Dithering sub-nível da cor (só com dinâmica ativa) para
            // matar o banding de 8-bit no zoom; ±0.5 nível hashed/pixel.
            let (r, g, b) = if dither {
                const L: f32 = 1.0 / 255.0;
                let (ux, uy) = (px as u32, py as u32);
                (
                    (r + dither_level(ux, uy, 0) * L).clamp(0.0, 1.0),
                    (g + dither_level(ux, uy, 1) * L).clamp(0.0, 1.0),
                    (b + dither_level(ux, uy, 2) * L).clamp(0.0, 1.0),
                )
            } else {
                (r, g, b)
            };
            surface.set_pixel(px as usize, py as usize, Rgba { r, g, b, a });
        }
    }
}
