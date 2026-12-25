//! Tip/texture resolution by name and content hash (MD5 cache). Extracted
//! from `mod.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use super::*;
use crita_brush_engine::BrushApplication;

/// Like [`resolve_tip`] but with an explicit `BrushApplication`.
/// Resolves a tip by name. `Ok((sampled, name))` on success; `Err(msg)` where
/// `msg` distinguishes "not found in catalog" from "found but failed to
/// decode" (the old `.ok()?` chain masked decode errors as not-found).
pub(super) fn resolve_tip_with_app(
    catalog: &mut Catalog,
    filename: &str,
    application: BrushApplication,
) -> Result<(crita_brush_engine::SampledTip, String), String> {
    let meta = find_asset_by_name(catalog, filename, |k| k.is_tip())
        .ok_or_else(|| "not found in catalog".to_owned())?;
    let name = meta.name.clone();
    let prepared = crate::prepare_tip(meta.id.clone(), meta.name.clone(), &meta.source)
        .map_err(|e| format!("found but failed to decode: {e:?}"))?;
    Some(prepared.to_sampled_tip(application))
        .map(|s| (s, name))
        .ok_or_else(|| "found but failed to prepare".to_owned())
}

/// Resolves a catalogued texture by CONTENT hash: `md5_b64` (Krita
/// `PatternMD5`, base64) or `md5_hex` (Krita `PatternMD5Sum`, hex). Computes
/// each candidate pattern's MD5 lazily on first miss. Returns the tile and a
/// short label (the matched asset name) for reporting.
/// Process-wide cache: `(path, len, mtime)` → md5 hex, so we do NOT rehash
/// every candidate .png/.pat on each preset apply (was O(all textures) per
/// import). mtime+len key invalidates when a file changes on disk.
pub(super) type Md5Cache = Mutex<HashMap<(PathBuf, u64, u64), String>>;

pub(super) fn md5_cache() -> &'static Md5Cache {
    static CACHE: OnceLock<Md5Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Hex MD5 of `path`, cached by `(path, len, mtime_secs)`.
pub(super) fn cached_file_md5(path: &Path) -> Option<String> {
    let md = std::fs::metadata(path).ok()?;
    let len = md.len();
    let mtime = md
        .modified()
        .ok()
        .and_then(|t: SystemTime| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = (path.to_path_buf(), len, mtime);
    if let Ok(cache) = md5_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Some(hit.clone());
        }
    }
    let bytes = std::fs::read(path).ok()?;
    let hex = crate::md5::md5_hex(&bytes);
    if let Ok(mut cache) = md5_cache().lock() {
        cache.insert(key, hex.clone());
    }
    Some(hex)
}

pub(super) fn resolve_texture_by_md5(
    catalog: &mut Catalog,
    md5_b64: Option<&str>,
    md5_hex: Option<&str>,
) -> Option<(crita_brush_engine::GrayTile, String)> {
    let target = md5_hex
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .or_else(|| md5_b64.and_then(base64_to_hex))?;
    // `resolve_texture` only accepts `is_texture()`, so only consider textures.
    let candidates: Vec<(String, std::path::PathBuf)> = catalog
        .assets()
        .iter()
        .filter(|m| m.kind.is_texture())
        .filter(|m| {
            m.source
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| {
                    matches!(
                        e.to_ascii_lowercase().as_str(),
                        "png" | "pat" | "jpg" | "jpeg"
                    )
                })
                .unwrap_or(false)
        })
        .map(|m| (m.name.clone(), m.source.clone()))
        .collect();
    for (name, path) in candidates {
        // Cached hash keyed by (path,len,mtime) — no rehash on every apply.
        if cached_file_md5(&path).as_deref() == Some(target.as_str()) {
            if let Some(bitmap) = resolve_texture(catalog, &name) {
                return Some((bitmap, name));
            }
        }
    }
    None
}

/// Decodes Krita's base64 `PatternMD5` into a lowercase hex string.
pub(super) fn base64_to_hex(b64: &str) -> Option<String> {
    let bytes = base64_decode(b64.trim())?;
    if bytes.len() == 16 {
        return Some(bytes.iter().map(|b| format!("{b:02x}")).collect());
    }
    // Double-base64: some presets store base64 of the base64 string (24 ASCII
    // bytes = the inner base64 text). Decode it once more; if the inner decodes
    // to 16 bytes it is the real MD5.
    if bytes.len() == 24 && bytes.iter().all(|c| c.is_ascii_graphic()) {
        if let Ok(inner) = std::str::from_utf8(&bytes) {
            if let Some(inner_bytes) = base64_decode(inner.trim()) {
                if inner_bytes.len() == 16 {
                    return Some(inner_bytes.iter().map(|b| format!("{b:02x}")).collect());
                }
            }
        }
    }
    None
}

/// Minimal standard base64 decoder (no deps). Returns `None` on invalid input.
pub(super) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &c in s.as_bytes() {
        if c == b'=' {
            break;
        }
        let v = val(c)?;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

pub(super) fn resolve_texture(
    catalog: &mut Catalog,
    filename: &str,
) -> Option<crita_brush_engine::GrayTile> {
    let meta = find_asset_by_name(catalog, filename, |k| k.is_texture())?;
    let id = meta.id.clone();
    // Decode via the shared texture path.
    crate::prepare_texture(id, meta.name.clone(), &meta.source.clone())
        .ok()
        .map(|t| t.bitmap)
}

/// Finds the first asset whose name matches `filename` (stem or full) and whose
/// kind satisfies `kind_ok`.
pub(super) fn find_asset_by_name(
    catalog: &Catalog,
    filename: &str,
    kind_ok: impl Fn(crate::AssetKind) -> bool,
) -> Option<crate::AssetMetadata> {
    let want_full = filename.to_ascii_lowercase();
    let want_stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename)
        .to_ascii_lowercase();
    // Does the request spell an extension explicitly? Then prefer the asset
    // whose source/name carries that exact extension, so a `foo.png` request
    // does not resolve to a byte-colliding `foo.gbr`.
    let want_ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    let name_matches = |m: &crate::AssetMetadata| -> bool {
        let n = m.name.to_ascii_lowercase();
        n == want_stem
            || n == want_full
            || m.aliases.iter().any(|a| a == &want_stem || a == &want_full)
            || m.source
                .file_name()
                .and_then(|s| s.to_str())
                .map(|f| f.eq_ignore_ascii_case(filename))
                .unwrap_or(false)
    };
    let candidates: Vec<&crate::AssetMetadata> = catalog
        .assets()
        .iter()
        .filter(|m| kind_ok(m.kind))
        .collect();
    // Exact-extension preference first (only when an extension was requested).
    if let Some(ext) = &want_ext {
        if let Some(m) = candidates.iter().find(|m| {
            name_matches(m)
                && m.source
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case(ext))
                    .unwrap_or(false)
        }) {
            return Some((*m).clone());
        }
    }
    candidates.into_iter().find(|m| name_matches(m)).cloned()
}
