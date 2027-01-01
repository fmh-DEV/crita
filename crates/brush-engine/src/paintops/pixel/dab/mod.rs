//! Mechanical decomposition of `op.rs`'s `dab_with_prev` rasterization and
//! composition paths (wash span, build-up fast row loop, generic per-pixel
//! loop) plus the tip/texture recolor helpers. Pure code move: no numeric
//! change (same float order, clamps, dithering and fast paths).

mod buildup;
mod generic;
mod recolor;
mod wash;

pub(super) use buildup::paint_buildup_fast;
pub(super) use generic::paint_generic_loop;
pub(super) use wash::paint_wash_span;

use super::dynamics::DabDynamics;
use super::masked::MaskingBuffer;
use super::params::{MaskedBrush, PixelBrushParams, Texture};

use crate::mask::AutoBrushMask;
use crate::surface::Rgba;
use crate::tip::RgbaTile;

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
