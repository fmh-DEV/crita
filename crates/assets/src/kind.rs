//! Asset categories and their on-disk folders.

use std::path::Path;

use crate::format::AssetFormat;

/// The kind of brush asset (Krita: separate resource folders per type).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrushAssetKind {
    /// A bitmap brush tip (`tips/`), the focus of this initial version.
    PredefinedTip,
    /// A brush preset (dynamics + reference to a tip) (`presets/`).
    Preset,
    /// A texture / pattern tile (`patterns/`).
    Pattern,
    /// A gradient (`gradients/`).
    Gradient,
}

impl BrushAssetKind {
    /// All kinds, in a stable order.
    pub const ALL: [BrushAssetKind; 4] = [
        BrushAssetKind::PredefinedTip,
        BrushAssetKind::Preset,
        BrushAssetKind::Pattern,
        BrushAssetKind::Gradient,
    ];

    /// The sub-directory name used on disk for this kind.
    pub fn folder(self) -> &'static str {
        match self {
            BrushAssetKind::PredefinedTip => "tips",
            BrushAssetKind::Preset => "presets",
            BrushAssetKind::Pattern => "patterns",
            BrushAssetKind::Gradient => "gradients",
        }
    }

    /// The kinds whose files are bitmap images (decoded to bytes) vs.
    /// text/JSON (metadata-only for now).
    pub fn is_bitmap(self) -> bool {
        matches!(
            self,
            BrushAssetKind::PredefinedTip | BrushAssetKind::Pattern
        )
    }

    /// Recognised file extensions (lowercase) for this kind.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            BrushAssetKind::PredefinedTip => &["gbr", "gih", "png"],
            BrushAssetKind::Pattern => &["pat", "png"],
            BrushAssetKind::Preset | BrushAssetKind::Gradient => &["json"],
        }
    }

    /// Whether `ext` (lowercase, no dot) belongs to this kind.
    pub fn accepts_ext(self, ext: &str) -> bool {
        self.extensions().contains(&ext)
    }

    /// Infers a kind from the file extension (brush tips vs textures).
    pub fn from_extension(ext: &str) -> Option<BrushAssetKind> {
        BrushAssetKind::ALL.into_iter().find(|k| k.accepts_ext(ext))
    }

    /// Infers a kind from a path's parent folder name.
    pub fn from_folder(path: &Path) -> Option<BrushAssetKind> {
        let parent = path.parent()?.file_name()?.to_str()?;
        BrushAssetKind::ALL
            .into_iter()
            .find(|k| k.folder().eq_ignore_ascii_case(parent))
    }

    /// Maps a parsed [`AssetFormat`] to the kind a file of it becomes.
    pub fn for_format(format: AssetFormat) -> BrushAssetKind {
        if format.is_pattern() && !format.is_tip() {
            BrushAssetKind::Pattern
        } else {
            BrushAssetKind::PredefinedTip
        }
    }
}
