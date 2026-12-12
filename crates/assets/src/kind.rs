//! Asset categories and their on-disk folders.

use std::path::Path;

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
            BrushAssetKind::PredefinedTip | BrushAssetKind::Pattern => &["png"],
            BrushAssetKind::Preset | BrushAssetKind::Gradient => &["json"],
        }
    }

    /// Infers a kind from a path's parent folder name.
    pub fn from_folder(path: &Path) -> Option<BrushAssetKind> {
        let parent = path.parent()?.file_name()?.to_str()?;
        BrushAssetKind::ALL
            .into_iter()
            .find(|k| k.folder().eq_ignore_ascii_case(parent))
    }
}
