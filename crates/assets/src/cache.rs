//! Lazy `PreparedBrushTip` cache.
//!
//! The UI lists [`catalog`](crate::Catalog) metadata without touching pixels;
//! only when a tip is actually selected does [`TipCache::get`] decode and
//! prepare it, then keep it cached (`Arc`) so re-selecting and every later
//! stroke reuse the same allocation — no per-dab decoding or allocation.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::catalog::Catalog;
use crate::prepared::{prepare_from_png, PreparedBrushTip};
use crate::AssetId;

/// A lazily-populated cache of prepared tips keyed by [`AssetId`].
#[derive(Default)]
pub struct TipCache {
    entries: HashMap<AssetId, Arc<PreparedBrushTip>>,
    /// Counts actual decodes (vs cache hits) — for tests and diagnostics.
    loads: u64,
    hits: u64,
}

impl TipCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the prepared tip for `id`, decoding + preparing it on first use.
    ///
    /// Uses the asset's `source` path from `catalog`; returns `None` (never
    /// panics) if the id is unknown, the file is missing, or it fails to decode.
    /// Repeated calls for the same id reuse the cached `Arc` (no re-decode).
    pub fn get(&mut self, catalog: &Catalog, id: &AssetId) -> Option<Arc<PreparedBrushTip>> {
        if let Some(hit) = self.entries.get(id) {
            self.hits += 1;
            return Some(Arc::clone(hit));
        }
        let meta = catalog.get(id)?;
        let prepared = prepare_from_png(meta.id.clone(), meta.name.clone(), &meta.source).ok()?;
        self.loads += 1;
        let arc = Arc::new(prepared);
        self.entries.insert(id.clone(), Arc::clone(&arc));
        Some(arc)
    }

    /// Inserts an already-prepared tip (built-in tips, tests). Cached like a
    /// decoded one.
    pub fn insert(&mut self, tip: PreparedBrushTip) -> Arc<PreparedBrushTip> {
        let arc = Arc::new(tip);
        self.entries.insert(arc.id.clone(), Arc::clone(&arc));
        arc
    }

    pub fn contains(&self, id: &AssetId) -> bool {
        self.entries.contains_key(id)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Actual decodes performed (cache misses that succeeded).
    pub fn loads(&self) -> u64 {
        self.loads
    }

    /// Cache hits served without decoding.
    pub fn hits(&self) -> u64 {
        self.hits
    }

    /// Drops every cached tip (e.g. after the assets folder changed).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.loads = 0;
        self.hits = 0;
    }

    /// Convenience: prepare a PNG path directly (bypasses the catalog).
    pub fn prepare_path(
        &mut self,
        id: AssetId,
        name: String,
        path: &Path,
    ) -> Option<Arc<PreparedBrushTip>> {
        if let Some(hit) = self.entries.get(&id) {
            self.hits += 1;
            return Some(Arc::clone(hit));
        }
        let prepared = prepare_from_png(id.clone(), name, path).ok()?;
        self.loads += 1;
        let arc = Arc::new(prepared);
        self.entries.insert(id, Arc::clone(&arc));
        Some(arc)
    }
}
