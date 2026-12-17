//! Persistent on-disk thumbnail cache, indexed by [`AssetId`](crate::AssetId).
//!
//! Thumbnails are small RGBA squares rendered once and reused across runs, so
//! the Asset Manager grid does not re-decode every bitmap at startup. Stored as
//! `<data>/cache/thumbs/<id>-<side>.rgba` with a tiny `.dim` sidecar carrying the
//! square side (so a corrupted cache is detected rather than mis-read).

use std::path::{Path, PathBuf};

use crate::{AssetId, Thumbnail};

/// A disk-backed thumbnail cache rooted at `<data>/cache/thumbs/`.
#[derive(Clone, Debug)]
pub struct ThumbCache {
    dir: PathBuf,
}

impl ThumbCache {
    pub fn new(dir: impl Into<PathBuf>) -> ThumbCache {
        ThumbCache { dir: dir.into() }
    }

    fn file(&self, id: &AssetId, side: u32) -> PathBuf {
        self.dir.join(format!("v2-{}-{side}.rgba", id.as_str()))
    }

    /// Reads a cached thumbnail for `(id, side)`, validating its size. Returns
    /// `None` when missing or malformed.
    pub fn get(&self, id: &AssetId, side: u32) -> Option<Thumbnail> {
        let bytes = std::fs::read(self.file(id, side)).ok()?;
        let expect = (side as usize) * (side as usize) * 4;
        if bytes.len() != expect {
            return None;
        }
        Some(Thumbnail { side, rgba: bytes })
    }

    /// Writes a thumbnail, creating the cache dir if needed. Ignores I/O errors
    /// (a cache miss must never break the UI).
    pub fn put(&self, id: &AssetId, thumb: &Thumbnail) {
        let _ = std::fs::create_dir_all(&self.dir);
        if thumb.rgba.len() == (thumb.side as usize) * (thumb.side as usize) * 4 {
            let _ = std::fs::write(self.file(id, thumb.side), &thumb.rgba);
        }
    }

    /// Returns the cached thumbnail or renders + caches it from `coverage`.
    /// `as_tip` renders black-ink-on-white (brush tips); otherwise real tones
    /// (patterns/textures).
    pub fn get_or_render(
        &self,
        id: &AssetId,
        side: u32,
        width: u32,
        height: u32,
        coverage: &[u8],
        as_tip: bool,
    ) -> Thumbnail {
        if let Some(t) = self.get(id, side) {
            return t;
        }
        let t = if as_tip {
            Thumbnail::from_tip_coverage(coverage, width, height, side)
        } else {
            Thumbnail::from_texture_coverage(coverage, width, height, side)
        };
        self.put(id, &t);
        t
    }

    /// Removes a cached thumbnail (both the file for the given side).
    pub fn remove(&self, id: &AssetId, side: u32) {
        let _ = std::fs::remove_file(self.file(id, side));
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_thumbcache_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn render_then_get_hits_disk() {
        let dir = temp("hit");
        let cache = ThumbCache::new(&dir);
        let id = AssetId::from_raw("abc");
        let cov = vec![200u8; 16];
        let t = cache.get_or_render(&id, 8, 4, 4, &cov, false);
        assert_eq!(t.side, 8);
        // A fresh cache over the same dir reads the persisted file.
        let cache2 = ThumbCache::new(&dir);
        let got = cache2.get(&id, 8).expect("cacheado em disco");
        assert_eq!(got, t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_and_corrupt_return_none() {
        let dir = temp("none");
        let cache = ThumbCache::new(&dir);
        assert!(cache.get(&AssetId::from_raw("x"), 8).is_none());
        std::fs::create_dir_all(&dir).unwrap();
        // A wrong-sized file is rejected.
        std::fs::write(cache.file(&AssetId::from_raw("x"), 8), b"short").unwrap();
        assert!(cache.get(&AssetId::from_raw("x"), 8).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
