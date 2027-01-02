//! crita-brush-engine — núcleo do brush engine do Crita.
//!
//! Algoritmos portados do Krita (libs/brush + plugins/paintops), desacoplados
//! de Qt/KisPaintDevice. GPL-3.0-or-later, mesma licença do Krita.
//!
//! Organização: UMA engine por paint op do Krita (ver `paintops`), cada uma
//! com o `paintopid` equivalente — é o que preserva a compatibilidade com
//! presets .kpp. Não misturar comportamentos entre engines.
//!
//! Nada aqui conhece janela, arquivo ou GPU: tudo opera sobre o trait `Surface`.

pub mod blend;
pub mod color;
pub mod composite;
pub mod curve;
pub mod liquify;
pub mod mask;
pub mod outline;
pub mod paintops;
pub mod pen;
pub mod preset;
pub mod sensors;
pub mod sparse;
pub mod stabilization;
pub mod stroke;
pub mod surface;
pub mod tip;

pub use blend::{blend_pixel_with_op, mix, src_over};
pub use color::pbm::pbm_mix;
pub use color::spectral::spectral_mix;
pub use color::{mix_colors, mix_colors_stable, ColorGradient, ColorMixMode, GradientStop};
pub use composite::{BlendCategory, BrushCompositeOp};
pub use curve::{CubicCurve, CurvePoint};
pub use liquify::{
    apply_liquify_dab, resample_rect, DisplacementField, LiquifyMode, LiquifyParams,
    ResampleFilter, FIELD_CELL_SIZE, FIELD_TILE_NODES,
};
pub use mask::{
    dab_bounds, dab_grid_bounds, dab_mask_size, AutoBrushMask, BrushTip, DabGeometry, MaskType,
    TipShape,
};
pub use outline::{
    auto_brush_outline, outline_from_gray_tile, tip_outline, unit_circle_outline, BrushOutline,
    OutlineTransform, MAX_OUTLINE_MASK_DIM,
};
pub use paintops::pixel::dynamics::outline_transform;
pub use paintops::{
    factory_for, registry, Airbrush, AutoMix, ColorDynamics, ColorSmudgeBrush, ColorSmudgeCurves,
    ColorSmudgeParams, CutoffPolicy, DeformBrush, MaskedBrush, MaskingBehavior, MaskingCompositeOp,
    OverlayProjectionProvider, PaintOp, PaintOpFactory, PaintThicknessMode, PaintingMode,
    PixelBrush, PixelBrushParams, PrecisionMode, SmudgeMode, SourceMode, StrokeState, Texture,
    TexturePattern, TextureScaleMult, TexturingMode, AIRBRUSH_RATE_MAX, AIRBRUSH_RATE_MIN,
};
pub use pen::{PenSample, TipType};
pub use preset::BrushPreset;
pub use sensors::{
    CurveMode, CurveOption, MirrorOption, SensorData, SensorId, SensorInput, StrokeMetrics,
    ValueComponents,
};
pub use sparse::{BandScratch, BandSurface, SparseImage, SPARSE_TILE_SIZE};
pub use stabilization::{Stabilization, StabilizationFilter, StabilizationMode, StrokeSample};
pub use stroke::{finish_smoothed, paint_smoothed, StrokeCommand, StrokeSession};
pub use surface::{Image, Rgba, SampleMode, Surface};
pub use tip::{
    BrushApplication, BrushType, GihHose, GihMode, GrayTile, RgbaTile, SampledTip, TipKind,
};
