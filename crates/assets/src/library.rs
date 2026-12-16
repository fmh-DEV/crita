//! Libraries: named roots of assets (CSP `Library` / Krita's resource bundles).
//!
//! A library groups assets that live under one root on disk and share an
//! `enabled` flag. The Asset Manager scopes listing/filtering to enabled
//! libraries; disabling one hides its assets from active use without deleting
//! anything.

use std::path::PathBuf;

use crate::AssetOrigin;

/// A stable identifier for a library (derived from its kind + root).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LibraryId(String);

impl LibraryId {
    pub fn from_raw(s: impl Into<String>) -> Self {
        LibraryId(s.into())
    }

    /// A stable id for `(kind, root_path)` — same root always gives the same id,
    /// so a rescan merges rather than duplicates.
    pub fn derived(kind: LibraryKind, root: &std::path::Path) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in kind.as_str().bytes().chain(root.to_string_lossy().bytes()) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        LibraryId(format!("lib-{h:016x}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for LibraryId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a library lives and how it behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibraryKind {
    /// Shipped/internal `assets/` folder (procedural tips, defaults).
    BuiltIn,
    /// The user's own `library/` folder under the data dir.
    User,
    /// An installed `.bundle` pack under `packs/<slug>/`.
    Bundle,
    /// A read-only external resource folder (Krita `brushes/`, `patterns/`…).
    ExternalFolder,
}

impl LibraryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LibraryKind::BuiltIn => "builtin",
            LibraryKind::User => "user",
            LibraryKind::Bundle => "bundle",
            LibraryKind::ExternalFolder => "external",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> LibraryKind {
        match s {
            "user" => LibraryKind::User,
            "bundle" => LibraryKind::Bundle,
            "external" => LibraryKind::ExternalFolder,
            _ => LibraryKind::BuiltIn,
        }
    }

    /// The origin assets from this library carry by default.
    pub fn default_origin(self) -> AssetOrigin {
        match self {
            LibraryKind::BuiltIn => AssetOrigin::BuiltIn,
            LibraryKind::User => AssetOrigin::Created,
            LibraryKind::Bundle => AssetOrigin::Downloaded,
            LibraryKind::ExternalFolder => AssetOrigin::External,
        }
    }
}

/// Metadata about a library root (persisted `enabled` in `user_meta.json`).
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryInfo {
    pub id: LibraryId,
    pub name: String,
    pub kind: LibraryKind,
    pub root_path: PathBuf,
    pub author: String,
    pub description: String,
    pub enabled: bool,
}

impl LibraryInfo {
    pub fn new(id: LibraryId, name: impl Into<String>, kind: LibraryKind, root: PathBuf) -> Self {
        LibraryInfo {
            id,
            name: name.into(),
            kind,
            root_path: root,
            author: String::new(),
            description: String::new(),
            enabled: true,
        }
    }
}
