//! Dab coverage helpers for the pixel paintop (mechanical split of `op.rs`).
//!
//! `dab_coverage_at` composes per-pixel coverage (sharpness → masked → texture +
//! CutoffBrush) and is shared by the `wash_span` / `buildup_fast` row fast paths
//! and the generic loop, so they stay bit-for-bit identical. `sample_tex_row`
//! pre-samples a bitmap texture row into reused scratch, and
//! `masked_compose_value` composes a pre-fetched masked source. `#[inline]` is
//! preserved so the hot path does not regress.

use crate::mask::AutoBrushMask;

use super::dynamics::*;
use super::params::*;

/// Per-pixel dab coverage AFTER the masked brush and the texture, exactly as
/// the generic per-pixel loop applies them: `apply_sharpness` →
/// (`apply_texture` + `CutoffBrush` cut) → `compose_masked` (Krita: texture in
/// `KisDabCache` first, masked brush in `updateProjection` after). Kept in ONE place
/// so the row fast paths (wash_span / buildup_fast) and the generic loop are
/// bit-for-bit identical. The texture is only sampled when `msk > 0` (the
/// square bbox corners / outside the tip skip the sampling entirely — same
/// result, fewer samples, since `apply_texture` returns 0 for `msk <= 0` and
/// the `CutoffBrush` cut of 0 is 0).
#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) fn dab_coverage_at(
    mask: &AutoBrushMask,
    mx: i32,
    my: i32,
    px: i32,
    py: i32,
    sharpness: Option<f32>,
    sharpness_softness: u8,
    masked: &MaskedBrush,
    mask_buffer: Option<&super::masked::MaskingBuffer>,
    masked_active: bool,
    mask_opacity: f32,
    // Pre-fetched masked source value for this pixel (row fast paths fetch a
    // whole row via `MaskingBuffer::get_row`); `None` = read from `mask_buffer`.
    src_row: Option<f32>,
    // Pre-fetched TEXTURE value for this pixel (row fast paths sample a whole
    // row via `sample_texture_bitmap_row`); `None` = sample per pixel with the
    // scalar `texture_pattern_value_at` (procedural patterns / generic loop).
    tex_row: Option<f32>,
    texture: &Texture,
    tex_active: bool,
    erasing: bool,
    tex_strength: f32,
    texture_offset: (f32, f32),
) -> f32 {
    let mut msk = apply_sharpness(
        mask.at(mx as usize, my as usize),
        sharpness,
        sharpness_softness,
    );
    let _ = (px, py);
    // Krita order: `KisDabCache` applies the TEXTURE to the dab's alpha first
    // (`KisTextureOption`, on the raw dab), and only then
    // `KisMaskingBrushRenderer::updateProjection` composites the masked brush
    // over the stroke. So texture -> CutoffBrush, then masked compose.
    if tex_active && msk > 0.0 {
        // Krita: sample the texture at the canvas pixel, adjust it (invert/
        // brightness/contrast/neutral/cutoff), then apply the texturing mode
        // (and Soft texturing) to the dab coverage. A row fast path may supply
        // the bitmap sample pre-fetched (`tex_row`); procedural patterns and the
        // generic loop use the scalar sampler (identical math).
        let t = match tex_row {
            Some(t) => t,
            None => {
                texture_pattern_value_at(texture, px as f32 + 0.5, py as f32 + 0.5, texture_offset)
            }
        };
        let t = texture.adjust(t, erasing);
        // Krita `KisTextureMaskInfo::mask()` (m_cutoffPolicy == 1 / CutoffBrush):
        // mask out the dab pixel when the adjusted TEXTURE falls outside
        // [cutoff_lo, cutoff_hi]; inside the range, leave `msk` untouched (do
        // NOT ramp-cut the dab alpha after apply_texture).
        if texture.cutoff_policy == CutoffPolicy::CutoffBrush
            && (t < texture.cutoff_lo() || t > texture.cutoff_hi())
        {
            msk = 0.0;
        } else {
            msk = apply_texture(texture, msk, t, tex_strength);
        }
    }
    if masked_active {
        msk = match src_row {
            Some(sr) => masked_compose_value(masked, sr, msk, mask_opacity),
            None => match mask_buffer {
                Some(buf) => super::masked::compose_masked(masked, buf, px, py, msk, mask_opacity),
                None => msk,
            },
        };
    }
    msk
}

/// Pre-samples one horizontal row of a bound BITMAP texture into `out`
/// (reused scratch, resized to `span`), writing the pixel-center x's into `xs`
/// (also reused scratch) so no `Vec` is allocated per row. The scalar sampler and
/// this row sampler are mathematically identical (see
/// `sample_texture_bitmap_row`), so the caller can pass `out` to
/// `dab_coverage_at` as `tex_row` with no output change.
#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn sample_tex_row(
    texture: &Texture,
    texture_offset: (f32, f32),
    left_edge: i32,
    span: usize,
    py: i32,
    xs: &mut Vec<f32>,
    out: &mut Vec<f32>,
) -> usize {
    out.clear();
    out.resize(span, 0.0);
    xs.clear();
    xs.extend((0..span).map(|i| (left_edge + i as i32) as f32 + 0.5));
    let ty = py as f32 + 0.5;
    let scale = texture.effective_scale();
    let ox = if texture.random_offset_x {
        texture_offset.0
    } else {
        texture.offset.0
    };
    let oy = if texture.random_offset_y {
        texture_offset.1
    } else {
        texture.offset.1
    };
    match texture.bitmap.as_ref() {
        Some(bmp) => super::dynamics::sample_texture_bitmap_row(bmp, scale, ox, oy, ty, xs, out),
        None => 0,
    }
}

/// Composes the primary coverage `dst` with a masked-brush source value `src`
/// (already fetched) honoring the `MaskingBehavior`. Same math as
/// `masked::compose_masked`, split out so the row fast paths can supply `src`
/// from a whole-row `MaskingBuffer::get_row` (one tile lookup per 64 px).
#[inline]
pub(super) fn masked_compose_value(mb: &MaskedBrush, src: f32, dst: f32, opacity: f32) -> f32 {
    if !mb.enabled {
        return dst;
    }
    match mb.behavior {
        MaskingBehavior::Krita => mb.composite_op.blended(dst, src).clamp(0.0, 1.0),
        MaskingBehavior::CspPhotoshop => {
            MaskingCompositeOp::combine(mb.composite_op, dst, src, opacity)
        }
    }
}
