//! Folder scanner and metadata index (Krita: resource folders + resourcecache;
//! CSP: the asset library tree).
//!
//! Reading the catalog never decodes full bitmaps: only the header is read for
//! dimensions, so listing a large library stays cheap. The pixels are decoded
//! later, on demand, by the [`TipCache`](crate::TipCache) /
//! [`TextureCache`](crate::TextureCache).
//!
//! Libraries group assets by root. The catalog holds the current [`Catalog`] of
//! asset metadata plus the [`LibraryInfo`] of each root and the user's
//! [`UserMeta`] (tags/favourites/recents/enabled). Filters that feed *active
//! use* honour a library's `enabled` flag; listing for management does not.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::format::{self, AssetFormat};
use crate::library::{LibraryId, LibraryInfo, LibraryKind};
use crate::metadata::AssetMetadata;
use crate::user_meta::UserMeta;
use crate::{AssetId, AssetKind, AssetOrigin};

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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanRoot {
    pub path: PathBuf,
    /// A tag applied to every asset found here (e.g. `"krita-brushes"`).
    pub tag: String,
}

/// Desired filters for [`Catalog::query`]. All fields are optional; `None` =
/// no constraint. `enabled_only` hides assets from disabled libraries.
#[derive(Clone, Debug, Default)]
pub struct AssetFilter<'a> {
    pub kind: Option<AssetKind>,
    pub origin: Option<AssetOrigin>,
    pub library_id: Option<&'a LibraryId>,
    pub virtual_folder: Option<&'a str>,
    pub favorite: Option<bool>,
    /// If `Some(n)`, keep the `n` most-recently-used (needs `last_used_at`).
    pub recent: Option<usize>,
    pub tag: Option<&'a str>,
    pub query: &'a str,
    /// Hide assets whose library is disabled (active-use lists).
    pub enabled_only: bool,
    /// When `Some(engine_id)`, keep only `BrushPreset`s whose `paintopid` is
    /// compatible with that engine (ADR-0002). Non-preset kinds are never
    /// filtered by this field (tips/patterns/textures always pass).
    pub compatible_engine: Option<&'a str>,
}

/// The asset catalog: metadata + libraries + user opinions.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    assets: Vec<AssetMetadata>,
    by_id: HashMap<AssetId, usize>,
    libraries: Vec<LibraryInfo>,
    library_enabled: HashMap<String, bool>,
    user: UserMeta,
}

impl Catalog {
    /// Scans `<root>/{tips,presets,patterns,…}` (each optional), reading only
    /// headers, and builds the index. Missing folders are fine. Assets get the
    /// `User` library.
    pub fn scan(root: &Path) -> (Catalog, ScanReport) {
        let mut catalog = Catalog::default();
        let lib = LibraryInfo::new(
            LibraryId::derived(LibraryKind::User, root),
            "User",
            LibraryKind::User,
            root.to_path_buf(),
        );
        let report = catalog.scan_into_library(&lib);
        // Also import the `.bundle` packs sitting directly in this root: real
        // Krita installs keep most brush tips/images inside `*.bundle` zips, so a
        // loose-folder walk alone misses them (a preset then resolves its tip by
        // name to nothing — the `Lineart Books`/`SK3-11` bug).
        //
        // Extraction goes to Crita's OWN data dir (`CRITA_DATA_DIR` or the OS
        // default), never inside the scanned (possibly third-party, read-only)
        // root. Use `scan_with_data(root, &data)` to place the cache explicitly.
        let data = crate::DataDir::from_env();
        catalog.scan_bundles_into(root, &data);
        (catalog, report)
    }

    /// Like [`Catalog::scan`] but with an explicit data dir for the bundle cache
    /// (and its `bundle_stamp`). Preferred in the GUI / tests so the pack cache
    /// lives next to the app data rather than in `CRITA_DATA_DIR`.
    pub fn scan_with_data(root: &Path, data: &crate::DataDir) -> (Catalog, ScanReport) {
        let mut catalog = Catalog::default();
        let lib = LibraryInfo::new(
            LibraryId::derived(LibraryKind::User, root),
            "User",
            LibraryKind::User,
            root.to_path_buf(),
        );
        let report = catalog.scan_into_library(&lib);
        catalog.scan_bundles_into(root, data);
        (catalog, report)
    }

    /// Imports the `*.bundle` files directly under `root` as installed packs,
    /// using `data` for the extraction cache and the shared
    /// [`bundle::import_bundles_cached`] stamp (len|mtime), then (re)indexes each
    /// already-extracted pack. Idempotent: a re-scan with unchanged bundles
    /// imports nothing and just re-indexes the cached packs (with manifest tags).
    /// The scanned `root` itself is never written to.
    pub fn scan_bundles_into(&mut self, root: &Path, data: &crate::DataDir) -> usize {
        let Ok(entries) = std::fs::read_dir(root) else {
            return 0;
        };
        let bundles: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("bundle"))
                        .unwrap_or(false)
            })
            .collect();
        if bundles.is_empty() {
            return 0;
        }
        let _ = std::fs::create_dir_all(data.packs_root());
        let stamp = data.root().join("bundle_stamp");
        // Shared import+cache (single source of truth with the GUI bootstrap).
        let _ = super::bundle::import_bundles_cached(data, self, &bundles, &stamp);
        // (Re)index every extracted pack so a cache HIT also populates assets
        // (with manifest tags) without re-extracting the ZIP.
        let mut count = 0;
        for bundle in &bundles {
            let slug = super::bundle::slug_for(bundle);
            let dest = data.pack_dir(&slug);
            if dest.is_dir() {
                super::bundle::index_installed_bundle(self, &dest);
                count += 1;
            }
        }
        count
    }

    /// Scans a built-in root (the internal `assets/` bundle). Assets get the
    /// `BuiltIn` library and origin.
    pub fn scan_builtin(root: &Path) -> (Catalog, ScanReport) {
        let mut catalog = Catalog::default();
        let lib = LibraryInfo::new(
            LibraryId::derived(LibraryKind::BuiltIn, root),
            "Built-in",
            LibraryKind::BuiltIn,
            root.to_path_buf(),
        );
        let report = catalog.scan_into_library(&lib);
        (catalog, report)
    }

    /// Registers a library (idempotent by id). Returns true when newly added.
    pub fn add_library(&mut self, lib: LibraryInfo) -> bool {
        if self.libraries.iter().any(|l| l.id == lib.id) {
            return false;
        }
        self.library_enabled.insert(
            lib.id.as_str().to_owned(),
            self.user
                .library_enabled(lib.id.as_str())
                .unwrap_or(lib.enabled),
        );
        self.libraries.push(lib);
        true
    }

    /// Scans `lib.root_path/{kind folders}` into the catalog under `lib`.
    pub fn scan_into_library(&mut self, lib: &LibraryInfo) -> ScanReport {
        self.add_library(lib.clone());
        let mut report = ScanReport::default();
        for kind in AssetKind::ALL {
            let dir = lib.root_path.join(kind.folder());
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && matches_ext(p, kind))
                .collect();
            paths.sort();
            for path in paths {
                match self.index_file(&path, Some(kind), lib, &[]) {
                    Ok(()) => report.added += 1,
                    Err(reason) => {
                        report.skipped += 1;
                        report.errors.push((path, reason));
                    }
                }
            }
        }
        report
    }

    /// Scans a flat external directory (Krita style: files directly inside),
    /// bucketing each file by extension and tagging it with `tag`. The assets
    /// belong to an `ExternalFolder` library rooted at the folder.
    pub fn scan_external(&mut self, root: &ScanRoot) -> ScanReport {
        let lib = LibraryInfo::new(
            LibraryId::derived(LibraryKind::ExternalFolder, &root.path),
            krita_library_name(&root.path),
            LibraryKind::ExternalFolder,
            root.path.clone(),
        );
        self.add_library(lib.clone());
        let mut report = ScanReport::default();
        // Recurse into known Krita resource folders (brushes/, patterns/,
        // paintoppresets/ may nest sub-folders), ignoring administrative/icon
        // trees and hidden/xml/txt/preview files.
        //
        // The walk carries the directory's files (sorted, so a `.myb` is always
        // seen before its paired `*_prev.png` preview) down the stack.
        let root_entry = DirEntry::read(&root.path);
        let mut stack = vec![(root.path.clone(), root_entry)];
        while let Some((_dir, listing)) = stack.pop() {
            let DirEntry {
                dirs,
                files,
                myb_stems,
            } = listing;
            for path in dirs {
                let name = file_name_lower(&path);
                // Skip admin/icon/preview sub-trees: they hold UI art, not assets.
                if name.starts_with('.')
                    || matches!(
                        name.as_str(),
                        "meta-inf"
                            | "icons"
                            | "icon"
                            | "screenshots"
                            | "screenshot"
                            | "previews"
                            | "preview"
                            | "mypaint"
                    )
                {
                    continue;
                }
                let listing = DirEntry::read(&path);
                stack.push((path, listing));
            }
            for path in files {
                let name = file_name_lower(&path);
                if name.starts_with('.')
                    || name.ends_with(".xml")
                    || name.ends_with(".txt")
                    || is_preset_preview(&name)
                {
                    continue;
                }
                let ext = ext_lower(&path).unwrap_or_default();
                // Never index a `.png` that is the preview of a MyPaint brush
                // (`pencil.mrb`/`.myb` next to `pencil_prev.png`) or a regular
                // PNG paired with a `.myb` sidecar in the same folder.
                if ext == "png" && paired_with_myb(&name, &myb_stems) {
                    continue;
                }
                // A `.kpp` preset is a PNG container; index it as a preset, even
                // inside a nested folder. Nothing else in `paintoppresets/` is an
                // asset (its `.png`s are preset thumbnails).
                if ext == "kpp" {
                    match self.index_file(
                        &path,
                        Some(AssetKind::BrushPreset),
                        &lib,
                        std::slice::from_ref(&root.tag),
                    ) {
                        Ok(()) => report.added += 1,
                        Err(reason) => {
                            report.skipped += 1;
                            report.errors.push((path, reason));
                        }
                    }
                    continue;
                }
                if ext == "ggr" {
                    match self.index_file(
                        &path,
                        Some(AssetKind::Gradient),
                        &lib,
                        std::slice::from_ref(&root.tag),
                    ) {
                        Ok(()) => report.added += 1,
                        Err(reason) => {
                            report.skipped += 1;
                            report.errors.push((path, reason));
                        }
                    }
                    continue;
                }
                let Some(format) = AssetFormat::from_extension(&path) else {
                    continue;
                };
                // Only a path under a known resource folder (relative to the
                // scan root) yields a kind; a stray PNG in an unknown folder is
                // not guessed to be a brush tip.
                let Some(kind) = kind_for_external(&path, &root.path, format) else {
                    continue;
                };
                match self.index_file(&path, Some(kind), &lib, std::slice::from_ref(&root.tag)) {
                    Ok(()) => report.added += 1,
                    Err(reason) => {
                        report.skipped += 1;
                        report.errors.push((path, reason));
                    }
                }
            }
        }
        report
    }

    /// Adds a pre-built metadata entry. Content-addressed: a duplicate `id`
    /// (byte-identical file under a DIFFERENT name, common in Krita bundles)
    /// does NOT duplicate the card — the existing entry keeps its `name`/
    /// `source`, and the new file's names are recorded as `aliases` so
    /// `find_asset_by_name` can resolve every alias without extra RAM/cards.
    pub fn insert(&mut self, meta: AssetMetadata) {
        if let Some(&i) = self.by_id.get(&meta.id) {
            let incoming = alias_keys(&meta.name, &meta.source);
            let existing = &mut self.assets[i];
            for key in incoming {
                if key == existing.name.to_ascii_lowercase()
                    || existing.aliases.iter().any(|a| a == &key)
                {
                    continue;
                }
                existing.aliases.push(key);
            }
            return;
        }
        self.by_id.insert(meta.id.clone(), self.assets.len());
        self.assets.push(meta);
    }

    fn index_file(
        &mut self,
        path: &Path,
        kind_hint: Option<AssetKind>,
        lib: &LibraryInfo,
        extra_tags: &[String],
    ) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let id = AssetId::from_bytes(&bytes);
        let name = stem(path);
        // A `.kpp` is a PNG container, so it indexes via the PNG header reader
        // (only the dims are read here; the preset XML is parsed on apply).
        // `.ggr` is a text gradient (non-bitmap): indexed with `kind = Gradient`
        // and no pixel dimensions; decoded lazily by `load_ggr` on selection.
        let ext = ext_lower(path).unwrap_or_default();
        let is_kpp = ext == "kpp";
        let is_ggr = ext == "ggr";
        let format = if is_kpp || is_ggr {
            AssetFormat::Png
        } else {
            AssetFormat::from_extension(path).ok_or_else(|| "unknown format".to_string())?
        };
        let kind = kind_hint.unwrap_or_else(|| {
            if is_kpp {
                AssetKind::BrushPreset
            } else if is_ggr {
                AssetKind::Gradient
            } else {
                AssetKind::for_format(format)
            }
        });
        let (width, height, spacing_raw) = if kind.is_bitmap() {
            format::read_dimensions(path, &bytes).map_err(|e| e.to_string())?
        } else if is_kpp && format == AssetFormat::Png {
            // `.kpp` (PNG container): header dims only, no XML parse.
            format::read_dimensions(path, &bytes).unwrap_or((0, 0, 1.0))
        } else {
            (0, 0, 1.0)
        };
        // A `.kpp` preset exposes its target `paintopid` in the PNG header's
        // preset text chunk (no XML parse needed).
        let paintop_id = if is_kpp || kind == AssetKind::BrushPreset {
            crate::kpp::read_kpp_header(path, &bytes)
                .ok()
                .and_then(|h| h.paintop_id)
        } else {
            None
        };
        let suggested_spacing = if kind == AssetKind::BrushTip && (spacing_raw - 1.0).abs() > 1e-6 {
            Some(spacing_raw)
        } else {
            None
        };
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
            library_id: lib.id.clone(),
            origin: lib.kind.default_origin(),
            virtual_folder: kind.virtual_folder().to_owned(),
            default_tags: tags,
            user_tags: Vec::new(),
            favorite: false,
            last_used_at: None,
            source: path.to_path_buf(),
            paintop_id,
            aliases: Vec::new(),
        });
        Ok(())
    }

    /// Indexes exactly **one** file (no sibling scanning) under a dedicated
    /// `ExternalFolder` library rooted at its parent folder. `kind_hint` forces
    /// the kind (e.g. from a BrushPicker import); when `None` the extension
    /// decides (a bare `.png` defaults to `Pattern`). Returns the new id.
    /// This is the safe path for `import_file` — unlike [`Self::scan_external`]
    /// it never sweeps the whole folder.
    pub fn index_single_file(
        &mut self,
        path: &Path,
        kind_hint: Option<AssetKind>,
        extra_tags: &[String],
    ) -> Result<AssetId, String> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let lib = LibraryInfo::new(
            LibraryId::derived(LibraryKind::ExternalFolder, parent),
            format!("Imported: {}", folder_name(parent)),
            LibraryKind::ExternalFolder,
            parent.to_path_buf(),
        );
        self.add_library(lib.clone());
        self.index_file(path, kind_hint, &lib, extra_tags)?;
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Ok(AssetId::from_bytes(&bytes))
    }

    /// Adds an asset that was decoded from a bundle or preset (full metadata).
    pub fn insert_external_asset(&mut self, meta: AssetMetadata) {
        self.insert(meta);
    }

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

    pub fn get_mut(&mut self, id: &AssetId) -> Option<&mut AssetMetadata> {
        self.by_id
            .get(id)
            .copied()
            .map(move |i| &mut self.assets[i])
    }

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

    // ---- libraries ---------------------------------------------------------

    pub fn libraries(&self) -> &[LibraryInfo] {
        &self.libraries
    }

    /// A library is enabled unless the user disabled it or it is disabled in
    /// its `enabled` field. Reads the current override from `user_meta` overlay.
    pub fn is_library_enabled(&self, id: &LibraryId) -> bool {
        self.library_enabled
            .get(id.as_str())
            .copied()
            .unwrap_or_else(|| {
                self.libraries
                    .iter()
                    .find(|l| &l.id == id)
                    .map(|l| l.enabled)
                    .unwrap_or(true)
            })
    }

    /// Enables/disables a library (persisted via [`Catalog::user_meta`]).
    pub fn set_library_enabled(&mut self, id: &LibraryId, enabled: bool) {
        self.library_enabled.insert(id.as_str().to_owned(), enabled);
        self.user.libraries.insert(id.as_str().to_owned(), enabled);
        if let Some(l) = self.libraries.iter_mut().find(|l| &l.id == id) {
            l.enabled = enabled;
        }
    }

    /// Removes a library and every asset it owns (used when a pack is removed).
    pub fn remove_library(&mut self, id: &LibraryId) {
        self.libraries.retain(|l| &l.id != id);
        self.assets.retain(|m| &m.library_id != id);
        self.library_enabled.remove(id.as_str());
        self.user.libraries.remove(id.as_str());
        self.reindex();
    }

    fn reindex(&mut self) {
        self.by_id.clear();
        for (j, m) in self.assets.iter().enumerate() {
            self.by_id.insert(m.id.clone(), j);
        }
    }

    // ---- user meta overlay ------------------------------------------------

    /// Replaces the user-opinion overlay and applies it to the assets.
    pub fn set_user_meta(&mut self, user: UserMeta) {
        self.user = user;
        self.apply_user_meta();
    }

    /// The current user-opinion overlay (persist with `user.save(path)`).
    pub fn user_meta(&self) -> &UserMeta {
        &self.user
    }

    pub fn user_meta_mut(&mut self) -> &mut UserMeta {
        &mut self.user
    }

    /// Copies favourite/tags/virtual-folder/last-used from the overlay onto the
    /// assets, and the library `enabled` flags.
    pub fn apply_user_meta(&mut self) {
        let snapshot: Vec<(String, crate::user_meta::AssetUserMeta)> = self
            .user
            .assets
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (id_str, m) in snapshot {
            if let Some(&i) = self.by_id.get(&AssetId::from_raw(id_str.clone())) {
                self.assets[i].favorite = m.favorite;
                self.assets[i].user_tags = m.user_tags;
                if let Some(vf) = &m.virtual_folder {
                    if !vf.is_empty() {
                        self.assets[i].virtual_folder = vf.clone();
                    }
                }
                self.assets[i].last_used_at = m.last_used_at;
            }
        }
        let libs: Vec<(String, bool)> = self
            .user
            .libraries
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for (k, v) in libs {
            self.library_enabled.insert(k, v);
        }
    }

    /// Toggles an asset's favourite in both the overlay and the asset.
    pub fn set_favorite(&mut self, id: &AssetId, on: bool) {
        self.user.asset_mut(id).favorite = on;
        if let Some(m) = self.get_mut(id) {
            m.favorite = on;
        }
    }

    /// Adds a user tag to an asset (dedup, case-insensitive).
    pub fn add_user_tag(&mut self, id: &AssetId, tag: impl Into<String>) {
        let tag = tag.into();
        {
            let entry = self.user.asset_mut(id);
            if !entry.user_tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                entry.user_tags.push(tag.clone());
            }
        }
        if let Some(m) = self.get_mut(id) {
            if !m.user_tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                m.user_tags.push(tag);
            }
        }
    }

    /// Removes a user tag from an asset.
    pub fn remove_user_tag(&mut self, id: &AssetId, tag: &str) {
        self.user
            .asset_mut(id)
            .user_tags
            .retain(|t| !t.eq_ignore_ascii_case(tag));
        if let Some(m) = self.get_mut(id) {
            m.user_tags.retain(|t| !t.eq_ignore_ascii_case(tag));
        }
    }

    /// Sets the asset's virtual folder (and persists the override).
    pub fn set_virtual_folder(&mut self, id: &AssetId, folder: impl Into<String>) {
        let folder = folder.into();
        self.user.asset_mut(id).virtual_folder = Some(folder.clone());
        if let Some(m) = self.get_mut(id) {
            m.virtual_folder = folder;
        }
    }

    /// Marks an asset used now (`last_used_at` = unix seconds), for "recent".
    pub fn mark_used(&mut self, id: &AssetId, now: u64) {
        self.user.asset_mut(id).last_used_at = Some(now);
        if let Some(m) = self.get_mut(id) {
            m.last_used_at = Some(now);
        }
    }

    // ---- querying ----------------------------------------------------------

    /// Lists assets of `kind` whose name/tags match `query`, optionally
    /// restricted to a `tag`. Never loads pixels. (Kept for the current UI.)
    pub fn search(&self, kind: AssetKind, query: &str, tag: Option<&str>) -> Vec<&AssetMetadata> {
        self.query(&AssetFilter {
            kind: Some(kind),
            tag,
            query,
            ..Default::default()
        })
    }

    /// Fully-filtered listing honouring every field of [`AssetFilter`].
    pub fn query(&self, filter: &AssetFilter<'_>) -> Vec<&AssetMetadata> {
        let mut out: Vec<&AssetMetadata> = self
            .assets
            .iter()
            .filter(|m| filter.kind.is_none_or(|k| m.kind == k))
            .filter(|m| filter.origin.is_none_or(|o| m.origin == o))
            .filter(|m| filter.library_id.is_none_or(|l| &m.library_id == l))
            .filter(|m| {
                filter
                    .virtual_folder
                    .is_none_or(|vf| m.virtual_folder.eq_ignore_ascii_case(vf))
            })
            .filter(|m| filter.favorite.is_none_or(|f| m.favorite == f))
            .filter(|m| filter.tag.is_none_or(|t| m.has_tag(t)))
            .filter(|m| m.matches(filter.query))
            .filter(|m| !filter.enabled_only || self.is_library_enabled(&m.library_id))
            .filter(|m| match filter.compatible_engine {
                // Only presets are subject to engine compatibility; every other
                // kind (tips/patterns/textures) passes untouched.
                Some(engine) if m.kind == AssetKind::BrushPreset => {
                    crate::kpp::paintop_matches_engine(m.paintop_id.as_deref(), engine)
                }
                _ => true,
            })
            .collect();
        if let Some(n) = filter.recent {
            out.sort_by_key(|m| std::cmp::Reverse(m.last_used_at));
            out.retain(|m| m.last_used_at.is_some());
            out.truncate(n);
        }
        out
    }

    /// Distinct tags (default + user) for a kind, sorted — the UI's chips.
    pub fn tags(&self, kind: AssetKind) -> Vec<String> {
        let mut set: Vec<String> = self
            .assets
            .iter()
            .filter(|m| m.kind == kind)
            .flat_map(|m| m.tags())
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

fn folder_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("external")
        .to_owned()
}

/// The label for an external scan root's library: distinguishes a Krita app
/// bundle (`"Krita App: brushes"`), a per-user Krita profile
/// (`"Krita User: brushes"`) and anything else (`"External: <folder>"`), so the
/// Libraries column does not show several identical "External: brushes" rows.
fn krita_library_name(path: &Path) -> String {
    let s = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let folder = folder_name(path);
    let is_app = s.contains(".app")
        || s.contains("/applications/krita")
        || s.contains("/usr/share/krita")
        || s.contains("/usr/local/share/krita");
    let is_user = s.contains("application support/krita")
        || s.contains(".local/share/krita")
        || (s.contains("/applications/") && !s.contains(".app"));
    if is_app {
        format!("Krita App: {folder}")
    } else if is_user {
        format!("Krita User: {folder}")
    } else {
        format!("External: {folder}")
    }
}

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

/// Lowercased names under which an asset can be looked up: its stem and its
/// full file name. Used for content-collision aliases.
fn alias_keys(name: &str, source: &Path) -> Vec<String> {
    let mut v = Vec::new();
    let stem = name.to_ascii_lowercase();
    if !stem.is_empty() {
        v.push(stem);
    }
    if let Some(fname) = source.file_name().and_then(|s| s.to_str()) {
        let fname = fname.to_ascii_lowercase();
        if !fname.is_empty() && fname != v.first().map(|s| s.as_str()).unwrap_or("") {
            v.push(fname);
        }
    }
    v
}

fn matches_ext(path: &Path, kind: AssetKind) -> bool {
    ext_lower(path).is_some_and(|e| kind.accepts_ext(&e))
}

/// Decides the kind for a file found while walking an external root. Only a
/// path whose relative components (from `root`) name a known Krita resource
/// folder yields a kind; icon/screenshot/preview folders and `paintoppresets/`
/// never yield a bitmap asset (only `.kpp` presets are indexed, earlier in
/// [`Catalog::scan_external`]). Returns `None` for a file in an unknown folder.
fn kind_for_external(path: &Path, root: &Path, format: AssetFormat) -> Option<AssetKind> {
    // Directory components of the path relative to the scan root, plus the
    // root's own folder name (a Krita root *is* `brushes/`, `patterns/` or
    // `paintoppresets/`, so a file directly inside it has no such relative
    // component). The **file name** is deliberately excluded: a valid tip or
    // texture named e.g. `icon_star.png` or `preview_grain.png` must not be
    // discarded because its name contains a reserved word — only *directories*
    // named icon/preview/preset exclude a file.
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut dirs: Vec<String> = Vec::new();
    if let Some(name) = root.file_name().and_then(|s| s.to_str()) {
        dirs.push(name.to_ascii_lowercase());
    }
    let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
    dirs.extend(
        rel_parent
            .components()
            .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_ascii_lowercase())),
    );
    // Anything under an icon/preview tree is never an asset.
    if dirs
        .iter()
        .any(|c| c.contains("icon") || c.contains("screenshot") || c.contains("preview"))
    {
        return None;
    }
    // `paintoppresets/` (and `presets/`) hold presets; a loose `.png` there is a
    // preset thumbnail, not a tip or pattern. Only `.kpp` (already handled) is
    // an asset, so nothing here is classified.
    if dirs
        .iter()
        .any(|c| c.contains("paintoppreset") || c.contains("presets"))
    {
        return None;
    }
    let has = |needles: &[&str]| dirs.iter().any(|c| needles.iter().any(|n| c.contains(n)));
    if has(&["pattern"]) {
        return Some(AssetKind::Pattern);
    }
    if has(&["texture", "paper"]) {
        return Some(AssetKind::PaperTexture);
    }
    if has(&["tone"]) {
        return Some(AssetKind::Tone);
    }
    if has(&["brush", "tip"]) {
        return Some(AssetKind::BrushTip);
    }
    // No known folder matched: fall back to the extension only for archival
    // brush/pattern formats; a bare `.png` is not assumed to be a tip.
    match format {
        AssetFormat::Gbr | AssetFormat::Gih => Some(AssetKind::BrushTip),
        AssetFormat::Pat => Some(AssetKind::Pattern),
        // `.svg` in a known brushes folder is a tip (handled above); a bare one
        // is not assumed.
        AssetFormat::Png | AssetFormat::Svg | AssetFormat::Jpeg => None,
    }
}

/// Files and sub-folders of one directory, plus the stems (lowercased) of the
/// `.myb` MyPaint brush definitions it holds, so a paired `*_prev.png` preview
/// can be recognised regardless of listing order.
struct DirEntry {
    dirs: Vec<PathBuf>,
    files: Vec<PathBuf>,
    myb_stems: Vec<String>,
}

impl DirEntry {
    fn read(dir: &Path) -> Self {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for path in entries.flatten().map(|e| e.path()) {
                if path.is_dir() {
                    dirs.push(path);
                } else if path.is_file() {
                    files.push(path);
                }
            }
        }
        dirs.sort();
        files.sort();
        let myb_stems = files
            .iter()
            .filter(|p| ext_lower(p).as_deref() == Some("myb"))
            .filter_map(|p| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
            })
            .collect();
        DirEntry {
            dirs,
            files,
            myb_stems,
        }
    }
}

/// The lowercased file name of `path` (empty when it is not valid UTF-8).
fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Krita MyPaint preset previews / thumbnails: `*_prev.png`, `*_preview.png`,
/// and the fixed `preview.png` / `icon.png` names.
fn is_preset_preview(name_lower: &str) -> bool {
    // Only the Krita MyPaint preview siblings. A bare `icon.png`/`preview.png`
    // is NOT blanket-skipped: a valid tip named `icon.png` in `brushes/` must
    // survive (reserved *folder* names are handled by `kind_for_external`).
    name_lower.ends_with("_prev.png") || name_lower.ends_with("_preview.png")
}

/// Whether `name_lower` (a `.png`) is the preview of a MyPaint brush: either its
/// stem ends in `_prev` (Krita's `pencil_prev.png` beside `pencil.myb`) with a
/// matching `.myb` in the same folder, or the same stem as a `.myb` sidecar.
fn paired_with_myb(name_lower: &str, myb_stems: &[String]) -> bool {
    let Some(stem) = name_lower.strip_suffix(".png") else {
        return false;
    };
    let base = stem.strip_suffix("_prev").unwrap_or(stem);
    myb_stems.iter().any(|m| m == base || m == stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            p.push(format!("crita_catalog_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Writes a tiny 8-bit grayscale PNG (only header dims are read by the scan).
    fn write_png(path: &Path, side: u32) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), side, side);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![0x80u8; (side * side) as usize])
            .unwrap();
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn scan(dir: &Path) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.scan_external(&ScanRoot {
            path: dir.to_path_buf(),
            tag: "krita".into(),
        });
        catalog
    }

    fn names_of(catalog: &Catalog, kind: AssetKind) -> Vec<String> {
        catalog
            .assets()
            .iter()
            .filter(|a| a.kind == kind)
            .map(|a| a.name.clone())
            .collect()
    }

    #[test]
    fn presets_folder_indexes_only_kpp_not_myb_previews() {
        let dir = TempDir::new("presets");
        let presets = dir.path().join("paintoppresets");
        write_file(&presets.join("preset.kpp"), b"\x89PNG fake kpp");
        write_file(&presets.join("pencil.myb"), b"myb");
        write_png(&presets.join("pencil_prev.png"), 4);

        let catalog = scan(dir.path());
        assert_eq!(
            names_of(&catalog, AssetKind::BrushPreset),
            vec!["preset".to_owned()],
            "só o .kpp é preset: {:?}",
            catalog.assets()
        );
        assert!(
            names_of(&catalog, AssetKind::BrushTip).is_empty(),
            "pencil_prev.png não é BrushTip"
        );
        assert!(
            names_of(&catalog, AssetKind::Pattern).is_empty(),
            "pencil_prev.png não é Pattern"
        );
        assert_eq!(catalog.len(), 1);
    }

    #[test]
    fn brushes_folder_skips_prev_png_and_keeps_real_tips() {
        let dir = TempDir::new("brushes");
        let brushes = dir.path().join("brushes");
        write_png(
            &brushes
                .join("deevad")
                .join("c)_Pencil_1_Sketch_(mypaint)_prev.png"),
            8,
        );
        write_file(
            &brushes.join("real_tip.gbr"),
            &crate::format::tests::gbr_bytes(4, 4, 1, 25, &[90u8; 16]),
        );
        write_png(&brushes.join("sub").join("stamp.png"), 4);

        let catalog = scan(dir.path());
        let mut tips = names_of(&catalog, AssetKind::BrushTip);
        tips.sort();
        assert_eq!(tips, vec!["real_tip".to_owned(), "stamp".to_owned()]);
        assert!(
            !catalog
                .assets()
                .iter()
                .any(|a| a.name.to_ascii_lowercase().contains("_prev")),
            "preview MyPaint ignorado: {:?}",
            catalog.assets()
        );
    }

    /// A `.kpp` PNG carrying a preset text chunk with the given `paintopid`.
    fn write_kpp(path: &Path, paintopid: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let xml = format!("<Preset name=\"P\" paintopid=\"{paintopid}\"></Preset>");
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 8, 8);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.add_text_chunk("preset".to_string(), xml).unwrap();
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[128u8; 64]).unwrap();
    }

    #[test]
    fn index_file_fills_paintop_id_for_kpp_only() {
        let dir = TempDir::new("paintop");
        let presets = dir.path().join("paintoppresets");
        write_kpp(&presets.join("preset.kpp"), "deformbrush");
        write_png(&dir.path().join("patterns").join("paper.png"), 4);
        let catalog = scan(dir.path());
        let kpp = catalog
            .assets()
            .iter()
            .find(|a| a.kind == AssetKind::BrushPreset)
            .expect("preset indexado");
        assert_eq!(kpp.paintop_id.as_deref(), Some("deformbrush"));
        let pat = catalog
            .assets()
            .iter()
            .find(|a| a.kind == AssetKind::Pattern)
            .expect("pattern indexado");
        assert_eq!(pat.paintop_id, None, "não-preset sem paintop_id");
    }

    #[test]
    fn compatible_engine_filter_hides_other_engine_presets_only() {
        let dir = TempDir::new("compat");
        std::fs::create_dir_all(dir.path().join("paintoppresets")).unwrap();
        std::fs::create_dir_all(dir.path().join("patterns")).unwrap();
        write_kpp(
            &dir.path().join("paintoppresets").join("pixel.kpp"),
            "paintbrush",
        );
        write_kpp(
            &dir.path().join("paintoppresets").join("deform.kpp"),
            "deformbrush",
        );
        write_kpp(
            &dir.path().join("paintoppresets").join("filter.kpp"),
            "filter",
        );
        write_kpp(
            &dir.path().join("paintoppresets").join("smudge.kpp"),
            "colorsmudge",
        );
        write_png(&dir.path().join("patterns").join("grain.png"), 4);
        write_png(&dir.path().join("brushes").join("tip.png"), 6);
        let catalog = scan(dir.path());

        // defaultbrush active → keep only the pixel preset; tips/patterns pass.
        let filtered = catalog.query(&AssetFilter {
            compatible_engine: Some("defaultbrush"),
            ..Default::default()
        });
        let presets: Vec<&str> = filtered
            .iter()
            .filter(|m| m.kind == AssetKind::BrushPreset)
            .map(|m| m.name.as_str())
            .collect();
        assert_eq!(presets, vec!["pixel"], "só o preset pixel: {presets:?}");
        assert!(
            filtered
                .iter()
                .any(|m| m.kind == AssetKind::Pattern && m.name == "grain"),
            "pattern não é filtrado pela engine"
        );
        assert!(
            filtered
                .iter()
                .any(|m| m.kind == AssetKind::BrushTip && m.name == "tip"),
            "tip não é filtrado pela engine"
        );
        // Without the filter every preset passes.
        let all = catalog.query(&AssetFilter::default());
        assert_eq!(
            all.iter()
                .filter(|m| m.kind == AssetKind::BrushPreset)
                .count(),
            4
        );
    }

    #[test]
    fn krita_library_name_distinguishes_app_user_and_external() {
        assert_eq!(
            krita_library_name(Path::new(
                "/Applications/krita.app/Contents/Resources/share/krita/brushes"
            )),
            "Krita App: brushes"
        );
        assert_eq!(
            krita_library_name(Path::new("/usr/share/krita/patterns")),
            "Krita App: patterns"
        );
        assert_eq!(
            krita_library_name(Path::new(
                "/Users/x/Library/Application Support/Krita/paintoppresets"
            )),
            "Krita User: paintoppresets"
        );
        assert_eq!(
            krita_library_name(Path::new("/Users/x/.local/share/krita/brushes")),
            "Krita User: brushes"
        );
        assert_eq!(
            krita_library_name(Path::new("/tmp/external/brushes")),
            "External: brushes"
        );
    }

    #[test]
    fn brushes_folder_png_name_with_reserved_word_is_kept() {
        // A file *name* containing `icon`/`preview` is still a valid tip; only
        // a reserved *directory* excludes it.
        let dir = TempDir::new("reserved_names");
        let brushes = dir.path().join("brushes");
        write_png(&brushes.join("icon_star.png"), 8);
        write_png(&brushes.join("preview_grain.png"), 6);
        // A real reserved folder is ignored.
        write_png(&brushes.join("icons").join("foo.png"), 5);

        let catalog = scan(dir.path());
        let mut tips = names_of(&catalog, AssetKind::BrushTip);
        tips.sort();
        assert_eq!(
            tips,
            vec!["icon_star".to_owned(), "preview_grain".to_owned()],
            "nomes reservados válidos; pasta icons/ ignorada: {:?}",
            catalog.assets()
        );
        assert!(
            !catalog.assets().iter().any(|a| a.name == "foo"),
            "brushes/icons/foo.png ignorado"
        );
    }

    #[test]
    fn patterns_folder_png_is_pattern_not_brushtip() {
        let dir = TempDir::new("patterns");
        write_png(
            &dir.path().join("patterns").join("fabric").join("linen.png"),
            4,
        );

        let catalog = scan(dir.path());
        assert_eq!(
            names_of(&catalog, AssetKind::Pattern),
            vec!["linen".to_owned()],
            "{:?}",
            catalog.assets()
        );
        assert!(names_of(&catalog, AssetKind::BrushTip).is_empty());
    }

    #[test]
    fn unknown_folder_png_is_not_assumed_a_tip() {
        let dir = TempDir::new("unknown");
        write_png(&dir.path().join("misc").join("stray.png"), 4);
        write_file(
            &dir.path().join("misc").join("loose.gbr"),
            &crate::format::tests::gbr_bytes(4, 4, 1, 25, &[90u8; 16]),
        );
        // A preview-looking PNG beside a .myb in an unknown folder is ignored too.
        write_png(&dir.path().join("misc").join("scrawl.png"), 4);
        write_file(&dir.path().join("misc").join("scrawl.myb"), b"myb");

        let catalog = scan(dir.path());
        assert!(
            !catalog.assets().iter().any(|a| a.name == "stray"),
            "png solto não vira BrushTip"
        );
        assert!(
            !catalog.assets().iter().any(|a| a.name == "scrawl"),
            "png pareado com .myb ignorado"
        );
        assert!(
            names_of(&catalog, AssetKind::BrushTip).contains(&"loose".to_owned()),
            ".gbr em pasta desconhecida ainda é tip"
        );
    }

    #[test]
    fn scan_imports_bundle_files_in_root() {
        // A real Krita root keeps tips inside `*.bundle` zips; `Catalog::scan`
        // must import them so a preset's tip resolves by name.
        use std::io::Write;
        let dir = TempDir::new("bundle_scan");
        let mut zipbytes = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zipbytes));
            let opts: zip::write::FileOptions = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("meta.xml", opts).unwrap();
            w.write_all(b"<meta><name>Books Pack</name></meta>")
                .unwrap();
            w.start_file("brushes/books.gih", opts).unwrap();
            w.write_all(&format::tests::gih_bytes(
                "books",
                &[format::tests::gbr_bytes(4, 8, 1, 10, &[0u8; 32])],
            ))
            .unwrap();
            w.finish().unwrap();
        }
        let bundle_path = dir.path().join("Books.bundle");
        std::fs::write(&bundle_path, &zipbytes).unwrap();

        // Scan #1 with an explicit Crita data dir: imported + extracted into
        // `data/packs/<slug>` (NOT into the scanned root).
        let data_root = TempDir::new("bundle_scan_data");
        let data = crate::DataDir::at(data_root.path().to_path_buf());
        let (cat1, _rep) = Catalog::scan_with_data(dir.path(), &data);
        let tips1: Vec<String> = cat1
            .assets()
            .iter()
            .filter(|m| m.kind.is_tip())
            .map(|m| m.name.clone())
            .collect();
        assert!(
            tips1.iter().any(|n| n == "books"),
            "tip 'books' imported from the bundle; tips={tips1:?}"
        );
        let slug = super::super::bundle::slug_for(&bundle_path);
        let extracted = data.pack_dir(&slug);
        assert!(
            extracted.is_dir(),
            "bundle extracted to <data>/packs/<slug>"
        );
        assert!(
            !dir.path().join(".crita-bundles").exists(),
            "no cache written inside the scanned (third-party) root"
        );

        // Scan #2 on the SAME root/data (zip still there, extraction cached):
        // must NOT re-extract and assets MUST still be present.
        let stamp = std::fs::metadata(&extracted)
            .and_then(|m| m.modified())
            .ok();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (cat2, _rep2) = Catalog::scan_with_data(dir.path(), &data);
        let tips2: Vec<String> = cat2
            .assets()
            .iter()
            .filter(|m| m.kind.is_tip())
            .map(|m| m.name.clone())
            .collect();
        assert!(
            tips2.iter().any(|n| n == "books"),
            "tip 'books' present on the second scan (cache-hit re-index); tips={tips2:?}"
        );
        assert_eq!(tips1, tips2, "same tip set on re-scan (no dupes, no loss)");
        let stamp2 = std::fs::metadata(&extracted)
            .and_then(|m| m.modified())
            .ok();
        assert_eq!(
            stamp, stamp2,
            "cached extraction was NOT re-extracted on scan #2"
        );

        // Stale bundle: replacing the file (new len) re-imports it.
        let mut zip2 = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip2));
            let opts: zip::write::FileOptions = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("meta.xml", opts).unwrap();
            w.write_all(b"<meta><name>Books Pack</name></meta>")
                .unwrap();
            w.start_file("brushes/books2.gih", opts).unwrap();
            w.write_all(&format::tests::gih_bytes(
                "books2",
                &[format::tests::gbr_bytes(4, 8, 1, 10, &[0u8; 32])],
            ))
            .unwrap();
            w.finish().unwrap();
        }
        std::fs::write(&bundle_path, &zip2).unwrap();
        let (cat3, _) = Catalog::scan_with_data(dir.path(), &data);
        assert!(
            cat3.assets()
                .iter()
                .any(|m| m.kind.is_tip() && m.name == "books2"),
            "replaced bundle (new len) was re-imported"
        );
    }
}
