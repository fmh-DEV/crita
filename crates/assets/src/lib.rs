//! # Crita brush-asset management
//!
//! Disk layout, metadata index and a lazy cache of *prepared* brush tips, kept
//! strictly separate from the paint hot path.
//!
//! ## Layering (ADR: brush assets)
//!
//! ```text
//!   disk (assets/{tips,presets,patterns,gradients}/*.png)
//!        │  scan + decode (this crate, off the paint thread)
//!        ▼
//!   Catalog (metadata: AssetId, name, kind, size, tags, source)
//!        │  lightweight list/search/filter  → craftlib (UI grid, tags, thumb)
//!        ▼
//!   TipCache (lazy: decode + prepare on demand, cached as Arc<PreparedBrushTip>)
//!        │  immutable Arc<GrayTile> handed to the engine
//!        ▼
//!   crita_brush_engine (SampledTip.from_sampled) — no disk, no per-dab alloc
//! ```
//!
//! The engine (`crita-brush-engine`) never touches this crate: it only receives
//! an immutable [`GrayTile`](crita_brush_engine::GrayTile) through a
//! [`PreparedBrushTip`]. The UI (`craftlib` / `ui-egui`) lists
//! [`AssetMetadata`] and asks the [`TipCache`] for a prepared tip only when one
//! is actually selected — a catalog of a thousand tips costs a few small
//! previews, not gigabytes of bitmaps.
//!
//! ## Disk layout
//!
//! ```text
//! assets/
//!   tips/        *.png    Predefined brush tips (grayscale or colour)
//!   presets/     *.json   Brush presets (future; metadata only for now)
//!   patterns/    *.png    Texture / pattern tiles (future)
//!   gradients/   *.json   Gradients (future)
//! ```
//!
//! Each file gets a **stable id** derived from its content (FNV-1a hash of the
//! bytes), so presets can reference a tip even after the file is renamed or the
//! list reordered. Reordering/adding files never changes an existing id.
//!
//! ## Resilience
//!
//! Scanning and loading never panic on bad input: unreadable/undecodable files
//! are skipped during a scan, and [`TipCache::get`] returns `None` for a missing
//! or corrupt asset instead of unwrapping.

mod cache;
mod catalog;
mod id;
mod kind;
mod metadata;
mod prepared;

pub use cache::TipCache;
pub use catalog::{Catalog, ScanReport};
pub use id::AssetId;
pub use kind::BrushAssetKind;
pub use metadata::AssetMetadata;
pub use prepared::{prepare_from_png, prepare_from_png_bytes, PrepareError, PreparedBrushTip};
