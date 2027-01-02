//! Phase 1 tiled `wgpu` layer compositor (ADR-0016/0020/0021).
//!
//! Pure GPU/display crate: depends only on `crita-brush-engine`, `crita-render`
//! and `wgpu` (zero GUI/egui dependencies). Core crates never depend on this crate.
//!
//! - Per-layer tile textures are `Texture2DArray` of `512x512` tiles in
//!   `Rgba16Float` (8 bytes/texel: half the VRAM of `Rgba32Float`, filterable and
//!   `textureLoad`-able on every wgpu target with no float-filtering features).
//!   Precision vs the f32 CPU oracle is verified `<= 2e-3` per channel.
//! - GPU tile arrays are allocated lazily only when a layer has dirty pixels with
//!   non-zero alpha; fully empty layers never allocate GPU textures. Untouched
//!   tiles inside an allocated array stay zero-initialized (`TRANSPARENT`).
//! - Dirty uploads write only the `512x512` tiles intersecting dirty rects.
//! - Layer opacity / visibility / blend / z-order changes update ONLY uniform
//!   buffers (`prepare_frame`) — zero texture uploads.
//! - Up to [`MAX_GPU_LAYERS`] (12) visible layers are composited in one pass (binds
//!   12 `texture_2d_array` textures, under the default 16-texture stage limit).
//!   More active layers run as ordered chunks of 12 in an intermediate ping-pong
//!   pass chain (`Rgba16Float` offscreen textures, lazily allocated only when
//!   `active.len() > MAX_GPU_LAYERS`) followed by the final pass on the target.

mod compositor;
mod frame;
mod outline;
mod packing;
mod types;
mod upload;

#[cfg(test)]
mod tests;

pub mod wgpu_types_reexport {
    pub use wgpu::{Device, Queue, RenderPass, Texture, TextureFormat};
}

pub const TILE_SIZE: u32 = 512;
pub const MAX_GPU_LAYERS: usize = 12;
pub(crate) const BYTES_PER_F16_TEXEL: usize = 8;
pub(crate) const F32_EPSILON: f32 = f32::EPSILON;

pub use compositor::GpuLayerCompositor;
pub use outline::{
    GpuOutlineFrame, GpuOutlineRenderer, OutlineDrawData, BRUSH_OUTLINE_COLOR, ERASER_OUTLINE_COLOR,
};
pub use types::{GpuFrame, GpuLayerDesc, GpuViewParams, LayerPixels, LayerUpload, UploadStats};

#[cfg(test)]
use crita_brush_engine::sparse::SparseImage;
#[cfg(test)]
use crita_brush_engine::Image;
#[cfg(test)]
use crita_render::{LayerBlend, PixelRect};
#[cfg(test)]
use frame::op_code;
#[cfg(test)]
use packing::f32_to_f16_bits;
