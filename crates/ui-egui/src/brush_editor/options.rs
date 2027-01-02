//! Option identity and parameter access for the brush editor: the `OptionId`
//! enum (the General options the Pixel Engine implements), `ColorItem` (the
//! Color tree entries), and the `option_of`/`option_of_mut` accessors mapping an
//! option id onto the `CurveOption` inside the brush preset.

use crita_brush_engine::{CurveOption, PixelBrushParams};

/// Options the Pixel Engine implements today.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OptionId {
    Size,
    Ratio,
    Spacing,
    Mirror,
    Softness,
    Rotation,
    Sharpness,
    Scatter,
    Opacity,
    Flow,
}

impl OptionId {
    /// Krita's General order (Opacity/Flow first, then the brush options).
    pub const ALL: [OptionId; 10] = [
        OptionId::Opacity,
        OptionId::Flow,
        OptionId::Size,
        OptionId::Ratio,
        OptionId::Spacing,
        OptionId::Mirror,
        OptionId::Softness,
        OptionId::Rotation,
        OptionId::Sharpness,
        OptionId::Scatter,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OptionId::Size => "Size",
            OptionId::Ratio => "Ratio",
            OptionId::Spacing => "Spacing",
            OptionId::Mirror => "Mirror",
            OptionId::Softness => "Softness",
            OptionId::Rotation => "Rotation",
            OptionId::Sharpness => "Sharpness",
            OptionId::Scatter => "Scatter",
            OptionId::Opacity => "Opacity",
            OptionId::Flow => "Flow",
        }
    }

    pub(crate) fn is_checkable(self) -> bool {
        // Every General option has an activation checkbox next to the eye.
        true
    }

    /// Index into the `exposed` table.
    pub fn index(self) -> usize {
        match self {
            OptionId::Opacity => 0,
            OptionId::Flow => 1,
            OptionId::Size => 2,
            OptionId::Ratio => 3,
            OptionId::Spacing => 4,
            OptionId::Mirror => 5,
            OptionId::Softness => 6,
            OptionId::Rotation => 7,
            OptionId::Sharpness => 8,
            OptionId::Scatter => 9,
        }
    }
}

/// O preset do brush agora é estado do core (`crita-brush-engine`); o editor
/// edita um draft desse tipo e o app commita via `tools.setBrush`
/// (`crita-engine`). Mantemos o alias para o código do painel.
/// Acesso à dinâmica por `OptionId` no preset do core.
pub fn option_of(brush: &PixelBrushParams, id: OptionId) -> &CurveOption {
    match id {
        OptionId::Size => &brush.size_option,
        OptionId::Ratio => &brush.ratio_option,
        OptionId::Spacing => &brush.spacing_option,
        OptionId::Mirror => &brush.mirror_option.option,
        OptionId::Softness => &brush.softness_option,
        OptionId::Rotation => &brush.rotation_option,
        OptionId::Sharpness => &brush.sharpness_option,
        OptionId::Scatter => &brush.scatter_option,
        OptionId::Opacity => &brush.opacity_option,
        OptionId::Flow => &brush.flow_option,
    }
}

pub fn option_of_mut(brush: &mut PixelBrushParams, id: OptionId) -> &mut CurveOption {
    match id {
        OptionId::Size => &mut brush.size_option,
        OptionId::Ratio => &mut brush.ratio_option,
        OptionId::Spacing => &mut brush.spacing_option,
        OptionId::Mirror => &mut brush.mirror_option.option,
        OptionId::Softness => &mut brush.softness_option,
        OptionId::Rotation => &mut brush.rotation_option,
        OptionId::Sharpness => &mut brush.sharpness_option,
        OptionId::Scatter => &mut brush.scatter_option,
        OptionId::Opacity => &mut brush.opacity_option,
        OptionId::Flow => &mut brush.flow_option,
    }
}

/// Items listed under the `Color` section in the tree (Krita order). Each
/// opens a specific right-panel editor; `None` selection means the General
/// option panel is shown instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorItem {
    Source,
    Darken,
    Mix,
    Hue,
    Saturation,
    Value,
    Airbrush,
    Rate,
    PaintingMode,
    ColorMixing,
}

impl ColorItem {
    pub const ALL: [ColorItem; 10] = [
        ColorItem::Source,
        ColorItem::Darken,
        ColorItem::Mix,
        ColorItem::Hue,
        ColorItem::Saturation,
        ColorItem::Value,
        ColorItem::Airbrush,
        ColorItem::Rate,
        ColorItem::PaintingMode,
        ColorItem::ColorMixing,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ColorItem::Source => "Source",
            ColorItem::Darken => "Darken",
            ColorItem::Mix => "Mix",
            ColorItem::Hue => "Hue",
            ColorItem::Saturation => "Saturation",
            ColorItem::Value => "Value",
            ColorItem::Airbrush => "Airbrush",
            ColorItem::Rate => "Rate",
            ColorItem::PaintingMode => "Painting Mode",
            ColorItem::ColorMixing => "Color Mixing",
        }
    }

    /// Index into the `color_exposed` visibility table.
    pub fn index(self) -> usize {
        ColorItem::ALL.iter().position(|&x| x == self).unwrap_or(0)
    }

    /// The item has a real on/off toggle of its own (like General's
    /// checkable options). `PaintingMode`/`ColorMixing` are mode selectors
    /// (no enable flag), so show just the visibility eye for them.
    pub fn is_checkable(self) -> bool {
        !matches!(self, ColorItem::PaintingMode | ColorItem::ColorMixing)
    }

    /// Whether the item's on/off flag is currently enabled (for the tree
    /// checkbox and the muted label). Mode-only items are always "on".
    pub fn is_enabled(self, b: &PixelBrushParams) -> bool {
        match self {
            ColorItem::Source => b.color_dynamics.source.is_checked,
            ColorItem::Darken => b.color_dynamics.darken.is_checked,
            ColorItem::Mix => b.color_dynamics.mix.is_checked,
            ColorItem::Hue => b.color_dynamics.hsv.is_checked,
            ColorItem::Saturation => b.color_dynamics.sat.is_checked,
            ColorItem::Value => b.color_dynamics.val.is_checked,
            ColorItem::Airbrush => b.airbrush.enabled,
            ColorItem::Rate => b.airbrush.option.is_checked,
            ColorItem::PaintingMode | ColorItem::ColorMixing => true,
        }
    }

    /// Toggle the item's on/off flag (no-op for mode-only items).
    pub fn set_enabled(self, b: &mut PixelBrushParams, on: bool) {
        match self {
            ColorItem::Source => b.color_dynamics.source.is_checked = on,
            ColorItem::Darken => b.color_dynamics.darken.is_checked = on,
            ColorItem::Mix => b.color_dynamics.mix.is_checked = on,
            ColorItem::Hue => b.color_dynamics.hsv.is_checked = on,
            ColorItem::Saturation => b.color_dynamics.sat.is_checked = on,
            ColorItem::Value => b.color_dynamics.val.is_checked = on,
            ColorItem::Airbrush => b.airbrush.enabled = on,
            ColorItem::Rate => b.airbrush.option.is_checked = on,
            ColorItem::PaintingMode | ColorItem::ColorMixing => {}
        }
    }
}

/// Individual rows inside the `Color Smudge` section of Advanced Tool
/// Settings; each can be eye-toggled into the compact Tool Settings panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SmudgeItem {
    Mode,
    Engine,
    SmearAlpha,
    Length,
    ColorRate,
    Radius,
}

impl SmudgeItem {
    pub const ALL: [SmudgeItem; 6] = [
        SmudgeItem::Mode,
        SmudgeItem::Engine,
        SmudgeItem::SmearAlpha,
        SmudgeItem::Length,
        SmudgeItem::ColorRate,
        SmudgeItem::Radius,
    ];
}

impl SmudgeItem {
    /// Accessible name (also the row label in Advanced Tool Settings).
    pub fn label(self) -> &'static str {
        match self {
            SmudgeItem::Mode => "Mode",
            SmudgeItem::Engine => "Use New Engine",
            SmudgeItem::SmearAlpha => "Smear Alpha",
            // Krita's UI name for `SmudgeRateValue` is "Smudge Length".
            SmudgeItem::Length => "Smudge Length",
            SmudgeItem::ColorRate => "Color Rate",
            SmudgeItem::Radius => "Smudge Radius",
        }
    }
}

/// Individual rows inside the `Liquify` section of Advanced Tool Settings
/// when `engine_id == "deformbrush"`; each can be eye-toggled into Tool Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LiquifyItem {
    Size,
    SizePressure,
    Mode,
    Strength,
    StrengthPressure,
    Hardness,
    AntiAliasing,
    EditingArea,
}

impl LiquifyItem {
    pub const ALL: [LiquifyItem; 8] = [
        LiquifyItem::Size,
        LiquifyItem::SizePressure,
        LiquifyItem::Mode,
        LiquifyItem::Strength,
        LiquifyItem::StrengthPressure,
        LiquifyItem::Hardness,
        LiquifyItem::AntiAliasing,
        LiquifyItem::EditingArea,
    ];

    /// Accessible name (also the row label in Advanced Tool Settings).
    pub fn label(&self) -> &'static str {
        match self {
            LiquifyItem::Size => "Size",
            LiquifyItem::SizePressure => "Size pressure",
            LiquifyItem::Mode => "Mode",
            LiquifyItem::Strength => "Strength",
            LiquifyItem::StrengthPressure => "Strength pressure",
            LiquifyItem::Hardness => "Hardness",
            LiquifyItem::AntiAliasing => "Anti-aliasing",
            LiquifyItem::EditingArea => "Only refer to editing area",
        }
    }
}

/// A single setting whose "show in Tool Settings" state can be toggled. One id
/// per row across every brush-editor section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolSettingId {
    General(OptionId),
    Color(ColorItem),
    Texture,
    Stabilization,
    MaskedEnabled,
    Masked(crate::brush_editor::MaskedItem),
    Smudge(SmudgeItem),
    Liquify(LiquifyItem),
}

/// The single registry of which settings are mirrored into the Tool Settings
/// panel. Replaces the old loose `exposed`/`color_exposed`/
/// `masked_enabled_exposed`/`masked_exposed`/`texture_exposed`/
/// `stabilization_exposed` fields. Defaults: `General(Size)`, `General(Opacity)`
/// and Liquify `Size`/`Mode`/`Strength` start exposed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExposedSettings {
    set: std::collections::HashSet<ToolSettingId>,
}

impl Default for ExposedSettings {
    fn default() -> Self {
        let mut set = std::collections::HashSet::new();
        set.insert(ToolSettingId::General(OptionId::Size));
        set.insert(ToolSettingId::General(OptionId::Opacity));
        set.insert(ToolSettingId::Liquify(LiquifyItem::Size));
        set.insert(ToolSettingId::Liquify(LiquifyItem::Mode));
        set.insert(ToolSettingId::Liquify(LiquifyItem::Strength));
        ExposedSettings { set }
    }
}

impl ExposedSettings {
    pub fn is_exposed(&self, id: ToolSettingId) -> bool {
        self.set.contains(&id)
    }

    pub fn set_exposed(&mut self, id: ToolSettingId, on: bool) {
        if on {
            self.set.insert(id);
        } else {
            self.set.remove(&id);
        }
    }

    pub fn toggle(&mut self, id: ToolSettingId) {
        let on = !self.is_exposed(id);
        self.set_exposed(id, on);
    }

    /// Mutable access to the flag for a widget: inserts a default-false entry
    /// lazily so `EyeToggle::new(&mut exposed.flag_mut(id), ..)` works. The
    /// borrow ends when the caller drops it; the value is written in place.
    /// (Returns a new `&mut bool` view via `is_exposed`/`set_exposed` helpers —
    /// see `eye` below for the ergonomic entry point.)
    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
}
