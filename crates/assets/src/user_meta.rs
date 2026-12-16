//! Persistent user metadata: tags, favourites, recents and library `enabled`
//! flags, stored in `<data>/user_meta.json` and written atomically
//! (temp file + rename) so a crash never leaves a half-written file.
//!
//! Keyed by [`AssetId`](crate::AssetId) so it survives rescans and file moves;
//! only the mutable user opinions live here, never the catalog itself.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::AssetId;

/// The persisted user opinions for one asset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetUserMeta {
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub user_tags: Vec<String>,
    /// Virtual-folder override (`""` = none, use the kind default).
    #[serde(default)]
    pub virtual_folder: Option<String>,
    #[serde(default)]
    pub last_used_at: Option<u64>,
}

/// The whole `user_meta.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserMeta {
    /// Per-asset opinions keyed by id string.
    #[serde(default)]
    pub assets: BTreeMap<String, AssetUserMeta>,
    /// Library `enabled` flags keyed by [`LibraryId`](crate::LibraryId) string.
    #[serde(default)]
    pub libraries: BTreeMap<String, bool>,
}

impl UserMeta {
    /// Loads from `path`; a missing/corrupt file yields an empty default (never
    /// an error — user data must not block startup).
    pub fn load(path: &Path) -> UserMeta {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Saves to `path` atomically (write `<path>.tmp` then rename over it).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn asset(&self, id: &AssetId) -> Option<&AssetUserMeta> {
        self.assets.get(id.as_str())
    }

    /// Mutable entry for `id`, inserting a default if absent.
    pub fn asset_mut(&mut self, id: &AssetId) -> &mut AssetUserMeta {
        self.assets.entry(id.as_str().to_owned()).or_default()
    }

    pub fn library_enabled(&self, lib_id: &str) -> Option<bool> {
        self.libraries.get(lib_id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_user_meta_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn roundtrips_through_disk() {
        let dir = temp("rt");
        let path = dir.join("user_meta.json");
        let mut m = UserMeta::default();
        let id = AssetId::from_raw("abc");
        m.asset_mut(&id).favorite = true;
        m.asset_mut(&id).user_tags.push("ink".into());
        m.asset_mut(&id).last_used_at = Some(42);
        m.libraries.insert("lib-1".into(), false);
        m.save(&path).unwrap();

        let back = UserMeta::load(&path);
        assert_eq!(back, m);
        assert!(back.asset(&id).unwrap().favorite);
        assert_eq!(back.library_enabled("lib-1"), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_corrupt_file_loads_default() {
        let dir = temp("bad");
        let path = dir.join("user_meta.json");
        assert_eq!(UserMeta::load(&path), UserMeta::default());
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(UserMeta::load(&path), UserMeta::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_leaves_no_tmp_file() {
        let dir = temp("tmp");
        let path = dir.join("user_meta.json");
        UserMeta::default().save(&path).unwrap();
        assert!(path.exists());
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
