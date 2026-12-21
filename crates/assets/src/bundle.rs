//! Krita `.bundle` importer.
//!
//! A `.bundle` is a ZIP with `meta.xml` (name/author/description),
//! `META-INF/manifest.xml` (per-file type + tags), an optional `preview.png`,
//! and resource subfolders (`brushes/`, `patterns/`, `paintoppresets/`,
//! `gradients/`, `palettes/`).
//!
//! Import extracts the pack to `<data>/packs/<slug>/` (never trusting entry
//! names: Zip Slip is rejected), registers a [`LibraryKind::Bundle`] library and
//! indexes its bitmaps. The importer is pure I/O + parsing (no GUI), so it runs
//! on a worker thread and is headless-testable.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::catalog::{Catalog, ScanReport};
use crate::library::{LibraryId, LibraryInfo, LibraryKind};
use crate::{paths::DataDir, AssetId, AssetKind, AssetMetadata, AssetOrigin};

/// Upper bound on total uncompressed bytes extracted from one bundle (guards
/// against a zip bomb). 512 MiB.
pub const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
/// Upper bound on entry count.
pub const MAX_BUNDLE_ENTRIES: usize = 20_000;

/// Why a bundle could not be imported. Never panics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    Io(String),
    /// Not a readable ZIP.
    BadZip(String),
    /// An entry name tried to escape the target folder (`..`, absolute, drive).
    ZipSlip(String),
    /// The bundle declared more bytes/entries than the caps allow.
    TooLarge,
    /// `meta.xml`/manifest missing or malformed.
    BadMeta(String),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BundleError::Io(e) => write!(f, "io error: {e}"),
            BundleError::BadZip(e) => write!(f, "bad zip: {e}"),
            BundleError::ZipSlip(p) => write!(f, "unsafe entry path: {p}"),
            BundleError::TooLarge => write!(f, "bundle exceeds size/entry limits"),
            BundleError::BadMeta(e) => write!(f, "bad bundle meta: {e}"),
        }
    }
}

impl std::error::Error for BundleError {}

/// What an import produced.
#[derive(Clone, Debug, PartialEq)]
pub struct BundleImport {
    pub library: LibraryInfo,
    /// The slugged folder name under `packs/`.
    pub slug: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub assets: usize,
    pub scan: ScanReport,
}

/// Imports a `.bundle` file into `<data>/packs/<slug>/`, registers its library
/// in `catalog`, and indexes its resources. Refuse files failing the safety
/// checks (Zip Slip, oversize, corrupt).
pub fn import_bundle(
    data: &DataDir,
    catalog: &mut Catalog,
    bundle_path: &Path,
) -> Result<BundleImport, BundleError> {
    let bytes = std::fs::read(bundle_path).map_err(|e| BundleError::Io(e.to_string()))?;
    let slug = slug_for(bundle_path);
    let dest = data.pack_dir(&slug);
    import_bundle_bytes(catalog, &bytes, &dest, &slug)
}

/// Same as [`import_bundle`] but from in-memory bytes, extracting to `dest`.
pub fn import_bundle_bytes(
    catalog: &mut Catalog,
    bytes: &[u8],
    dest: &Path,
    slug: &str,
) -> Result<BundleImport, BundleError> {
    let cursor = std::io::Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(cursor).map_err(|e| BundleError::BadZip(e.to_string()))?;
    if zip.len() > MAX_BUNDLE_ENTRIES {
        return Err(BundleError::TooLarge);
    }
    // Extract safely to a temp dir first, then swap in (atomic-ish install).
    let tmp = dest.with_extension("extracting");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| BundleError::Io(e.to_string()))?;

    let mut total: u64 = 0;
    let mut meta_xml = None;
    let mut manifest_xml = None;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| BundleError::BadZip(e.to_string()))?;
        let name = entry.name().to_owned();
        let out_path = safe_join(&tmp, &name)?;
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| BundleError::Io(e.to_string()))?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| BundleError::Io(e.to_string()))?;
        }
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| BundleError::Io(e.to_string()))?;
        total += buf.len() as u64;
        if total > MAX_BUNDLE_BYTES {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(BundleError::TooLarge);
        }
        std::fs::write(&out_path, &buf).map_err(|e| BundleError::Io(e.to_string()))?;
        match name.as_str() {
            "meta.xml" => meta_xml = Some(buf),
            "META-INF/manifest.xml" => manifest_xml = Some(buf),
            _ => {}
        }
    }
    // Swap the extracted tree into place.
    let _ = std::fs::remove_dir_all(dest);
    std::fs::rename(&tmp, dest).map_err(|e| BundleError::Io(e.to_string()))?;

    let meta = parse_meta(meta_xml.as_deref()).unwrap_or_default();
    let name = if meta.name.is_empty() {
        slug.to_owned()
    } else {
        meta.name.clone()
    };
    let manifest = parse_manifest(manifest_xml.as_deref());

    let lib = LibraryInfo {
        id: LibraryId::derived(LibraryKind::Bundle, dest),
        name: name.clone(),
        kind: LibraryKind::Bundle,
        root_path: dest.to_path_buf(),
        author: meta.author.clone(),
        description: meta.description.clone(),
        enabled: true,
    };
    catalog.add_library(lib.clone());

    // Index the bundle's top-level resource folders by walking the extracted
    // tree; kind is inferred from the folder name.
    let scan = index_bundle_tree(catalog, &lib, dest, &manifest);
    let assets = scan.added;
    Ok(BundleImport {
        library: lib,
        slug: slug.to_owned(),
        name,
        author: meta.author,
        description: meta.description,
        assets,
        scan,
    })
}

/// Re-indexes an **already-extracted** bundle folder (`<data>/packs/<slug>/`),
/// reading its `meta.xml` + `META-INF/manifest.xml` from `dir` itself. Used at
/// startup to rebuild the catalog from installed packs without re-extracting.
/// Registers the library (idempotent) and returns its [`LibraryInfo`].
pub fn index_installed_bundle(catalog: &mut Catalog, dir: &Path) -> Option<LibraryInfo> {
    if !dir.is_dir() {
        return None;
    }
    let meta = std::fs::read(dir.join("meta.xml"))
        .ok()
        .and_then(|b| parse_meta(Some(&b)))
        .unwrap_or_default();
    let manifest = std::fs::read(dir.join("META-INF").join("manifest.xml"))
        .ok()
        .map(|b| parse_manifest(Some(&b)))
        .unwrap_or_default();
    let name = if meta.name.is_empty() {
        dir.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("pack")
            .to_owned()
    } else {
        meta.name.clone()
    };
    let lib = LibraryInfo {
        id: LibraryId::derived(LibraryKind::Bundle, dir),
        name,
        kind: LibraryKind::Bundle,
        root_path: dir.to_path_buf(),
        author: meta.author,
        description: meta.description,
        enabled: true,
    };
    catalog.add_library(lib.clone());
    index_bundle_tree(catalog, &lib, dir, &manifest);
    Some(lib)
}

/// The `(len, mtime_secs)` fingerprint of a file, used to detect a replaced
/// bundle at the same path. `None` when the file can't be stat'd.
pub fn bundle_fingerprint(path: &Path) -> Option<(u64, u64)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((md.len(), mtime))
}

/// Imports `bundles` into `data/packs/` **once**, using a stamp file
/// (`<data>/bundle_stamp_path`) of `path|len|mtime_secs` lines so that an
/// unchanged bundle is skipped (idempotent across launches), a bundle replaced
/// at the same path (new len/mtime) is re-imported, and a legacy bare-`path`
/// stamp line is treated as already imported.
/// This is the SINGLE bundle-import/caching path, shared by `BrushAssets`'
/// Krita-profile bootstrap and `Catalog::scan`'s root scan.
///
/// Returns the number of bundles imported this call. Errors per bundle are
/// collected (never fatal) in the returned `Vec<(PathBuf, String)>`. Does NOT
/// touch third-party folders: extraction always targets `data`'s own `packs/`.
pub fn import_bundles_cached(
    data: &DataDir,
    catalog: &mut Catalog,
    bundles: &[PathBuf],
    stamp_path: &Path,
) -> (usize, Vec<(PathBuf, String)>) {
    let mut imported: std::collections::HashMap<String, Option<(u64, u64)>> =
        std::collections::HashMap::new();
    for line in std::fs::read_to_string(stamp_path)
        .unwrap_or_default()
        .lines()
    {
        let mut parts = line.rsplitn(3, '|');
        let mtime = parts.next().and_then(|s| s.parse::<u64>().ok());
        let len = parts.next().and_then(|s| s.parse::<u64>().ok());
        let path = parts.next().unwrap_or(line).to_owned();
        imported.insert(
            path,
            match (len, mtime) {
                (Some(l), Some(m)) => Some((l, m)),
                _ => None,
            },
        );
    }

    let mut count = 0usize;
    let mut errors = Vec::new();
    let mut now: Vec<String> = Vec::new();
    let mut changed = false;
    // Deterministic order so the stamp is stable.
    let mut sorted: Vec<PathBuf> = bundles.to_vec();
    sorted.sort();
    for bundle in &sorted {
        let key = bundle.to_string_lossy().to_string();
        let current = bundle_fingerprint(bundle);
        let unchanged = match (imported.get(&key), current) {
            (Some(Some(prev)), Some(cur)) => *prev == cur,
            (Some(None), _) => true, // legacy bare-path stamp line
            _ => false,
        };
        if unchanged {
            if let Some(m) = current {
                now.push(format!("{key}|{}|{}", m.0, m.1));
            } else {
                now.push(key);
            }
            continue;
        }
        match import_bundle(data, catalog, bundle) {
            Ok(_) => {
                match current {
                    Some((l, m)) => now.push(format!("{key}|{l}|{m}")),
                    None => now.push(key),
                }
                count += 1;
                changed = true;
            }
            Err(e) => errors.push((bundle.clone(), e.to_string())),
        }
    }
    if changed {
        now.sort();
        let _ = std::fs::write(stamp_path, now.join("\n"));
    }
    (count, errors)
}

/// Removes an installed pack: deletes `<data>/packs/<slug>/` and its library.
pub fn remove_bundle(data: &DataDir, catalog: &mut Catalog, slug: &str) -> std::io::Result<()> {
    let dir = data.pack_dir(slug);
    let lib_id = LibraryId::derived(LibraryKind::Bundle, &dir);
    catalog.remove_library(&lib_id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

#[derive(Default)]
struct BundleMeta {
    name: String,
    author: String,
    description: String,
}

fn parse_meta(xml: Option<&[u8]>) -> Option<BundleMeta> {
    let xml = xml?;
    let text = std::str::from_utf8(xml).ok()?;
    let doc = roxmltree::Document::parse(text).ok()?;
    let mut meta = BundleMeta::default();
    for node in doc.descendants() {
        let tag = node.tag_name().name();
        let val = node.text().map(|t| t.trim()).unwrap_or("");
        match tag {
            "name" if meta.name.is_empty() => meta.name = val.to_owned(),
            "author" if meta.author.is_empty() => meta.author = val.to_owned(),
            "description" if meta.description.is_empty() => meta.description = val.to_owned(),
            _ => {}
        }
    }
    Some(meta)
}

/// Per-file tags from `manifest.xml` (Krita: `<file-entry file-type="brush"><meta:tag>…`).
fn parse_manifest(xml: Option<&[u8]>) -> std::collections::HashMap<String, Vec<String>> {
    let mut map = std::collections::HashMap::new();
    let Some(xml) = xml else {
        return map;
    };
    let Ok(text) = std::str::from_utf8(xml) else {
        return map;
    };
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return map;
    };
    for node in doc.descendants() {
        if node.tag_name().name() != "file-entry" {
            continue;
        }
        // Accept both `full-path` and the namespaced `manifest:full-path`
        // (roxmltree's `a.name()` returns the local name, so match on that).
        let Some(full) = node
            .attributes()
            .find(|a| a.name() == "full-path")
            .map(|a| a.value())
        else {
            continue;
        };
        let mut tags = Vec::new();
        for child in node.descendants() {
            if matches!(child.tag_name().name(), "tag" | "resource-type") {
                if let Some(t) = child.text() {
                    tags.push(t.trim().to_owned());
                }
            }
        }
        map.insert(full.to_owned(), tags);
    }
    map
}

/// Walks an extracted bundle and indexes assets, inferring the kind from the
/// folder name and merging any manifest tags.
fn index_bundle_tree(
    catalog: &mut Catalog,
    lib: &LibraryInfo,
    root: &Path,
    manifest: &std::collections::HashMap<String, Vec<String>>,
) -> ScanReport {
    let mut report = ScanReport::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(ext) = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
            else {
                continue;
            };
            let Some(kind) = kind_for_bundle_path(&path, &ext) else {
                continue;
            };
            if kind != AssetKind::BrushTip && !kind.is_bitmap() && kind != AssetKind::BrushPreset {
                // Only index bitmap resources + presets; other kinds are
                // metadata-only for now.
                continue;
            }
            match index_bundle_file(catalog, lib, root, &path, kind, manifest) {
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

fn index_bundle_file(
    catalog: &mut Catalog,
    lib: &LibraryInfo,
    root: &Path,
    path: &Path,
    kind: AssetKind,
    manifest: &std::collections::HashMap<String, Vec<String>>,
) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let id = AssetId::from_bytes(&bytes);
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset")
        .to_owned();
    // A `.kpp` is a PNG container; index it via the PNG header reader.
    let is_kpp = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("kpp"))
        .unwrap_or(false);
    let format = if is_kpp {
        crate::format::AssetFormat::Png
    } else {
        crate::format::AssetFormat::from_extension(path)
            .ok_or_else(|| "unknown format".to_string())?
    };
    let dims = if kind.is_bitmap() || format == crate::format::AssetFormat::Png {
        crate::format::read_dimensions(path, &bytes).ok()
    } else {
        None
    };
    let (width, height) = dims.map(|(w, h, _)| (w, h)).unwrap_or((0, 0));
    // Preserve the GIMP brush's suggested spacing (BrushTip only), like
    // `Catalog::index_file`.
    let suggested_spacing = if kind == AssetKind::BrushTip {
        dims.map(|(_, _, s)| s).filter(|s| (*s - 1.0).abs() > 1e-6)
    } else {
        None
    };
    // A `.kpp` preset carries its target `paintopid` in the header chunk.
    let paintop_id = if is_kpp || kind == AssetKind::BrushPreset {
        crate::kpp::read_kpp_header(path, &bytes)
            .ok()
            .and_then(|h| h.paintop_id)
    } else {
        None
    };
    // Manifest tags for the file's path relative to the bundle root.
    let rel = path
        .strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let mut tags = vec![kind.folder().to_owned()];
    if let Some(mtags) = manifest.get(&rel) {
        for t in mtags {
            if !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                tags.push(t.clone());
            }
        }
    }
    for tok in name.split(['_', '-', ' ']).filter(|t| !t.is_empty()) {
        let tok = tok.to_ascii_lowercase();
        if !tags.iter().any(|x| x.eq_ignore_ascii_case(&tok)) {
            tags.push(tok);
        }
    }
    catalog.insert_external_asset(AssetMetadata {
        id,
        name,
        kind,
        format,
        width,
        height,
        suggested_spacing,
        library_id: lib.id.clone(),
        origin: AssetOrigin::Downloaded,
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

/// Maps a bundle file path's folder to an asset kind.
fn kind_for_bundle_path(path: &Path, ext: &str) -> Option<AssetKind> {
    // Administrative files at the bundle root are not assets.
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        let n = name.to_ascii_lowercase();
        if matches!(
            n.as_str(),
            "preview.png" | "meta.xml" | "mimetype" | "icon.png"
        ) {
            return None;
        }
        // Krita/MyPaint preset previews and thumbnails are never assets.
        if n.ends_with("_prev.png") || n.ends_with("_preview.png") {
            return None;
        } // Hidden/admin files.
        if n.starts_with('.') || n.ends_with(".xml") || n.ends_with(".txt") {
            return None;
        }
    }
    // A PNG paired with a `.myb` sidecar in the same folder is a MyPaint brush
    // preview (`pencil.mrb`/`.myb` next to `pencil_prev.png`), not a bitmap tip.
    if ext == "png" && png_is_myb_preview(path) {
        return None;
    }
    // Examine **every** path component inside the bundle (not just the direct
    // parent): a nested `brushes/sub/tip.png` is still a BrushTip.
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_ascii_lowercase()))
        .collect();
    if comps.iter().any(|c| c == "meta-inf") {
        return None;
    }
    // Icon/screenshot folders are never assets.
    if comps
        .iter()
        .any(|c| c == "icons" || c == "screenshots" || c == "previews" || c == "preview")
    {
        return None;
    }
    let has = |needles: &[&str]| comps.iter().any(|c| needles.iter().any(|n| c.contains(n)));
    // Only a `.kpp` is a brush preset. Any other file living in a
    // `paintoppresets/`/`presets/` folder (a loose `.png` thumbnail, etc.) is
    // not an asset.
    if ext == "kpp" {
        return Some(AssetKind::BrushPreset);
    }
    if has(&["paintoppreset", "presets"]) {
        return None;
    }
    if ext == "gbr" || ext == "gih" || has(&["brushes", "brush"]) {
        return Some(AssetKind::BrushTip);
    }
    if ext == "pat" || has(&["patterns", "pattern", "textures", "texture", "papers"]) {
        return Some(AssetKind::Pattern);
    }
    if has(&["gradients", "gradient"]) {
        return Some(AssetKind::Gradient);
    }
    if has(&["palettes", "palette"]) {
        return Some(AssetKind::Palette);
    }
    // No dangerous `ext == "png"` fallback: a stray PNG in an unknown folder
    // (misc/, icons/, screenshots/) is ignored, not assumed a pattern.
    None
}

/// Whether the `.png` at `path` pairs with a `.myb` in the same folder: either
/// its stem ends in `_prev` (`pencil_prev.png` beside `pencil.myb`) or its stem
/// matches a `.myb` sidecar (`pencil.png` beside `pencil.myb`).
fn png_is_myb_preview(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    let base = stem.strip_suffix("_prev").unwrap_or(stem);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let has_stem = |want: &str| {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries.flatten().any(|e| {
                    let p = e.path();
                    p.extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|x| x.eq_ignore_ascii_case("myb"))
                        && p.file_stem()
                            .and_then(|x| x.to_str())
                            .is_some_and(|x| x.eq_ignore_ascii_case(want))
                })
            })
            .unwrap_or(false)
    };
    has_stem(base) || has_stem(stem)
}

/// Joins `name` to `root`, refusing any path that escapes `root` (Zip Slip):
/// absolute paths, `..`, Windows drive prefixes and root components are errors.
fn safe_join(root: &Path, name: &str) -> Result<PathBuf, BundleError> {
    let rel = Path::new(name);
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(BundleError::ZipSlip(name.to_owned()));
            }
        }
    }
    // Reject an absolute path outright (belt-and-braces with the match above).
    if rel.is_absolute() {
        return Err(BundleError::ZipSlip(name.to_owned()));
    }
    Ok(root.join(rel))
}

/// A filesystem-safe slug from a bundle file name or folder.
pub fn slug_for(path: &Path) -> String {
    let raw = path.file_stem().and_then(|s| s.to_str()).unwrap_or("pack");
    let mut slug = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if (ch.is_ascii_whitespace() || matches!(ch, '-' | '_' | '.' | '(' | ')'))
            && !slug.ends_with('-')
            && !slug.is_empty()
        {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "pack".to_owned()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_bundle_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 2, 2);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[0u8; 4]).unwrap();
        }
        out
    }

    fn gbr_bytes() -> Vec<u8> {
        crate::format::tests::gbr_bytes(4, 4, 1, 25, &[90u8; 16])
    }
    fn pat_bytes() -> Vec<u8> {
        crate::format::tests::pat_bytes(2, 2, 1, &[7u8, 8, 9, 10])
    }

    /// Builds a ZIP in memory from `(name, bytes)` entries.
    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts: zip::write::FileOptions = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, data) in entries {
                w.start_file(*name, opts).unwrap();
                w.write_all(data).unwrap();
            }
            w.finish().unwrap();
        }
        buf
    }

    #[test]
    fn imports_valid_bundle_and_indexes_assets() {
        let dir = temp("valid");
        let meta = br#"<meta><name>Test Pack</name><author>Ada</author><description>demo</description></meta>"#;
        let manifest = br#"<manifest><file-entry full-path="brushes/ink.gbr"><tag>ink</tag></file-entry></manifest>"#;
        let zip = zip_of(&[
            ("meta.xml", meta),
            ("META-INF/manifest.xml", manifest),
            ("brushes/ink.gbr", &gbr_bytes()),
            ("patterns/paper.pat", &pat_bytes()),
            ("paintoppresets/x.kpp", b"\x89PNG fake"),
        ]);
        let dest = dir.join("packs").join("test-pack");
        let mut catalog = Catalog::default();
        let out = import_bundle_bytes(&mut catalog, &zip, &dest, "test-pack").unwrap();
        assert_eq!(out.name, "Test Pack");
        assert_eq!(out.author, "Ada");
        assert!(out.assets >= 2, "gbr + pat indexados: {}", out.assets);
        assert_eq!(catalog.libraries().len(), 1);
        assert!(dest.join("brushes/ink.gbr").is_file(), "extraído");
        // The gbr carries the manifest tag.
        let ink = catalog.assets().iter().find(|a| a.name == "ink").unwrap();
        assert!(ink.has_tag("ink"), "tag do manifest: {:?}", ink.tags());
        assert_eq!(ink.kind, AssetKind::BrushTip);
        assert_eq!(ink.origin, AssetOrigin::Downloaded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_zip_slip_entries() {
        let dir = temp("slip");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>x</name></meta>"),
            ("../../evil.gbr", &gbr_bytes()),
        ]);
        let dest = dir.join("packs").join("evil");
        let mut catalog = Catalog::default();
        let err = import_bundle_bytes(&mut catalog, &zip, &dest, "evil").unwrap_err();
        assert!(matches!(err, BundleError::ZipSlip(_)), "got {err:?}");
        assert!(!dir.join("evil.gbr").exists(), "nada escapou");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_corrupt_zip() {
        let dir = temp("corrupt");
        let dest = dir.join("packs").join("bad");
        let mut catalog = Catalog::default();
        let err = import_bundle_bytes(&mut catalog, b"not a zip at all", &dest, "bad").unwrap_err();
        assert!(matches!(err, BundleError::BadZip(_)), "got {err:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_bundle_deletes_pack_and_library() {
        let dir = temp("remove");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>R</name></meta>"),
            ("brushes/ink.gbr", &gbr_bytes()),
        ]);
        let dest = dir.join("packs").join("r");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "r").unwrap();
        assert_eq!(catalog.libraries().len(), 1);
        let data = DataDir::at(dir.clone());
        remove_bundle(&data, &mut catalog, "r").unwrap();
        assert!(catalog.libraries().is_empty());
        assert!(catalog.assets().is_empty());
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slug_is_filesystem_safe() {
        assert_eq!(slug_for(Path::new("My Pack 1.kpp")), "my-pack-1");
        assert_eq!(slug_for(Path::new("...")), "pack");
    }

    /// A `.kpp` PNG carrying a preset chunk with `paintopid`.
    fn kpp_with_paintop(paintopid: &str) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk(
                "preset".to_string(),
                format!("<Preset name=\"P\" paintopid=\"{paintopid}\"></Preset>"),
            )
            .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[128u8; 64]).unwrap();
        }
        out
    }

    #[test]
    fn bundle_preset_carries_paintop_id() {
        let dir = temp("bundle_paintop");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            (
                "paintoppresets/deform.kpp",
                &kpp_with_paintop("deformbrush"),
            ),
        ]);
        let dest = dir.join("packs").join("bp");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "bp").unwrap();
        let preset = catalog
            .assets()
            .iter()
            .find(|a| a.kind == AssetKind::BrushPreset)
            .expect("preset do bundle indexado");
        assert_eq!(preset.paintop_id.as_deref(), Some("deformbrush"));
    }

    #[test]
    fn preview_and_admin_files_are_not_indexed() {
        let dir = temp("admin");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            ("preview.png", &tiny_png()),
            ("mimetype", b"application/x-krita-resourcebundle"),
            ("META-INF/manifest.xml", b"<manifest/>"),
            ("brushes/ink.gbr", &gbr_bytes()),
        ]);
        let dest = dir.join("packs").join("p");
        let mut catalog = Catalog::default();
        let out = import_bundle_bytes(&mut catalog, &zip, &dest, "p").unwrap();
        assert_eq!(out.assets, 1, "só o .gbr é asset");
        // The preview.png was not indexed as a pattern.
        assert!(
            !catalog.assets().iter().any(|a| a.name == "preview"),
            "preview.png ignorado"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_namespaced_full_path_is_accepted() {
        let dir = temp("ns");
        let manifest = br#"<manifest xmlns:manifest="urn:x"><file-entry manifest:full-path="brushes/ink.gbr"><manifest:tag>blue</manifest:tag></file-entry></manifest>"#;
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            ("META-INF/manifest.xml", manifest),
            ("brushes/ink.gbr", &gbr_bytes()),
        ]);
        let dest = dir.join("packs").join("ns");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "ns").unwrap();
        let ink = catalog.assets().iter().find(|a| a.name == "ink").unwrap();
        assert!(
            ink.has_tag("blue"),
            "tag do manifest namespaced: {:?}",
            ink.tags()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gbr_suggested_spacing_is_preserved_in_bundle() {
        let dir = temp("spacing");
        // A .gbr with spacing 40% (0.4) inside the bundle.
        let gbr = crate::format::tests::gbr_bytes(4, 4, 1, 40, &[90u8; 16]);
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            ("brushes/tip.gbr", &gbr),
        ]);
        let dest = dir.join("packs").join("s");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "s").unwrap();
        let tip = catalog.assets().iter().find(|a| a.name == "tip").unwrap();
        assert_eq!(tip.kind, AssetKind::BrushTip);
        assert!(
            (tip.suggested_spacing.unwrap_or(0.0) - 0.4).abs() < 1e-5,
            "spacing preservado: {:?}",
            tip.suggested_spacing
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_installed_bundle_reindexes_krita_folders_and_kpp() {
        // Extract a bundle, then re-index it from disk (simulating restart) and
        // confirm the .gbr/.pat/.kpp + manifest tag reappear.
        let dir = temp("reindex");
        let manifest = br#"<manifest><file-entry full-path="brushes/ink.gbr"><tag>myink</tag></file-entry></manifest>"#;
        let mut kpp = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut kpp), 8, 8);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk(
                "preset".to_string(),
                "<Preset paintopid=\"paintbrush\" name=\"K\"/>".to_string(),
            )
            .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[90u8; 64]).unwrap();
        }
        let pat = crate::format::tests::pat_bytes(2, 2, 1, &[1u8, 2, 3, 4]);
        let zip = zip_of(&[
            (
                "meta.xml",
                b"<meta><name>P</name><author>Ada</author></meta>",
            ),
            ("META-INF/manifest.xml", manifest),
            ("brushes/ink.gbr", &gbr_bytes()),
            ("patterns/paper.pat", &pat),
            ("paintoppresets/k.kpp", &kpp),
        ]);
        let dest = dir.join("packs").join("rex");
        let mut cat = Catalog::default();
        import_bundle_bytes(&mut cat, &zip, &dest, "rex").unwrap();

        // Restart: fresh catalog, re-index the installed folder.
        let mut cat2 = Catalog::default();
        let lib = index_installed_bundle(&mut cat2, &dest).expect("reindexed");
        assert_eq!(lib.name, "P");
        assert_eq!(lib.author, "Ada");
        assert!(cat2
            .assets()
            .iter()
            .any(|a| a.name == "ink" && a.has_tag("myink")));
        assert!(cat2.assets().iter().any(|a| a.name == "paper"));
        assert!(
            cat2.assets()
                .iter()
                .any(|a| a.name == "k" && a.kind == AssetKind::BrushPreset),
            "kpp reindexado"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nested_brush_folder_is_brushtip_and_stray_png_is_ignored() {
        let dir = temp("classify");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            // Nested tip (buried in brushes/sub/) must be a BrushTip.
            ("brushes/sub/tip.png", &tiny_png()),
            // A stray png in an unknown folder must NOT become a Pattern.
            ("misc/screenshot.png", &tiny_png()),
        ]);
        let dest = dir.join("packs").join("c");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "c").unwrap();
        let tip = catalog.assets().iter().find(|a| a.name == "tip");
        assert!(tip.is_some(), "tip aninhado indexado");
        assert_eq!(tip.unwrap().kind, AssetKind::BrushTip);
        assert!(
            !catalog.assets().iter().any(|a| a.name == "screenshot"),
            "png solto em misc/ ignorado (não vira Pattern)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icon_and_preview_folders_are_ignored() {
        let dir = temp("icons");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            ("icons/deco.png", &tiny_png()),
            ("previews/p.png", &tiny_png()),
            ("brushes/tip.gbr", &gbr_bytes()),
        ]);
        let dest = dir.join("packs").join("i");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "i").unwrap();
        assert!(catalog.assets().iter().any(|a| a.name == "tip"));
        assert!(!catalog.assets().iter().any(|a| a.name == "deco"));
        assert!(!catalog.assets().iter().any(|a| a.name == "p"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paintoppresets_png_thumbnail_and_myb_preview_are_not_indexed() {
        let dir = temp("presets_preview");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            ("paintoppresets/preset.kpp", b"\x89PNG fake kpp"),
            ("paintoppresets/pencil.myb", b"myb"),
            ("paintoppresets/pencil_prev.png", &tiny_png()),
            // A loose PNG directly in a nested presets folder: not a tip/pattern.
            ("paintoppresets/thumbs/x.png", &tiny_png()),
        ]);
        let dest = dir.join("packs").join("pp");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "pp").unwrap();
        assert!(
            catalog
                .assets()
                .iter()
                .any(|a| a.name == "preset" && a.kind == AssetKind::BrushPreset),
            "o .kpp é indexado: {:?}",
            catalog.assets()
        );
        assert!(
            !catalog
                .assets()
                .iter()
                .any(|a| a.kind == AssetKind::BrushTip),
            "png de paintoppresets/ nunca é BrushTip: {:?}",
            catalog.assets()
        );
        assert!(
            !catalog
                .assets()
                .iter()
                .any(|a| a.name == "pencil" || a.name == "x"),
            "preview/png solto ignorado: {:?}",
            catalog.assets()
        );
    }

    #[test]
    fn brushes_preview_png_is_skipped_in_bundle() {
        let dir = temp("brush_prev");
        let zip = zip_of(&[
            ("meta.xml", b"<meta><name>P</name></meta>"),
            (
                "brushes/deevad/c)_Pencil_1_Sketch_(mypaint)_prev.png",
                &tiny_png(),
            ),
            ("brushes/real_tip.gbr", &gbr_bytes()),
            ("brushes/sub/stamp.png", &tiny_png()),
        ]);
        let dest = dir.join("packs").join("bp");
        let mut catalog = Catalog::default();
        import_bundle_bytes(&mut catalog, &zip, &dest, "bp").unwrap();
        let mut tips: Vec<String> = catalog
            .assets()
            .iter()
            .filter(|a| a.kind == AssetKind::BrushTip)
            .map(|a| a.name.clone())
            .collect();
        tips.sort();
        assert_eq!(tips, vec!["real_tip".to_owned(), "stamp".to_owned()]);
        assert!(
            !catalog
                .assets()
                .iter()
                .any(|a| a.name.to_ascii_lowercase().contains("_prev")),
            "*_prev.png ignorado: {:?}",
            catalog.assets()
        );
    }
}
