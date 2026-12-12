//! Lightweight asset metadata for the UI (no pixel data).

use std::path::PathBuf;

use crate::{AssetId, BrushAssetKind};

/// Metadata about a brush asset: enough to list, search and filter in the UI
/// grid without loading the full bitmap (Krita: the `resourcecache` index).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetMetadata {
    /// Stable id (content hash), independent of list position.
    pub id: AssetId,
    /// Human-readable name (file stem, or a JSON `name` later).
    pub name: String,
    pub kind: BrushAssetKind,
    /// Pixel width/height for bitmap kinds (0 for metadata-only kinds).
    pub width: u32,
    pub height: u32,
    /// Free-form tags (folder name, filename tokens, JSON `tags` later).
    pub tags: Vec<String>,
    /// Where the asset lives on disk (for lazy loading / diagnostics).
    pub source: PathBuf,
}

impl AssetMetadata {
    /// Case-insensitive match of `query` against the name or any tag.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.name.to_ascii_lowercase().contains(&q)
            || self
                .tags
                .iter()
                .any(|t| t.to_ascii_lowercase().contains(&q))
    }

    /// Whether this asset carries `tag` (case-insensitive).
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
    }
}
