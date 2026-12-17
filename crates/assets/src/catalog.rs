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
        (catalog, report)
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
            format!("External: {}", folder_name(&root.path)),
            LibraryKind::ExternalFolder,
            root.path.clone(),
        );
        self.add_library(lib.clone());
        let mut report = ScanReport::default();
        // Recurse into known Krita resource folders (brushes/, patterns/,
        // paintoppresets/ may nest sub-folders), ignoring administrative/icon
        // trees and hidden/xml/txt/preview files.
        let mut stack = vec![root.path.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            children.sort();
            for path in children {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if path.is_dir() {
                    // Skip admin/icon/preview sub-trees.
                    if name.starts_with('.')
                        || name == "meta-inf"
                        || name == "icons"
                        || name == "screenshots"
                        || name == "previews"
                        || name == "preview"
                    {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if !path.is_file() {
                    continue;
                }
                if name.starts_with('.')
                    || name.ends_with(".xml")
                    || name.ends_with(".txt")
                    || matches!(name.as_str(), "preview.png" | "icon.png" | "mimetype")
                {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                // A `.kpp` preset is a PNG container; index it as a preset.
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
                let Some(format) = AssetFormat::from_extension(&path) else {
                    continue;
                };
                // Older dedupe: an already-indexed path is re-inserted (harmless).
                let kind = kind_for_external(&path, format);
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

    /// Adds a pre-built metadata entry. A duplicate id replaces the existing one.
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
        kind_hint: Option<AssetKind>,
        lib: &LibraryInfo,
        extra_tags: &[String],
    ) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let id = AssetId::from_bytes(&bytes);
        let name = stem(path);
        // A `.kpp` is a PNG container, so it indexes via the PNG header reader
        // (only the dims are read here; the preset XML is parsed on apply).
        let is_kpp = ext_lower(path).as_deref() == Some("kpp");
        let format = if is_kpp {
            AssetFormat::Png
        } else {
            AssetFormat::from_extension(path).ok_or_else(|| "unknown format".to_string())?
        };
        let kind = kind_hint.unwrap_or_else(|| {
            if is_kpp {
                AssetKind::BrushPreset
            } else {
                AssetKind::for_format(format)
            }
        });
        let (width, height, spacing_raw) = if kind.is_bitmap() {
            format::read_dimensions(path, &bytes).map_err(|e| e.to_string())?
        } else if format == AssetFormat::Png {
            // `.kpp` (PNG container): header dims only, no XML parse.
            format::read_dimensions(path, &bytes).unwrap_or((0, 0, 1.0))
        } else {
            (0, 0, 1.0)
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

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

fn matches_ext(path: &Path, kind: AssetKind) -> bool {
    ext_lower(path).is_some_and(|e| kind.accepts_ext(&e))
}

/// Decides the kind for a file in a flat external folder: the folder name wins
/// if it names a known kind, else the format decides.
fn kind_for_external(path: &Path, format: AssetFormat) -> AssetKind {
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    if let Some(folder) = parent {
        // Never treat an icon/preset/screenshot folder as a brush/pattern.
        if folder.contains("icon") || folder.contains("preset") || folder.contains("screenshot") {
            return AssetKind::for_format(format);
        }
        if folder.contains("paintoppreset") || folder.contains("presets") {
            return AssetKind::BrushPreset;
        }
        if folder.contains("pattern") {
            return AssetKind::Pattern;
        }
        if folder.contains("texture") || folder.contains("paper") {
            return AssetKind::PaperTexture;
        }
        if folder.contains("pattern") {
            return AssetKind::Pattern;
        }
        if folder.contains("brush") || folder.contains("tip") {
            return AssetKind::BrushTip;
        }
        if folder.contains("tone") {
            return AssetKind::Tone;
        }
    }
    AssetKind::for_format(format)
}
