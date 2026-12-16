//! On-disk layout of the user's Crita data directory.
//!
//! Separate from the internal `assets/` bundle so user content survives app
//! updates. The root is `CRITA_DATA_DIR` when set, else the OS data dir for
//! `crita` (e.g. `~/Library/Application Support/crita` on macOS,
//! `~/.local/share/crita` on Linux, `%APPDATA%\crita` on Windows).
//!
//! ```text
//! <crita-data>/
//!   library/{tips,textures,patterns,tones,gradients,presets,palettes,comic,3d}/
//!   packs/<pack-slug>/          (each installed .bundle / pack)
//!   user_meta.json              (tags, favourites, recent, enabled libs)
//!   cache/thumbs/               (persistent thumbnail cache by AssetId)
//! ```

use std::path::{Path, PathBuf};

use crate::AssetKind;

/// The handle to the user's data directory and its well-known sub-paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    /// Resolves the data dir: `CRITA_DATA_DIR` or the OS default.
    pub fn from_env() -> DataDir {
        if let Some(dir) = std::env::var_os("CRITA_DATA_DIR") {
            return DataDir::at(PathBuf::from(dir));
        }
        DataDir::at(default_data_dir())
    }

    /// A data dir rooted at an explicit path (tests, overrides).
    pub fn at(root: PathBuf) -> DataDir {
        DataDir { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<data>/library/{tips,textures,patterns,…}/` — the user's own library.
    pub fn library_root(&self) -> PathBuf {
        self.root.join("library")
    }

    /// `<data>/library/<kind folder>/` — the folder for a kind.
    pub fn library_kind_dir(&self, kind: AssetKind) -> PathBuf {
        self.library_root().join(kind.folder())
    }

    /// `<data>/packs/` — installed bundles.
    pub fn packs_root(&self) -> PathBuf {
        self.root.join("packs")
    }

    /// `<data>/packs/<slug>/` — one installed pack.
    pub fn pack_dir(&self, slug: &str) -> PathBuf {
        self.packs_root().join(slug)
    }

    /// `<data>/user_meta.json`.
    pub fn user_meta_path(&self) -> PathBuf {
        self.root.join("user_meta.json")
    }

    /// `<data>/cache/thumbs/` — persistent thumbnail cache.
    pub fn thumbs_cache_dir(&self) -> PathBuf {
        self.root.join("cache").join("thumbs")
    }

    /// Creates the directory tree (idempotent). `library/` is seeded with one
    /// folder per [`AssetKind`].
    pub fn ensure_layout(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.library_root())?;
        for kind in AssetKind::ALL {
            std::fs::create_dir_all(self.library_kind_dir(kind))?;
        }
        std::fs::create_dir_all(self.packs_root())?;
        std::fs::create_dir_all(self.thumbs_cache_dir())?;
        Ok(())
    }
}

/// The OS data dir for `crita` (no env override; use `DataDir::from_env`).
fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(dir).join("crita");
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/crita");
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("crita");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/crita");
    }
    PathBuf::from(".crita-data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_builds_all_folders() {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_data_layout_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        let data = DataDir::at(p.clone());
        data.ensure_layout().unwrap();
        assert!(data.library_root().is_dir());
        assert!(data.library_kind_dir(AssetKind::BrushTip).is_dir());
        assert!(data.library_kind_dir(AssetKind::Tone).is_dir());
        assert!(data.packs_root().is_dir());
        assert!(data.thumbs_cache_dir().is_dir());
        assert_eq!(data.user_meta_path(), p.join("user_meta.json"));
        let _ = std::fs::remove_dir_all(&p);
    }
}
