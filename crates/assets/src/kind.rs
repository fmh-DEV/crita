//! Asset categories, origins and the virtual folders they map to.
//!
//! `AssetKind` supersedes the old `BrushAssetKind` with the full CSP/Krita
//! library taxonomy while keeping the brush-tip / pattern folders the UI already
//! scans for. The old `BrushAssetKind` name is kept as an alias of a subset via
//! [`BrushAssetKind`] so `crates/ui-egui` builds unchanged.

use std::path::Path;

/// The kind of an asset in the catalog (CSP-style libraries + Krita resources).
///
/// Order matches the virtual folder tree shown in the Asset Manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetKind {
    /// A bitmap brush tip (`.gbr`/`.gih`/`.png`). Virtual folder `Brush/Tips`.
    BrushTip,
    /// A brush preset (`.kpp` / JSON). Virtual folder `Brush/Presets`.
    BrushPreset,
    /// A paper texture (`.pat`/`.png`). Virtual folder `Textures/Paper`.
    PaperTexture,
    /// A repeating pattern (`.pat`/`.png`). Virtual folder `Textures/Patterns`.
    Pattern,
    /// A halftone / monochromatic tone. Virtual folder `Monochromatic/Tone`.
    Tone,
    /// A gradient. Virtual folder `Gradients`.
    Gradient,
    /// A colour palette. Virtual folder `Palettes`.
    Palette,
    /// A comic framing template. Virtual folder `Comic/Frames`.
    FramingTemplate,
    /// A speech/thought balloon shape. Virtual folder `Comic/Balloon`.
    Balloon,
    /// A 3D model asset. Virtual folder `3D/Models`.
    Model3D,
}

/// The legacy name the UI used for the brush-tip/pattern subset. Kept so
/// `crates/ui-egui/src/brush_assets.rs` compiles without a broad rewrite; it
/// aliases the extended [`AssetKind`].
pub type BrushAssetKind = AssetKind;

impl AssetKind {
    /// All kinds, in the folder-tree order.
    pub const ALL: [AssetKind; 10] = [
        AssetKind::BrushTip,
        AssetKind::BrushPreset,
        AssetKind::PaperTexture,
        AssetKind::Pattern,
        AssetKind::Tone,
        AssetKind::Gradient,
        AssetKind::Palette,
        AssetKind::FramingTemplate,
        AssetKind::Balloon,
        AssetKind::Model3D,
    ];

    /// Legacy constant: the old `PredefinedTip` becomes a `BrushTip`. (Name kept
    /// for API compatibility with `crates/ui-egui`; it is a constant, not a type.)
    #[allow(non_upper_case_globals)]
    pub const PredefinedTip: AssetKind = AssetKind::BrushTip;
    /// Legacy constant: the old `Preset` becomes a `BrushPreset`.
    #[allow(non_upper_case_globals)]
    pub const Preset: AssetKind = AssetKind::BrushPreset;

    /// The on-disk folder name (under the library root).
    pub fn folder(self) -> &'static str {
        match self {
            AssetKind::BrushTip => "tips",
            AssetKind::BrushPreset => "presets",
            AssetKind::PaperTexture => "textures",
            AssetKind::Pattern => "patterns",
            AssetKind::Tone => "tones",
            AssetKind::Gradient => "gradients",
            AssetKind::Palette => "palettes",
            AssetKind::FramingTemplate => "comic",
            AssetKind::Balloon => "comic",
            AssetKind::Model3D => "3d",
        }
    }

    /// The virtual folder shown in the Asset Manager tree (CSP-style grouping).
    pub fn virtual_folder(self) -> &'static str {
        match self {
            AssetKind::BrushTip => "Brush/Tips",
            AssetKind::BrushPreset => "Brush/Presets",
            AssetKind::PaperTexture => "Textures/Paper",
            AssetKind::Pattern => "Textures/Patterns",
            AssetKind::Tone => "Monochromatic/Tone",
            AssetKind::Gradient => "Gradients",
            AssetKind::Palette => "Palettes",
            AssetKind::FramingTemplate => "Comic/Frames",
            AssetKind::Balloon => "Comic/Balloon",
            AssetKind::Model3D => "3D/Models",
        }
    }

    /// Whether the kind's files are bitmap images (decoded to bytes) vs. text.
    pub fn is_bitmap(self) -> bool {
        matches!(
            self,
            AssetKind::BrushTip | AssetKind::PaperTexture | AssetKind::Pattern | AssetKind::Tone
        )
    }

    /// Whether the kind is a brush tip family (the engine consumes these).
    pub fn is_tip(self) -> bool {
        matches!(self, AssetKind::BrushTip)
    }

    /// Whether the kind is a texture family (the engine's `TextureBinding`).
    pub fn is_texture(self) -> bool {
        matches!(self, AssetKind::PaperTexture | AssetKind::Pattern)
    }

    /// Recognised file extensions (lowercase) for this kind.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            AssetKind::BrushTip => &["gbr", "gih", "png", "svg"],
            AssetKind::BrushPreset => &["kpp", "json"],
            AssetKind::PaperTexture | AssetKind::Pattern | AssetKind::Tone => {
                &["pat", "png", "jpg", "jpeg"]
            }
            AssetKind::Gradient => &["ggr", "json"],
            AssetKind::Palette => &["kpl", "gpl", "json"],
            AssetKind::FramingTemplate | AssetKind::Balloon => &["svg", "png", "json"],
            AssetKind::Model3D => &["obj", "gltf", "glb"],
        }
    }

    /// Whether `ext` (lowercase, no dot) belongs to this kind.
    pub fn accepts_ext(self, ext: &str) -> bool {
        self.extensions().contains(&ext)
    }

    /// Infers a kind from the file extension. `.png`/`.pat` default to a texture
    /// (folder context refines it during a scan); `.kpp` is a preset.
    pub fn from_extension(ext: &str) -> Option<AssetKind> {
        let e = ext.to_ascii_lowercase();
        Some(match e.as_str() {
            "gbr" | "gih" => AssetKind::BrushTip,
            "kpp" => AssetKind::BrushPreset,
            "pat" => AssetKind::Pattern,
            "ggr" => AssetKind::Gradient,
            "kpl" | "gpl" => AssetKind::Palette,
            "obj" | "gltf" | "glb" => AssetKind::Model3D,
            "svg" => AssetKind::FramingTemplate,
            "png" | "jpg" | "jpeg" => AssetKind::Pattern, // refined by folder during a scan
            _ => return None,
        })
    }

    /// Infers a kind from a path's parent folder name (Krita resource layout).
    pub fn from_folder(path: &Path) -> Option<AssetKind> {
        let parent = path.parent()?.file_name()?.to_str()?.to_ascii_lowercase();
        AssetKind::ALL
            .into_iter()
            .find(|k| k.folder().eq_ignore_ascii_case(&parent))
    }

    /// Maps a parsed [`AssetFormat`](crate::format::AssetFormat) to a kind.
    pub fn for_format(format: crate::format::AssetFormat) -> AssetKind {
        use crate::format::AssetFormat;
        match format {
            AssetFormat::Pat => AssetKind::Pattern,
            AssetFormat::Gbr | AssetFormat::Gih => AssetKind::BrushTip,
            AssetFormat::Png | AssetFormat::Svg | AssetFormat::Jpeg => AssetKind::BrushTip,
        }
    }
}

/// Where an asset came from (CSP `AssetOrigin` + Krita's bundle/built-in split).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AssetOrigin {
    /// Shipped with Crita (procedural tips, internal `assets/`).
    #[default]
    BuiltIn,
    /// Created by the user in-app.
    Created,
    /// Downloaded/installed from a bundle or pack.
    Downloaded,
    /// Read-only external folder (e.g. a Krita resource directory).
    External,
}

impl AssetOrigin {
    /// Persisted lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            AssetOrigin::BuiltIn => "builtin",
            AssetOrigin::Created => "created",
            AssetOrigin::Downloaded => "downloaded",
            AssetOrigin::External => "external",
        }
    }

    /// Parses a persisted name (unknown → `BuiltIn`).
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> AssetOrigin {
        match s {
            "created" => AssetOrigin::Created,
            "downloaded" => AssetOrigin::Downloaded,
            "external" => AssetOrigin::External,
            _ => AssetOrigin::BuiltIn,
        }
    }
}
