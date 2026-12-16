//! Folder scanner and metadata index (Krita: resource folders + resourcecache).
//!
//! Reading the catalog never decodes full bitmaps: only the header is read for
//! dimensions, so listing a large library stays cheap. The pixels are decoded
//! later, on demand, by the [`TipCache`](crate::TipCache) /
//! [`TextureCache`](crate::TextureCache).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::format::{self, AssetFormat};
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

impl ScanReport {
    /// Folds another scan's counts/errors into this one.
    pub fn merge(&mut self, other: ScanReport) {
        self.added += other.added;
        self.skipped += other.skipped;
        self.errors.extend(other.errors);
    }
}

/// An external resource root to scan (e.g. a Krita `brushes`/`patterns` folder).
/// Files there are bucketed by *extension* (`.gbr`/`.gih` → tips, `.pat`/`.png`
/// → patterns) because Krita folders don't use Crita's `tips/`/`patterns/`
/// sub-folder convention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanRoot {
    pub path: PathBuf,
    /// A tag applied to every asset found here (e.g. `"krita-brushes"`).
    pub tag: String,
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
                match catalog.index_file(&path, Some(kind), &[]) {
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

    /// Scans a flat external directory (Krita style: files directly inside),
    /// bucketing each file by extension and tagging it with `tag`. Missing
    /// folder = no-op. Merges into the existing catalog (stable ids dedupe).
    pub fn scan_external(&mut self, root: &ScanRoot) -> ScanReport {
        let mut report = ScanReport::default();
        let Ok(entries) = std::fs::read_dir(&root.path) else {
            return report;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        paths.sort();
        for path in paths {
            let Some(format) = AssetFormat::from_extension(&path) else {
                continue;
            };
            // A `.png` in an external brushes folder is a tip; in a patterns
            // folder it is a texture. Decide by the folder name, else by format.
            let kind = kind_for_external(&path, format);
            match self.index_file(&path, Some(kind), std::slice::from_ref(&root.tag)) {
                Ok(()) => report.added += 1,
                Err(reason) => {
                    report.skipped += 1;
                    report.errors.push((path, reason));
                }
            }
        }
        report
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

    fn index_file(
        &mut self,
        path: &Path,
        kind_hint: Option<BrushAssetKind>,
        extra_tags: &[String],
    ) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let id = AssetId::from_bytes(&bytes);
        let name = stem(path);
        let format =
            AssetFormat::from_extension(path).ok_or_else(|| "unknown format".to_string())?;
        let kind = kind_hint.unwrap_or_else(|| BrushAssetKind::for_format(format));
        let (width, height, spacing_raw) = if kind.is_bitmap() {
            format::read_dimensions(path, &bytes).map_err(|e| e.to_string())?
        } else {
            (0, 0, 1.0)
        };
        // Only carry a suggested spacing for tips (patterns have none meaningful;
        // a header value of exactly 1.0 is the "unset" default).
        let suggested_spacing =
            if kind == BrushAssetKind::PredefinedTip && (spacing_raw - 1.0).abs() > 1e-6 {
                Some(spacing_raw)
            } else {
                None
            };
        // Tags: the folder name plus filename tokens (split on '_', '-', ' ').
        let mut tags = vec![kind.folder().to_owned()];
        for tok in name.split(['_', '-', ' ']).filter(|t| !t.is_empty()) {
            tags.push(tok.to_ascii_lowercase());
        }
        for t in extra_tags {
            if !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                tags.push(t.clone());
            }
        }
        self.insert(AssetMetadata {
            id,
            name,
            kind,
            format,
            width,
            height,
            suggested_spacing,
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

    /// Removes an asset by id (e.g. a failed import). Returns whether it existed.
    pub fn remove(&mut self, id: &AssetId) -> bool {
        let Some(&i) = self.by_id.get(id) else {
            return false;
        };
        self.assets.remove(i);
        self.by_id.clear();
        for (j, m) in self.assets.iter().enumerate() {
            self.by_id.insert(m.id.clone(), j);
        }
        true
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
        .unwrap_or("asset")
        .to_owned()
}

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

fn matches_ext(path: &Path, kind: BrushAssetKind) -> bool {
    ext_lower(path).is_some_and(|e| kind.accepts_ext(&e))
}

/// Decides the kind for a file in a flat external folder: the folder name wins
/// if it names a known kind (e.g. `patterns/`), else the format decides (`.pat`
/// → pattern, else tip).
fn kind_for_external(path: &Path, format: AssetFormat) -> BrushAssetKind {
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    if let Some(folder) = parent {
        if folder.contains("pattern") || folder.contains("texture") {
            return BrushAssetKind::Pattern;
        }
        if folder.contains("brush") || folder.contains("tip") {
            return BrushAssetKind::PredefinedTip;
        }
    }
    if format.is_pattern() && !format.is_tip() {
        BrushAssetKind::Pattern
    } else {
        BrushAssetKind::PredefinedTip
    }
}
