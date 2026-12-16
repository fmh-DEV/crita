//! # Crita brush-asset management
//!
//! Disk layout, metadata index and a lazy cache of *prepared* brush tips and
//! textures, kept strictly separate from the paint hot path.
//!
//! ## Layering (ADR-0022 / ADR-0018)
//!
//! ```text
//!   disk (assets/{tips,patterns}/*.{gbr,gih,pat,png}  +  external Krita dirs)
//!        │  scan + header-only dimension read (this crate, off the paint thread)
//!        ▼
//!   Catalog (metadata: AssetId, name, kind, format, size, spacing, tags, source)
//!        │  lightweight list/search/filter  → ui-egui (AssetPicker grid, thumbs)
//!        ▼
//!   TipCache / TextureCache (lazy: decode + prepare on demand, Arc<..>)
//!        │  immutable Arc<GrayTile> handed to the engine
//!        ▼
//!   crita_brush_engine (SampledTip / TextureBinding) — no disk, no per-dab alloc
//! ```
//!
//! **Dependency boundary:** this crate depends on `crita-brush-engine` (pure,
//! no GUI) and has **no GUI dependency** of its own. `crita-brush-engine` does
//! **not** depend on this crate: the engine receives an immutable `GrayTile`
//! (inside a `SampledTip` / `TextureBinding`) and knows nothing about the disk or
//! the catalog. `ui-egui` is the only crate that owns a `Catalog` + caches and
//! turns selections into engine data.
//!
//! ## Disk layout
//!
//! ```text
//! assets/
//!   tips/        *.gbr *.gih *.png   Brush tips (grayscale or colour)
//!   patterns/    *.pat *.png         Texture / pattern tiles
//!   presets/     *.json              Brush presets (future; metadata only)
//!   gradients/   *.json              Gradients (future)
//! ```
//!
//! External resource folders (e.g. Krita's `brushes/`, `patterns/`) are scanned
//! flat and bucketed by extension via [`Catalog::scan_external`].
//!
//! Each file gets a **stable id** derived from its content (FNV-1a hash of the
//! bytes), so presets can reference a tip even after the file is renamed or the
//! list reordered. Reordering/adding files never changes an existing id.
//!
//! ## Resilience
//!
//! Scanning and loading never panic on bad input: unreadable/undecodable files
//! are skipped during a scan, headers are bounds-checked and dimension-capped
//! ([`format::MAX_PIXELS`]), and the caches return `None` for a missing or
//! corrupt asset instead of unwrapping.

pub mod format;

mod cache;
mod catalog;
mod id;
mod kind;
mod metadata;
mod prepared;
mod texture_cache;
mod thumbnail;

pub use cache::TipCache;
pub use catalog::{Catalog, ScanReport, ScanRoot};
pub use format::{AssetFormat, DecodedImage, FormatError};
pub use id::AssetId;
pub use kind::BrushAssetKind;
pub use metadata::AssetMetadata;
pub use prepared::{
    prepare_from_png, prepare_from_png_bytes, prepare_texture, prepare_texture_bytes, prepare_tip,
    prepare_tip_bytes, PrepareError, PreparedBrushTip, PreparedTexture,
};
pub use texture_cache::TextureCache;
pub use thumbnail::Thumbnail;
