//! Per-dab dynamics: `DabDynamics`, `ColorFactors`, and the free helpers that
//! turn sensors/curves into the dab shape, colour and coverage (Krita:
//! KisBrushOp::paintAt). All pure f32 math, zero allocation on the hot path.

use crate::mask::{dab_grid_bounds, DabGeometry};
use crate::outline::OutlineTransform;
use crate::sensors::{wrap_value, CurveOption, SensorInput, StrokeMetrics};
use crate::surface::Rgba;
use crate::tip::GrayTile;

use super::params::*;

pub(crate) fn option_scale(
    option: &CurveOption,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> f32 {
    if option.is_checked {
        option.size_like_value(input, metrics, true) as f32
    } else {
        1.0
    }
}

/// Valor do flow para este dab (Krita: KisFlowOption.apply — NotCheckable,
/// sempre com strength, mesmo quando desmarcado).
pub(crate) fn flow_scale(
    option: &CurveOption,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> f32 {
    // Flow is checkable: unchecked = the base Flow % (the option's strength)
    // with no curve/sensors; checked = strength × curve.
    if option.is_checked {
        option.size_like_value(input, metrics, true) as f32
    } else {
        option.strength as f32
    }
}

/// `KisPaintOpUtils::calcAutoSpacing`: `coeff·(d<1 ? d : √d)`.
pub(crate) fn auto_spacing_coeff(d: f32, coeff: f32) -> f32 {
    coeff * if d < 1.0 { d } else { d.sqrt() }
}

/// Krita: `KisPaintOpPluginUtils::effectiveSpacing` —
/// `distanceSpacingEnabled = !airbrush.ignoreSpacing` **quando o Airbrush está
/// ligado** (senão o spacing por distância é sempre ativo). No crita o
/// "Override Spacing" da UI é o `ignoreSpacing` do Krita: marcado → o traço
/// **não** dispara dabs por distância (só o dab inicial do press e os dabs
/// por tempo do `airbrush_tick`); desmarcado → spacing normal coexiste com o
/// tempo.
pub(crate) fn distance_spacing_enabled(air: &Airbrush) -> bool {
    !(air.enabled && air.override_spacing)
}

/// Spacing por eixo em px **físicos** (Krita: `KisBrushBasedPaintOp::
/// effectiveSpacing` com `isotropicSpacing = false`, o default). O tamanho
/// característico do tip é medido em px de **documento** (a largura e a altura
/// intrínsecas, então `ratio` encurta o eixo menor); spikes > 2 usam a métrica
/// quadrada (`lieAboutDabShape`). O engine trabalha em px físicos, então o
/// resultado é multiplicado por `device_scale` (o transform de device do
/// Krita) e tem piso `0.5·device_scale` (MIN_DISTANCE_SPACING = 0.5 doc px).
///
/// A anisotropia é o que corrige as frestas de um pincel `ratio` baixo: num
/// traço vertical o passo é `√(height)`, não `√(width)`.
/// Static-tip convenience: uses `params.tip.ratio` (tests / callers without a
/// per-dab `dyn_`). The engine path is [`spacing_for`] → the dynamic ratio.
#[cfg(test)]
pub(crate) fn effective_spacing_px(
    params: &PixelBrushParams,
    scale: f32,
    spacing_val: f32,
) -> (f32, f32) {
    effective_spacing_px_ratio(params, scale, spacing_val, params.tip.ratio)
}

/// Like [`effective_spacing_px`] but with an explicit per-dab `ratio` (the
/// dynamic `dyn_.geometry.ratio`, which already folds in `params.tip.ratio`).
/// A dynamic Ratio option that thins the dab must also tighten the spacing on
/// the short axis, otherwise a 200 px circle's spacing is used for a thin
/// ellipse and the stroke gets dotted/seamed (e.g. `SK2-06`, whose tip ratio is
/// 1.0 with the thinning done entirely by a tilt-driven `Ratio` curve).
#[cfg(test)]
pub(crate) fn effective_spacing_px_ratio(
    params: &PixelBrushParams,
    scale: f32,
    spacing_val: f32,
    ratio: f32,
) -> (f32, f32) {
    // Static convention: the tip's own angle (no dynamic Rotation option).
    effective_spacing_px_ratio_rot(params, scale, spacing_val, ratio, params.tip.angle)
}

/// Rotation-aware spacing. For Predefined/Text BITMAP tips Krita's
/// `characteristicSize` is the **axis-aligned bounding box of the tip AFTER
/// rotation** (`transform.mapRect(originalRect).size()`, with
/// `normalizeAngle(shape.rotation() + brush@angle)`), so a 117x512 tip at 15 deg
/// is 136x292 px, not 65x284 — the step must use the AABB, otherwise the narrow
/// pre-rotation axis (26 px) makes the stroke ~2x too dense. Auto / spikes>2
/// tips keep the plain (non-AABB) behaviour.
pub(crate) fn effective_spacing_px_ratio_rot(
    params: &PixelBrushParams,
    scale: f32,
    spacing_val: f32,
    ratio: f32,
    rotation: f32,
) -> (f32, f32) {
    let ds = params.device_scale.max(1.0);
    let width_doc = (params.size * scale) / ds;
    // Predefined/Text bitmap tips: Krita (`KisBrushBasedPaintOp::effectiveSpacing`
    // via `characteristicSize`) uses the tip's NATIVE aspect ratio — the long
    // bitmap axis spans the full diameter, the short axis is scaled by
    // `min/max` (e.g. a 117x512 tip at size 240 => 54.9 x 240.4, NOT 240 x 240;
    // `size` = max(w,h) from the importer, see `predefined_size_is_scale_*`).
    // Auto tips keep the plain ratio behaviour.
    let bitmap_aspect: Option<f32> = if matches!(
        params.brush_type,
        crate::tip::BrushType::Predefined | crate::tip::BrushType::Text
    ) && params.sampled.bitmap.is_valid()
    {
        let bw = params.sampled.bitmap.width;
        let bh = params.sampled.bitmap.height;
        if bw == 0 || bh == 0 {
            None
        } else if bw >= bh {
            Some(bh as f32 / bw as f32)
        } else {
            Some(bw as f32 / bh as f32)
        }
    } else {
        None
    };
    // Krita `KisPaintOpUtils::effectiveSpacing` (kis_paintop_utils.cpp:23-24, 42):
    // under `autoSpacing` the base step is calcAutoSpacing(d, coeff) (the base
    // `spacing` value does not multiply it), and `extraScale` =
    // spacingOption->apply(pi) multiplies AFTERWARDS (`spacing *= extraScale`),
    // just as it does on the non-auto branch below.
    let (wx_doc, wy_doc) = if let Some(short_frac) = bitmap_aspect {
        let (w0, h0) = if params.sampled.bitmap.width >= params.sampled.bitmap.height {
            (width_doc, width_doc * short_frac * ratio.clamp(0.0, 1.0))
        } else {
            (width_doc * short_frac, width_doc * ratio.clamp(0.0, 1.0))
        };
        // Krita `characteristicSize` = AABB of the ROTATED tip: |w0*cos|+|h0*sin|.
        let c = rotation.cos().abs();
        let s = rotation.sin().abs();
        (w0 * c + h0 * s, w0 * s + h0 * c)
    } else if params.tip.spikes > 2 {
        (width_doc, width_doc)
    } else {
        (width_doc, width_doc * ratio.clamp(0.0, 1.0))
    };
    let (base_x, base_y) = if params.tip.auto_spacing {
        (
            auto_spacing_coeff(wx_doc, params.tip.auto_spacing_coeff) * spacing_val,
            auto_spacing_coeff(wy_doc, params.tip.auto_spacing_coeff) * spacing_val,
        )
    } else {
        (
            wx_doc * params.spacing * spacing_val,
            wy_doc * params.spacing * spacing_val,
        )
    };
    let min = 0.5 * ds;
    let (sx, sy) = ((base_x * ds).max(min), (base_y * ds).max(min));
    // Krita: `Spacing/Isotropic` — the same step on both axes (based on the
    // larger one) instead of the anisotropic ellipse.
    if params.isotropic_spacing {
        let m = sx.max(sy);
        (m, m)
    } else {
        (sx, sy)
    }
}

/// Spacing efetivo `(step_x, step_y)` para um dab com a dinâmica corrente.
/// Usa o diâmetro já calculado por `dynamics` (mesma fonte que o raio) e as
/// opções de Spacing/ratio sensíveis à pressão — é o `effectiveSpacing(scale,
/// rotation, ...)` que o Krita chama em `paintAt`, **por dab**.
pub(crate) fn spacing_for(
    params: &PixelBrushParams,
    dyn_: &DabDynamics,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> (f32, f32) {
    let spacing_val = option_scale(&params.spacing_option, input, metrics);
    // Use the per-dab (dynamic) ratio AND the per-dab total rotation
    // (`dyn_.geometry.rotation` = tip.angle + Rotation option) so the
    // Predefined-tip step follows Krita's post-rotation AABB.
    effective_spacing_px_ratio_rot(
        params,
        dyn_.size,
        spacing_val,
        dyn_.geometry.ratio,
        dyn_.geometry.rotation,
    )
}

/// Krita `effectiveSpacing` + `KisSpacingInformation` split: `(sx, sy)` from the
/// STATIC tip geometry angle (`shape.rotation() == 0` inside
/// `KisBrush::characteristicSize`, which adds `brush@angle`), and the dynamic
/// Rotation option angle carried separately by `KisSpacingInformation` (the
/// anisotropic walker rotates `diff` by this angle before the ellipse test).
pub(crate) fn spacing_and_rot_for(
    params: &PixelBrushParams,
    dyn_: &DabDynamics,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> (f32, f32, f32) {
    let spacing_val = option_scale(&params.spacing_option, input, metrics);
    let (sx, sy) = effective_spacing_px_ratio_rot(
        params,
        dyn_.size,
        spacing_val,
        dyn_.geometry.ratio,
        params.tip.angle,
    );
    let rot = if params.rotation_option.is_checked {
        rotation_angle(&params.rotation_option, input, metrics)
    } else {
        0.0
    };
    (sx, sy, rot)
}

/// Marca (inclusive, px do documento) tocada por um dab na posição `pos`
/// com a dinâmica `dyn_`. Mesmo `dab_grid_bounds` da máscara (grade
/// rotacionada, spikes > 2 quadrada) e o deslocamento do scatter, com
/// margem para AA + subpixel; clampada a `size = [w, h]`. Alocação zero;
/// usada só para o dirty rect do `airbrush_tick` (a engine sabe o bbox, a
/// UI só re-uploada).
pub(crate) fn dab_bbox(
    params: &PixelBrushParams,
    dyn_: &DabDynamics,
    pos: (f32, f32),
    size: [usize; 2],
) -> ([usize; 2], [usize; 2]) {
    let radius = (params.size * dyn_.size * 0.5).max(0.5);
    // A sampled tip (Predefined/Text) has no spikes: its footprint is plain
    // `dab_bounds`, unlike the Auto path's square-grid-for-spikes>2 rule.
    let spikes = if params.brush_type == crate::tip::BrushType::Auto {
        params.tip.spikes
    } else {
        2
    };
    let (hx, hy, _, _) = dab_grid_bounds(radius, &dyn_.geometry, spikes);
    // O dab em si é deslocado pelo scatter (Krita: cursor + scatter).
    let (cx, cy) = (pos.0 + dyn_.scatter.0, pos.1 + dyn_.scatter.1);
    // 1 px de AA na máscara (mask.rs) + 1 px de subpixel (splitCoordinate).
    let pad = 2.0;
    let clamp = |v: f32, n: usize| -> usize {
        let hi = n.saturating_sub(1);
        v.round().clamp(0.0, hi as f32) as usize
    };
    let min = [
        clamp((cx - hx).floor() - pad, size[0]),
        clamp((cy - hy).floor() - pad, size[1]),
    ];
    let max = [
        clamp((cx + hx).ceil() + pad, size[0]),
        clamp((cy + hy).ceil() + pad, size[1]),
    ];
    (min, max)
}

/// Ângulo do dab em radianos (Krita: KisRotationOption::apply com
/// canvasRotation = 0 e sem mirror de canvas — não existem no core:
/// normalizedBaseAngle = 0, absoluteAxesFlipped = false,
/// scalingPartCoeff = -1; resultado passa por `value = 1 − value` e
/// normalizeAngle(value·π)). Opção desmarcada → 0.
/// Em hover (`input.hovering`, Krita `isHoveringMode`) passa `disableScalingPart`
/// para `rotationLikeValue` (`KisRotationOption.cpp:40-46`): desliga sensores de
/// escala (Pressure/Speed/Fade) preservando DrawingAngle e sensores aditivos.
pub(crate) fn rotation_angle(
    option: &CurveOption,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> f32 {
    if !option.is_checked {
        return 0.0;
    }
    let v = option.rotation_like_value(input, metrics, 0.0, false, -1.0, input.hovering);
    wrap_value((1.0 - v) * std::f64::consts::PI, 0.0, std::f64::consts::TAU) as f32
}

/// Dynamic outline transform for the brush cursor (Krita `KisCurrentOutlineFetcher::fetchOutline`
/// size/rotation/mirror evaluation): size multiplier from `size_option`, angle from
/// `tip.angle + rotation_angle` (which honors `input.hovering`), and mirror `(h, v)` flags.
/// No ratio multiplier — aspect ratio lives in the cached base silhouette.
pub fn outline_transform(
    params: &PixelBrushParams,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> OutlineTransform {
    let (mirror_h, mirror_v) = params.mirror_option.apply(input, metrics);
    OutlineTransform {
        size_scale: option_scale(&params.size_option, input, metrics),
        rotation: params.tip.angle + rotation_angle(&params.rotation_option, input, metrics),
        mirror_h,
        mirror_v,
    }
}

/// Offset aleatório do dab (Krita: KisScatterOption::apply). O Krita usa o
/// randomSource do KisPaintInformation; aqui, o RNG determinístico do
/// StrokeMetrics. Desmarcada ou sem eixos → (0, 0), sem consumir sorteios.
pub(crate) fn scatter_offset(
    params: &PixelBrushParams,
    input: &SensorInput,
    metrics: &mut StrokeMetrics,
    radius: f32,
    geometry: &DabGeometry,
) -> (f32, f32) {
    let option = &params.scatter_option;
    if !option.is_checked || (!params.scatter_x && !params.scatter_y) {
        return (0.0, 0.0);
    }
    let (_, _, width, height) = dab_grid_bounds(radius, geometry, params.tip.spikes);
    let diameter = width.max(height) as f64;
    let amount = option.size_like_value(input, metrics, true);
    let jitter =
        |metrics: &mut StrokeMetrics| (2.0 * metrics.random_normalized() - 1.0) * diameter * amount;
    if params.scatter_x && params.scatter_y {
        let x = jitter(metrics);
        let y = jitter(metrics);
        (x as f32, y as f32)
    } else if params.scatter_x {
        let j = jitter(metrics);
        (
            (j * input.drawing_angle.cos()) as f32,
            (j * input.drawing_angle.sin()) as f32,
        )
    } else {
        let j = jitter(metrics);
        (
            (-j * input.drawing_angle.sin()) as f32,
            (j * input.drawing_angle.cos()) as f32,
        )
    }
}

/// Krita: KisSharpnessOption::applyThreshold — fora da faixa suave, o alfa
/// vira 0/1. `sharpness` é o valor já computado da opção (0..1).
pub(crate) fn apply_sharpness(alpha: f32, sharpness: Option<f32>, softness: u8) -> f32 {
    let Some(sharpness) = sharpness else {
        return alpha;
    };
    let tolerance = 1.0 - sharpness;
    if alpha > tolerance {
        1.0
    } else if alpha <= (100.0 - softness as f32) / 100.0 * tolerance {
        0.0
    } else {
        alpha
    }
}

/// Os valores dinâmicos de um dab (Krita: o conjunto que
/// KisBrushOp::paintAt avalia por dab — scale/ratio/rotation viram o
/// KisDabShape, softness vai para o KisAutoBrush, mirror espelha o dab,
/// scatter desloca o cursor e sharpness limita o alfa da máscara).
pub(crate) struct DabDynamics {
    pub(crate) size: f32,
    pub(crate) opacity: f32,
    pub(crate) flow: f32,
    pub(crate) geometry: DabGeometry,
    pub(crate) scatter: (f32, f32),
    pub(crate) sharpness: Option<f32>,
    /// Seed per-dab para randomness/density do Brush Tip (0 = sem sorteio).
    pub(crate) tip_seed: u64,
    /// Força da textura deste dab (0 = sem textura, fast path). Já combina
    /// `texture.strength` com a `texture_option` quando ligada.
    pub(crate) texture_strength: f32,
    /// Força efetiva da remapeação de luminosidade deste dab (0..=1).
    pub(crate) lightness_strength: f32,
    /// Fonte de cor do dab (Krita colorSource). `PlainColor` = usa o
    /// `color`/gradiente resolvido; os demais geram por dab/pixel.
    pub(crate) source_mode: SourceMode,
    /// Fator do gradiente (0..1) deste dab (source option sensor).
    pub(crate) source_factor: f32,
    /// Cor secundária (background) para Gradient.
    pub(crate) background: Rgba,
    /// Seed por dab para Uniform/Total random/Pattern (0 = sem sorteio).
    pub(crate) source_seed: u64,
    /// Precisão efetiva do posicionamento (0..=1) deste dab, resolvida a partir
    /// do diâmetro efetivo. 1 = subpixel puro (fast path); <1 arredonda o
    /// centro proporcionalmente. Nunca aloca.
    pub(crate) precision: f32,
    /// Selected `.gih` frame index for this dab (0 for single-frame tips). The
    /// frame is chosen here (`select_frame`); only Random consumes the RNG.
    pub(crate) gih_frame: u32,
}

/// Krita: KisPaintOpUtils::paintFan — step (radians) of the drawing-angle
/// sensor with fan corners on, if any option has one active.
pub(crate) fn fan_corners_step(params: &PixelBrushParams) -> Option<f64> {
    let options = [
        &params.size_option,
        &params.opacity_option,
        &params.flow_option,
        &params.spacing_option,
        &params.ratio_option,
        &params.softness_option,
        &params.rotation_option,
        &params.scatter_option,
        &params.sharpness_option,
        &params.mirror_option.option,
    ];
    options.iter().find_map(|option| {
        option
            .sensors
            .iter()
            .find(|s| {
                s.is_active && s.id == crate::sensors::SensorId::DrawingAngle && s.fan_corners
            })
            .map(|s| f64::from(s.fan_corners_step.max(1)) * std::f64::consts::PI / 180.0)
    })
}

/// Interpolates two angles the short way (radians).
pub(crate) fn lerp_angle(a: f64, b: f64, t: f64) -> f64 {
    a + shortest_angle(a, b) * t
}

/// Shortest signed angular distance, in (-pi, pi].
pub(crate) fn shortest_angle(from: f64, to: f64) -> f64 {
    let d = (to - from).rem_euclid(std::f64::consts::TAU);
    if d > std::f64::consts::PI {
        d - std::f64::consts::TAU
    } else {
        d
    }
}

pub(crate) fn dynamics(
    params: &PixelBrushParams,
    input: &SensorInput,
    metrics: &mut StrokeMetrics,
) -> DabDynamics {
    let (mirror_h, mirror_v) = params.mirror_option.apply(input, metrics);
    let size = option_scale(&params.size_option, input, metrics);
    let geometry = DabGeometry {
        // Krita: shape.ratio() (paint op) × o ratio do brush tip
        ratio: option_scale(&params.ratio_option, input, metrics) * params.tip.ratio,
        // Krita: shape.rotation() (paint op, sensores/curvas) + KisBrush angle
        rotation: params.tip.angle + rotation_angle(&params.rotation_option, input, metrics),
        softness: option_scale(&params.softness_option, input, metrics),
        mirror_h,
        mirror_v,
        // O buffer do canvas é físico; o AA/supersampling do Krita é em px
        // de documento. O preview lógico deixa 1.0.
        device_scale: params.device_scale.max(1.0),
    };
    // Krita: KisBrush::lieAboutDabShape squares only the dab *grid* for
    // spikes > 2; the mask still uses the real ratio (see `dab_grid_bounds`).
    let radius = (params.size * size * 0.5).max(0.5);
    // Precisão efetiva deste dab pelo diâmetro em px de DOCUMENTO (o mesmo
    // espaço do `effective_spacing_px`). Zero alocação — só aritmética f32.
    let diameter_doc = (params.size * size) / params.device_scale.max(1.0);
    // Krita (kis_brushop.cpp): há posição imprecisa quando scatter, rotation
    // (por sensor/curva) ou airbrush estão ativos. Só o modo `Auto` usa isto
    // (para cair no nível 3 em dabs grandes); no fixo é irrelevante.
    let has_imprecise_position = params.scatter_option.is_checked
        || params.rotation_option.is_checked
        || params.airbrush.enabled;
    let precision = params
        .precision
        .effective(diameter_doc, has_imprecise_position);
    let scatter = scatter_offset(params, input, metrics, radius, &geometry);
    let sharpness = if params.sharpness_option.is_checked {
        Some(
            params
                .sharpness_option
                .size_like_value(input, metrics, true) as f32,
        )
    } else {
        None
    };
    let tip_seed = if params.tip.randomness > 0.0 || params.tip.density < 1.0 {
        (metrics.random_normalized() * u64::MAX as f64) as u64
    } else {
        0
    };
    // Textura: base = texture.strength; se a opção está marcada, o strength
    // dinâmico (sensores/curva) multiplica. 0 = fast path (sem amostragem).
    let texture_strength = if params.texture.enabled {
        let dynamic = if params.texture_option.is_checked {
            params.texture_option.size_like_value(input, metrics, true) as f32
        } else {
            1.0
        };
        (params.texture.strength * dynamic).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let lightness_strength = if params.lightness_strength_option.is_checked {
        params
            .lightness_strength_option
            .size_like_value(input, metrics, true)
            .clamp(0.0, 1.0) as f32
    } else {
        params.lightness_strength_option.strength.clamp(0.0, 1.0) as f32
    };
    // Source: factor for Gradient (source option sensor), plus a per-dab seed
    // for the random/pattern sources (consumed only when those modes are on).
    let source_factor = if params.color_dynamics.source.is_checked {
        (params
            .color_dynamics
            .source
            .size_like_value(input, metrics, true) as f32)
            .clamp(0.0, 1.0)
    } else {
        0.0
    };
    let source_mode = params.color_dynamics.source_mode;
    let source_seed = match source_mode {
        SourceMode::UniformRandom | SourceMode::TotalRandom | SourceMode::Pattern => {
            (metrics.random_normalized() * u64::MAX as f64) as u64
        }
        _ => 0,
    };
    // Multi-frame `.gih`: pick this dab's frame. Only Random consumes the RNG
    // (single-frame tips and other modes keep the exact same RNG stream).
    let gih_frame = if params.sampled.has_multiple_frames() {
        let counter = metrics.next_gih_counter();
        let rand01 = if params
            .sampled
            .hose
            .as_ref()
            .is_some_and(|h| h.uses_random())
        {
            metrics.random_normalized() as f32
        } else {
            0.0
        };
        params.sampled.select_frame(counter, rand01, input)
    } else {
        0
    };
    DabDynamics {
        size,
        opacity: option_scale(&params.opacity_option, input, metrics),
        flow: flow_scale(&params.flow_option, input, metrics),
        geometry,
        scatter,
        sharpness,
        tip_seed,
        texture_strength,
        lightness_strength,
        source_mode,
        source_factor,
        background: params.background,
        source_seed,
        precision,
        gih_frame,
    }
}

/// Resolve the per-dab base colour from the source mode. For per-pixel modes
/// (TotalRandom, Pattern, LockedPattern) the returned colour is a *seed*: the
/// pixel loop substitutes per-pixel variation. No allocation.
pub(crate) fn source_color(mode: SourceMode, base: Rgba, bg: Rgba, factor: f32, seed: u64) -> Rgba {
    match mode {
        SourceMode::PlainColor => base,
        SourceMode::Gradient => {
            // fg -> bg by the source factor (first colour at 0, per Krita).
            let t = factor.clamp(0.0, 1.0);
            Rgba {
                r: base.r + (bg.r - base.r) * t,
                g: base.g + (bg.g - base.g) * t,
                b: base.b + (bg.b - base.b) * t,
                a: base.a,
            }
        }
        SourceMode::UniformRandom => {
            // One random colour per dab (stable within the dab).
            let mut h = seed.wrapping_mul(0x9E3779B97F4A7C15);
            h ^= h >> 29;
            let c = |k: u64| (h.wrapping_mul(k) >> 40) as f32 / (1u64 << 24) as f32;
            Rgba {
                r: c(1),
                g: c(7),
                b: c(13),
                a: base.a,
            }
        }
        // Per-pixel modes: the loop varies the colour by pixel hash from `seed`.
        SourceMode::TotalRandom | SourceMode::Pattern | SourceMode::LockedPattern => base,
    }
}

/// Per-pixel colour for the noisy/pattern sources, hashed from the dab seed and
/// the pixel position (canvas coords for Pattern, dab-local for LockedPattern
/// and TotalRandom). Deterministic, no allocation.
pub(crate) fn source_pixel_color(
    mode: SourceMode,
    base: Rgba,
    seed: u64,
    wx: u32,
    wy: u32,
) -> Rgba {
    let hash = |x: u32, y: u32| -> u64 {
        let mut h = seed
            ^ (u64::from(x).wrapping_mul(0x9E3779B1))
            ^ (u64::from(y).wrapping_mul(0x85EBCA77));
        h ^= h >> 33;
        h = h.wrapping_mul(0xFF51AFD7ED558CCD);
        h ^= h >> 29;
        h
    };
    match mode {
        SourceMode::TotalRandom => {
            let h = hash(wx, wy);
            let c = |k: u64| (h.wrapping_mul(k) >> 40) as f32 / (1u64 << 24) as f32;
            Rgba {
                r: c(1),
                g: c(7),
                b: c(13),
                a: base.a,
            }
        }
        SourceMode::Pattern | SourceMode::LockedPattern => {
            // Procedural tile (checker/noise) multiplying the base colour.
            let mut h = hash(wx / 8, wy / 8);
            h ^= h >> 33;
            let t = (h >> 40) as f32 / (1u64 << 24) as f32; // 0..1 noise tile
            let k = 1.0 - t;
            Rgba {
                r: base.r * k,
                g: base.g * k,
                b: base.b * k,
                a: base.a,
            }
        }
        _ => base,
    }
}

/// RGB→HSV (h em 0..1), sem NaN. Cores acromáticas retornam h=0.
pub(crate) fn rgb_to_hsv(c: [f32; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (c[0], c[1], c[2]);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        (((b - r) / d) + 2.0) / 6.0
    } else {
        (((r - g) / d) + 4.0) / 6.0
    };
    let s = if max <= 1e-6 { 0.0 } else { d / max };
    (h.rem_euclid(1.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// HSV→RGB (h em 0..1). Todos os canais clampados a 0..1, sem NaN.
pub(crate) fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    // Sanitiza entradas: NaN/Inf viram neutros (h=0, s=0, v clampado).
    let h = if h.is_finite() { h } else { 0.0 };
    let s = if s.is_finite() { s } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };
    let h = h.rem_euclid(1.0) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let i = h.floor();
    let f = h - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match (i as i32).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// Cor de um dab com as dinâmicas de cor aplicadas (Krita: opções por dab).
/// `phase` em 0..1 (progresso do traço) modula HSV/darken/mix; matemática
/// enxuta, tudo clampado, sem alocação. Desligado = devolve `base` intacto.
/// Per-dab colour dynamics from the evaluated option values (0..1), matching
/// the Krita semantics: each of Darken/Mix/HSV is driven by its sensor/curve
/// value for THIS dab (`strength * curve_value`), not by the stroke phase.
/// `phase` is only used for HSV's deterministic oscillation (so Hue/Sat/Value
/// vary smoothly along the stroke instead of repeating per segment).
/// Per-dab evaluated colour-dynamic factors (0..1 each), in the order Krita
/// evaluates them (KisPaintInformation per dab).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ColorFactors {
    /// Darken fraction 0..1 (Krita: `computeSizeLikeValue`).
    pub(crate) darken: f32,
    /// Mix fraction 0..1 (Krita: `computeSizeLikeValue`, 1 = foreground).
    pub(crate) mix: f32,
    /// Hue rotation -1..1 (Krita: `computeRotationLikeValue(0,false,1,false)`).
    /// `±1` = ±180°.
    pub(crate) hue: f32,
    /// Saturation curve value 0..1 (Krita: `computeSizeLikeValue`); the HSV
    /// delta remap happens in `apply_color_dynamics`.
    pub(crate) sat: f32,
    /// Value curve value 0..1 (Krita: `computeSizeLikeValue`).
    pub(crate) val: f32,
}

/// Krita `KisHSVOption::apply` remap for saturation/value: from the 0..1
/// `computeSizeLikeValue` to a -1..1 HSV delta, honoring `strength`:
/// `v = (value*strength + (0.5 - strength*0.5)) * 2 - 1`.
#[inline]
fn hsv_delta(value: f32, strength: f32) -> f32 {
    ((value * strength + (0.5 - strength * 0.5)) * 2.0 - 1.0).clamp(-1.0, 1.0)
}

pub(crate) fn apply_color_dynamics(
    cd: &ColorDynamics,
    base: Rgba,
    bg: Rgba,
    f: ColorFactors,
    _phase: f32,
) -> Rgba {
    if !cd.is_active() {
        return base;
    }
    let mut c = [base.r, base.g, base.b];
    // Darken (Krita: KisDarkenOption → darken adjustment with
    // `shade = 255 - 255*computeSizeLikeValue`, i.e. linear scale of the RGB
    // channels by `shade/255 = 1 - value`).
    let darken = f.darken.clamp(0.0, 1.0);
    if cd.darken.is_checked && darken > 0.0 {
        let k = 1.0 - darken;
        c = [c[0] * k, c[1] * k, c[2] * k];
    }
    // Mix (Krita: KisPlainColorSource::selectColor: weight = mix, colour =
    // lerp(background, foreground, mix)). mix==1 → foreground.
    if cd.mix.is_checked && cd.mix.strength > 0.0 {
        let m = f.mix.clamp(0.0, 1.0);
        c = [
            bg.r + (c[0] - bg.r) * m,
            bg.g + (c[1] - bg.g) * m,
            bg.b + (c[2] - bg.b) * m,
        ];
    }
    // Hue / Saturation / Value (Krita: KisHSVOption → hsv_adjustment). Hue is a
    // rotation in -1..1 where ±1 = ±180°; sat/val are -1..1 deltas.
    let hsv_active = (cd.hsv.is_checked && cd.hsv.strength > 0.0)
        || (cd.sat.is_checked && cd.sat.strength > 0.0)
        || (cd.val.is_checked && cd.val.strength > 0.0);
    if hsv_active {
        let (mut h, mut s, mut v) = rgb_to_hsv(c);
        if cd.hsv.is_checked && cd.hsv.strength > 0.0 {
            // Hue rotation: `h_rot` in -1..1 → ±0.5 turn (±180°).
            h = (h + f.hue.clamp(-1.0, 1.0) * 0.5).rem_euclid(1.0);
        }
        if cd.sat.is_checked && cd.sat.strength > 0.0 {
            s = (s + hsv_delta(f.sat.clamp(0.0, 1.0), cd.sat.strength as f32)).clamp(0.0, 1.0);
        }
        if cd.val.is_checked && cd.val.strength > 0.0 {
            // Krita `HSVTransform` (kis_hsv_adjustment.cpp): the value moves
            // PROPORTIONALLY toward 1 when dv >= 0 (curve value > 0.5 brightens)
            // and toward 0 when dv < 0 (curve value < 0.5 darkens):
            //   v += |dv| * (dst - v),  dst = (dv >= 0 ? 1 : 0)
            //   dv >= 0 -> v + dv*(1-v);  dv < 0 -> v + dv*v
            let dv = hsv_delta(f.val.clamp(0.0, 1.0), cd.val.strength as f32);
            v = if dv >= 0.0 {
                v + dv * (1.0 - v)
            } else {
                v + dv * v
            }
            .clamp(0.0, 1.0);
        }
        c = hsv_to_rgb(h, s, v);
    }
    Rgba {
        r: c[0].clamp(0.0, 1.0),
        g: c[1].clamp(0.0, 1.0),
        b: c[2].clamp(0.0, 1.0),
        a: base.a,
    }
}

/// Evaluate the three color dynamics for a dab into their (0..1) factors,
/// matching the engine's other options: `strength * curve_value` via
/// `size_like_value` (0 when the option is unchecked).
pub(crate) fn eval_color_dynamics(
    cd: &ColorDynamics,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> ColorFactors {
    let val = |opt: &CurveOption| -> f32 {
        if opt.is_checked {
            (opt.size_like_value(input, metrics, true) as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    // Saturation/Value use the RAW curve value (0..1, no strength): Krita's
    // `KisHSVOption::apply` applies `strength` exactly once, in the delta remap
    // `(value*strength + 0.5 - 0.5*strength)*2-1`. Folding strength into the
    // value as well would squash the range to [-strength, -strength/2] (always
    // darkening), which is not what Krita does — hence the raw value here.
    let curve01 = |opt: &CurveOption| -> f32 {
        if opt.is_checked {
            (opt.size_like_value(input, metrics, false) as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    // Hue carries a rotation (-1..1), like KisHSVOption::apply: it uses
    // `computeRotationLikeValue(info, 0, false, 1.0, false)` — `strength` is
    // folded in via the constant, so the result already spans ±180°.
    let hue = if cd.hsv.is_checked {
        (cd.hsv
            .rotation_like_value(input, metrics, 0.0, false, 1.0, false) as f32)
            .clamp(-1.0, 1.0)
    } else {
        0.0
    };
    ColorFactors {
        darken: val(&cd.darken),
        mix: val(&cd.mix),
        hue,
        sat: curve01(&cd.sat),
        val: curve01(&cd.val),
    }
}

/// One-pole low-pass (exponential moving average) of the per-dab color
/// factors. Deterministic, in-place (`ema` = [darken, mix, hsv]), no
/// allocation. Only active dynamics are smoothed; inactive keep their raw
/// value (disabling one never perturbs the others).
pub(crate) fn smooth_color_factors(
    ema: &mut [f32; 5],
    cd: &ColorDynamics,
    f: ColorFactors,
) -> ColorFactors {
    const A: f32 = 0.2;
    let ema_one = |slot: &mut f32, raw: f32, active: bool| -> f32 {
        if !active {
            *slot = -1.0; // reset when the dynamic is off
            return raw;
        }
        if *slot < 0.0 {
            *slot = raw;
        } else {
            *slot += (raw - *slot) * A;
        }
        *slot
    };
    ColorFactors {
        darken: ema_one(&mut ema[0], f.darken, cd.darken.is_checked),
        mix: ema_one(&mut ema[1], f.mix, cd.mix.is_checked),
        hue: ema_one(&mut ema[2], f.hue, cd.hsv.is_checked),
        sat: ema_one(&mut ema[3], f.sat, cd.sat.is_checked),
        val: ema_one(&mut ema[4], f.val, cd.val.is_checked),
    }
}

/// Deterministic sub-level dithering for slow colour gradients (the Mix/Darken
/// ramps advance < 1 level of 8-bit per pixel, so a floating gradient shows
/// banding on the zoomed display). Adds a hashed offset in (-0.5, 0.5) of one
/// 8-bit level to each colour channel, per pixel — no allocation, no RNG
/// state, and identical every frame (so replay stays deterministic).
#[inline]
pub(crate) fn dither_level(px: u32, py: u32, channel: u32) -> f32 {
    let mut h: u64 = (u64::from(px).wrapping_mul(0x9E37_79B1))
        ^ (u64::from(py).wrapping_mul(0x85EB_CA77))
        ^ (u64::from(channel).wrapping_mul(0xC2B2_AE3D));
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 29;
    ((h >> 40) as f32 / (1u64 << 24) as f32) - 0.5
}

/// Value of the texture at (x, y) of the canvas, 0..1, tiled.
///
/// When a bitmap texture is bound (`texture.bitmap`), it is sampled with
/// bilinear interpolation at its **native** size times `texture.effective_scale()`
/// (Scale `1.00 × x1` = one texel per canvas px); otherwise the procedural
/// `pattern` is evaluated over a `32 px × scale` cell. The offsets are
/// `texture.offset` (fixed); a per-stroke random offset is added by the caller
/// through [`texture_pattern_value_at`]. Determinístico e sem recursos; no
/// allocation in either path. (Kept for tests and callers that do not need the
/// per-stroke random offset.)
#[allow(dead_code)] // used by tests; the dab pipeline calls `..._at`.
pub(crate) fn texture_pattern_value(texture: &Texture, world_x: f32, world_y: f32) -> f32 {
    texture_pattern_value_at(texture, world_x, world_y, (0.0, 0.0))
}

/// [`texture_pattern_value`] with an extra `(dx, dy)` offset in canvas px,
/// added after the configured `texture.offset` (used for the per-stroke random
/// offset from [`stroke_texture_offset`]).
///
/// Offset semantics (Krita): for an axis with `random_offset_*` on, the
/// per-stroke `delta` is the **only** offset (the field holds the maximum the
/// random draw used); for an axis with it off, the fixed `texture.offset` is
/// used as-is.
pub(crate) fn texture_pattern_value_at(
    texture: &Texture,
    world_x: f32,
    world_y: f32,
    delta: (f32, f32),
) -> f32 {
    let ox = if texture.random_offset_x {
        delta.0
    } else {
        texture.offset.0
    };
    let oy = if texture.random_offset_y {
        delta.1
    } else {
        texture.offset.1
    };
    let scale = texture.effective_scale();
    if let Some(bitmap) = texture.bitmap.as_ref() {
        if bitmap.is_valid() {
            return sample_texture_bitmap(bitmap, scale, ox, oy, world_x, world_y);
        }
    }
    // Procedural patterns: one cell is `32 px × scale` of canvas.
    let u = (world_x + ox) / (32.0 * scale);
    let v = (world_y + oy) / (32.0 * scale);
    match texture.pattern {
        TexturePattern::Checker => {
            // Xadrez 2×2 no tile: metade clara, metade escura.
            let cx = (u.floor() as i64).rem_euclid(2);
            let cy = (v.floor() as i64).rem_euclid(2);
            if cx == cy {
                1.0
            } else {
                0.15
            }
        }
        TexturePattern::Dots => {
            // Ponto radial no centro de cada célula do tile.
            let fx = u.fract() - 0.5;
            let fy = v.fract() - 0.5;
            let d = (fx * fx + fy * fy).sqrt();
            (1.0 - (d * 2.0).clamp(0.0, 1.0)).clamp(0.0, 1.0)
        }
        TexturePattern::Noise => {
            // Hash determinístico por célula do tile (sem RNG/estado).
            let ix = u.floor() as i64;
            let iy = v.floor() as i64;
            let mut h = (ix.wrapping_mul(73856093) ^ iy.wrapping_mul(19349663)) as u64;
            h ^= h >> 33;
            h = h.wrapping_mul(0xff51afd7ed558ccd);
            h ^= h >> 33;
            (h >> 40) as f32 / (1u64 << 24) as f32
        }
    }
}

/// The per-stroke random texture offset (Krita: `isRandomOffsetX/Y` with
/// `MaximumOffsetX/Y`). When an axis is random, `texture.max_offset.*` is the
/// **maximum** magnitude of the draw: a deterministic value in
/// `0.0..=max_offset.abs()` is drawn from `seed` (using the bitmap's own
/// width/height, or 256 px for a procedural pattern, when `max_offset` is 0).
/// `max_offset` is a distinct field from `offset` (Krita keeps `OffsetX/Y` —
/// the slider value — separate from `MaximumOffsetX/Y` — the random spread).
/// A non-random axis contributes `0.0` (the fixed `texture.offset` is applied
/// directly by `texture_pattern_value_at`). Pure, allocation-free.
pub(crate) fn stroke_texture_offset(texture: &Texture, seed: u64) -> (f32, f32) {
    if !texture.random_offset_x && !texture.random_offset_y {
        return (0.0, 0.0);
    }
    let (dw, dh) = texture
        .bitmap
        .as_ref()
        .filter(|b| b.is_valid())
        .map(|b| (b.width as f32, b.height as f32))
        .unwrap_or((256.0, 256.0));
    // The axis max is `MaximumOffsetX/Y` (max_offset), or the draw span when 0.
    let max_x = if texture.max_offset.0.abs() > 0.0 {
        texture.max_offset.0.abs()
    } else {
        dw
    };
    let max_y = if texture.max_offset.1.abs() > 0.0 {
        texture.max_offset.1.abs()
    } else {
        dh
    };
    // Two independent, deterministic draws from the stroke seed.
    let draw = |salt: u64| -> f32 {
        let mut h = seed ^ salt;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51afd7ed558ccd);
        h ^= h >> 29;
        (h >> 40) as f32 / (1u64 << 24) as f32
    };
    (
        if texture.random_offset_x {
            draw(0x51ED_270B_3AB1_9E37) * max_x
        } else {
            0.0
        },
        if texture.random_offset_y {
            draw(0xC2B2_AE3D_27D4_EB4F) * max_y
        } else {
            0.0
        },
    )
}

/// Krita `CFColorBurn` on the alpha channel (`KoCompositeOpFunctions.h`):
/// `inv(clamp(div(inv(dst), src)))`, with the unit/zero guards.
#[inline]
fn color_burn_alpha(src: f32, dst: f32) -> f32 {
    if dst >= 1.0 {
        1.0
    } else if src <= 0.0 {
        0.0
    } else {
        (1.0 - (1.0 - dst) / src).clamp(0.0, 1.0)
    }
}

/// Krita `Arithmetic::unionShapeOpacity(a, b) = a + b - a*b`.
#[inline]
fn union_shape_opacity(a: f32, b: f32) -> f32 {
    (a + b - a * b).clamp(0.0, 1.0)
}

/// Krita `CFOverlay` on the alpha channel:
/// `if dst < 0.5 { 2*dst*src } else { 1 - 2*(1-dst)*(1-src) }`.
#[inline]
fn cf_overlay_alpha(src: f32, dst: f32) -> f32 {
    if dst < 0.5 {
        2.0 * dst * src
    } else {
        1.0 - 2.0 * (1.0 - dst) * (1.0 - src)
    }
}

/// Krita `colorDodgeAlpha`: `if dst<=0 -> 0; if src>=1 -> 1; else (dst/(1-src))`.
#[inline]
fn color_dodge_alpha(src: f32, dst: f32) -> f32 {
    if dst <= 0.0 {
        0.0
    } else if src >= 1.0 {
        1.0
    } else {
        (dst / (1.0 - src)).clamp(0.0, 1.0)
    }
}

/// Applies the texturing mode + `Soft texturing` to a mask sample `msk`
/// (0..1) with a texture sample `t` (already adjusted by
/// [`Texture::adjust`]) and `strength` (0..1). Mirrors Krita's
/// `KisTextureOption::apply` branches.
#[inline]
pub(crate) fn apply_texture(texture: &Texture, msk: f32, t: f32, strength: f32) -> f32 {
    apply_texture_with_mode(texture, texture.mode, msk, t, strength)
}

/// `apply_texture` with an explicit `mode` override, used by engines whose Krita
/// paint op coerces specific `TexturingMode`s to another alpha mode (e.g.
/// ColorSmudge coerces `Lightness`/`Gradient` to `Subtract` in Krita's
/// `KisTextureOption::fillProperties`). Pixel Brush passes `texture.mode` above.
#[inline]
pub(crate) fn apply_texture_with_mode(
    texture: &Texture,
    mode: crate::paintops::TexturingMode,
    msk: f32,
    t: f32,
    strength: f32,
) -> f32 {
    // Never create coverage outside the brush tip: a pixel the dab does not
    // touch (`msk == 0`) must stay transparent no matter how bright the
    // texture sample is (Lighten/HardMix would otherwise paint the square
    // bounding-box corners).
    if msk <= 0.0 {
        return 0.0;
    }
    // The effective strength. `Soft texturing` eases the transition with the
    // mask itself, so the mode modulates proportionally to the local coverage
    // instead of cutting hard at the dab edge.
    let eff = if texture.soft_texturing {
        strength * msk
    } else {
        strength
    }
    .clamp(0.0, 1.0);
    let out = match mode {
        // Krita `KisMaskingBrushCompositeOp.h:68-94` (MULTIPLY):
        //   <true, false>: mul(src, dst, strength) = t * msk * s
        //   <true, true>:  mul(unionShapeOpacity(src, inv_s), dst)
        TexturingMode::Multiply => {
            let s = strength.clamp(0.0, 1.0);
            if texture.soft_texturing {
                union_shape_opacity(t, 1.0 - s) * msk
            } else {
                t * msk * s
            }
        }
        TexturingMode::Subtract => {
            // Krita COMPOSITE_SUBTRACT: the DARK texels preserve the mask and the
            // BRIGHT ones carve it (`d = eff * t`, NOT `1 - t`). Verified against
            // Krita 6 with Graphite (mean t=0.35): SUBTRACT darkened/opened holes
            // vs MULTIPLY, and lowering t (0.35 -> 0.17) darkened further — the
            // opposite of the old `1 - t`.
            if texture.soft_texturing {
                // Krita SUBTRACT <true, true>: dst - mul(src, strength).
                let d = (t * eff).clamp(0.0, 1.0);
                (msk - d).max(0.0)
            } else {
                // Krita SUBTRACT <true, false>: dst - (src + inv(strength)).
                let inv_s = 1.0 - strength.clamp(0.0, 1.0);
                (msk - (t + inv_s)).max(0.0)
            }
        }
        // Krita `KisMaskingBrushCompositeOp.h` DARKEN (:106,:118):
        //   non-soft: min(t, msk*s);  soft: min(union(t,inv_s), msk).
        TexturingMode::Darken => {
            let s = strength.clamp(0.0, 1.0);
            if texture.soft_texturing {
                union_shape_opacity(t, 1.0 - s).min(msk)
            } else {
                t.min(msk * s)
            }
        }
        // `LIGHTNESS` / `GRADIENT` only recolour the dab (no alpha change).
        TexturingMode::Lightness | TexturingMode::Gradient => msk,
        // Krita OVERLAY (:144,:156):
        //   non-soft: cf_overlay(t, msk*s); soft: cf_overlay(union(t,inv_s), msk).
        TexturingMode::Overlay => {
            let s = strength.clamp(0.0, 1.0);
            if texture.soft_texturing {
                cf_overlay_alpha(union_shape_opacity(t, 1.0 - s), msk)
            } else {
                cf_overlay_alpha(t, msk * s)
            }
        }
        // Krita COLOR_DODGE (:233-241):
        //   non-soft: colorDodgeAlpha(t, msk*s); soft: colorDodgeAlpha(t*s, msk).
        TexturingMode::ColorDodge => {
            let s = strength.clamp(0.0, 1.0);
            if texture.soft_texturing {
                color_dodge_alpha(t * s, msk)
            } else {
                color_dodge_alpha(t, msk * s)
            }
        }
        // Krita `KisMaskingBrushCompositeOp.h` (BURN): `createForAlphaSrc`
        // passes `maskScaled` as `src` and the dab alpha as `dst`; with
        // strength the dab coverage is pre-scaled, with soft texturing the
        // strength folds into `src` instead.
        TexturingMode::ColorBurn => {
            if texture.soft_texturing {
                let src_s = t + (1.0 - strength) - t * (1.0 - strength);
                color_burn_alpha(src_s.clamp(0.0, 1.0), msk)
            } else {
                color_burn_alpha(t, (msk * strength).clamp(0.0, 1.0))
            }
        }
        // Krita LINEAR_DODGE (:339-359): msk<=1e-6 -> 0;
        //   non-soft: (t + msk*s).min(1); soft: (t*s + msk).min(1).
        TexturingMode::LinearDodge => {
            let s = strength.clamp(0.0, 1.0);
            if msk <= 1e-6 {
                0.0
            } else if texture.soft_texturing {
                (t * s + msk).min(1.0)
            } else {
                (t + msk * s).min(1.0)
            }
        }
        // Krita LINEAR_BURN (:381,:397):
        //   non-soft: (t + msk*s - 1).max(0);
        //   soft: (union(t,inv_s) + msk - 1).max(0).
        TexturingMode::LinearBurn => {
            let s = strength.clamp(0.0, 1.0);
            if texture.soft_texturing {
                (union_shape_opacity(t, 1.0 - s) + msk - 1.0).max(0.0)
            } else {
                (t + msk * s - 1.0).max(0.0)
            }
        }
        TexturingMode::HardMixPhotoshop => {
            // Krita `KisMaskingBrushCompositeOp.h` HARD_MIX_PHOTOSHOP
            // (`<true, false>` and `<true, true>`), using strict `>` from
            // `CFHardMixPhotoshop` and `unionShapeOpacity(a, b) = a + b - a*b`.
            let s = strength.clamp(0.0, 1.0);
            if texture.soft_texturing {
                let inv_s = 1.0 - s;
                let src_u = t + inv_s - t * inv_s;
                let dst_u = msk + s - msk * s;
                let hm = if src_u + msk > 1.0 { 1.0 } else { 0.0 };
                hm * dst_u
            } else {
                let dst_s = msk * s;
                if t + dst_s > 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
        }
        TexturingMode::HardMixSofterPhotoshop => {
            // Krita `hardMixSofterPhotoshopAlpha` (KisMaskingBrushCompositeOp.h):
            // clamp(3*dst - 2*inv(src)). Non-soft scales `dst` by strength; soft
            // scales `src` by strength.
            let s = strength.clamp(0.0, 1.0);
            let (src, dst) = if texture.soft_texturing {
                (t * s, msk)
            } else {
                (t, msk * s)
            };
            (3.0 * dst - 2.0 * (1.0 - src)).clamp(0.0, 1.0)
        }
        // Krita `KisMaskingBrushCompositeOp.h:555-588` (HEIGHT):
        // StrengthBase(0.99 * strength), inv_s = 1 - s.
        TexturingMode::Height => {
            let s = (0.99 * strength).clamp(0.0, 0.99);
            let inv_s = 1.0 - s;
            let raw = if texture.soft_texturing {
                msk / inv_s - t * s
            } else {
                msk / inv_s - (t + inv_s)
            };
            raw.clamp(0.0, 1.0)
        }
        // Krita `KisMaskingBrushCompositeOp.h:618-659` (HEIGHT_PHOTOSHOP):
        // non-soft weight = 10*s; soft weight = 9*s.
        TexturingMode::HeightPhotoshop => {
            let s = strength.clamp(0.0, 1.0);
            let raw = if texture.soft_texturing {
                let weight = 9.0 * s;
                msk + msk * weight - t * s
            } else {
                let weight = 10.0 * s;
                msk * weight - t
            };
            raw.clamp(0.0, 1.0)
        }
        // Linear height (Krita `LINEAR_HEIGHT`): `invertedStrength` (1 - 0.99·s)
        // divides the dab height, then blend/multiply and height are maxed.
        TexturingMode::LinearHeight => {
            if strength <= f32::EPSILON {
                return msk;
            }
            let s = (0.99 * strength).clamp(0.0, 0.99);
            let inv_s = 1.0 - s;
            if texture.soft_texturing {
                let modified_dst = msk / inv_s;
                let src_s = t * s;
                (modified_dst * (1.0 - src_s))
                    .max(modified_dst - src_s)
                    .clamp(0.0, 1.0)
            } else {
                let modified_dst = (msk / inv_s) - inv_s;
                (modified_dst * (1.0 - t))
                    .max(modified_dst - t)
                    .clamp(0.0, 1.0)
            }
        }
        // Linear height (Photoshop) (Krita `LINEAR_HEIGHT_PHOTOSHOP`): weight
        // 10·s (9·s soft) lifts the dab height before the max(multiply, height).
        TexturingMode::LinearHeightPhotoshop => {
            if strength <= f32::EPSILON {
                return msk;
            }
            if texture.soft_texturing {
                let weight = 9.0 * strength;
                let modified_dst = msk + msk * weight;
                let src_s = t * strength;
                (modified_dst * (1.0 - src_s))
                    .max(modified_dst - src_s)
                    .clamp(0.0, 1.0)
            } else {
                let weight = 10.0 * strength;
                let modified_dst = msk * weight;
                ((1.0 - t) * modified_dst)
                    .max(modified_dst - t)
                    .clamp(0.0, 1.0)
            }
        }
    };
    out.clamp(0.0, 1.0)
}

/// Row-slice bilinear sampling of a bound texture bitmap: the same math as
/// [`sample_texture_bitmap`] but hoisting the per-row work (`ty`, `by`, `ay`,
/// `y0`/`y1` and the two row slices of `bitmap.data`) out of the x loop and
/// advancing the texel coordinates incrementally — no `rem_euclid`/`%` per
/// pixel. Used by the fast dab paths that sample a whole horizontal span.
///
/// Returns `(values, n)` where `values[i]` is the sample for `world_x[i]` at
/// `world_y`; `n` is `values.len()` (the caller sizes the slice). Bit-for-bit
/// identical to calling [`sample_texture_bitmap`] per element.
#[allow(dead_code)]
pub(crate) fn sample_texture_bitmap_row(
    bitmap: &GrayTile,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    world_y: f32,
    world_x: &[f32],
    out: &mut [f32],
) -> usize {
    let (bw, bh) = (bitmap.width, bitmap.height);
    let n = world_x.len().min(out.len());
    if bw == 0 || bh == 0 {
        for v in &mut out[..n] {
            *v = 1.0;
        }
        return n;
    }
    let scale = scale.max(0.01);
    // Per-row work (ty/by/ay/y0/y1 + the two row slices) hoisted OUT of the x
    // loop — the whole point of this helper.
    let ty = (world_y + offset_y) / scale;
    let by = ty.floor();
    let ay = ty - by;
    let y0 = by.rem_euclid(bh as f32) as u32;
    let y1 = (y0 + 1) % bh;
    let row0 = &bitmap.data[y0 as usize * bw as usize..][..bw as usize];
    let row1 = &bitmap.data[y1 as usize * bw as usize..][..bw as usize];
    let bwu = bw as i64;
    // Incremental texel index: start at floor of the first sample, then advance
    // by ceil(|Δx|/scale)+1 texels between samples (conservative: lands on the
    // same texel as recomputing floor((wx+off)/scale), no rem_euclid per pixel).
    let mut prev_bx: Option<i64> = None;
    for (i, &wx) in world_x.iter().take(n).enumerate() {
        let tx = (wx + offset_x) / scale;
        let bx = tx.floor();
        let bi = bx as i64;
        let x0: u32;
        if let Some(prev) = prev_bx {
            let delta = bi - prev;
            // Euclidean modulo of the (possibly negative) previous texel index.
            let mut cand = prev.rem_euclid(bwu);
            let jump = delta.unsigned_abs() as i64;
            let mut steps = 0i64;
            while steps < jump {
                cand = if delta >= 0 { cand + 1 } else { cand - 1 };
                if cand >= bwu {
                    cand -= bwu;
                } else if cand < 0 {
                    cand += bwu;
                }
                steps += 1;
            }
            x0 = cand as u32;
        } else {
            x0 = bx.rem_euclid(bw as f32) as u32;
        }
        prev_bx = Some(bi);
        let x1 = (x0 + 1) % bw;
        let ax = tx - bx;
        let p00 = f32::from(row0[x0 as usize]) / 255.0;
        let p10 = f32::from(row0[x1 as usize]) / 255.0;
        let p01 = f32::from(row1[x0 as usize]) / 255.0;
        let p11 = f32::from(row1[x1 as usize]) / 255.0;
        let top = p00 + (p10 - p00) * ax;
        let bot = p01 + (p11 - p01) * ax;
        out[i] = (top + (bot - top) * ay).clamp(0.0, 1.0);
    }
    n
}

/// Bilinear sample of a bound texture bitmap at its native size times
/// `scale` (texels per canvas px). Tiled with wrap-around. No allocation.
pub(crate) fn sample_texture_bitmap(
    bitmap: &GrayTile,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    world_x: f32,
    world_y: f32,
) -> f32 {
    let (bw, bh) = (bitmap.width, bitmap.height);
    if bw == 0 || bh == 0 {
        return 1.0;
    }
    // Map world px → texel coordinates where texel `i` is centred at `i` and
    // spans [i-0.5, i+0.5): 1 texel per `scale` canvas px (scale 1 = 1:1, so
    // world 0..1 lands on texel 0..1). Bilinear across texel centres.
    let scale = scale.max(0.01);
    let tx = (world_x + offset_x) / scale;
    let ty = (world_y + offset_y) / scale;
    let (bx, by) = (tx.floor(), ty.floor());
    let ax = tx - bx;
    let ay = ty - by;
    let x0 = bx.rem_euclid(bw as f32) as u32;
    let y0 = by.rem_euclid(bh as f32) as u32;
    let x1 = (x0 + 1) % bw;
    let y1 = (y0 + 1) % bh;
    let p00 = bitmap.get(x0, y0);
    let p10 = bitmap.get(x1, y0);
    let p01 = bitmap.get(x0, y1);
    let p11 = bitmap.get(x1, y1);
    let top = p00 + (p10 - p00) * ax;
    let bot = p01 + (p11 - p01) * ax;
    (top + (bot - top) * ay).clamp(0.0, 1.0)
}

/// Média móvel da opacidade do traço (Krita: `KoCompositeOp::ParameterInfo::
/// updateOpacityAndAverage`, exponent = 0.1). Quando o dab vem com opacidade
/// maior ou igual à média corrente, a média salta para a opacidade atual;
/// senão converge geometricamente. É o `averageOpacity` da composite Creamy.
pub(crate) fn update_average_opacity(average: &mut f32, opacity: f32) -> f32 {
    const EXPONENT: f32 = 0.1;
    if *average < opacity {
        *average = opacity;
    } else {
        *average = EXPONENT * opacity + (1.0 - EXPONENT) * *average;
    }
    *average
}

/// `KoCompositeOpAlphaDarken<Creamy>::calculateAlpha` (o modo Normal do
/// Pixel Brush). `src_alpha = mask·opacity`; a cor já foi interpolada por
/// `src_alpha`. O alfa é a **união** dos dabs em direção a `averageOpacity`
/// (wash), com `flow` como taxa de aproximação — e não o máximo de cobertura.
/// Esse é o comportamento do Krita com espaçamento denso: a borda acumula
/// para a opacidade em vez de ficar presa no `max` de um único dab.
pub(crate) fn alpha_darken_alpha(
    flow: f32,
    opacity: f32,
    average_opacity: f32,
    src_alpha: f32,
    dst_alpha: f32,
    mask: f32,
) -> f32 {
    let full_flow_alpha = if average_opacity > opacity {
        // reverseBlend = dstAlpha / averageOpacity
        let reverse_blend = if average_opacity > 0.0 {
            dst_alpha / average_opacity
        } else {
            0.0
        };
        if average_opacity > dst_alpha {
            src_alpha + (average_opacity - src_alpha) * reverse_blend.clamp(0.0, 1.0)
        } else {
            dst_alpha
        }
    } else if opacity > dst_alpha {
        dst_alpha + (opacity - dst_alpha) * mask.clamp(0.0, 1.0)
    } else {
        dst_alpha
    };
    let flow = flow.clamp(0.0, 1.0);
    if flow >= 1.0 {
        full_flow_alpha
    } else {
        // Creamy: calculateZeroFlowAlphaLegacy = dstAlpha.
        dst_alpha + (full_flow_alpha - dst_alpha) * flow
    }
}

/// Effective painting mode for this stroke. Krita's Masked Brush (behavior
/// Krita) forces `Wash` unless the art is erased; CSP/Photoshop does not.
#[inline]
pub(crate) fn effective_painting_mode(params: &PixelBrushParams) -> crate::paintops::PaintingMode {
    use crate::paintops::PaintingMode;
    let mb = &params.masked_brush;
    if mb.enabled
        && mb.behavior == crate::paintops::pixel::params::MaskingBehavior::Krita
        && params.color_dynamics.painting_mode == PaintingMode::BuildUp
    {
        PaintingMode::Wash
    } else {
        params.color_dynamics.painting_mode
    }
}

#[cfg(test)]
mod flow_gate_tests {
    use super::flow_scale;
    use crate::pen::PenSample;
    use crate::sensors::{CurveOption, StrokeMetrics};

    #[test]
    fn unchecked_flow_uses_base_strength_checked_uses_curve() {
        let mut f = CurveOption::new("Flow");
        f.strength = 0.4;
        f.is_checked = false;
        f.use_curve = true; // irrelevant while unchecked
        let mut metrics = StrokeMetrics::new(1);
        let input = metrics.register_dab(&PenSample::mouse(10.0, 10.0));
        assert!((flow_scale(&f, &input, &metrics) - 0.4).abs() < 1e-4);
        f.is_checked = true;
        // No active sensors / identity curve → strength (0.4) still.
        let v = flow_scale(&f, &input, &metrics);
        assert!(v <= 0.4001, "checked não excede a strength: {v}");
    }
}
