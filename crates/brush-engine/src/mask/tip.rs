//! Brush-tip types and dab geometry (Krita: KisMaskGenerator::Type, KisBrush,
//! KisDabShape). Pure data + the geometric bounds helpers the paint ops use to
//! size/position the dab grid.

use std::f32::consts::{PI, TAU};

use crate::curve::{CubicCurve, CurvePoint};

/// Tipo de máscara (Krita: DefaultId/SoftId/GaussId).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaskType {
    /// Falloff algébrico do Krita (KisCircleMaskGenerator).
    #[default]
    Default,
    /// Curva linear 1−dist (KisCurveCircleMaskGenerator com curva default).
    Soft,
    /// Gaussiana via erf (KisGaussCircleMaskGenerator).
    Gaussian,
}

/// Forma do tip (Krita: KisMaskGenerator::Type).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipShape {
    #[default]
    Circle,
    Rectangle,
}

/// Parâmetros do Brush Tip (painel "Brush Tip" do brush editor).
#[derive(Clone, Debug, PartialEq)]
pub struct BrushTip {
    pub mask_type: MaskType,
    pub shape: TipShape,
    /// Raios/pontas do polígono; 2 = círculo/elipse (Krita: spikes).
    pub spikes: u32,
    /// 0..1: variação aleatória do alpha por célula (Krita: randomness).
    pub randomness: f32,
    /// 0..1: fração de células mantidas (Krita: density).
    pub density: f32,
    /// Anti-alias de borda + supersampling de dabs pequenos.
    pub antialias: bool,
    /// Fade horizontal/vertical 0..1 (Krita: hfade/vfade do KisAutoBrush).
    /// 1.0 = borda dura (só o AA); 0.0 = máxima suavidade. O default é 1.0
    /// como o brush tip do Krita na UI (fade 100 %): com 0.5 um retângulo
    /// "Default" ganha cantos tão suaves que parece o Mask Type Gaussian.
    pub fade_h: f32,
    pub fade_v: f32,
    /// Ratio base do tip (Krita: KisBrush::height()/width()); multiplica a
    /// opção Ratio do paint op no dab.
    pub ratio: f32,
    /// Ângulo base do tip, em radianos (Krita: KisBrush angle); soma a
    /// opção Rotation do paint op (onde os sensores/curvas entram).
    pub angle: f32,
    /// Curva do Mask Type Soft (Krita: softness_curve do
    /// KisCurveCircleMaskGenerator). Default descendente: 0,1 → 1,0.
    pub softness_curve: CubicCurve,
    /// Espaçamento automático (Krita: autoSpacingActive).
    pub auto_spacing: bool,
    /// Coeficiente do auto spacing (Krita: autoSpacingCoeff; default 1.0).
    pub auto_spacing_coeff: f32,
    /// Qualidade de AA opt-in (Crita; não existe no Krita): multiplica o
    /// supersampling da máscara. `1` = comportamento do Krita (só dabs
    /// minúsculos são supersampleados); `2`/`3`/`4` supersampleiam TODOS os
    /// dabs, dando uma rampa de cobertura mais fina nas bordas (custo
    /// O(n²) por dab — desligado por padrão para não pesar em 3868×2016).
    pub supersample: u32,
}

impl Default for BrushTip {
    fn default() -> Self {
        BrushTip {
            mask_type: MaskType::Default,
            shape: TipShape::Circle,
            spikes: 2,
            randomness: 0.0,
            density: 1.0,
            antialias: true,
            fade_h: 1.0,
            fade_v: 1.0,
            ratio: 1.0,
            angle: 0.0,
            softness_curve: descending_curve(),
            // Default do app: Auto spacing LIGADO (Krita autoSpacingActive).
            auto_spacing: true,
            auto_spacing_coeff: 1.0,
            supersample: 1,
        }
    }
}

impl BrushTip {
    /// Largest half-extent (in physical px) of the tip's painted alpha for the
    /// allowed rotations. Used to pad dirty rectangles so rotated tips are not
    /// clipped when uploading partial canvas updates.
    ///
    /// A circle (even squashed by ratio) stays inside its major radius, so
    /// `radius` suffices. A rectangle reaches up to `sqrt(r² + ry²)` when the
    /// rotation can vary (its corner at 45°); with a fixed angle the exact
    /// axis-aligned support is `max(r·|cos|+ry·|sin|, r·|sin|+ry·|cos|)`, which
    /// avoids doubling the uploaded area for the common unrotated case.
    pub fn max_alpha_half_extent(&self, radius: f32, rotation_can_vary: bool) -> f32 {
        match self.shape {
            TipShape::Circle => radius,
            TipShape::Rectangle => {
                // The mask itself keeps the ratio even for spikes > 2; only the
                // grid is squared, so the painted alpha still fits this support.
                let ry = radius * self.ratio.clamp(0.0, 1.0);
                if rotation_can_vary {
                    (radius * radius + ry * ry).sqrt()
                } else {
                    let (sin, cos) = self.angle.sin_cos();
                    (radius * cos.abs() + ry * sin.abs()).max(radius * sin.abs() + ry * cos.abs())
                }
            }
        }
    }
}

/// Curva default do Mask Type Soft: 1 no centro, 0 na borda (o Krita
/// guarda isso no `softness_curve` do preset; identidade aqui daria um anel).
pub(super) fn descending_curve() -> CubicCurve {
    CubicCurve::from_points(&[
        CurvePoint {
            x: 0.0,
            y: 1.0,
            is_corner: false,
        },
        CurvePoint {
            x: 1.0,
            y: 0.0,
            is_corner: false,
        },
    ])
}

/// Krita: KisCurveCircleMaskGenerator::transformCurveForSoftness — escala o
/// y dos pontos interiores por softness (curva de 2 pontos ganha o meio).
pub(super) fn transform_softness_curve(curve: &CubicCurve, softness: f32) -> CubicCurve {
    if (softness - 1.0).abs() < 1e-6 {
        return curve.clone();
    }
    let mut pts = curve.points().to_vec();
    if pts.len() == 2 {
        let mid = (pts[0].x + pts[1].x) * 0.5;
        let y = ((pts[0].y + pts[1].y) * 0.5 * f64::from(softness)).clamp(0.0, 1.0);
        pts.insert(
            1,
            CurvePoint {
                x: mid,
                y,
                is_corner: false,
            },
        );
    } else {
        let n = pts.len();
        for p in pts.iter_mut().take(n - 1).skip(1) {
            p.y = (p.y * f64::from(softness)).clamp(0.0, 1.0);
        }
    }
    CubicCurve::from_points(&pts)
}

/// Geometria do dab além de raio e hardness (Krita: KisDabShape +
/// softnessFactor do KisAutoBrush + espelho do KisDabCacheUtils).
/// Default: círculo, sem rotação, softness 1 (fade normal), sem espelho.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DabGeometry {
    /// Escala vertical do dab: ry = rx·ratio (Krita: KisDabShape::ratio,
    /// vinda da opção Ratio do paint op).
    pub ratio: f32,
    /// Rotação do dab, em radianos (Krita: KisDabShape::rotation).
    pub rotation: f32,
    /// 1 = fade normal; valores menores antecipam o fade (Krita:
    /// safeSoftnessCoeff = 1/max(0.01, softness)).
    pub softness: f32,
    /// Espelha o dab na horizontal/vertical (Krita: KisMirrorOption →
    /// KisFixedPaintDevice::mirror).
    pub mirror_h: bool,
    pub mirror_v: bool,
    /// Pixels físicos por pixel lógico (pixels per point). O buffer do canvas
    /// é físico, mas o AA do Krita (`+1 px`) e o limiar de supersampling
    /// (`< 10 px`) são em **pixels de documento**; este fator os leva para
    /// px físicos. Preview lógico = 1.0.
    pub device_scale: f32,
}

impl Default for DabGeometry {
    fn default() -> Self {
        DabGeometry {
            ratio: 1.0,
            rotation: 0.0,
            softness: 1.0,
            mirror_h: false,
            mirror_v: false,
            device_scale: 1.0,
        }
    }
}

/// KisMaskGenerator::fixRotation: dobra o ângulo em setores de 2π/spikes.
/// Para spikes ≤ 2 devolve o ponto como está.
///
/// Krita calls this with signed `x` but `qAbs(y)` (kis_rectangle_mask_generator
/// passes `qAbs(y)` to fixRotation and only takes `qAbs(x)` afterwards). Folding
/// with signed y left the lower half-plane unfolded, so the polygon was
/// asymmetric — a square with a bite instead of the star Krita draws.
pub(super) fn fold_spikes(mut x: f32, mut y: f32, spikes: u32) -> (f32, f32) {
    if spikes <= 2 {
        return (x, y);
    }
    y = y.abs();
    let step = TAU / spikes as f32;
    let limit = PI / spikes as f32;
    let mut angle = y.atan2(x);
    let (sin, cos) = (-step).sin_cos();
    while angle > limit {
        let sx = x;
        let sy = y;
        x = cos * sx - sin * sy;
        y = sin * sx + cos * sy;
        angle -= step;
    }
    (x, y)
}

/// Meias-extensões e dimensões da grade do dab (Krita:
/// KisQImagePyramid::calculateParams via maskWidth/maskHeight). O Scatter
/// usa o diâmetro efetivo (max(width, height)) como escala do jitter.
pub fn dab_bounds(radius: f32, geom: &DabGeometry) -> (f32, f32, usize, usize) {
    assert!(radius > 0.0, "raio deve ser positivo");
    let ratio = geom.ratio.clamp(0.0, 1.0);
    // Krita: ratio 0 → máscara vazia (KisMaskGenerator::isEmpty)
    if ratio == 0.0 {
        return (0.0, 0.0, 1, 1);
    }
    let rx = radius;
    let ry = radius * ratio;
    let (sin, cos) = geom.rotation.sin_cos();
    // bounding box do retângulo rotacionado (Krita: mapRect do
    // baseBrushTransform, scale×rotate)
    let hx = rx * cos.abs() + ry * sin.abs();
    let hy = rx * sin.abs() + ry * cos.abs();
    // Krita (roundRect do calculateParams): extents a menos de ~1e-4 de
    // um inteiro são o inteiro — sem isso, cos(π/2)≈−4e-8 em f32
    // inflaria a grade de uma elipse girada em 1px
    let snap = |v: f32| {
        let r = v.round();
        if (v - r).abs() < 1e-4 {
            r
        } else {
            v
        }
    };
    // Krita (roundRect/toAlignedRect of the mapped 2·extent rect): the grid
    // is `ceil(2·extent)`, not an odd `2·ceil(extent)+1` — the odd grid added
    // an extra column/row and shifted the dab by half a pixel on even sizes.
    let width = aligned_len(2.0 * snap(hx));
    let height = aligned_len(2.0 * snap(hy));
    (hx, hy, width, height)
}

/// Krita `roundRect`/`toAlignedRect` length: a mapped length is rounded when
/// it is already integral (float noise), otherwise the containing rect is
/// `ceil`. `2·extent` of an integer diameter is integral, so even brushes keep
/// their real size instead of growing by one pixel.
pub(crate) fn aligned_len(v: f32) -> usize {
    let r = v.round();
    let snapped = if (v - r).abs() < 1e-4 { r } else { v };
    snapped.ceil().max(1.0) as usize
}

/// Krita `maskWidth/maskHeight(shape, subPixel)`: the mapped rect is shifted
/// by the subpixel fraction, so a fractional dab grows by one pixel.
pub fn dab_mask_size(hx: f32, hy: f32, subpixel: [f32; 2]) -> (usize, usize) {
    (
        aligned_len(2.0 * hx + subpixel[0]),
        aligned_len(2.0 * hy + subpixel[1]),
    )
}

/// Grid dimensions used for dab placement and scatter. Krita's
/// `KisAutoBrush::lieAboutDabShape` squares the grid for `spikes > 2`
/// (`maskWidth`, `maskHeight`, `characteristicSize`); the mask content keeps
/// the real ratio. Callers positioning the mask must use these bounds, not
/// `dab_bounds` with the real ratio.
pub fn dab_grid_bounds(radius: f32, geom: &DabGeometry, spikes: u32) -> (f32, f32, usize, usize) {
    let grid = if spikes > 2 {
        DabGeometry {
            ratio: 1.0,
            ..*geom
        }
    } else {
        *geom
    };
    dab_bounds(radius, &grid)
}
