//! Color Smudge parameters: the legacy 8-field seed (kept for `tests/core.rs`,
//! `golden.rs` and `kpp/mod.rs`) plus the Krita 6.0.2.1 port fields.

use crate::color::ColorMixMode;
use crate::surface::Rgba;

/// Dynamic pressure/sensor curve options for Krita 6.0.2.1 Color Smudge.
/// Each option stores `strength = 1.0` so `size_like_value` yields a pure
/// 0..=1 multiplier applied on top of the scalar `ColorSmudgeParams` slider.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorSmudgeCurves {
    pub smudge_rate: crate::sensors::CurveOption,
    pub color_rate: crate::sensors::CurveOption,
    pub smudge_radius: crate::sensors::CurveOption,
}

impl Default for ColorSmudgeCurves {
    fn default() -> Self {
        // Krita's option ids are the `.kpp` key suffixes; the importer reads
        // `SmudgeRate*`, `ColorRate*` and `SmudgeRadius*` under these names.
        ColorSmudgeCurves {
            smudge_rate: crate::sensors::CurveOption::new("SmudgeRate"),
            color_rate: crate::sensors::CurveOption::new("ColorRate"),
            smudge_radius: crate::sensors::CurveOption::new("SmudgeRadius"),
        }
    }
}

/// `SmudgeRateMode` (Krita `KisSmudgeLengthOptionData::Mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SmudgeMode {
    /// `SmudgeRateMode = 0` (drag the canvas ink).
    #[default]
    Smearing,
    /// `SmudgeRateMode = 1` (average the sampled ink, then deposit).
    Dulling,
}

/// Color Smudge parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorSmudgeParams {
    // ---- legacy 8 fields (frozen for backward compatibility) ----
    pub size: f32,
    pub hardness: f32,
    pub opacity: f32,
    pub spacing: f32,
    pub color: Rgba,
    pub smudge: f32,
    pub smudge_mix: f32,
    pub deposit_rate: f32,

    // ---- Krita 6.0.2.1 port fields ----
    /// Use the faithful Krita port (`true`) or the legacy seed (`false`,
    /// default temporarily to keep `tests/golden/stroke.ppm` intact until CS3).
    pub krita_engine: bool,
    /// `SmudgeRateMode` (0 = Smearing, 1 = Dulling).
    pub mode: SmudgeMode,
    /// `SmudgeRateUseNewEngine` (`false` = MaskLegacy, `true` = Mask).
    pub use_new_engine: bool,
    /// `SmudgeRateSmearAlpha` (default `true`: COPY; `false`: OVER).
    pub smear_alpha: bool,
    /// `SmudgeRateValue` (0..=1).
    pub smudge_rate: f32,
    /// `SmudgeRate` strength max (used for the Legacy `maxColorRate`).
    pub max_smudge_rate: f32,
    /// `ColorRateValue` (0..=1).
    pub color_rate: f32,
    /// `SmudgeRadiusValue` already version-normalised (0..=1 new engine,
    /// 0..=3 legacy).
    pub smudge_radius: f32,
    /// Ink mixing mode (`None` = literal Krita linear lerp; `Spectral` = K-M
    /// 38 bands; `Pbm` = Pigment-Based Mixing).
    pub color_mix_mode: ColorMixMode,
}

impl Default for ColorSmudgeParams {
    fn default() -> Self {
        ColorSmudgeParams {
            size: 40.0,
            hardness: 0.6,
            opacity: 1.0,
            spacing: 0.15,
            color: Rgba::BLACK,
            smudge: 0.7,
            smudge_mix: 0.4,
            deposit_rate: 0.35,
            krita_engine: false,
            mode: SmudgeMode::Smearing,
            use_new_engine: false,
            smear_alpha: true,
            smudge_rate: 0.7,
            max_smudge_rate: 0.7,
            color_rate: 0.4,
            smudge_radius: 1.0,
            color_mix_mode: ColorMixMode::None,
        }
    }
}
