//! Tip/texture resolution by name and content hash (MD5 cache). Extracted
//! from `mod.rs`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use super::*;
use crita_brush_engine::BrushApplication;

type FileCacheKey = (PathBuf, u64, u64);

/// Cache key shared by MD5 and prepared-tip caches: `(path, len, mtime_secs)`.
fn file_cache_key(path: &Path) -> Option<FileCacheKey> {
    let md = std::fs::metadata(path).ok()?;
    let len = md.len();
    let mtime = md
        .modified()
        .ok()
        .and_then(|t: SystemTime| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((path.to_path_buf(), len, mtime))
}

/// Small bounded LRU for prepared tips: a multi-frame `.gih` can weigh tens of
/// MB in RAM, so caching is capped by BOTH entry count and estimated bitmap
/// bytes (RAM stays bounded even after the user switches back to Pixel Brush).
const MAX_CACHED_TIPS: usize = 8;
const MAX_CACHED_TIP_BYTES: usize = 128 * 1024 * 1024;

fn estimated_tip_bytes(t: &crate::PreparedBrushTip) -> usize {
    let gray = |w: u32, h: u32| (w as usize).saturating_mul(h as usize);
    let mut b = gray(t.bitmap.width, t.bitmap.height);
    if let Some(cb) = &t.color_bitmap {
        b = b.saturating_add(gray(cb.width, cb.height).saturating_mul(4));
    }
    for f in t.frames.iter() {
        b = b.saturating_add(gray(f.width, f.height));
    }
    for cf in t.color_frames.iter().flatten() {
        b = b.saturating_add(gray(cf.width, cf.height).saturating_mul(4));
    }
    b
}

#[derive(Default)]
struct TipCache {
    map: HashMap<FileCacheKey, crate::PreparedBrushTip>,
    lru: VecDeque<FileCacheKey>,
    bytes: usize,
}

impl TipCache {
    fn get(&mut self, key: &FileCacheKey) -> Option<crate::PreparedBrushTip> {
        let hit = self.map.get(key).cloned();
        if hit.is_some() {
            self.lru.retain(|k| k != key);
            self.lru.push_back(key.clone());
        }
        hit
    }

    fn insert(&mut self, key: FileCacheKey, tip: crate::PreparedBrushTip) {
        self.insert_bounded(key, tip, MAX_CACHED_TIPS, MAX_CACHED_TIP_BYTES);
    }

    fn insert_bounded(
        &mut self,
        key: FileCacheKey,
        tip: crate::PreparedBrushTip,
        max_items: usize,
        max_bytes: usize,
    ) {
        let new_bytes = estimated_tip_bytes(&tip);
        if new_bytes > max_bytes || max_items == 0 {
            return;
        }
        self.lru.retain(|k| k != &key);
        if let Some(old) = self.map.insert(key.clone(), tip) {
            self.bytes = self.bytes.saturating_sub(estimated_tip_bytes(&old));
        }
        self.bytes = self.bytes.saturating_add(new_bytes);
        self.lru.push_back(key);
        while self.map.len() > max_items || self.bytes > max_bytes {
            match self.lru.pop_front() {
                Some(oldest) => {
                    if let Some(evicted) = self.map.remove(&oldest) {
                        self.bytes = self.bytes.saturating_sub(estimated_tip_bytes(&evicted));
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

fn tip_cache() -> &'static Mutex<TipCache> {
    static CACHE: OnceLock<Mutex<TipCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TipCache::default()))
}

/// `prepare_tip` with a process-wide `(path, len, mtime)` LRU cache. Decode
/// errors are never cached. Cache hits return fresh `id`/`name` on the clone
/// (bitmaps are `Arc`-shared) so callers never see another preset's metadata.
pub(super) fn cached_prepare_tip(
    id: &crate::AssetId,
    name: &str,
    path: &Path,
) -> Result<crate::PreparedBrushTip, crate::PrepareError> {
    let key = file_cache_key(path);
    if let Some(key) = &key {
        if let Ok(mut cache) = tip_cache().lock() {
            if let Some(hit) = cache.get(key) {
                let mut out = hit;
                out.id = id.clone();
                out.name = name.to_owned();
                return Ok(out);
            }
        }
    }
    let prepared = crate::prepare_tip(id.clone(), name.to_owned(), path)?;
    if let Some(key) = key {
        if let Ok(mut cache) = tip_cache().lock() {
            cache.insert(key, prepared.clone());
        }
    }
    Ok(prepared)
}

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
    let prepared = cached_prepare_tip(&meta.id, &meta.name, &meta.source)
        .map_err(|e| format!("found but failed to decode: {e:?}"))?;
    Ok((prepared.to_sampled_tip(application), name))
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
    let key = file_cache_key(path)?;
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
    let want_file = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .to_ascii_lowercase();
    let want_stem = Path::new(&want_file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&want_file)
        .to_ascii_lowercase();
    let want_inner_stem = Path::new(&want_stem)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|s| s != &want_stem);
    // Does the request spell an extension explicitly? Then prefer the asset
    // whose source/name carries that exact extension, so a `foo.png` request
    // does not resolve to a byte-colliding `foo.gbr`.
    let want_ext = Path::new(&want_file)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    let name_matches = |m: &crate::AssetMetadata| -> bool {
        let n = m.name.to_ascii_lowercase();
        let inner = want_inner_stem.as_deref();
        n == want_stem
            || n == want_file
            || n == want_full
            || inner.is_some_and(|s| n == s)
            || m.aliases.iter().any(|a| {
                let al = a.to_ascii_lowercase();
                al == want_stem
                    || al == want_file
                    || al == want_full
                    || inner.is_some_and(|s| al == s)
            })
            || m.source
                .file_name()
                .and_then(|s| s.to_str())
                .map(|f| {
                    let fl = f.to_ascii_lowercase();
                    fl == want_file || fl == want_stem
                })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TMP: AtomicUsize = AtomicUsize::new(0);

    fn tmp_dir(tag: &str) -> PathBuf {
        let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "crita_resolve_cache_{}_{}_{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_gbr(path: &Path, w: u32, h: u32, fill: u8) {
        let pixels = vec![fill; (w * h) as usize];
        let bytes = crate::format::tests::gbr_bytes(w, h, 1, 25, &pixels);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn cached_prepare_tip_hit_reuses_bitmap_and_fresh_metadata() {
        let dir = tmp_dir("hit");
        let p = dir.join("tip.gbr");
        write_gbr(&p, 4, 4, 120);
        let t1 = cached_prepare_tip(&crate::AssetId::from_raw("id_a"), "A", &p).unwrap();
        // Different id/name for the same underlying file must still hit the
        // cached pixels without leaking id/name.
        let t2 = cached_prepare_tip(&crate::AssetId::from_raw("id_b"), "B", &p).unwrap();
        assert_eq!(
            std::sync::Arc::as_ptr(&t1.bitmap.data),
            std::sync::Arc::as_ptr(&t2.bitmap.data),
            "second call must reuse cached Arc bitmap without re-decoding"
        );
        assert_eq!(t2.id, crate::AssetId::from_raw("id_b"));
        assert_eq!(t2.name, "B");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_prepare_tip_invalidates_on_file_change_and_never_caches_errors() {
        let dir = tmp_dir("inv");
        let p = dir.join("changing.gbr");
        write_gbr(&p, 2, 2, 10);
        let t1 = cached_prepare_tip(&crate::AssetId::from_raw("i"), "i", &p).unwrap();
        // Different byte length guarantees key change regardless of 1s mtime granularity.
        write_gbr(&p, 4, 4, 200);
        let t2 = cached_prepare_tip(&crate::AssetId::from_raw("i"), "i", &p).unwrap();
        assert_eq!(t2.bitmap.width, 4);
        assert!(t2.bitmap.get(0, 0) > 0.7);
        assert_ne!(t1.bitmap.width, t2.bitmap.width);

        // Error paths are not cached.
        let bad = dir.join("broken.gih");
        std::fs::write(&bad, b"not a gih").unwrap();
        assert!(cached_prepare_tip(&crate::AssetId::from_raw("bad"), "bad", &bad).is_err());
        if let Some(key) = file_cache_key(&bad) {
            let cache = tip_cache().lock().unwrap();
            assert!(!cache.map.contains_key(&key));
        }
        let missing = dir.join("missing.gbr");
        assert!(cached_prepare_tip(&crate::AssetId::from_raw("m"), "m", &missing).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tip_cache_respects_max_cached_tips_bound_and_lru_order() {
        let dir = tmp_dir("bound");
        let mut local = TipCache::default();
        let mut keys = Vec::new();
        for i in 0..(MAX_CACHED_TIPS + 3) {
            let p = dir.join(format!("tip_{i:02}.gbr"));
            write_gbr(&p, 2, 2, (i * 10) as u8);
            let tip = prepare_tip_local(&p, i);
            let key = file_cache_key(&p).unwrap();
            local.insert(key.clone(), tip);
            keys.push(key);
        }
        assert_eq!(local.map.len(), local.lru.len());
        assert_eq!(local.map.len(), MAX_CACHED_TIPS);
        assert_eq!(local.lru.len(), MAX_CACHED_TIPS);
        for k in keys.iter().skip(keys.len() - MAX_CACHED_TIPS) {
            assert!(
                local.map.contains_key(k),
                "recently inserted tip stays cached"
            );
        }
        for k in keys.iter().take(3) {
            assert!(
                !local.map.contains_key(k),
                "oldest entries evicted beyond bound"
            );
        }

        // Touching an older surviving key moves it to the MRU end (LRU semantics).
        let oldest_kept = keys[3].clone();
        let _ = local.get(&oldest_kept);
        assert_eq!(local.lru.back(), Some(&oldest_kept));
        let extra_key = keys[0].clone(); // already evicted key shape is fine as a fresh key
        let tip = prepare_tip_local(&dir.join("tip_00.gbr"), 0);
        local.insert(extra_key, tip);
        assert_eq!(local.map.len(), MAX_CACHED_TIPS);
        assert!(
            local.map.contains_key(&oldest_kept),
            "touched key survived eviction"
        );

        // Byte budget evicts before item count when items are large.
        let mut budget_cache = TipCache::default();
        let one = estimated_tip_bytes(
            &crate::prepare_tip(
                crate::AssetId::from_raw("b"),
                "b".into(),
                &dir.join("tip_00.gbr"),
            )
            .unwrap(),
        );
        let budget = one * 2; // room for 2 tips by bytes, max_items allows 8
        for (i, k) in keys.iter().take(4).enumerate() {
            let tip = crate::prepare_tip(
                crate::AssetId::from_raw("b"),
                format!("b{i}"),
                &dir.join(format!("tip_{i:02}.gbr")),
            )
            .unwrap();
            budget_cache.insert_bounded(k.clone(), tip, 8, budget);
        }
        assert_eq!(budget_cache.map.len(), 2);
        assert!(budget_cache.bytes <= budget);
        // A single item larger than the byte budget is not cached at all.
        budget_cache.insert_bounded(
            keys[0].clone(),
            {
                let mut big = crate::prepare_tip(
                    crate::AssetId::from_raw("b"),
                    "big".into(),
                    &dir.join("tip_00.gbr"),
                )
                .unwrap();
                big.bitmap = crita_brush_engine::GrayTile::from_u8(64, 64, vec![1u8; 64 * 64]);
                big
            },
            8,
            budget,
        );
        assert!(!budget_cache.map.contains_key(&keys[0]) || budget_cache.bytes <= budget);
        assert!(budget_cache.bytes <= budget);

        // Global process-wide cache also never exceeds the bound.
        let global = tip_cache().lock().unwrap();
        assert_eq!(global.map.len(), global.lru.len());
        assert!(global.map.len() <= MAX_CACHED_TIPS);
        let sum_bytes: usize = global.map.values().map(estimated_tip_bytes).sum();
        assert_eq!(sum_bytes, global.bytes);
        assert!(global.bytes <= MAX_CACHED_TIP_BYTES);
        drop(global);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn prepare_tip_local(p: &Path, seed: usize) -> crate::PreparedBrushTip {
        crate::prepare_tip(crate::AssetId::from_raw("x"), format!("tip{seed}"), p).unwrap()
    }

    fn texture_meta(id: &str, name: &str, file_name: &str) -> crate::AssetMetadata {
        crate::AssetMetadata {
            id: crate::AssetId::from_raw(id),
            name: name.to_owned(),
            kind: crate::AssetKind::Pattern,
            format: crate::AssetFormat::Png,
            width: 16,
            height: 16,
            suggested_spacing: None,
            library_id: crate::LibraryId::from_raw("test-lib"),
            origin: crate::AssetOrigin::External,
            virtual_folder: "patterns".to_owned(),
            default_tags: Vec::new(),
            user_tags: Vec::new(),
            favorite: false,
            last_used_at: None,
            source: PathBuf::from("/catalog/patterns").join(file_name),
            paintop_id: None,
            aliases: Vec::new(),
        }
    }

    #[test]
    fn find_asset_matches_posix_foreign_absolute_and_double_ext() {
        let mut cat = Catalog::default();
        cat.insert(texture_meta(
            "id1",
            "4-flathack-black55.png",
            "4-flathack-black55.png",
        ));
        let got = find_asset_by_name(
            &cat,
            "/home/deevad/.local/share/krita/patterns/4-flathack-black55.png.pat",
            |k| k.is_texture(),
        )
        .expect("foreign posix path with .png.pat resolves catalog entry");
        assert_eq!(got.id, crate::AssetId::from_raw("id1"));

        // Also catalog stem-style entry (`4-flathack-black55`) resolves via inner stem.
        let mut cat2 = Catalog::default();
        cat2.insert(texture_meta(
            "id2",
            "4-flathack-black55",
            "4-flathack-black55.png",
        ));
        let got2 = find_asset_by_name(
            &cat2,
            "/home/deevad/.local/share/krita/patterns/4-flathack-black55.png.pat",
            |k| k.is_texture(),
        )
        .expect("double-ext stem resolves catalog stem entry");
        assert_eq!(got2.id, crate::AssetId::from_raw("id2"));
    }

    #[test]
    fn find_asset_matches_windows_path_and_double_ext_to_stem() {
        let mut cat = Catalog::default();
        cat.insert(texture_meta("idw", "foo", "foo.png"));
        let got = find_asset_by_name(&cat, r"C:\krita\patterns\foo.png.pat", |k| k.is_texture())
            .expect("windows path foo.png.pat resolves catalog entry foo");
        assert_eq!(got.id, crate::AssetId::from_raw("idw"));
    }

    #[test]
    fn find_asset_exact_extension_still_preferred() {
        let mut cat = Catalog::default();
        // Insert `.gbr` first so order alone would pick it on tie.
        let mut gbr = texture_meta("gbr1", "foo", "foo.gbr");
        gbr.kind = crate::AssetKind::BrushTip;
        gbr.format = crate::AssetFormat::Gbr;
        cat.insert(gbr);
        cat.insert(texture_meta("png1", "foo.png", "foo.png"));

        let got_png = find_asset_by_name(&cat, "foo.png", |_| true).expect("png match");
        assert_eq!(got_png.id, crate::AssetId::from_raw("png1"));
        let got_gbr = find_asset_by_name(&cat, "foo.gbr", |_| true).expect("gbr match");
        assert_eq!(got_gbr.id, crate::AssetId::from_raw("gbr1"));
    }
}
