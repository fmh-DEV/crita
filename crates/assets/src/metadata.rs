//! Lightweight asset metadata for the UI (no pixel data).

use std::path::PathBuf;

use crate::{format::AssetFormat, kind::AssetOrigin, AssetId, AssetKind, LibraryId};

/// Metadata about an asset: enough to list, search and filter in the Asset
/// Manager without loading the full bitmap (Krita: the `resourcecache` index).
#[derive(Clone, Debug, PartialEq)]
pub struct AssetMetadata {
    /// Stable id (content hash), independent of list position.
    pub id: AssetId,
    /// Human-readable name (file stem, or a parsed `.kpp` / bundle name).
    pub name: String,
    pub kind: AssetKind,
    /// The bitmap container (`.gbr`/`.gih`/`.pat`/`.png`); `Png` for `.kpp`
    /// (a PNG carrying preset XML) and for non-bitmap `.ggr` gradients (use
    /// `kind` / `source`, never decode pixels from `format` for those).
    pub format: AssetFormat,
    /// Pixel width/height for bitmap kinds (0 for metadata-only kinds).
    pub width: u32,
    pub height: u32,
    /// Suggested spacing (fraction of the diameter) for the source header, if
    /// any (`Some` for GIMP brushes, `None` for PNG/patterns).
    pub suggested_spacing: Option<f32>,
    /// The library this asset belongs to.
    pub library_id: LibraryId,
    /// Where it came from (built-in / created / downloaded / external).
    pub origin: AssetOrigin,
    /// The CSP-style virtual folder it is shown under (defaults to
    /// `kind.virtual_folder()`, overridable per asset).
    pub virtual_folder: String,
    /// Tags the asset ships with (filename tokens, bundle manifest tags).
    pub default_tags: Vec<String>,
    /// Tags the user added.
    pub user_tags: Vec<String>,
    /// Whether the user starred it.
    pub favorite: bool,
    /// Last time it was used (unix seconds), for a "recent" view.
    pub last_used_at: Option<u64>,
    /// Where the asset lives on disk (for lazy loading / diagnostics).
    pub source: PathBuf,
    /// For a `BrushPreset` (`.kpp`): the Krita `paintopid` the preset targets
    /// (e.g. `defaultbrush` / Pixel Engine, `colorsmudge`, `deformbrush`).
    /// `None` for kinds other than `BrushPreset`.
    pub paintop_id: Option<String>,
    /// OTHER names (lowercased stems / file names) that point to the same
    /// content — added when a second file with the same `AssetId` (identical
    /// bytes) but a different name is indexed. `name`/`source` keep the FIRST
    /// occurrence; aliases let `find_asset_by_name` resolve every name without
    /// duplicating the card/bitmap (Krita ships byte-identical tips under
    /// different names, e.g. `U_Circle_shape_5.gbr` == `bokey_circle.gbr`).
    pub aliases: Vec<String>,
}

impl AssetMetadata {
    /// The union of default + user tags (for display / filtering).
    pub fn tags(&self) -> Vec<String> {
        let mut all = self.default_tags.clone();
        for t in &self.user_tags {
            if !all.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                all.push(t.clone());
            }
        }
        all
    }

    /// Case-insensitive match of `query` against the name or any tag.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.name.to_ascii_lowercase().contains(&q)
            || self
                .tags()
                .iter()
                .any(|t| t.to_ascii_lowercase().contains(&q))
    }

    /// Whether this asset carries `tag` (case-insensitive, default or user).
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags().iter().any(|t| t.eq_ignore_ascii_case(tag))
    }

    /// A short origin label for the UI (the parent folder name of the source).
    pub fn origin_folder(&self) -> &str {
        self.source
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
    }
}
