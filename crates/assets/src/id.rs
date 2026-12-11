//! Stable asset identifiers.

use std::fmt;

/// A stable, content-derived identifier for a brush asset.
///
/// Derived from a hash of the asset's bytes (or, for metadata-only entries, its
/// relative path). It does **not** depend on the file's position in a list, so
/// presets can reference a tip and keep working after the file is renamed,
/// added next to it, or the catalog reordered.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetId(String);

impl AssetId {
    /// Wraps an existing id string (e.g. loaded from a preset reference).
    pub fn from_raw(s: impl Into<String>) -> Self {
        AssetId(s.into())
    }

    /// Derives an id from raw bytes using a 64-bit FNV-1a hash, rendered as hex
    /// (16 chars). Same bytes → same id, always.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        AssetId(format!("{h:016x}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
