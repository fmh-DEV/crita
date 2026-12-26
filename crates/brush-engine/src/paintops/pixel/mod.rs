//! Pixel Brush — port de plugins/paintops/defaultpaintops (KisBrushOp, Krita).
//!
//! Comportamento do Krita, sem extensões: carimba dabs da máscara ao longo do
//! traço com spacing × diâmetro. Cada dab compõe direto no layer com a
//! `KoCompositeOpAlphaDarken` **Creamy** (modo Normal do Pixel Brush): a cor
//! é `lerp(dst, src, mask·opacity)` e o alfa é a união dos dabs em direção a
//! `averageOpacity` (média móvel do traço, `alpha_darken_alpha`), com `flow`
//! como taxa de aproximação. É o que dá a sensação orgânica do Krita em
//! espaçamento denso (a borda acumula para a opacidade; não fica presa no
//! máximo de um dab). SEM smudge — isso é outro paint op
//! (`paintops::colorsmudge`).
//!
//! Dinâmica (Krita: KisPressureSizeOption / KisFlowOpacityOption2): Size,
//! Opacity e Flow são `CurveOption`s — strength + sensores com curva,
//! avaliados por dab sobre os acumulados do traço (`StrokeMetrics`). Opção
//! desmarcada (`is_checked = false`) é noop, como o checkbox do brush editor
//! do Krita — exceto Flow, que é NotCheckable no Krita (sempre aplicada).
//! O alfa final do dab é máscara × opacity × flow (Krita: dabOpacity ×
//! dabFlow em KisBrushOp::paintAt).
//!
//! Geometria do dab (ADR-0002, item 3c — Krita: KisDabShape + espelho do
//! KisDabCacheUtils): Ratio (escala vertical), Softness (fade da máscara),
//! Rotation (ângulo do dab, `rotationLikeValue` — o sensor DrawingAngle
//! alinha a elipse ao traço) e Mirror (espelho do dab) também são
//! `CurveOption`s avaliados por dab; desmarcados são noop (ratio 1,
//! softness 1, rotação 0, sem espelho), como no Krita.
//!
//! General do brush editor: além da geometria, Spacing (multiplica o passo,
//! KisSpacingOption), Scatter (offset aleatório por dab, KisScatterOption +
//! AxisX/AxisY) e Sharpness (limiar do alfa da máscara, KisSharpnessOption).
//! Sharpness porta só o `applyThreshold`: `alignOutlinePixels` depende de
//! posicionamento subpixel do dab, que a grade inteira desta engine não tem.
//! Lightness Strength não é portado: o auto brush do Krita ignora
//! `lightnessStrength` (KisAutoBrush::mask, Q_UNUSED); a opção só atua em
//! brush tips com Lightness mode — item 4 do ADR-0002.

mod coverage;
mod dab;
pub(crate) mod dynamics;
mod masked;
mod op;
mod params;
mod wash;

pub use op::{PixelBrush, FACTORY};
pub use params::{
    cut, Airbrush, AutoMix, ColorDynamics, CutoffPolicy, MaskedBrush, MaskingBehavior,
    MaskingCompositeOp, PaintingMode, PixelBrushParams, PrecisionMode, SourceMode, Texture,
    TexturePattern, TextureScaleMult, TexturingMode, AIRBRUSH_RATE_MAX, AIRBRUSH_RATE_MIN,
};

// Re-exported for the paintop registry / other engines that read the constant.
pub use params::PRECISION_AUTO_SIZE_THRESHOLD;

// The unit tests live in `tests.rs` as submodules of `pixel`; expose the
// crate-level types and the dynamics/params items they exercise.
#[cfg(test)]
mod test_prelude {
    pub(crate) use super::dynamics::*;
    pub(crate) use super::params::*;
    pub(crate) use crate::color::ColorMixMode;
    pub(crate) use crate::mask::BrushTip;
    pub(crate) use crate::paintops::PaintOp as _;
    pub(crate) use crate::pen::PenSample;
    pub(crate) use crate::sensors::StrokeMetrics;
    pub(crate) use crate::surface::{Rgba, Surface};
}
#[cfg(test)]
pub(crate) use test_prelude::*;

#[cfg(test)]
pub(crate) use op::set_force_generic;

#[cfg(test)]
mod tests;
