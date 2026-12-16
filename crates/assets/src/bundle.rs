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
        let Some(full) = node.attribute("full-path") else {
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
    let format = crate::format::AssetFormat::from_extension(path)
        .ok_or_else(|| "unknown format".to_string())?;
    let (width, height) = if kind.is_bitmap() {
        crate::format::read_dimensions(path, &bytes)
            .map(|(w, h, _)| (w, h))
            .unwrap_or((0, 0))
    } else if format == crate::format::AssetFormat::Png {
        crate::format::read_dimensions(path, &bytes)
            .map(|(w, h, _)| (w, h))
            .unwrap_or((0, 0))
    } else {
        (0, 0)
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
        suggested_spacing: None,
        library_id: lib.id.clone(),
        origin: AssetOrigin::Downloaded,
        virtual_folder: kind.virtual_folder().to_owned(),
        default_tags: tags,
        user_tags: Vec::new(),
        favorite: false,
        last_used_at: None,
        source: path.to_path_buf(),
    });
    Ok(())
}

/// Maps a bundle file path's folder to an asset kind.
fn kind_for_bundle_path(path: &Path, ext: &str) -> Option<AssetKind> {
    let folder = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "kpp" || folder.contains("paintoppreset") || folder.contains("presets") {
        return Some(AssetKind::BrushPreset);
    }
    if folder.contains("brush") || ext == "gbr" || ext == "gih" {
        return Some(AssetKind::BrushTip);
    }
    if folder.contains("pattern") || ext == "pat" {
        return Some(AssetKind::Pattern);
    }
    if folder.contains("gradient") {
        return Some(AssetKind::Gradient);
    }
    if folder.contains("palette") {
        return Some(AssetKind::Palette);
    }
    if ext == "png" {
        // A bare PNG in a bundle defaults to a texture.
        return Some(AssetKind::Pattern);
    }
    None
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
}
