//! UI-side glue for the asset catalog (`crita-assets`).
//!
//! Owns the on-disk catalog, its libraries and the lazy prepared-tip/texture
//! caches, plus the persistent user-metadata (`user_meta.json`) and disk
//! thumbnail cache. Nothing here touches the paint hot path — selecting an
//! asset yields a `SampledTip` / `GrayTile` whose bitmap is an `Arc` the engine
//! shares.
//!
//! ## Sources (ADR-0022)
//!
//! * Built-in procedural tips (Round/Soft/…) stay in the UI as the fallback.
//! * The user data dir (`CRITA_DATA_DIR` or OS default): `library/{tips,…}`,
//!   `packs/<slug>/` (installed `.bundle`s), `user_meta.json`, `cache/thumbs/`.
//! * Internal folder `CRITA_ASSETS_DIR` or `<cwd>/assets` (Crita's own layout).
//! * External Krita folders (`CRITA_KRITA_DIR` / OS defaults), read-only.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crita_assets::{
    AssetFilter, AssetFormat, AssetId, AssetKind, AssetMetadata, AssetOrigin, BundleError, Catalog,
    DataDir, KppError, LibraryId, LibraryInfo, PreparedBrushTip, ScanRoot, TextureCache,
    ThumbCache, Thumbnail, TipCache, UserMeta,
};
use crita_brush_engine::{BrushApplication, GrayTile, PixelBrushParams, SampledTip};

/// Re-exported for the widgets that need to pick a catalog kind.
pub use crita_assets::BrushAssetKind as CatalogKind;

/// One entry shown in a picker/grid: id, name, kind, dims, format, origin.
#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub id: AssetId,
    pub name: String,
    pub kind: AssetKind,
    pub width: u32,
    pub height: u32,
    pub format: AssetFormat,
    pub suggested_spacing: Option<f32>,
    pub origin: AssetOrigin,
    pub library_id: LibraryId,
    pub virtual_folder: String,
    pub favorite: bool,
    pub tags: Vec<String>,
    /// For `BrushPreset` (`.kpp`): the Krita `paintopid`. `None` otherwise.
    pub paintop_id: Option<String>,
}

impl AssetEntry {
    fn from_meta(m: &AssetMetadata) -> Self {
        AssetEntry {
            id: m.id.clone(),
            name: m.name.clone(),
            kind: m.kind,
            width: m.width,
            height: m.height,
            format: m.format,
            suggested_spacing: m.suggested_spacing,
            origin: m.origin,
            library_id: m.library_id.clone(),
            virtual_folder: m.virtual_folder.clone(),
            favorite: m.favorite,
            tags: m.tags(),
            paintop_id: m.paintop_id.clone(),
        }
    }
}

/// The result of applying a preset (`.kpp`) to the brush: the params to install
/// plus the report describing what mapped and what has no pixel-engine
/// equivalent (surfaced as a discreet UI notice).
#[derive(Clone, Debug)]
pub struct AppliedPreset {
    pub params: PixelBrushParams,
    /// Color Smudge params when the `.kpp` `paintopid` is `colorsmudge` (the
    /// shared fields above ride along in `params`, the real brush tip in
    /// `params.brush_type`/`sampled`).
    pub colorsmudge: Option<crita_brush_engine::ColorSmudgeParams>,
    /// Pressure/sensor curves for the smudge-specific options (Krita
    /// `SmudgeRate*`/`ColorRate*`/`SmudgeRadius*`).
    pub colorsmudge_curves: Option<Box<crita_brush_engine::ColorSmudgeCurves>>,
    pub unsupported_fields: Vec<String>,
    pub warnings: Vec<String>,
    /// `<param>` keys present in the `.kpp` that were neither consumed nor
    /// intentionally recognized (typos / new Krita keys). Surfaced in the UI so
    /// silently-ignored keys are visible when loading real presets.
    pub unmapped_keys: Vec<String>,
    /// The preset's Krita `paintopid` (empty when the header did not carry one).
    pub paintop_id: String,
    /// Whether the preset's engine matches the active engine (ADR-0002). `false`
    /// means the params are NOT safe to install on the current engine.
    pub is_compatible: bool,
}

/// Owns the catalog, libraries, caches and user metadata.
pub struct BrushAssets {
    catalog: Catalog,
    tip_cache: TipCache,
    tex_cache: TextureCache,
    thumb_cache: ThumbCache,
    data: DataDir,
    /// Directories already registered as scan roots (internal + external).
    roots: Vec<ScanRoot>,
    internal_root: Option<PathBuf>,
    /// Bumped on every catalog mutation (rescan/import/remove/favourite/tag/
    /// mark-used/library toggle). The Asset Manager caches its tag list and
    /// query results keyed on this, so an idle frame never re-queries.
    generation: u64,
    /// Bounded LRU of mapped `.kpp` presets, keyed by `(path, len, mtime_secs)`:
    /// skips re-inflating 27–75 MB XML text chunks and re-parsing roxmltree on
    /// every preset switch (bitmaps inside stay `Arc`-shared).
    preset_cache: PresetCache,
    user_meta_dirty_since: Option<std::time::Instant>,
}

type PresetKey = (PathBuf, u64, u64);

const USER_META_FLUSH_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
const MAX_CACHED_PRESETS: usize = 8;
const MAX_PRESET_CACHE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Default)]
struct PresetCache {
    map: HashMap<PresetKey, AppliedPreset>,
    lru: VecDeque<PresetKey>,
    bytes: usize,
    #[cfg(test)]
    hits: u64,
}

fn estimated_applied_bytes(p: &AppliedPreset) -> usize {
    let gray = |w: u32, h: u32| (w as usize).saturating_mul(h as usize);
    let s = &p.params.sampled;
    let mut b = gray(s.bitmap.width, s.bitmap.height);
    if let Some(cb) = &s.color_bitmap {
        b = b.saturating_add(gray(cb.width, cb.height).saturating_mul(4));
    }
    for f in s.frames.iter() {
        b = b.saturating_add(gray(f.width, f.height));
    }
    for cf in s.color_frames.iter().flatten() {
        b = b.saturating_add(gray(cf.width, cf.height).saturating_mul(4));
    }
    if let Some(tb) = &p.params.texture.bitmap {
        b = b.saturating_add(gray(tb.width, tb.height));
    }
    b
}

impl PresetCache {
    fn get(&mut self, key: &PresetKey) -> Option<AppliedPreset> {
        let hit = self.map.get(key).cloned();
        if hit.is_some() {
            self.lru.retain(|k| k != key);
            self.lru.push_back(key.clone());
            #[cfg(test)]
            {
                self.hits += 1;
            }
        }
        hit
    }

    fn insert(&mut self, key: PresetKey, p: AppliedPreset) {
        self.insert_bounded(key, p, MAX_CACHED_PRESETS, MAX_PRESET_CACHE_BYTES);
    }

    fn insert_bounded(
        &mut self,
        key: PresetKey,
        p: AppliedPreset,
        max_items: usize,
        max_bytes: usize,
    ) {
        let nb = estimated_applied_bytes(&p);
        if nb > max_bytes || max_items == 0 {
            return;
        }
        self.lru.retain(|k| k != &key);
        if let Some(old) = self.map.insert(key.clone(), p) {
            self.bytes = self.bytes.saturating_sub(estimated_applied_bytes(&old));
        }
        self.bytes = self.bytes.saturating_add(nb);
        self.lru.push_back(key);
        while self.map.len() > max_items || self.bytes > max_bytes {
            match self.lru.pop_front() {
                Some(oldest) => {
                    if let Some(ev) = self.map.remove(&oldest) {
                        self.bytes = self.bytes.saturating_sub(estimated_applied_bytes(&ev));
                    }
                }
                None => {
                    self.bytes = 0;
                    break;
                }
            }
        }
    }
}

fn preset_cache_key(path: &Path) -> Option<PresetKey> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((path.to_path_buf(), md.len(), mtime))
}

impl BrushAssets {
    /// Full load: user data dir (library + installed packs + user_meta), the
    /// internal `assets/` folder, and external Krita folders.
    pub fn load_default() -> Self {
        let data = DataDir::from_env();
        let _ = data.ensure_layout();
        let mut assets = BrushAssets::empty(data);
        let user_root = assets.data.library_root();
        let report = assets.catalog.scan_into_library(&LibraryInfo::new(
            LibraryId::derived(crita_assets::LibraryKind::User, &user_root),
            "User",
            crita_assets::LibraryKind::User,
            user_root.clone(),
        ));
        if !report.errors.is_empty() {
            eprintln!(
                "brush assets: {} skipped in user library",
                report.errors.len()
            );
        }
        // Krita's per-profile `.bundle` files (the bulk of the brush presets:
        // Krita 3/4/5 default resources + artist packs) are zip bundles. Krita
        // loads them natively; we mirror that by importing each once into
        // `<data>/packs/` (idempotent, marked by a stamp file), then the normal
        // load_installed_packs() below indexes them. Without this Crita only
        // saw the loose `paintoppresets/*.kpp` (~2% of the library).
        assets.bootstrap_krita_bundles();
        // Installed packs (each sub-folder of packs/ is a bundle library).
        assets.load_installed_packs();
        // Internal bundle.
        let internal = std::env::var_os("CRITA_ASSETS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("assets"));
        if internal.is_dir() {
            let (cat, _) = Catalog::scan_builtin(&internal);
            for lib in cat.libraries() {
                assets.catalog.add_library(lib.clone());
            }
            for m in cat.assets() {
                assets.catalog.insert(m.clone());
            }
            assets.internal_root = Some(internal.clone());
            assets.roots.push(ScanRoot {
                path: internal,
                tag: "internal".into(),
            });
        }
        for root in krita_roots() {
            assets.scan_external_dir(&root, "krita");
        }
        // Apply persisted user opinions last (favourite/tags/enabled).
        assets
            .catalog
            .set_user_meta(UserMeta::load(&assets.data.user_meta_path()));
        assets
    }

    /// Loads only the internal `root` folder (tests / headless).
    pub fn load_from(root: &Path) -> Self {
        let data = DataDir::at(std::env::temp_dir().join("crita_assets_default"));
        let mut assets = BrushAssets::empty(data);
        let (cat, report) = Catalog::scan(root);
        if !report.errors.is_empty() {
            eprintln!("brush assets: {} skipped in scan", report.errors.len());
        }
        for lib in cat.libraries() {
            assets.catalog.add_library(lib.clone());
        }
        for m in cat.assets() {
            assets.catalog.insert(m.clone());
        }
        assets.internal_root = Some(root.to_path_buf());
        assets.roots.push(ScanRoot {
            path: root.to_path_buf(),
            tag: "internal".into(),
        });
        assets
    }

    /// A headless BrushAssets over an explicit data dir (tests).
    pub fn with_data_dir(data: DataDir) -> Self {
        let _ = data.ensure_layout();
        let mut assets = BrushAssets::empty(data);
        assets.scan_user_library();
        // Also re-index already-installed packs (real startup behaviour).
        assets.load_installed_packs();
        // Apply persisted user opinions (favourites/tags/enabled).
        assets
            .catalog
            .set_user_meta(crita_assets::UserMeta::load(&assets.data.user_meta_path()));
        assets
    }

    fn empty(data: DataDir) -> Self {
        let thumb_cache = ThumbCache::new(data.thumbs_cache_dir());
        BrushAssets {
            catalog: Catalog::default(),
            tip_cache: TipCache::new(),
            tex_cache: TextureCache::new(),
            thumb_cache,
            data,
            roots: Vec::new(),
            internal_root: None,
            generation: 0,
            preset_cache: PresetCache::default(),
            user_meta_dirty_since: None,
        }
    }

    /// The catalog mutation generation (see the field docs). Comparers key
    /// their caches on this plus their own filter state.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Marks the catalog as mutated (bumps the generation).
    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Scans (or rescans) the user library into the catalog.
    pub fn scan_user_library(&mut self) {
        let root = self.data.library_root();
        let lib = LibraryInfo::new(
            LibraryId::derived(crita_assets::LibraryKind::User, &root),
            "User",
            crita_assets::LibraryKind::User,
            root,
        );
        self.catalog.scan_into_library(&lib);
    }

    /// Re-indexes every installed pack folder under `packs/` from its own
    /// `meta.xml`/`manifest.xml` (Krita layout: brushes/, paintoppresets/,
    /// patterns/, …), preserving name/author/description/tags and `.kpp`s.
    fn load_installed_packs(&mut self) {
        let packs = self.data.packs_root();
        let Ok(entries) = std::fs::read_dir(&packs) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            crita_assets::index_installed_bundle(&mut self.catalog, &dir);
        }
    }

    /// Imports the Krita profile's `.bundle` files (default resources + artist
    /// packs) into `<data>/packs/` once, so the catalog shows the full brush
    /// library Krita does. Idempotent: after a successful pass a stamp file
    /// records the set of bundle names imported; a re-run only imports bundles
    /// not seen before (a new artist pack appears → it gets picked up). Errors
    /// per-bundle are logged and skipped (one bad bundle never blocks startup).
    fn bootstrap_krita_bundles(&mut self) {
        let bundles = krita_bundles();
        if bundles.is_empty() {
            return;
        }
        // Single shared import+cache path (`crita_assets::import_bundles_cached`):
        // stamp of `path|len|mtime_secs` so unchanged bundles are skipped, a bundle
        // replaced at the same path is re-imported, and legacy bare-path stamps
        // are honoured. Extraction targets Crita's own `<data>/packs/` (never
        // Krita's folder). Re-indexes whatever already exists so a cache HIT still
        // shows its assets (with manifest tags).
        let stamp = self.data.root().join("krita_bundles.stamp");
        let (imported, errors) =
            crita_assets::import_bundles_cached(&self.data, &mut self.catalog, &bundles, &stamp);
        for (path, err) in &errors {
            eprintln!("krita bundle {:?}: {err}", path.file_name());
        }
        if imported > 0 {
            self.bump();
        } else {
            // No re-import: still refresh the cached packs (idempotent, no ZIP work).
            self.load_installed_packs();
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
        self.bump();
        report.added
    }

    /// Rescans the user library and every external root. Returns added count.
    pub fn rescan(&mut self) -> usize {
        let before = self.catalog.len();
        self.scan_user_library();
        self.load_installed_packs();
        let roots = self.roots.clone();
        for r in roots {
            self.catalog.scan_external(&r);
        }
        // Re-apply the persisted user opinions so favourites/tags/enabled flags
        // survive a rescan (inserted assets otherwise start with defaults).
        self.catalog.apply_user_meta();
        self.bump();
        self.catalog.len().saturating_sub(before)
    }

    /// Imports a brush-tip/texture/preset file into the catalog (no copy): the
    /// file is indexed from whatever folder it lives in. Headless-testable.
    /// Imports exactly the chosen file (never sweeps siblings). `kind_hint`
    /// forces the kind (e.g. from a `BrushPicker`); `None` lets the extension
    /// decide. Returns the new id, or `None` if unreadable/unsupported.
    pub fn import_file(&mut self, path: &Path) -> Option<AssetId> {
        self.import_file_as(path, None)
    }

    /// Like [`Self::import_file`] but with an explicit kind (tip vs texture).
    pub fn import_file_as(&mut self, path: &Path, kind_hint: Option<AssetKind>) -> Option<AssetId> {
        let tag = vec!["imported".to_owned()];
        let id = self.catalog.index_single_file(path, kind_hint, &tag).ok();
        if id.is_some() {
            self.bump();
        }
        id
    }

    /// Imports a `.bundle` into `<data>/packs/<slug>/` and indexes it. Returns
    /// the pack slug on success.
    pub fn import_bundle(&mut self, path: &Path) -> Result<String, BundleError> {
        let out = crita_assets::import_bundle(&self.data, &mut self.catalog, path)?;
        self.bump();
        Ok(out.slug)
    }

    /// Removes an installed pack by slug (deletes `<data>/packs/<slug>/`).
    pub fn remove_bundle(&mut self, slug: &str) -> std::io::Result<()> {
        let out = crita_assets::remove_bundle(&self.data, &mut self.catalog, slug);
        if out.is_ok() {
            self.bump();
        }
        out
    }

    /// Persists the current user opinions to `user_meta.json`.
    pub fn save_user_meta(&self) {
        if let Err(e) = self.catalog.user_meta().save(&self.data.user_meta_path()) {
            eprintln!("brush assets: could not save user_meta: {e}");
        }
    }

    fn mark_user_meta_dirty(&mut self) {
        if self.user_meta_dirty_since.is_none() {
            self.user_meta_dirty_since = Some(std::time::Instant::now());
        }
    }

    /// Flushes deferred `user_meta` immediately and clears the dirty timer.
    pub fn flush_user_meta(&mut self) {
        self.user_meta_dirty_since = None;
        self.save_user_meta();
    }

    /// Per-frame debounce flush (`USER_META_FLUSH_DELAY`): writes at most once
    /// after 2 s of deferred `apply_kpp`/`mark_used` activity instead of on
    /// every preset click.
    pub fn flush_user_meta_if_due(&mut self) {
        if let Some(since) = self.user_meta_dirty_since {
            if since.elapsed() >= USER_META_FLUSH_DELAY {
                self.flush_user_meta();
            }
        }
    }

    // ---- libraries ---------------------------------------------------------

    /// All libraries (built-in, user, bundles, external folders).
    pub fn libraries(&self) -> Vec<LibraryInfo> {
        self.catalog.libraries().to_vec()
    }

    pub fn is_library_enabled(&self, id: &LibraryId) -> bool {
        self.catalog.is_library_enabled(id)
    }

    /// Toggles a library's `enabled` flag (live) and persists it.
    pub fn set_library_enabled(&mut self, id: &LibraryId, on: bool) {
        self.catalog.set_library_enabled(id, on);
        self.save_user_meta();
        self.bump();
    }

    // ---- querying ----------------------------------------------------------

    pub fn has_disk_tips(&self) -> bool {
        !self
            .catalog
            .search(AssetKind::BrushTip, "", None)
            .is_empty()
    }

    pub fn has_disk_textures(&self) -> bool {
        !self.catalog.search(AssetKind::Pattern, "", None).is_empty()
    }

    pub fn total(&self) -> usize {
        self.catalog.len()
    }

    /// Lists tips (metadata only).
    pub fn tips(&self) -> Vec<AssetEntry> {
        self.list(AssetKind::BrushTip, "", None)
    }

    /// Lists textures/patterns (metadata only).
    pub fn textures(&self) -> Vec<AssetEntry> {
        self.list(AssetKind::Pattern, "", None)
    }

    /// Filters assets of `kind` by `query` and optional `tag`.
    pub fn list(&self, kind: AssetKind, query: &str, tag: Option<&str>) -> Vec<AssetEntry> {
        // Active-use pickers honour library `enabled` flags.
        self.query(&AssetFilter {
            kind: Some(kind),
            tag,
            query,
            enabled_only: true,
            ..Default::default()
        })
    }

    /// Full filter (kind/origin/library/virtual_folder/favorite/recent/tag/
    /// query/enabled_only) returning UI entries.
    pub fn query(&self, filter: &AssetFilter<'_>) -> Vec<AssetEntry> {
        self.catalog
            .query(filter)
            .into_iter()
            .map(AssetEntry::from_meta)
            .collect()
    }

    /// Lists assets of any of `kinds` (enabled-only), matching `query`/`tag`.
    /// Used by the texture picker to show both `Pattern` and `PaperTexture`.
    pub fn list_kinds(
        &self,
        kinds: &[AssetKind],
        query: &str,
        tag: Option<&str>,
    ) -> Vec<AssetEntry> {
        let mut out = Vec::new();
        for &k in kinds {
            out.extend(self.list(k, query, tag));
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// One entry by id (for the inspector).
    pub fn entry(&self, id: &AssetId) -> Option<AssetEntry> {
        self.catalog.get(id).map(AssetEntry::from_meta)
    }

    /// Distinct tags across a kind, sorted (chips).
    pub fn tags(&self, kind: AssetKind) -> Vec<String> {
        let mut tags: Vec<String> = self
            .catalog
            .tags(kind)
            .into_iter()
            .filter(|t| t != kind.folder() && t != "internal" && t != "imported")
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }

    // ---- user opinions (persisted) ----------------------------------------

    pub fn set_favorite(&mut self, id: &AssetId, on: bool) {
        self.catalog.set_favorite(id, on);
        self.save_user_meta();
        self.bump();
    }

    pub fn add_user_tag(&mut self, id: &AssetId, tag: impl Into<String>) {
        self.catalog.add_user_tag(id, tag);
        self.save_user_meta();
        self.bump();
    }

    pub fn remove_user_tag(&mut self, id: &AssetId, tag: &str) {
        self.catalog.remove_user_tag(id, tag);
        self.save_user_meta();
        self.bump();
    }

    // ---- engine data -------------------------------------------------------

    pub fn load_sampled(
        &mut self,
        id: &AssetId,
        application: BrushApplication,
    ) -> Option<SampledTip> {
        let prepared = self.tip_cache.get(&self.catalog, id)?;
        Some(prepared.to_sampled_tip(application))
    }

    pub fn prepared(&mut self, id: &AssetId) -> Option<std::sync::Arc<PreparedBrushTip>> {
        self.tip_cache.get(&self.catalog, id)
    }

    pub fn name_of(&self, id: &AssetId) -> Option<String> {
        self.catalog.get(id).map(|m| m.name.clone())
    }

    pub fn suggested_spacing(&self, id: &AssetId) -> Option<f32> {
        self.catalog.get(id).and_then(|m| m.suggested_spacing)
    }

    pub fn load_texture(&mut self, id: &AssetId) -> Option<GrayTile> {
        let prepared = self.tex_cache.get(&self.catalog, id)?;
        Some(prepared.bitmap.clone())
    }

    /// Loads a `.ggr` gradient asset into the engine's `ColorGradient`
    /// (`KoAbstractGradient`). Pure file read + parse on selection (no dab-time
    /// I/O); `None` when the asset is missing, not a gradient, or malformed.
    pub fn load_gradient(&self, id: &AssetId) -> Option<crita_brush_engine::ColorGradient> {
        let meta = self.catalog.get(id)?;
        if meta.kind != AssetKind::Gradient {
            return None;
        }
        crita_assets::load_ggr(&meta.source)
    }

    pub fn thumbnail(&mut self, id: &AssetId, side: u32) -> Option<Thumbnail> {
        if let Some(t) = self.thumb_cache.get(id, side) {
            return Some(t);
        }
        let meta = self.catalog.get(id)?;
        let kind = meta.kind;
        let source = meta.source.clone();
        // A `.kpp` preset renders its own embedded PNG preview (colour), not a
        // grayscale tip mask.
        if kind == AssetKind::BrushPreset {
            let bytes = std::fs::read(&source).ok()?;
            let t = crita_assets::thumbnail_from_kpp_bytes(&bytes, side)?;
            self.thumb_cache.put(id, &t);
            return Some(t);
        }
        if kind == AssetKind::Gradient {
            let g = self.load_gradient(id)?;
            let n = side.max(1) as usize;
            let mut rgba = vec![0u8; n * n * 4];
            for x in 0..n {
                let t = if n > 1 {
                    x as f32 / (n - 1) as f32
                } else {
                    0.0
                };
                let c = g.sample(t);
                let px = [
                    (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c.a.clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                for y in 0..n {
                    let o = (y * n + x) * 4;
                    rgba[o..o + 4].copy_from_slice(&px);
                }
            }
            let t = crita_assets::Thumbnail { side, rgba };
            self.thumb_cache.put(id, &t);
            return Some(t);
        }
        let is_tip = kind == AssetKind::BrushTip;
        let bitmap = match kind {
            AssetKind::Pattern | AssetKind::PaperTexture | AssetKind::Tone => {
                self.tex_cache.get(&self.catalog, id)?.bitmap.clone()
            }
            _ => self.tip_cache.get(&self.catalog, id)?.bitmap.clone(),
        };
        let t = self.thumb_cache.get_or_render(
            id,
            side,
            bitmap.width,
            bitmap.height,
            &bitmap.data,
            is_tip,
        );
        Some(t)
    }

    /// Reads a `.kpp` preset and maps it to `PixelBrushParams`, resolving tips /
    /// textures by name; marks the preset used. Returns the applied params + the
    /// import report (unsupported fields surface as a UI notice). Returns
    /// `Err` with the parser reason if the file cannot be read.
    pub fn apply_kpp(
        &mut self,
        id: &AssetId,
        active_engine_id: &str,
    ) -> Result<AppliedPreset, String> {
        let meta = self
            .catalog
            .get(id)
            .cloned()
            .ok_or_else(|| "preset not found in catalog".to_owned())?;
        // The preset's engine (from the header) decides compatibility (ADR-0002).
        let is_compatible =
            crita_assets::paintop_matches_engine(meta.paintop_id.as_deref(), active_engine_id);
        let key = preset_cache_key(&meta.source);
        if let Some(k) = &key {
            if let Some(mut hit) = self.preset_cache.get(k) {
                hit.is_compatible = is_compatible;
                if is_compatible {
                    self.catalog.mark_used(id, now_unix());
                    self.mark_user_meta_dirty();
                }
                return Ok(hit);
            }
        }
        match crita_assets::import_kpp_typed(&meta.source, &mut self.catalog) {
            Ok((preset, report)) => {
                if is_compatible {
                    self.catalog.mark_used(id, now_unix());
                    self.mark_user_meta_dirty();
                }
                // Typed dispatch (ADR-0002): a Color Smudge preset installs both
                // its smudge params and the decoded base brush (tip/texture).
                let (params, colorsmudge, colorsmudge_curves) = match preset {
                    crita_assets::ImportedPreset::Pixel(p) => (*p, None, None),
                    crita_assets::ImportedPreset::ColorSmudge {
                        params,
                        curves,
                        base,
                    } => (*base, Some(params), Some(curves)),
                    crita_assets::ImportedPreset::Unsupported { fallback, .. } => {
                        (*fallback, None, None)
                    }
                };
                let applied = AppliedPreset {
                    params,
                    colorsmudge,
                    colorsmudge_curves,
                    unsupported_fields: report.unsupported_fields,
                    warnings: report.warnings,
                    unmapped_keys: report.unmapped_keys,
                    paintop_id: meta
                        .paintop_id
                        .clone()
                        .unwrap_or_else(|| report.paintop_id.clone()),
                    is_compatible,
                };
                if let Some(k) = key {
                    self.preset_cache.insert(k, applied.clone());
                }
                Ok(applied)
            }
            Err(e) => {
                let _: KppError = e;
                Err(e.to_string())
            }
        }
    }

    /// Marks an asset used (updates the "recent" ordering) and persists.
    pub fn mark_used(&mut self, id: &AssetId) {
        self.catalog.mark_used(id, now_unix());
        self.mark_user_meta_dirty();
        self.bump();
    }

    pub fn cached(&self) -> usize {
        self.tip_cache.len() + self.tex_cache.len()
    }

    // ---- test helpers ------------------------------------------------------

    /// Test-only: load a fresh catalog over `data` and apply its persisted
    /// `user_meta.json` overlay (to assert round-trips).
    #[cfg(test)]
    pub(crate) fn with_user_meta_reloded(data: &DataDir) -> Self {
        let mut assets = BrushAssets::with_data_dir(data.clone());
        assets
            .catalog
            .set_user_meta(crita_assets::UserMeta::load(&data.user_meta_path()));
        assets
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Well-known Krita resource roots (`brushes/` and `patterns/`), if present.
/// The Krita profile's `.bundle` files (default resources + artist packs). Krita
/// ships its whole brush library as `.bundle` zips under the user profile
/// (`~/Library/Application Support/Krita/*.bundle` on macOS,
/// `~/.local/share/krita/*.bundle` on Linux, `%APPDATA%\\krita\\*.bundle` on
/// Windows) and the app-bundle share dir. Sorted; empty when none.
fn krita_bundles() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join("Library/Application Support/Krita"));
        dirs.push(home.join(".local/share/krita"));
    }
    for env in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(env) {
            dirs.push(PathBuf::from(base).join("krita"));
        }
    }
    dirs.push(PathBuf::from(
        "/Applications/krita.app/Contents/Resources/krita",
    ));
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("bundle"))
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn krita_roots() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("CRITA_KRITA_DIR") {
        let base = PathBuf::from(dir);
        return vec![
            base.join("brushes"),
            base.join("patterns"),
            base.join("paintoppresets"),
        ];
    }
    let mut roots = Vec::new();
    let push_if_dir = |p: PathBuf| p.is_dir();
    // Per-user Krita resources (their `brushes/patterns/paintoppresets` live
    // directly under the profile, so they are pushed as-is below).
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for c in [
            "Library/Application Support/Krita/brushes",
            "Library/Application Support/Krita/patterns",
            "Library/Application Support/Krita/paintoppresets",
            ".local/share/krita/brushes",
            ".local/share/krita/patterns",
            ".local/share/krita/paintoppresets",
        ] {
            let p = home.join(c);
            if push_if_dir(p.clone()) {
                roots.push(p);
            }
        }
    }
    for env in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(env) {
            let base = PathBuf::from(base);
            for kind in ["brushes", "patterns", "paintoppresets"] {
                let p = base.join("krita").join(kind);
                if push_if_dir(p.clone()) {
                    roots.push(p);
                }
            }
        }
    }
    // Install/app-bundle roots, each a `krita` root with brushes/patterns/….
    // The macOS `.app` bundles are probed for both layouts (Krita 5 ships them
    // under `Contents/Resources/share/krita`, older builds under
    // `Contents/Resources/krita`), for the system and the per-user
    // (`~/Applications/...`) installations alike.
    let mut bases: Vec<PathBuf> = [
        "/usr/share/krita",
        "/usr/local/share/krita",
        "/Applications/krita.app/Contents/Resources",
        "/Applications/krita.app/Contents/Resources/krita",
        "/Applications/Krita.app/Contents/Resources",
        "/Applications/Krita.app/Contents/Resources/krita",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for rel in [
            "Applications/krita.app/Contents/Resources",
            "Applications/Krita.app/Contents/Resources",
        ] {
            bases.push(home.join(rel));
        }
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        bases.push(PathBuf::from(pf).join("Krita"));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles(x86)") {
        bases.push(PathBuf::from(pf).join("Krita"));
    }
    roots.extend(resource_roots(&bases));
    // macOS's case-insensitive filesystem makes `/Applications/krita.app` and
    // `/Applications/Krita.app` both pass `is_dir()`, so two identical resource
    // sets would be scanned under different `LibraryId`s.
    dedup_canonical(roots)
}

/// Canonicalizes each root (falling back to the original when canonicalization
/// fails) and drops duplicates — so two paths that resolve to the same
/// directory (the case-insensitive macOS app-bundle aliases) are scanned once.
fn dedup_canonical(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    roots
        .into_iter()
        .filter_map(|p| {
            let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen.insert(canon) {
                Some(p)
            } else {
                None
            }
        })
        .collect()
}

/// The existing `brushes`/`patterns`/`paintoppresets` folders under each `base`.
/// A base may be a `krita` root directly, or a `Contents/Resources` root whose
/// resources live under `share/krita` (Krita 5 macOS bundles) or `krita` (older
/// layouts). Only the leaf resource folders are returned — never a bare
/// `Contents/Resources`, which is not an asset folder.
fn resource_roots(bases: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for base in bases {
        for sub in ["", "share/krita", "krita"] {
            let dir = if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            };
            for kind in ["brushes", "patterns", "paintoppresets"] {
                let p = dir.join(kind);
                if p.is_dir() {
                    roots.push(p);
                }
            }
        }
    }
    roots
}

impl Drop for BrushAssets {
    fn drop(&mut self) {
        if self.user_meta_dirty_since.is_some() {
            self.save_user_meta();
        }
    }
}

impl Default for BrushAssets {
    fn default() -> Self {
        let data = DataDir::at(std::env::temp_dir().join("crita_assets_default"));
        BrushAssets::empty(data)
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
    fn apply_kpp_caches_mapped_preset_and_recomputes_compatibility() {
        let root = temp("preset_cache_hit");
        let tips = root.join("tips");
        let presets = root.join("paintoppresets");
        std::fs::create_dir_all(&tips).unwrap();
        std::fs::create_dir_all(&presets).unwrap();
        write_png(
            &tips.join("cache_tip.png"),
            4,
            4,
            &[
                0, 64, 128, 255, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120,
            ],
        );
        let xml = r#"<Preset name="CachePreset" paintopid="paintbrush">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="png_brush" filename="cache_tip.png" spacing="0.1" scale="1"/>]]></param>
        </Preset>"#;
        let kpp_path = presets.join("cache_preset.kpp");
        {
            let file = std::fs::File::create(&kpp_path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 4, 4);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[128u8; 16]).unwrap();
        }
        let mut assets = BrushAssets::with_data_dir(crita_assets::DataDir::at(root.join("data")));
        assets.scan_external_dir(&tips, "tips");
        assets.scan_external_dir(&presets, "presets");
        let entry = assets
            .list(AssetKind::BrushPreset, "", None)
            .into_iter()
            .find(|e| e.paintop_id.as_deref() == Some("paintbrush"))
            .expect("preset indexed");
        assert_eq!(assets.preset_cache.hits, 0);
        let first = assets.apply_kpp(&entry.id, "defaultbrush").unwrap();
        assert!(first.is_compatible);
        assert_eq!(assets.preset_cache.hits, 0);
        // Re-apply with a different active engine (incompatible): cache hit still
        // recomputes `is_compatible` and does not mark used when incompatible.
        let second = assets.apply_kpp(&entry.id, "colorsmudge").unwrap();
        assert_eq!(
            assets.preset_cache.hits, 1,
            "second apply hits mapped preset cache"
        );
        assert!(!second.is_compatible, "is_compatible recomputed per call");
        assert_eq!(first.params.size, second.params.size);
        // And back on matching engine it is compatible again and marks used.
        let third = assets.apply_kpp(&entry.id, "defaultbrush").unwrap();
        assert!(third.is_compatible);
        assert_eq!(assets.preset_cache.hits, 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preset_cache_bounded_by_items_and_bytes() {
        let mut cache = PresetCache::default();
        let base = AppliedPreset {
            params: PixelBrushParams {
                sampled: SampledTip {
                    bitmap: GrayTile::from_u8(64, 64, vec![255u8; 64 * 64]),
                    ..SampledTip::default()
                },
                ..PixelBrushParams::default()
            },
            colorsmudge: None,
            colorsmudge_curves: None,
            unsupported_fields: Vec::new(),
            warnings: Vec::new(),
            unmapped_keys: Vec::new(),
            paintop_id: "paintbrush".into(),
            is_compatible: true,
        };
        let one = estimated_applied_bytes(&base);
        assert!(one >= 4096);
        let budget = one * 2;
        for i in 0..5u8 {
            let key = (PathBuf::from(format!("/tmp/p{i}.kpp")), 1, 1);
            cache.insert_bounded(key, base.clone(), 8, budget);
        }
        assert_eq!(
            cache.map.len(),
            2,
            "byte budget caps entries at 2 despite max_items=8"
        );
        assert!(cache.bytes <= budget);
        // Oversized single entry is never inserted.
        let huge = (PathBuf::from("/tmp/huge.kpp"), 1, 1);
        cache.insert_bounded(huge.clone(), base, 8, one / 2);
        assert!(!cache.map.contains_key(&huge));
        assert!(cache.bytes <= budget);
    }

    #[test]
    fn dedup_canonical_collapses_macos_app_aliases() {
        // On macOS a case-insensitive FS makes `krita.app` and `Krita.app` both
        // resolve to the same dir; canonicalization then dedupes them. Simulate
        // by feeding the same real dir twice (plus a distinct one).
        let a = temp("dedup_a");
        let b = temp("dedup_b");
        let roots = vec![a.clone(), a.clone(), b.clone()];
        let out = dedup_canonical(roots);
        assert_eq!(out.len(), 2, "duplicates dropped: {out:?}");
        assert!(out.contains(&a) && out.contains(&b));
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn resource_roots_only_return_leaf_krita_folders() {
        // Simulate a macOS `.app`: resources under `Contents/Resources/share/krita`.
        let base = temp("macos_app");
        let res = base.join("Contents/Resources");
        let share = res.join("share/krita");
        for kind in ["brushes", "patterns", "paintoppresets"] {
            std::fs::create_dir_all(share.join(kind)).unwrap();
        }
        // A stray file at the raw Resources root must never make it a root.
        std::fs::write(res.join("marker.txt"), b"x").unwrap();

        let roots = resource_roots(std::slice::from_ref(&res));
        let mut names: Vec<String> = roots
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["brushes", "paintoppresets", "patterns"],
            "apenas as folhas share/krita/{{brushes,patterns,paintoppresets}}"
        );
        assert!(
            roots.iter().all(|p| p.is_dir()),
            "nenhum arquivo/pasta cru retornado"
        );
        // The bare Contents/Resources root itself is never returned.
        assert!(
            !roots.iter().any(|p| p == &res),
            "Contents/Resources cru excluído"
        );
        let _ = std::fs::remove_dir_all(&base);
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
        assert!(assets
            .load_sampled(&AssetId::from_raw("nope"), BrushApplication::AlphaMask)
            .is_none());
        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn load_gradient_parses_ggr_and_rejects_invalid_or_non_gradient() {
        let root = temp("gradients");
        let gdir = root.join("gradients");
        std::fs::create_dir_all(&gdir).unwrap();
        std::fs::write(
            gdir.join("bg.ggr"),
            b"GIMP Gradient\nName: TestBG\n1\n0.0 0.25 1.0 1 1 1 1 0 0 1 1 0 0 0 0\n",
        )
        .unwrap();
        std::fs::write(gdir.join("broken.ggr"), b"NOT GIMP\n").unwrap();
        let mut assets = BrushAssets::with_data_dir(crita_assets::DataDir::at(root.join("data")));
        assets.scan_external_dir(&gdir, "test");
        let grads = assets.list(AssetKind::Gradient, "", None);
        assert_eq!(grads.len(), 2, "both .ggr indexed as Gradient");
        let ok_id = grads
            .iter()
            .find(|e| e.name.contains("bg"))
            .map(|e| &e.id)
            .expect("bg entry");
        let bad_id = grads
            .iter()
            .find(|e| e.name.contains("broken"))
            .map(|e| &e.id)
            .expect("broken entry");
        let g = assets.load_gradient(ok_id).expect("valid .ggr loads");
        assert_eq!(g.stops.len(), 3, "linear segment with midpoint -> 3 stops");
        assert!((g.stops[1].pos - 0.25).abs() < 1e-6);
        assert!(
            assets.thumbnail(ok_id, 16).is_some(),
            "gradient ramp thumbnail"
        );
        assert!(assets.load_gradient(bad_id).is_none());
        assert!(assets
            .load_gradient(&AssetId::from_raw("missing"))
            .is_none());
        let _ = std::fs::remove_dir_all(&root);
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

    /// A bundle import is preserved after a "restart" (fresh BrushAssets over the
    /// same data dir re-indexes the installed pack from packs/<slug>/).
    #[test]
    fn bundle_survives_restart_via_index_installed_bundle() {
        let root = temp("restart");
        let data = DataDir::at(root.clone());
        data.ensure_layout().unwrap();
        // Build a tiny bundle in memory and "install" it by extracting to packs/.
        let mut zipbytes = Vec::new();
        {
            use std::io::Write;
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zipbytes));
            let opts: zip::write::FileOptions = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            let gbr = {
                // Build a minimal grayscale PNG as a tip.
                let mut out = Vec::new();
                {
                    let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 4, 4);
                    enc.set_color(png::ColorType::Grayscale);
                    enc.set_depth(png::BitDepth::Eight);
                    let mut h = enc.write_header().unwrap();
                    h.write_image_data(&[90u8; 16]).unwrap();
                }
                out
            };
            w.start_file("meta.xml", opts).unwrap();
            w.write_all(b"<meta><name>Pack A</name></meta>").unwrap();
            w.start_file("brushes/ink.png", opts).unwrap();
            w.write_all(&gbr).unwrap();
            w.finish().unwrap();
        }
        // Simulate restart: first session imports; second session re-indexes.
        let pack_path = root.join("source.bundle");
        std::fs::write(&pack_path, &zipbytes).unwrap();
        {
            let mut assets = BrushAssets::with_data_dir(data.clone());
            assets.import_bundle(&pack_path).expect("import");
            assert!(assets.libraries().iter().any(|l| l.name == "Pack A"));
        }
        // "Restart": a fresh BrushAssets over the same data dir re-indexes packs/.
        let assets2 = BrushAssets::with_data_dir(data.clone());
        assert!(
            assets2.libraries().iter().any(|l| l.name == "Pack A"),
            "biblioteca do pack reaparece após restart"
        );
        assert!(
            assets2
                .query(&AssetFilter {
                    kind: Some(AssetKind::BrushTip),
                    ..Default::default()
                })
                .iter()
                .any(|e| e.name == "ink"),
            "tip do pack reaparece após restart"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mark_used_and_apply_kpp_defer_user_meta_save_until_flush() {
        let root = temp("deferred_user_meta");
        let tips = root.join("tips");
        let presets = root.join("paintoppresets");
        std::fs::create_dir_all(&tips).unwrap();
        std::fs::create_dir_all(&presets).unwrap();
        write_png(
            &tips.join("cache_tip.png"),
            4,
            4,
            &[
                0, 64, 128, 255, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120,
            ],
        );
        let xml = r#"<Preset name="CachePreset" paintopid="paintbrush">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="png_brush" filename="cache_tip.png" spacing="0.1" scale="1"/>]]></param>
        </Preset>"#;
        let kpp_path = presets.join("cache_preset.kpp");
        {
            let file = std::fs::File::create(&kpp_path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 4, 4);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[128u8; 16]).unwrap();
        }
        let data = crita_assets::DataDir::at(root.join("data"));
        let meta_path = data.user_meta_path();
        let mut assets = BrushAssets::with_data_dir(data);
        assets.scan_external_dir(&tips, "tips");
        assets.scan_external_dir(&presets, "presets");
        let entry = assets
            .list(AssetKind::BrushPreset, "", None)
            .into_iter()
            .find(|e| e.paintop_id.as_deref() == Some("paintbrush"))
            .expect("preset indexed");

        assert!(!meta_path.exists(), "no user_meta written on scan");
        assets.mark_used(&entry.id);
        assert!(
            assets.user_meta_dirty_since.is_some(),
            "mark_used marks dirty timer"
        );
        assert!(
            !meta_path.exists(),
            "mark_used must NOT write user_meta synchronously"
        );

        let applied = assets.apply_kpp(&entry.id, "defaultbrush").unwrap();
        assert!(applied.is_compatible);
        assert!(assets.user_meta_dirty_since.is_some());
        assert!(
            !meta_path.exists(),
            "apply_kpp cache-hit/miss must defer write"
        );

        // Debounce delay not elapsed yet -> still nothing on disk.
        assets.flush_user_meta_if_due();
        assert!(assets.user_meta_dirty_since.is_some() && !meta_path.exists());

        // Backdated timer -> flush_user_meta_if_due writes once and clears flag.
        assets.user_meta_dirty_since = Some(std::time::Instant::now() - USER_META_FLUSH_DELAY);
        assets.flush_user_meta_if_due();
        assert!(assets.user_meta_dirty_since.is_none() && meta_path.exists());

        // Subsequent apply_kpp (cache hit branch also marks dirty) defers again and explicit flush writes.
        let _ = assets.apply_kpp(&entry.id, "defaultbrush").unwrap();
        assert!(assets.user_meta_dirty_since.is_some());
        assets.flush_user_meta();
        assert!(assets.user_meta_dirty_since.is_none());

        drop(assets);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod gouache_builtin_tests {
    use super::*;

    #[test]
    fn built_in_gouache_presets_are_scanned_and_have_png_thumbnails() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .canonicalize()
            .expect("repo assets dir");
        let (cat, report) = crita_assets::Catalog::scan_builtin(&root);
        assert!(
            report.errors.is_empty(),
            "scan_builtin errors: {:?}",
            report.errors
        );
        let expected: [(&str, &str); 4] = [
            ("Gouache Smudge (Spectral)", "colorsmudge"),
            ("Gouache Smudge (PBM)", "colorsmudge"),
            ("Gouache Dirty (Spectral)", "defaultbrush"),
            ("Gouache Dirty (PBM)", "defaultbrush"),
        ];
        for (name, paintop) in expected {
            let m = cat
                .assets()
                .iter()
                .find(|m| m.name == name && m.kind == crita_assets::AssetKind::BrushPreset)
                .unwrap_or_else(|| panic!("builtin BrushPreset {name} indexed"));
            assert_eq!(m.paintop_id.as_deref(), Some(paintop), "{name} paintop_id");
        }

        // BrushAssets thumbnail path decodes the embedded 200x200 PNG preview.
        let mut assets = BrushAssets::load_from(&root);
        for (name, _) in expected {
            let entry = assets
                .catalog
                .assets()
                .iter()
                .find(|m| m.name == name && m.kind == crita_assets::AssetKind::BrushPreset)
                .cloned()
                .expect("preset present in BrushAssets catalog");
            let th = assets
                .thumbnail(&entry.id, 96)
                .unwrap_or_else(|| panic!("PNG preview decodes to thumbnail for {name}"));
            assert!(th.side > 0 && th.rgba.len() == (th.side * th.side * 4) as usize);
        }
    }
}
