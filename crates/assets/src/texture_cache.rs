//! Lazy `PreparedTexture` cache (the texture/pattern counterpart of
//! [`TipCache`](crate::TipCache)). Same contract: list metadata for free,
//! decode on first use, reuse the `Arc` afterwards.

use std::collections::HashMap;
use std::sync::Arc;

use crate::catalog::Catalog;
use crate::prepared::{prepare_texture, PreparedTexture};
use crate::AssetId;

/// A lazily-populated cache of prepared textures keyed by [`AssetId`].
#[derive(Default)]
pub struct TextureCache {
    entries: HashMap<AssetId, Arc<PreparedTexture>>,
    loads: u64,
    hits: u64,
}

impl TextureCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the prepared texture for `id`, decoding it on first use. `None`
    /// (never panics) if the id is unknown, missing, or fails to decode.
    pub fn get(&mut self, catalog: &Catalog, id: &AssetId) -> Option<Arc<PreparedTexture>> {
        if let Some(hit) = self.entries.get(id) {
            self.hits += 1;
            return Some(Arc::clone(hit));
        }
        let meta = catalog.get(id)?;
        let prepared = prepare_texture(meta.id.clone(), meta.name.clone(), &meta.source).ok()?;
        self.loads += 1;
        let arc = Arc::new(prepared);
        self.entries.insert(id.clone(), Arc::clone(&arc));
        Some(arc)
    }

    /// Inserts an already-prepared texture (tests, built-ins).
    pub fn insert(&mut self, tex: PreparedTexture) -> Arc<PreparedTexture> {
        let arc = Arc::new(tex);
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

    pub fn loads(&self) -> u64 {
        self.loads
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.loads = 0;
        self.hits = 0;
    }
}
