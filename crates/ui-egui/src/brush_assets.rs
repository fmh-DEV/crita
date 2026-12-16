//! UI-side glue for the brush-asset catalog (`crita-assets`).
//!
//! Keeps all catalog/cache plumbing out of the widget code: the brush editor
//! asks this type for the list of tips/textures (metadata only) and for a
//! prepared bitmap when one is selected. Nothing here touches the paint hot
//! path — selection produces a `SampledTip`/`GrayTile` whose bitmap is an `Arc`
//! the engine shares.
//!
//! ## Sources (ADR-0022)
//!
//! * Built-in procedural tips (Round/Soft/…) stay in the UI as the fallback.
//! * Internal folder: `CRITA_ASSETS_DIR` or `<cwd>/assets` with `tips/` and
//!   `patterns/` sub-folders (Crita's own layout).
//! * External Krita folders: `.../krita/{brushes,patterns}` (configurable via
//!   `CRITA_KRITA_DIR`), scanned flat and bucketed by extension.

use std::path::{Path, PathBuf};

use crita_assets::{
    AssetFormat, AssetId, BrushAssetKind, Catalog, PreparedBrushTip, ScanRoot, TextureCache,
    Thumbnail, TipCache,
};

/// Re-exported for the widgets that need to pick a catalog kind.
pub use crita_assets::BrushAssetKind as CatalogKind;
use crita_brush_engine::{BrushApplication, GrayTile, SampledTip};

/// One entry shown in a picker: id, display name, dims, format, origin tag.
#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub id: AssetId,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: AssetFormat,
    pub suggested_spacing: Option<f32>,
    /// Origin label (origin folder name) for the picker.
    pub origin: String,
    /// Extra provenance tags (e.g. `krita-brushes`).
    pub tags: Vec<String>,
}

impl AssetEntry {
    fn from_meta(m: &crita_assets::AssetMetadata) -> Self {
        AssetEntry {
            id: m.id.clone(),
            name: m.name.clone(),
            width: m.width,
            height: m.height,
            format: m.format,
            suggested_spacing: m.suggested_spacing,
            origin: m.origin_folder().to_owned(),
            tags: m.tags(),
        }
    }
}

/// Owns the on-disk catalog and the lazy prepared-tip/texture caches.
pub struct BrushAssets {
    catalog: Catalog,
    tip_cache: TipCache,
    tex_cache: TextureCache,
    /// Roots scanned so the UI can rescan the same set.
    roots: Vec<ScanRoot>,
    /// Internal folder scanned (for persistence/import), if any.
    internal_root: Option<PathBuf>,
}

impl BrushAssets {
    /// Scans the internal folder (`CRITA_ASSETS_DIR` or `<cwd>/assets`) plus any
    /// external Krita folders (`CRITA_KRITA_DIR` or well-known locations).
    pub fn load_default() -> Self {
        let mut assets = BrushAssets::default();
        let internal = std::env::var_os("CRITA_ASSETS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("assets"));
        assets.scan_internal(&internal);
        for root in krita_roots() {
            assets.scan_external_dir(&root, "krita");
        }
        assets
    }

    /// Scans `root` (its `tips/`/`patterns/` sub-folders). Never fails.
    pub fn load_from(root: &Path) -> Self {
        let mut assets = BrushAssets::default();
        assets.scan_internal(root);
        assets
    }

    /// (Re)scans the internal folder, replacing nothing but merging entries.
    fn scan_internal(&mut self, root: &Path) {
        let (catalog, report) = Catalog::scan(root);
        if !report.errors.is_empty() {
            eprintln!("brush assets: {} skipped in scan", report.errors.len());
        }
        for m in catalog.assets() {
            self.catalog.insert(m.clone());
        }
        self.internal_root = Some(root.to_path_buf());
        if !self.roots.iter().any(|r| r.path == root) {
            self.roots.push(ScanRoot {
                path: root.to_path_buf(),
                tag: "internal".into(),
            });
        }
    }

    /// Scans an external (flat) folder. Never fails; returns assets found.
    pub fn scan_external_dir(&mut self, root: &Path, tag: &str) -> usize {
        let sr = ScanRoot {
            path: root.to_path_buf(),
            tag: tag.to_owned(),
        };
        let report = self.catalog.scan_external(&sr);
        if !self.roots.iter().any(|r| r.path == sr.path) {
            self.roots.push(sr);
        }
        report.added
    }

    /// Rescans every known root (internal + external). Returns the total added.
    pub fn rescan(&mut self) -> usize {
        let roots = self.roots.clone();
        let internal = self.internal_root.clone();
        let mut added = 0;
        if let Some(root) = internal {
            let (catalog, _) = Catalog::scan(&root);
            let before = self.catalog.len();
            for m in catalog.assets() {
                self.catalog.insert(m.clone());
            }
            added += self.catalog.len() - before;
        }
        for r in roots {
            added += self.catalog.scan_external(&r).added;
        }
        added
    }

    /// Imports a file into the catalog live (no copy): indexes it now, tagging
    /// it `imported`. Returns its id on success (`None` if unreadable/invalid).
    pub fn import_file(&mut self, path: &Path) -> Option<AssetId> {
        let dir = path.parent()?.to_path_buf();
        let tag = "imported".to_owned();
        let before = self.catalog.len();
        let _ = self.scan_external_dir(&dir, &tag);
        // If a new entry appeared, return the one whose source matches.
        if self.catalog.len() > before {
            self.catalog
                .assets()
                .iter()
                .rev()
                .find(|m| m.source == path)
                .map(|m| m.id.clone())
        } else {
            // Already indexed: return the existing id by source match.
            self.catalog
                .assets()
                .iter()
                .find(|m| m.source == path)
                .map(|m| m.id.clone())
        }
    }

    pub fn has_disk_tips(&self) -> bool {
        !self
            .catalog
            .search(BrushAssetKind::PredefinedTip, "", None)
            .is_empty()
    }

    pub fn has_disk_textures(&self) -> bool {
        !self
            .catalog
            .search(BrushAssetKind::Pattern, "", None)
            .is_empty()
    }

    /// Total indexed assets (for the "found N" label).
    pub fn total(&self) -> usize {
        self.catalog.len()
    }

    /// Lists predefined tips (metadata only — pixels are not decoded here).
    pub fn tips(&self) -> Vec<AssetEntry> {
        self.list(BrushAssetKind::PredefinedTip, "", None)
    }

    /// Lists textures/patterns (metadata only).
    pub fn textures(&self) -> Vec<AssetEntry> {
        self.list(BrushAssetKind::Pattern, "", None)
    }

    /// Filters assets of `kind` by `query` and optional `tag`.
    pub fn list(&self, kind: BrushAssetKind, query: &str, tag: Option<&str>) -> Vec<AssetEntry> {
        self.catalog
            .search(kind, query, tag)
            .into_iter()
            .map(AssetEntry::from_meta)
            .collect()
    }

    /// Distinct tags across a kind (filter chips; hides the noisy folder tag).
    pub fn tags(&self, kind: BrushAssetKind) -> Vec<String> {
        let mut tags: Vec<String> = self
            .catalog
            .tags(kind)
            .into_iter()
            .filter(|t| t != kind.folder() && t != "internal")
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }

    /// Loads (and caches) the prepared tip for `id`, then converts it to an
    /// engine `SampledTip`. `None` if the asset is missing/corrupt (no panic).
    pub fn load_sampled(
        &mut self,
        id: &AssetId,
        application: BrushApplication,
    ) -> Option<SampledTip> {
        let prepared = self.tip_cache.get(&self.catalog, id)?;
        Some(prepared.to_sampled_tip(application))
    }

    /// Prepared tip (dimensions/bitmap) for a tip id.
    pub fn prepared(&mut self, id: &AssetId) -> Option<std::sync::Arc<PreparedBrushTip>> {
        self.tip_cache.get(&self.catalog, id)
    }

    /// Suggested spacing (fraction) for a tip, if the source header carried one.
    /// The catalog name of `id`, if it is indexed.
    pub fn name_of(&self, id: &AssetId) -> Option<String> {
        self.catalog.get(id).map(|m| m.name.clone())
    }

    pub fn suggested_spacing(&self, id: &AssetId) -> Option<f32> {
        self.catalog.get(id).and_then(|m| m.suggested_spacing)
    }

    /// Loads (and caches) the prepared texture bitmap for `id`.
    pub fn load_texture(&mut self, id: &AssetId) -> Option<GrayTile> {
        let prepared = self.tex_cache.get(&self.catalog, id)?;
        Some(prepared.bitmap.clone())
    }

    /// A small RGBA thumbnail (`side × side × 4`) for `id`, decoding it once
    /// (via the caches). Returns `None` for a missing/corrupt asset.
    pub fn thumbnail(&mut self, id: &AssetId, side: u32) -> Option<Thumbnail> {
        let kind = self.catalog.get(id)?.kind;
        let bitmap = match kind {
            BrushAssetKind::Pattern => self.tex_cache.get(&self.catalog, id)?.bitmap.clone(),
            _ => self.tip_cache.get(&self.catalog, id)?.bitmap.clone(),
        };
        Some(Thumbnail::from_coverage(
            &bitmap.data,
            bitmap.width,
            bitmap.height,
            side,
        ))
    }

    /// Number of cached prepared bitmaps (diagnostics).
    pub fn cached(&self) -> usize {
        self.tip_cache.len() + self.tex_cache.len()
    }
}

/// Well-known Krita resource roots (`brushes/` and `patterns/`), if present.
/// Honours `CRITA_KRITA_DIR` (a `krita/` root with `brushes/` + `patterns/`).
fn krita_roots() -> Vec<PathBuf> {
    // `CRITA_KRITA_DIR` wins: a `krita/` root with `brushes/` + `patterns/`.
    if let Some(dir) = std::env::var_os("CRITA_KRITA_DIR") {
        let base = PathBuf::from(dir);
        return vec![base.join("brushes"), base.join("patterns")];
    }
    let mut roots = Vec::new();
    let mut push_if_dir = |p: PathBuf| {
        if p.is_dir() {
            roots.push(p);
        }
    };
    // Unix/macOS: relative to HOME (missing entries are a no-op).
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for c in [
            // macOS
            "Library/Application Support/Krita/brushes",
            "Library/Application Support/Krita/patterns",
            // Linux
            ".local/share/krita/brushes",
            ".local/share/krita/patterns",
        ] {
            push_if_dir(home.join(c));
        }
    }
    // Windows: `%APPDATA%\krita\{brushes,patterns}` and the same under
    // `%LOCALAPPDATA%` (Krita uses `%APPDATA%`; check both if present).
    for env in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(env) {
            let base = PathBuf::from(base);
            push_if_dir(base.join("krita").join("brushes"));
            push_if_dir(base.join("krita").join("patterns"));
        }
    }
    roots
}

impl Default for BrushAssets {
    fn default() -> Self {
        BrushAssets {
            catalog: Catalog::default(),
            tip_cache: TipCache::new(),
            tex_cache: TextureCache::new(),
            roots: Vec::new(),
            internal_root: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_png(path: &Path, w: u32, h: u32, data: &[u8]) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }

    fn temp(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_ba_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn empty_folder_falls_back_to_builtins() {
        let p = temp("empty");
        let assets = BrushAssets::load_from(&p);
        assert!(assets.tips().is_empty());
        assert!(!assets.has_disk_tips());
        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn disk_tips_list_without_loading_and_load_lazily_on_select() {
        let p = temp("tips");
        let tips = p.join("tips");
        std::fs::create_dir_all(&tips).unwrap();
        write_png(&tips.join("soft.png"), 8, 8, &[120u8; 64]);
        write_png(&tips.join("hard.png"), 4, 4, &[220u8; 16]);

        let mut assets = BrushAssets::load_from(&p);
        assert!(assets.has_disk_tips());
        let tips = assets.tips();
        assert_eq!(tips.len(), 2, "lista metadados sem decodificar");
        assert_eq!(assets.cached(), 0, "ver lista não carrega pixels");

        let id = tips[0].id.clone();
        let sampled = assets
            .load_sampled(&id, BrushApplication::AlphaMask)
            .expect("carrega sob demanda");
        assert!(sampled.bitmap.is_valid());
        assert_eq!(assets.cached(), 1);
        let sampled2 = assets
            .load_sampled(&id, BrushApplication::AlphaMask)
            .unwrap();
        assert!(
            std::sync::Arc::ptr_eq(&sampled.bitmap.data, &sampled2.bitmap.data),
            "cache reutiliza a mesma alocação"
        );
        assert!(assets
            .load_sampled(&AssetId::from_raw("nope"), BrushApplication::AlphaMask)
            .is_none());
        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn textures_list_and_load_bitmap() {
        let p = temp("tex");
        let patterns = p.join("patterns");
        std::fs::create_dir_all(&patterns).unwrap();
        write_png(&patterns.join("paper.png"), 4, 4, &[90u8; 16]);

        let mut assets = BrushAssets::load_from(&p);
        assert!(assets.has_disk_textures());
        let texs = assets.textures();
        assert_eq!(texs.len(), 1);
        let tile = assets.load_texture(&texs[0].id).expect("carrega textura");
        assert_eq!((tile.width, tile.height), (4, 4));
        assert!(assets.thumbnail(&texs[0].id, 16).is_some());
    }
}
