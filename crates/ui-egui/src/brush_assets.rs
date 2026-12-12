//! UI-side glue for the brush-asset catalog (`crita-assets`).
//!
//! Keeps all catalog/cache plumbing out of the widget code: the brush editor
//! asks this type for the list of tips (metadata only) and for a prepared tip
//! when one is selected. Nothing here touches the paint hot path — selection
//! produces a `SampledTip` whose bitmap is an `Arc` the engine shares.

use std::path::PathBuf;

use crita_assets::{AssetId, BrushAssetKind, Catalog, PreparedBrushTip, TipCache};
use crita_brush_engine::{BrushApplication, SampledTip};

/// One entry shown in the Predefined gallery: id, display name and dimensions.
#[derive(Clone, Debug)]
pub struct TipEntry {
    pub id: AssetId,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// Owns the on-disk catalog and the lazy prepared-tip cache.
pub struct BrushAssets {
    catalog: Catalog,
    cache: TipCache,
    /// `Some` when a folder was scanned (disk tips); `None` = only built-ins.
    root: Option<PathBuf>,
}

impl BrushAssets {
    /// Scans `CRITA_ASSETS_DIR` if set, else `<cwd>/assets`. A missing folder is
    /// not an error — the gallery falls back to built-in procedural tips.
    pub fn load_default() -> Self {
        let root = std::env::var_os("CRITA_ASSETS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("assets"));
        Self::load_from(&root)
    }

    /// Scans `root` (its `tips/` subfolder). Never fails: an absent folder just
    /// yields an empty catalog.
    pub fn load_from(root: &std::path::Path) -> Self {
        let (catalog, report) = Catalog::scan(root);
        if !report.errors.is_empty() {
            eprintln!("brush assets: {} skipped in scan", report.errors.len());
        }
        let had_tips = !catalog
            .search(BrushAssetKind::PredefinedTip, "", None)
            .is_empty();
        BrushAssets {
            catalog,
            cache: TipCache::new(),
            root: had_tips.then(|| root.to_path_buf()),
        }
    }

    pub fn has_disk_tips(&self) -> bool {
        self.root.is_some()
    }

    /// Lists predefined tips (metadata only — pixels are not decoded here).
    pub fn tips(&self) -> Vec<TipEntry> {
        self.catalog
            .search(BrushAssetKind::PredefinedTip, "", None)
            .into_iter()
            .map(|m| TipEntry {
                id: m.id.clone(),
                name: m.name.clone(),
                width: m.width,
                height: m.height,
            })
            .collect()
    }

    /// Filters tip names/tags by `query` and optional `tag` (for the UI search).
    pub fn search(&self, query: &str, tag: Option<&str>) -> Vec<TipEntry> {
        self.catalog
            .search(BrushAssetKind::PredefinedTip, query, tag)
            .into_iter()
            .map(|m| TipEntry {
                id: m.id.clone(),
                name: m.name.clone(),
                width: m.width,
                height: m.height,
            })
            .collect()
    }

    /// Distinct tags across predefined tips (the filter chips).
    pub fn tags(&self) -> Vec<String> {
        self.catalog.tags(BrushAssetKind::PredefinedTip)
    }

    /// Loads (and caches) the prepared tip for `id`, then converts it to an
    /// engine `SampledTip`. `None` if the asset is missing/corrupt (no panic).
    pub fn load_sampled(
        &mut self,
        id: &AssetId,
        application: BrushApplication,
    ) -> Option<SampledTip> {
        let prepared = self.cache.get(&self.catalog, id)?;
        Some(prepared.to_sampled_tip(application))
    }

    /// Prepared-tip dimensions for a tip (0-sized if not yet loaded).
    pub fn prepared(&mut self, id: &AssetId) -> Option<std::sync::Arc<PreparedBrushTip>> {
        self.cache.get(&self.catalog, id)
    }

    /// Number of cached prepared bitmaps (diagnostics).
    pub fn cached(&self) -> usize {
        self.cache.len()
    }
}

impl Default for BrushAssets {
    fn default() -> Self {
        BrushAssets {
            catalog: Catalog::default(),
            cache: TipCache::new(),
            root: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn write_png(path: &Path, w: u32, h: u32, data: &[u8]) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }

    #[test]
    fn empty_folder_falls_back_to_builtins() {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_ba_empty_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        let assets = BrushAssets::load_from(&p);
        assert!(assets.tips().is_empty());
        assert!(!assets.has_disk_tips());
        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn disk_tips_list_without_loading_and_load_lazily_on_select() {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_ba_tips_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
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
        // Second select reuses the cached bitmap (same Arc allocation).
        let sampled2 = assets
            .load_sampled(&id, BrushApplication::AlphaMask)
            .unwrap();
        assert!(
            std::sync::Arc::ptr_eq(&sampled.bitmap.data, &sampled2.bitmap.data),
            "cache reutiliza a mesma alocação"
        );

        // Unknown id → None, no panic.
        assert!(assets
            .load_sampled(&AssetId::from_raw("nope"), BrushApplication::AlphaMask)
            .is_none());
        let _ = std::fs::remove_dir_all(&p);
    }
}
