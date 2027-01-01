use super::super::coverage::{dab_coverage_at, sample_tex_row};
use super::super::dynamics::apply_sharpness;
use super::super::wash::WashBuffer;
use super::DabContext;
use crate::surface::{Rgba, Surface};

#[allow(clippy::too_many_arguments)]
pub(in super::super) fn paint_wash_span<S: ?Sized + Surface>(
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
