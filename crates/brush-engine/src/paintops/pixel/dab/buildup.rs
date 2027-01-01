use super::super::coverage::{dab_coverage_at, sample_tex_row};
use super::super::dynamics::{alpha_darken_alpha, apply_sharpness};
use super::DabContext;
use crate::surface::Rgba;
use crate::surface::Surface;
#[cfg(feature = "parallel")]
use rayon::prelude::*;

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

pub(in super::super) fn paint_buildup_fast<S: ?Sized + Surface>(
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
