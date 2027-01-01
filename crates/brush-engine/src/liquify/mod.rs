//! Non-destructive liquify core on a sparse inverse displacement field (ADR-0030).
//!
//! Instead of resampling pixels into an already-painted buffer on every dab,
//! dabs accumulate an inverse 2D displacement field on a coarse 4-px lattice
//! stored sparsely in 128×128-aligned tiles (32×32 `[f32; 2]` nodes = 8 KiB per
//! allocated tile, zero bytes while identity). `resample_rect` always reads
//! from an intact `SparseImage` source snapshot through that field, so
//! reconstructing the field to zero restores the source bit-exactly with no
//! cumulative blur.

mod field;
mod params;
mod resample;

#[cfg(test)]
mod tests;

pub use field::{apply_liquify_dab, DisplacementField, FIELD_CELL_SIZE, FIELD_TILE_NODES};
pub use params::{LiquifyMode, LiquifyParams, ResampleFilter};
pub use resample::resample_rect;
pub(crate) use resample::resample_rect_into_surface;
