//! Mechanical decomposition of `op.rs`'s `dab_with_prev` rasterization and
//! composition paths (wash span, build-up fast row loop, generic per-pixel
//! loop) plus the tip/texture recolor helpers. Pure code move: no numeric
//! change (same float order, clamps, dithering and fast paths).

use super::coverage::*;
use super::dynamics::*;
use super::masked::MaskingBuffer;
use super::params::*;
use super::wash::WashBuffer;
use crate::mask::AutoBrushMask;
use crate::surface::{Rgba, Surface};
use crate::tip::RgbaTile;
#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// Clipped mask-space bounds and dab placement geometry.
#[derive(Clone, Copy)]
pub(super) struct DabBounds {
    pub(super) radius: f32,
    pub(super) subpixel: [f32; 2],
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) mx0: i32,
    pub(super) my0: i32,
    pub(super) mx1: i32,
    pub(super) my1: i32,
}

/// Per-segment continuous colour/hue interpolation inputs.
#[derive(Clone, Copy)]
pub(super) struct SegColorBlend {
    pub(super) enabled: bool,
    pub(super) color_prev: Rgba,
    pub(super) h_prev: f32,
    pub(super) h_cur: f32,
    pub(super) seg_start: (f32, f32),
    pub(super) seg_dir: (f32, f32),
    pub(super) seg_len: f32,
}

/// Masked-brush (secondary tip) inputs for this dab.
#[derive(Clone, Copy)]
pub(super) struct MaskCtx<'a> {
    pub(super) masked: &'a MaskedBrush,
    pub(super) mask_buffer: Option<&'a MaskingBuffer>,
    pub(super) masked_in_coverage: bool,
    pub(super) mask_opacity: f32,
    pub(super) wash_krita_mask: bool,
    pub(super) plain_cov: bool,
}

/// Texture sampling/recolor inputs for this dab.
#[derive(Clone, Copy)]
pub(super) struct TexCtx<'a> {
    pub(super) texture: &'a Texture,
    pub(super) active: bool,
    pub(super) strength: f32,
    pub(super) bitmap_row: bool,
    pub(super) lightness: bool,
    pub(super) gradient: bool,
    pub(super) offset: (f32, f32),
}

/// Coloured tip (`ColorImage`/`LightnessMap`/`GradientMap`) inputs.
#[derive(Clone, Copy)]
pub(super) struct TipColorCtx<'a> {
    pub(super) color_tile: Option<&'a RgbaTile>,
    pub(super) color_image: bool,
    pub(super) gradient_map: bool,
    pub(super) colored: bool,
    pub(super) lightness_strength: f32,
}

pub(super) struct DabContext<'a> {
    pub(super) params: &'a PixelBrushParams,
    pub(super) dyn_: &'a DabDynamics,
    pub(super) mask: &'a AutoBrushMask,
    pub(super) bounds: DabBounds,
    pub(super) opacity: f32,
    pub(super) flow: f32,
    pub(super) average_opacity: f32,
    pub(super) wash_mode: bool,
    pub(super) erase: bool,
    pub(super) dither: bool,
    pub(super) per_pixel_source: bool,
    pub(super) src: Rgba,
    pub(super) seg: SegColorBlend,
    pub(super) mask_ctx: MaskCtx<'a>,
    pub(super) tex: TexCtx<'a>,
    pub(super) tip_color: TipColorCtx<'a>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_wash_span<S: ?Sized + Surface>(
    ctx: &DabContext<'_>,
    surface: &mut S,
    wash: &mut WashBuffer,
    wash_covs: Option<&mut Vec<f32>>,
    wash_out: Option<&mut Vec<(usize, usize, Rgba)>>,
    masked_row_scratch: Option<&mut Vec<f32>>,
    tex_row_scratch: Option<&mut Vec<f32>>,
    tex_xs_scratch: Option<&mut Vec<f32>>,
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
    let src = ctx.src;
    let masked = ctx.mask_ctx.masked;
    let mask_buffer = ctx.mask_ctx.mask_buffer;
    let masked_in_coverage = ctx.mask_ctx.masked_in_coverage;
    let mask_opacity = ctx.mask_ctx.mask_opacity;
    let wash_krita_mask = ctx.mask_ctx.wash_krita_mask;
    let plain_cov = ctx.mask_ctx.plain_cov;
    let texture = ctx.tex.texture;
    let tex_active = ctx.tex.active;
    let tex_strength = ctx.tex.strength;
    let tex_bitmap_row = ctx.tex.bitmap_row;
    let texture_offset = ctx.tex.offset;
    let mx0 = ctx.bounds.mx0;
    let my0 = ctx.bounds.my0;
    let mx1 = ctx.bounds.mx1;
    let my1 = ctx.bounds.my1;
    let masked_active = ctx.mask_ctx.masked.is_active() && ctx.mask_ctx.mask_buffer.is_some();
    let uniform = Rgba {
        r: src.r,
        g: src.g,
        b: src.b,
        a: 1.0,
    };
    let eff_opacity = if wash_mode {
        src.a.clamp(0.0, 1.0)
    } else {
        (opacity * src.a).clamp(0.0, 1.0)
    };
    let flow_c = flow.clamp(0.0, 1.0);
    let avg_op = average_opacity;
    // Reusable scratch (no per-dab allocation): taken out of `self` at
    // the call sites, cleared here.
    let mut covs_local = Vec::new();
    let mut out_local = Vec::new();
    let covs = wash_covs.unwrap_or(&mut covs_local);
    let out = wash_out.unwrap_or(&mut out_local);
    covs.clear();
    out.clear();
    let w: &mut WashBuffer = wash;
    let mut masked_row_local;
    let mut tex_row_local;
    let masked_row_buf: &mut Vec<f32> = match masked_row_scratch {
        Some(v) => v,
        None => {
            masked_row_local = Vec::new();
            &mut masked_row_local
        }
    };
    let tex_row_buf: &mut Vec<f32> = match tex_row_scratch {
        Some(v) => v,
        None => {
            tex_row_local = Vec::new();
            &mut tex_row_local
        }
    };
    let mut tex_xs_local;
    let tex_xs_buf: &mut Vec<f32> = match tex_xs_scratch {
        Some(v) => v,
        None => {
            tex_xs_local = Vec::new();
            &mut tex_xs_local
        }
    };
    let span = (mx1 - mx0) as usize;
    for my in my0..my1 {
        let py = top + my;
        covs.clear();
        let mut any = false;
        // Fetch the whole masked-brush source row once (1 tile lookup
        // per 64 px) instead of a HashMap `get` per pixel.
        let masked_row: Option<&[f32]> = if masked_active {
            if let Some(mb) = mask_buffer {
                masked_row_buf.clear();
                masked_row_buf.resize(span, 0.0);
                mb.get_row(left + mx0, py, masked_row_buf);
                Some(&*masked_row_buf)
            } else {
                None
            }
        } else {
            None
        };
        // Pre-sample the bitmap texture for the whole row (one row
        // sampler call instead of one scalar sample per pixel).
        let tex_row: Option<&[f32]> = if tex_bitmap_row {
            sample_tex_row(
                texture,
                texture_offset,
                left + mx0,
                span,
                py,
                &mut *tex_xs_buf,
                tex_row_buf,
            );
            Some(&*tex_row_buf)
        } else {
            None
        };
        for mx in mx0..mx1 {
            let px = left + mx;
            let k = (mx - mx0) as usize;
            let msk = if plain_cov {
                apply_sharpness(
                    mask.at(mx as usize, my as usize),
                    dyn_.sharpness,
                    params.sharpness_softness,
                )
            } else {
                dab_coverage_at(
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
                    masked_row.map(|r| r[k]),
                    tex_row.map(|t| t[k]),
                    texture,
                    tex_active,
                    erase,
                    tex_strength,
                    texture_offset,
                )
            };
            if msk > f32::EPSILON {
                any = true;
            }
            // Store the raw mask; `compose_texel` applies opacity/flow.
            covs.push(msk);
        }
        // Skip fully-transparent rows (dab caps/tips) and no-op opacity/
        // flow — no baseline tile allocated, no compose, no write.
        if !any || eff_opacity <= f32::EPSILON || flow_c <= f32::EPSILON {
            continue;
        }
        if let Some(mb) = mask_buffer.filter(|_| wash_krita_mask) {
            w.paint_span_uniform_masked(
                surface,
                left + mx0,
                left + mx1 - 1,
                py,
                covs,
                uniform,
                eff_opacity,
                flow_c,
                avg_op,
                params.opacity,
                params.composite_op,
                masked,
                mb,
                out,
            );
        } else {
            w.paint_span_uniform_with_op(
                surface,
                left + mx0,
                left + mx1 - 1,
                py,
                covs,
                uniform,
                eff_opacity,
                flow_c,
                avg_op,
                params.opacity,
                params.composite_op,
                out,
            );
        }
    }
    // Upload changed pixels: one row slice at a time when available.
    if !out.is_empty() {
        let min_y = out.iter().map(|&(_, y, _)| y).min().unwrap_or(0);
        let max_y = out.iter().map(|&(_, y, _)| y).max().unwrap_or(0);
        if let Some((slice, stride)) = surface.rows_mut(min_y, max_y + 1) {
            for &(ux, uy, c) in out.iter() {
                slice[(uy - min_y) * stride + ux] = c;
            }
        } else {
            for &(ux, uy, c) in out.iter() {
                surface.set_pixel(ux, uy, c);
            }
        }
    }
}

struct BuildupPrep<'a> {
    masked_row_buf: &'a mut Vec<f32>,
    tex_row_buf: &'a mut Vec<f32>,
    tex_xs_buf: &'a mut Vec<f32>,
}

impl<'a> BuildupPrep<'a> {
    #[inline]
    fn row_slices<'b>(
        &'b mut self,
        ctx: &DabContext<'_>,
        my: i32,
    ) -> (Option<&'b [f32]>, Option<&'b [f32]>) {
        let mx0 = ctx.bounds.mx0;
        let span = (ctx.bounds.mx1 - mx0).max(0) as usize;
        let py = ctx.bounds.top + my;
        let masked_row: Option<&'b [f32]> =
            if ctx.mask_ctx.masked.is_active() && ctx.mask_ctx.mask_buffer.is_some() {
                if let Some(mb) = ctx.mask_ctx.mask_buffer {
                    self.masked_row_buf.clear();
                    self.masked_row_buf.resize(span, 0.0);
                    mb.get_row(ctx.bounds.left + mx0, py, self.masked_row_buf);
                    Some(&*self.masked_row_buf)
                } else {
                    None
                }
            } else {
                None
            };
        let tex_row: Option<&'b [f32]> = if ctx.tex.bitmap_row {
            sample_tex_row(
                ctx.tex.texture,
                ctx.tex.offset,
                ctx.bounds.left + mx0,
                span,
                py,
                self.tex_xs_buf,
                self.tex_row_buf,
            );
            Some(&*self.tex_row_buf)
        } else {
            None
        };
        (masked_row, tex_row)
    }
}

/// Single source of truth for one visible row of `paint_buildup_fast`
/// (`dst_row` indexed by canvas `px`, identical to `surface.row_mut(py)`).
fn buildup_paint_row(
    ctx: &DabContext<'_>,
    dst_row: &mut [Rgba],
    my: i32,
    masked_row: Option<&[f32]>,
    tex_row: Option<&[f32]>,
) {
    let params = ctx.params;
    let dyn_ = ctx.dyn_;
    let mask = ctx.mask;
    let left = ctx.bounds.left;
    let top = ctx.bounds.top;
    let opacity = ctx.opacity;
    let flow = ctx.flow;
    let average_opacity = ctx.average_opacity;
    let erase = ctx.erase;
    let src = ctx.src;
    let masked = ctx.mask_ctx.masked;
    let mask_buffer = ctx.mask_ctx.mask_buffer;
    let masked_in_coverage = ctx.mask_ctx.masked_in_coverage;
    let mask_opacity = ctx.mask_ctx.mask_opacity;
    let plain_cov = ctx.mask_ctx.plain_cov;
    let texture = ctx.tex.texture;
    let tex_active = ctx.tex.active;
    let tex_strength = ctx.tex.strength;
    let texture_offset = ctx.tex.offset;
    let mx0 = ctx.bounds.mx0;
    let mx1 = ctx.bounds.mx1;
    let is_normal = params.composite_op == crate::composite::BrushCompositeOp::Normal;
    let py = top + my;
    for mx in mx0..mx1 {
        let px = left + mx;
        if px < 0 || (px as usize) >= dst_row.len() {
            continue;
        }
        let k = (mx - mx0) as usize;
        let msk = if plain_cov {
            apply_sharpness(
                mask.at(mx as usize, my as usize),
                dyn_.sharpness,
                params.sharpness_softness,
            )
        } else {
            dab_coverage_at(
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
                masked_row.map(|r| r[k]),
                tex_row.map(|t| t[k]),
                texture,
                tex_active,
                erase,
                tex_strength,
                texture_offset,
            )
        };
        let cov = msk * opacity * src.a;
        if cov <= f32::EPSILON {
            continue;
        }
        let src_alpha = cov.clamp(0.0, 1.0);
        let dst = dst_row[px as usize];
        let out = if is_normal {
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
            Rgba { r, g, b, a }
        } else {
            crate::blend::blend_pixel_with_op(params.composite_op, dst, src, src_alpha)
        };
        dst_row[px as usize] = out;
    }
}

pub(super) fn paint_buildup_fast<S: ?Sized + Surface>(
    ctx: &DabContext<'_>,
    surface: &mut S,
    masked_row_scratch: Option<&mut Vec<f32>>,
    tex_row_scratch: Option<&mut Vec<f32>>,
    tex_xs_scratch: Option<&mut Vec<f32>>,
) {
    let top = ctx.bounds.top;
    let my0 = ctx.bounds.my0;
    let my1 = ctx.bounds.my1;

    #[cfg(feature = "parallel")]
    let use_par = (ctx.bounds.mx1 - ctx.bounds.mx0).max(0) as usize
        * (ctx.bounds.my1 - ctx.bounds.my0).max(0) as usize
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
                        .for_each_init(
                            || (Vec::new(), Vec::new(), Vec::new()),
                            |(mrb, trb, txb), (r, dst_row)| {
                                let my = (y0 + r) as i32 - top;
                                let mut prep = BuildupPrep {
                                    masked_row_buf: mrb,
                                    tex_row_buf: trb,
                                    tex_xs_buf: txb,
                                };
                                let (mr, tr) = prep.row_slices(ctx, my);
                                buildup_paint_row(ctx, dst_row, my, mr, tr);
                            },
                        );
                    return;
                }
            }
        }
    }
    let _ = use_par;

    let mut masked_row_local = Vec::new();
    let mut tex_row_local = Vec::new();
    let mut tex_xs_local = Vec::new();
    let masked_row_buf: &mut Vec<f32> = masked_row_scratch.unwrap_or(&mut masked_row_local);
    let tex_row_buf: &mut Vec<f32> = tex_row_scratch.unwrap_or(&mut tex_row_local);
    let tex_xs_buf: &mut Vec<f32> = tex_xs_scratch.unwrap_or(&mut tex_xs_local);
    for my in my0..my1 {
        let py = top + my;
        let Some(dst_row) = surface.row_mut(py as usize) else {
            continue;
        };
        let mut prep = BuildupPrep {
            masked_row_buf,
            tex_row_buf,
            tex_xs_buf,
        };
        let (mr, tr) = prep.row_slices(ctx, my);
        buildup_paint_row(ctx, dst_row, my, mr, tr);
    }
}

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

pub(super) fn paint_generic_loop<S: ?Sized + Surface>(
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

#[inline]
fn recolor_tip_pixel(ctx: &DabContext<'_>, src: Rgba, msk: f32, mx: usize, my: usize) -> Rgba {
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
fn recolor_texture_pixel(ctx: &DabContext<'_>, src: Rgba, msk: f32, px: i32, py: i32) -> Rgba {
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
