//! Compatibility re-export: `SparseImage` now lives in `crita-brush-engine::sparse`
//! (ADR-0029 Phase 2 so `crita-render` can read it without depending on `engine`).

pub use crita_brush_engine::sparse::{SparseImage, TILE_SIZE};
pub use crita_brush_engine::SPARSE_TILE_SIZE;
