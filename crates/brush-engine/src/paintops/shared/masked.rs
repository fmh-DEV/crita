//! Masked-brush (secondary tip) parameters shared across paintops.
//! Moved verbatim from `pixel::params`.

use crate::mask::BrushTip;
use crate::sensors::{CurveOption, MirrorOption};
use crate::tip::{BrushType, SampledTip};

/// How the secondary tip is combined with the primary (Krita by default;
/// the CSP/Photoshop "dual brush" behavior is an optional, mutually exclusive
/// alternative).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaskingBehavior {
    /// 100% Krita (`KisMaskingBrushRenderer` + `KisMaskingBrushCompositeOp`):
    /// `opacity`/`flow` paint the `MaskingBuffer` via AlphaDarken
    /// (`alpha_darken_alpha`); the Blending Mode combines `dst` and `src`
    /// directly. E.g. Multiply with `opacity = 0.32` gives `0.0` outside the
    /// mask and at most `0.32` inside it.
    #[default]
    Krita,
    /// CSP / Photoshop "dual brush": `flow` accumulates secondary coverage to
    /// 1.0 in the buffer; `opacity` controls how strongly the blended result
    /// replaces the primary: `dst + opacity * (blended(dst, src) - dst)`.
    CspPhotoshop,
}

/// Composição entre a cobertura primária (`dst`) e a secundária acumulada
/// (`src`) da Masked Brush (Krita: `KisMaskingBrushCompositeOpFactory`). Os
/// nomes/ordem seguem o dropdown do Krita; operam em `0.0..=1.0` e são
/// protegidos contra 0/0 e NaN (fórmulas de `KoCompositeOpFunctions.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MaskingCompositeOp {
    /// `COMPOSITE_MULT` (default): `dst * src`.
    #[default]
    Multiply,
    /// `COMPOSITE_DARKEN`: `min(dst, src)`.
    Darken,
    /// `COMPOSITE_OVERLAY` (`cfOverlay`).
    Overlay,
    /// `COMPOSITE_COLOR_DODGE` (`cfColorDodge`).
    ColorDodge,
    /// `COMPOSITE_BURN` (`cfColorBurn`).
    Burn,
    /// `COMPOSITE_LINEAR_BURN`: `(dst + src - 1).max(0)`.
    LinearBurn,
    /// `COMPOSITE_LINEAR_DODGE`: `(dst + src).min(1)`.
    LinearDodge,
    /// `COMPOSITE_HARD_MIX` (`CFHardMixPhotoshop`): `1` if `dst+src >= 1` else `0`.
    HardMix,
    /// `COMPOSITE_HARD_MIX_SOFTER` (`CFHardMixSofterPhotoshop`):
    /// `clamp(3*dst - 2*(1 - src))` — the antialiased Photoshop hard mix.
    HardMixSofter,
    /// `COMPOSITE_SUBTRACT` (`cfSubtract`): `(dst - src).max(0)`.
    Subtract,
}

impl MaskingCompositeOp {
    /// Parses a Krita `MaskingCompositeOp` id (case-insensitive; accepts the
    /// `.kpp` strings like `"dodge"`, `"multiply"`, `"linear_dodge"`, …).
    /// Returns `None` for an unknown mode (caller reports it unsupported).
    pub fn from_krita_id(id: &str) -> Option<MaskingCompositeOp> {
        Some(match id.trim().to_ascii_lowercase().as_str() {
            "mul" | "mult" | "multiply" => MaskingCompositeOp::Multiply,
            "darken" => MaskingCompositeOp::Darken,
            "overlay" => MaskingCompositeOp::Overlay,
            "dodge" | "color_dodge" | "colordodge" => MaskingCompositeOp::ColorDodge,
            "burn" | "color_burn" | "colorburn" => MaskingCompositeOp::Burn,
            "linear_burn" => MaskingCompositeOp::LinearBurn,
            "linear_dodge" | "lighter" => MaskingCompositeOp::LinearDodge,
            "hard_mix" | "hard_mix_photoshop" => MaskingCompositeOp::HardMix,
            "hard_mix_softer" | "hard_mix_softer_photoshop" => MaskingCompositeOp::HardMixSofter,
            "subtract" => MaskingCompositeOp::Subtract,
            _ => return None,
        })
    }

    /// `blended(dst, src)` — the pure operator (both `0..=1`, clamped).
    #[inline]
    pub fn blended(self, dst: f32, src: f32) -> f32 {
        let d = dst.clamp(0.0, 1.0);
        let s = src.clamp(0.0, 1.0);
        match self {
            MaskingCompositeOp::Multiply => d * s,
            MaskingCompositeOp::Darken => d.min(s),
            MaskingCompositeOp::Overlay => {
                if d < 0.5 {
                    2.0 * d * s
                } else {
                    1.0 - 2.0 * (1.0 - d) * (1.0 - s)
                }
            }
            MaskingCompositeOp::ColorDodge => {
                if d <= 0.0 {
                    0.0
                } else if s >= 1.0 {
                    1.0
                } else {
                    (d / (1.0 - s)).min(1.0)
                }
            }
            MaskingCompositeOp::Burn => {
                if d >= 1.0 {
                    1.0
                } else if s <= 0.0 {
                    0.0
                } else {
                    (1.0 - (1.0 - d) / s).max(0.0)
                }
            }
            MaskingCompositeOp::LinearBurn => (d + s - 1.0).max(0.0),
            MaskingCompositeOp::LinearDodge => (d + s).min(1.0),
            MaskingCompositeOp::HardMix => {
                // Krita `CFHardMixPhotoshop::composeChannel` (STRICT `>`).
                if d + s > 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
            MaskingCompositeOp::HardMixSofter => (3.0 * d - 2.0 * (1.0 - s)).clamp(0.0, 1.0),
            MaskingCompositeOp::Subtract => (d - s).max(0.0),
        }
    }

    /// CSP/Photoshop composition: `dst + opacity * (blended - dst)` (opacity 0 ⇒
    /// the primary is untouched). Used only in `MaskingBehavior::CspPhotoshop`.
    #[inline]
    pub fn combine(self, dst: f32, src: f32, opacity: f32) -> f32 {
        let blended = self.blended(dst, src);
        let o = opacity.clamp(0.0, 1.0);
        (dst + o * (blended - dst)).clamp(0.0, 1.0)
    }

    pub fn label(self) -> &'static str {
        match self {
            MaskingCompositeOp::Multiply => "Multiply",
            MaskingCompositeOp::Darken => "Darken",
            MaskingCompositeOp::Overlay => "Overlay",
            MaskingCompositeOp::ColorDodge => "Color Dodge",
            MaskingCompositeOp::Burn => "Burn",
            MaskingCompositeOp::LinearBurn => "Linear Burn",
            MaskingCompositeOp::LinearDodge => "Linear Dodge",
            MaskingCompositeOp::HardMix => "Hard Mix (Photoshop)",
            MaskingCompositeOp::HardMixSofter => "Hard Mix Softer (Photoshop)",
            MaskingCompositeOp::Subtract => "Subtract",
        }
    }

    /// Krita's dropdown order.
    pub const ALL: [MaskingCompositeOp; 10] = [
        MaskingCompositeOp::Multiply,
        MaskingCompositeOp::Darken,
        MaskingCompositeOp::Overlay,
        MaskingCompositeOp::ColorDodge,
        MaskingCompositeOp::Burn,
        MaskingCompositeOp::LinearBurn,
        MaskingCompositeOp::LinearDodge,
        MaskingCompositeOp::HardMix,
        MaskingCompositeOp::HardMixSofter,
        MaskingCompositeOp::Subtract,
    ];
}

/// Segunda ponta completa da Masked Brush (Krita: `MaskingBrushData` +
/// `KisMaskingBrushRenderer`): tem a própria tip (Auto/Predefined/Text), o
/// próprio diâmetro, spacing e dinâmicas (opacity/flow/size/ratio/rotation/
/// mirror/scatter). A cobertura acumulada (`src`) é combinada com a primária
/// por um `MaskingCompositeOp`. Desligada = fast path (nenhum custo).
#[derive(Clone, Debug, PartialEq)]
pub struct MaskedBrush {
    pub enabled: bool,
    /// Krita (default) vs CSP/Photoshop dual-brush behavior (mutually exclusive).
    pub behavior: MaskingBehavior,
    /// Composição contra a cobertura primária (default `Multiply`).
    pub composite_op: MaskingCompositeOp,
    /// Tipo da ponta secundária (Auto/Predefined/Text), como a primária.
    pub brush_type: BrushType,
    /// Ponta procedural da secundária (espelha `PixelBrushParams.tip`).
    pub tip: BrushTip,
    /// Ponta amostrada da secundária (Predefined/Text).
    pub sampled: SampledTip,
    /// Diâmetro próprio da ponta secundária, em px.
    pub size: f32,
    /// Quando true, o diâmetro segue o do pincel principal por `master_size_ratio`
    /// (Krita: `useMasterSize` + `masterSizeCoeff`).
    pub use_master_size: bool,
    /// Razão `mask.size / primary.size` quando `use_master_size` (Krita: coeff).
    pub master_size_ratio: f32,
    /// Spacing próprio da segunda ponta (fração do diâmetro). O `tip.auto_spacing`
    /// continua valendo.
    pub spacing: f32,
    /// Opacidade da mistura na composição final (`combine`, 0..1; 0 = primária
    /// intacta). Krita: slider "Opacity" do Masked Brush.
    pub opacity: f32,
    pub opacity_option: CurveOption,
    /// Flow interno do acúmulo no buffer de máscara (AlphaDarken do renderer).
    pub flow: f32,
    pub flow_option: CurveOption,
    pub size_option: CurveOption,
    pub ratio_option: CurveOption,
    pub rotation_option: CurveOption,
    pub mirror_option: MirrorOption,
    pub scatter_option: CurveOption,
    pub scatter_x: bool,
    pub scatter_y: bool,
    /// Krita: `MaskingBrush/Preset/Spacing/Isotropic` — same step on both axes
    /// (based on the larger) instead of the anisotropic ellipse. Default `false`
    /// (Krita's default is anisotropic), matching current behavior.
    pub isotropic_spacing: bool,
}

impl Default for MaskedBrush {
    fn default() -> Self {
        // Defaults coerentes com o Krita: desligada, Multiply, diâmetro 24 px,
        // spacing 0.10, opacity/flow 1.0, size-opção com Pressure (como o Krita).
        MaskedBrush {
            enabled: false,
            behavior: MaskingBehavior::Krita,
            composite_op: MaskingCompositeOp::Multiply,
            brush_type: BrushType::Auto,
            tip: BrushTip::default(),
            sampled: SampledTip::default(),
            size: 24.0,
            use_master_size: false,
            master_size_ratio: 1.0,
            spacing: 0.10,
            opacity: 1.0,
            opacity_option: mask_not_checkable("maskopacity"),
            flow: 1.0,
            flow_option: mask_not_checkable("maskflow"),
            // Krita: the secondary tip's dynamics options are only ON when the
            // .kpp marks them (e.g. `MaskingBrush/Preset/PressureSize`). The
            // engine default has them all OFF — `CurveOption::new` starts
            // `is_checked = true` (a sensible NEW-option default), so uncheck
            // explicitly. `size_option` keeps a Pressure sensor as its initial
            // seed for when the preset enables it, but stays `is_checked=false`
            // until a preset turns it on.
            size_option: {
                let mut o = CurveOption::new("masksize").with_pressure_default();
                o.is_checked = false;
                o
            },
            ratio_option: {
                let mut o = CurveOption::new("maskratio");
                o.is_checked = false;
                o
            },
            rotation_option: {
                let mut o = CurveOption::new("maskrotation");
                o.is_checked = false;
                o
            },
            mirror_option: MirrorOption::new(),
            scatter_option: {
                let mut o = CurveOption::new("maskscatter");
                o.is_checked = false;
                // Krita: KisScatterOptionData — range 0..5, strength default = max
                // (the slider reads 0..=500 %, so 33 % sits near the left like
                // Krita, and `size_like_value` must not clamp at 1.0).
                o.strength = 5.0;
                o.strength_max = 5.0;
                o
            },
            scatter_x: false,
            scatter_y: false,
            isotropic_spacing: false,
        }
    }
}

/// A Masked Brush Opacity/Flow option: Krita "not checkable" — always applied,
/// `strength` fixed at 1.0 (the value is modulated by the curve only, never by a
/// second strength multiply).
fn mask_not_checkable(id: &str) -> CurveOption {
    let mut o = CurveOption::new(id);
    // "Not checkable": always active. `strength = 1.0` so there is no second
    // multiply (the base `mb.opacity`/`mb.flow` IS the strength). The MIN/MAX
    // stay 0..1 so the curve CAN reduce the factor — pinning min=max=1.0 (the
    // old code) clamped every curve to 1.0 and made Opacity/Flow dynamics inert.
    o.is_checked = true;
    o.strength = 1.0;
    o.strength_min = 0.0;
    o.strength_max = 1.0;
    o
}

impl MaskedBrush {
    pub fn is_active(&self) -> bool {
        self.enabled
    }

    /// Effective secondary diameter for a primary diameter `master_size`
    /// (Krita: `useMasterSize ? coeff * masterBrushSize : own size`).
    pub fn effective_size(&self, _master_size: f32) -> f32 {
        if self.use_master_size {
            (self.master_size_ratio * _master_size).max(0.5)
        } else {
            self.size.max(0.5)
        }
    }
}
