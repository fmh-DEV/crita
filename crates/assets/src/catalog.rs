//! Folder scanner and metadata index (Krita: resource folders + resourcecache).
//!
//! Reading the catalog never decodes full bitmaps: only the PNG header is read
//! for dimensions, so listing a large library stays cheap. The pixels are decoded
//! later, on demand, by the [`TipCache`](crate::TipCache).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::{AssetId, AssetMetadata, BrushAssetKind};

/// What a scan did (for UI feedback / diagnostics). Never fails: bad files are
/// counted, not fatal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub added: usize,
    pub skipped: usize,
    /// `(path, reason)` for files that could not be indexed (corrupt header etc).
    pub errors: Vec<(PathBuf, String)>,
}

/// The brush-asset catalog: metadata for every asset found under a root.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    assets: Vec<AssetMetadata>,
    by_id: HashMap<AssetId, usize>,
}

impl Catalog {
    /// Scans `<root>/{tips,presets,patterns,gradients}` (each optional), reading
    /// only headers, and builds the index. Missing folders are fine.
    pub fn scan(root: &Path) -> (Catalog, ScanReport) {
        let mut catalog = Catalog::default();
        let mut report = ScanReport::default();
        for kind in BrushAssetKind::ALL {
            let dir = root.join(kind.folder());
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && matches_ext(p, kind))
                .collect();
            // Deterministic order (folder listing is not guaranteed sorted).
            paths.sort();
            for path in paths {
                match catalog.index_file(&path, kind) {
                    Ok(()) => report.added += 1,
                    Err(reason) => {
                        report.skipped += 1;
                        report.errors.push((path, reason));
                    }
                }
            }
        }
        (catalog, report)
    }

    /// Adds a pre-built metadata entry (used by tests and built-in tips).
    /// A duplicate id replaces the existing entry.
    pub fn insert(&mut self, meta: AssetMetadata) {
        if let Some(&i) = self.by_id.get(&meta.id) {
            self.assets[i] = meta;
            return;
        }
        self.by_id.insert(meta.id.clone(), self.assets.len());
        self.assets.push(meta);
    }

    fn index_file(&mut self, path: &Path, kind: BrushAssetKind) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let id = AssetId::from_bytes(&bytes);
        let name = stem(path);
        let (width, height) = if kind.is_bitmap() {
            png_dimensions(&bytes)?
        } else {
            (0, 0)
        };
        // Tags: the folder name plus filename tokens (split on '_', '-', ' ').
        let mut tags = vec![kind.folder().to_owned()];
        for tok in name.split(['_', '-', ' ']).filter(|t| !t.is_empty()) {
            tags.push(tok.to_ascii_lowercase());
        }
        self.insert(AssetMetadata {
            id,
            name,
            kind,
            width,
            height,
            tags,
            source: path.to_path_buf(),
        });
        Ok(())
    }

    /// All assets, in scan/insert order.
    pub fn assets(&self) -> &[AssetMetadata] {
        &self.assets
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    pub fn get(&self, id: &AssetId) -> Option<&AssetMetadata> {
        self.by_id.get(id).map(|&i| &self.assets[i])
    }

    /// Lists assets of `kind` whose name/tags match `query`, optionally
    /// restricted to a `tag`. Never loads pixels.
    pub fn search(
        &self,
        kind: BrushAssetKind,
        query: &str,
        tag: Option<&str>,
    ) -> Vec<&AssetMetadata> {
        self.assets
            .iter()
            .filter(|m| m.kind == kind)
            .filter(|m| m.matches(query))
            .filter(|m| tag.is_none_or(|t| m.has_tag(t)))
            .collect()
    }

    /// Distinct tags present for a kind (sorted) — the UI's filter chips.
    pub fn tags(&self, kind: BrushAssetKind) -> Vec<String> {
        let mut set: Vec<String> = self
            .assets
            .iter()
            .filter(|m| m.kind == kind)
            .flat_map(|m| m.tags.iter().cloned())
            .collect();
        set.sort();
        set.dedup();
        set
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("tip")
        .to_owned()
}

fn matches_ext(path: &Path, kind: BrushAssetKind) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    matches!((ext, kind), (Some(e), k) if k.extensions().contains(&e.as_str()))
}

/// Reads only the PNG header for dimensions (no pixel decode).
fn png_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    if info.width == 0 || info.height == 0 {
        return Err("empty image".into());
    }
    Ok((info.width, info.height))
}
