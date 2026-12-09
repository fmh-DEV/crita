//! Máscara do "auto brush" — port de libs/image (Krita: KisMaskGenerator,
//! KisCircleMaskGenerator, KisRectangleMaskGenerator,
//! KisGaussCircleMaskGenerator, KisCurveCircleMaskGenerator e o
//! KisBrushMaskScalarApplicator) + a geometria do dab de libs/brush
//! (KisDabShape; o espelho é o `mirror()` de KisDabCacheUtils).
//! Autores originais: Cyrille Berger, Lukáš Tvrdý, Sven Langkamp,
//! Geoffry Song, Dmitry Kazakov. Original GPL-2.0-or-later; o projeto é
//! GPL-3.0-or-later.
//!
//! Formas (KisMaskGenerator::Type):
//! - Circle: n = (x/rx)² + (y/ry)²; n > 1 → transparente; falloff
//!   algébrico do Krita com o offset de anti-alias de +1 px.
//! - Rectangle: fade normalizado por eixo (nx/ny e fx/fy), o maior vence.
//! - Mask Type: Default (o falloff acima), Soft (curva linear 1−dist, o
//!   SoftId do Krita) e Gaussian (erf do KisGaussCircleMaskGenerator).
//!
//! Brush Tip (ADR-0002, item 4):
//! - spikes > 2 dobra o ângulo em setores de 2π/spikes (Krita:
//!   fixRotation); o grid do dab fica quadrado (KisBrush::lieAboutDabShape),
//!   mas a máscara continua usando o ratio real (KisMaskGenerator::setScale);
//! - randomness multiplica o alpha por (1−r) + r·rand por célula;
//! - density descarta células com rand > density;
//! - antialias liga o +1 px de borda do Krita (condicionado a
//!   antialiasEdges no valueAt) e o supersampling 3×3/6×6 em dabs
//!   minúsculos (KisMaskGenerator::shouldSupersample);
//! - dabs usam a grade ímpar centrada (2·ceil(extent)+1).
//!
//! Ainda fora: brush tips PREDEFINIDAS (imagem/preset .gbr/.gih) — dependem
//! de recursos de brush, entram com o formato de preset (ADR-0006).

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
                    (radius * cos.abs() + ry * sin.abs())
                        .max(radius * sin.abs() + ry * cos.abs())
                }
            }
        }
    }
}

/// Curva default do Mask Type Soft: 1 no centro, 0 na borda (o Krita
/// guarda isso no `softness_curve` do preset; identidade aqui daria um anel).
fn descending_curve() -> CubicCurve {
    CubicCurve::from_points(&[
        CurvePoint { x: 0.0, y: 1.0, is_corner: false },
        CurvePoint { x: 1.0, y: 0.0, is_corner: false },
    ])
}

/// Krita: KisCurveCircleMaskGenerator::transformCurveForSoftness — escala o
/// y dos pontos interiores por softness (curva de 2 pontos ganha o meio).
fn transform_softness_curve(curve: &CubicCurve, softness: f32) -> CubicCurve {
    if (softness - 1.0).abs() < 1e-6 {
        return curve.clone();
    }
    let mut pts = curve.points().to_vec();
    if pts.len() == 2 {
        let mid = (pts[0].x + pts[1].x) * 0.5;
        let y = ((pts[0].y + pts[1].y) * 0.5 * f64::from(softness)).clamp(0.0, 1.0);
        pts.insert(1, CurvePoint { x: mid, y, is_corner: false });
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

pub struct AutoBrushMask {
    /// Meias-extensões do dab em px após ratio e rotação (centro da grade;
    /// Krita: metade do bounding box transformado).
    pub extent_x: f32,
    pub extent_y: f32,
    pub width: usize,
    pub height: usize,
    data: Vec<f32>,
}

/// KisCircleMaskGenerator::valueAt (spikes=2), com os coeficientes
/// pré-computados de setScale/setSoftness. `antialias` é o
/// `antialiasEdges` do Krita: só com ele o fade usa o offset de +1 px.
/// Retorna alpha (1 = opaco), ao contrário do Krita, que retorna 255 =
/// transparente.
fn circle_value(
    x: f32,
    y: f32,
    xcoef: f32,
    ycoef: f32,
    tfade_x: f32,
    tfade_y: f32,
    aa: f32,
) -> f32 {
    let yr = y.abs();
    let n = (x * xcoef) * (x * xcoef) + (yr * ycoef) * (yr * ycoef);
    if n > 1.0 {
        return 0.0;
    }
    // Krita: o fade usa as coordenadas +1 **pixel de documento** apenas com
    // antialiasEdges. `aa` já vem em px físicos (device_scale); 0 desliga.
    let (xa, ya) = (x.abs() + aa, yr + aa);
    let nf = (xa * tfade_x) * (xa * tfade_x) + (ya * tfade_y) * (ya * tfade_y);
    if nf < 1.0 {
        return 1.0;
    }
    // Sem AA e fade 1 (borda dura) nf == n: a fórmula do Krita divide por
    // zero exatamente na borda. Fora dela n > 1 já retornou transparente.
    let delta = nf - n;
    if delta.abs() < 1e-6 {
        return 0.0;
    }
    // Krita: alpha = 255 − valueAt, valueAt = 255·n·(nf−1)/(nf−n)
    1.0 - n * (nf - 1.0) / delta
}

/// KisRectangleMaskGenerator::valueAt. `aa` é o offset de anti-alias em px
/// físicos (0 desliga), equivalente ao `+1 px` de documento do Krita.
fn rect_value(
    x: f32,
    y: f32,
    xcoef: f32,
    ycoef: f32,
    tfade_x: f32,
    tfade_y: f32,
    aa: f32,
) -> f32 {
    let mut xr = x.abs();
    let mut yr = y.abs();
    let nxr = xr * xcoef;
    let nyr = yr * ycoef;
    if nxr > 1.0 || nyr > 1.0 {
        return 0.0;
    }
    xr += aa;
    yr += aa;
    let fxr = xr * tfade_x;
    let fyr = yr * tfade_y;
    let fxnorm = nxr * (fxr - 1.0) / (fxr - nxr);
    let fynorm = nyr * (fyr - 1.0) / (fyr - nyr);
    let mut v = 0.0;
    if fxr > 1.0 {
        v = fxnorm;
    }
    if fxnorm < fynorm && fyr > 1.0 {
        v = fynorm;
    }
    (1.0 - v).clamp(0.0, 1.0)
}

/// Aproximação de erf (Abramowitz & Stegun 7.1.26, erro < 1.5e-7) — o
/// Krita usa boost::math::erf; o resultado fica dentro do arredondamento
/// de 8 bits.
#[allow(clippy::excessive_precision)] // coeficientes A&S em precisão de tabela
fn erf(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly = (((((1.061405429_f32 * t - 1.453152027_f32) * t) + 1.421413741_f32) * t
        - 0.284496736_f32)
        * t
        + 0.254829592_f32)
        * t;
    sign * (1.0 - poly * (-x * x).exp())
}

/// KisGaussCircleMaskGenerator: alpha de 1 (centro) a 0 (borda).
struct GaussCircle {
    center: f32,
    alphafactor: f32,
    distfactor: f32,
}

impl GaussCircle {
    fn new(hardness: f32, radius: f32, ratio: f32) -> GaussCircle {
        let mut fade = 1.0 - hardness;
        if fade == 0.0 {
            fade = 1e-6;
        } else if fade == 1.0 {
            fade = 1.0 - 1e-6;
        }
        let _ = ratio;
        let center = (2.5 * (6761.0 * fade - 10000.0)) / (std::f32::consts::SQRT_2 * 6761.0 * fade);
        let alphafactor = 255.0 / (2.0 * erf(center));
        // effectiveSrcWidth = 2·radius (scale 1)
        let distfactor = std::f32::consts::SQRT_2 * 12500.0 / (6761.0 * fade * radius);
        GaussCircle { center, alphafactor, distfactor }
    }

    fn value(&self, dist: f32) -> f32 {
        // Krita: valueAt = 255 − ret, alpha = 255 − valueAt = ret; aqui já
        // devolvemos alpha 0..1 (1 = opaco no centro).
        let d = dist * self.distfactor;
        let ret = self.alphafactor * (erf(d + self.center) - erf(d - self.center));
        (ret / 255.0).clamp(0.0, 1.0)
    }
}

/// Krita: KisAntialiasingFadeMaker1D — o fade de 1 px da borda, aplicado
/// **por cima** da curva/gaussiana. Com `antialiasEdges` desligado, não há
/// fade extra: a máscara é a própria curva (Soft) ou a gaussiana.
///
/// 1D é usado pelos masks circulares (`KisCurveCircleMaskGenerator` e
/// `KisGaussCircleMaskGenerator`). O retângulo Soft/Gauss do Krita usa a
/// variante 2D; enquanto o port não tem as variantes `*Rect`, o radial 1D
/// cobre o Circle (a divergência do retângulo está registrada no ADR-0020).
struct Fade1D {
    radius: f32,
    start: f32,
    enabled: bool,
}

impl Fade1D {
    /// `setSquareNormCoeffs`: `dist` é a norma ao quadrado (n), raio 1.
    /// `aa` é a banda de anti-alias em px físicos (0 desliga).
    fn square_norm(xcoef: f32, ycoef: f32, aa: f32) -> Fade1D {
        // Krita: xf = max(0, ((1/xcoef) − 1)·xcoef) = max(0, 1 − xcoef)
        let xf = (1.0 - xcoef).max(0.0);
        let yf = (1.0 - ycoef).max(0.0);
        let base_start = (0.5 * (xf + yf)).powi(2);
        // A rampa de AA do Krita ocupa 1 px de documento; em normas
        // fracionárias isso é `aa · 1/raio` (xcoef = 1/raio físico).
        let aa_norm = xcoef.max(ycoef) * aa;
        let start = (base_start.sqrt() - aa_norm).max(0.0).powi(2);
        Fade1D { radius: 1.0, start, enabled: aa > 0.0 }
    }

    /// `setRadius`: `dist` em pixels (gaussiana), raio em pixels.
    /// `aa` é a banda de anti-alias em px físicos (0 desliga).
    fn radius(radius: f32, aa: f32) -> Fade1D {
        Fade1D { radius, start: (radius - aa).max(0.0), enabled: aa > 0.0 }
    }

    /// Alpha na amostra: `base` recebe `dist` e devolve o alpha da máscara
    /// sem AA. Fora do raio é transparente; dentro do fade de 1 px, cai
    /// linearmente até 0 na borda (Krita: `needFade` + `fadeStartValue`).
    fn alpha(&self, dist: f32, base: impl Fn(f32) -> f32) -> f32 {
        if dist > self.radius {
            return 0.0;
        }
        if !self.enabled || dist <= self.start || self.radius <= self.start {
            return base(dist);
        }
        let base_start = base(self.start);
        let t = (dist - self.start) / (self.radius - self.start);
        (base_start * (1.0 - t)).clamp(0.0, 1.0)
    }
}

/// Krita: `KisMaskGenerator::shouldSupersample`/`shouldSupersample6x6`.
/// `src_w/src_h` are physical px; `aa` is physical px per document px, so the
/// thresholds (10 document px and 1 document px) scale with it.
fn supersample_factor(src_w: f32, src_h: f32, aa: f32) -> u32 {
    if aa <= 0.0 || !(src_w < 10.0 * aa || src_h < 10.0 * aa) {
        return 1;
    }
    if src_w < aa || src_h < aa { 6 } else { 3 }
}

/// KisMaskGenerator::fixRotation: dobra o ângulo em setores de 2π/spikes.
/// Para spikes ≤ 2 devolve o ponto como está.
///
/// Krita calls this with signed `x` but `qAbs(y)` (kis_rectangle_mask_generator
/// passes `qAbs(y)` to fixRotation and only takes `qAbs(x)` afterwards). Folding
/// with signed y left the lower half-plane unfolded, so the polygon was
/// asymmetric — a square with a bite instead of the star Krita draws.
fn fold_spikes(mut x: f32, mut y: f32, spikes: u32) -> (f32, f32) {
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
        if (v - r).abs() < 1e-4 { r } else { v }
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
fn aligned_len(v: f32) -> usize {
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
pub fn dab_grid_bounds(
    radius: f32,
    geom: &DabGeometry,
    spikes: u32,
) -> (f32, f32, usize, usize) {
    let grid = if spikes > 2 {
        DabGeometry { ratio: 1.0, ..*geom }
    } else {
        *geom
    };
    dab_bounds(radius, &grid)
}

/// Espelho da grade do dab (Krita: KisFixedPaintDevice::mirror).
fn mirror(data: &mut [f32], width: usize, height: usize, horizontal: bool, vertical: bool) {
    if horizontal {
        for row in data.chunks_mut(width) {
            row.reverse();
        }
    }
    if vertical {
        for y in 0..height / 2 {
            for x in 0..width {
                data.swap(y * width + x, (height - 1 - y) * width + x);
            }
        }
    }
}

/// splitmix64 — determinístico por dab, no lugar do KisRandomSource.
fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn rand01(seed: u64, index: u64) -> f32 {
    let v = splitmix64(seed ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    (v >> 40) as f32 / (1u32 << 24) as f32
}

impl AutoBrushMask {
    /// Máscara circular sem rotação nem espelho (atalho de
    /// `with_geometry` com a geometria default). Cachear por
    /// (raio, hardness) — o Krita faz o mesmo com KisBrush.
    pub fn new(radius: f32, hardness: f32) -> AutoBrushMask {
        AutoBrushMask::with_geometry(radius, hardness, &DabGeometry::default())
    }

    /// Máscara default circle (Krita: DefaultId/CIRCLE, sem randomness).
    /// `hardness` vira fade H/V iguais (conveniência dos testes).
    pub fn with_geometry(radius: f32, hardness: f32, geom: &DabGeometry) -> AutoBrushMask {
        let tip = BrushTip { fade_h: hardness, fade_v: hardness, ..BrushTip::default() };
        AutoBrushMask::with_tip(radius, geom, &tip, 0, [0.5, 0.5])
    }

    /// Gera a máscara para raio, hardness (0..1 — fração do raio que é
    /// núcleo opaco; o hfade/vfade do .kpp), geometria do dab e Brush Tip.
    /// `seed` alimenta randomness/density por dab (0 = sem aleatoriedade).
    pub fn with_tip(
        radius: f32,
        geom: &DabGeometry,
        tip: &BrushTip,
        seed: u64,
        subpixel: [f32; 2],
    ) -> AutoBrushMask {
        assert!(radius > 0.0, "raio deve ser positivo");
        let fade_h = tip.fade_h.clamp(0.0, 1.0);
        let fade_v = tip.fade_v.clamp(0.0, 1.0);
        // Krita: KisBrush::lieAboutDabShape makes only the *grid* square for
        // spikes > 2 (maskWidth/maskHeight/characteristicSize). The mask itself
        // is generated with the real shape ratio via setScale, so a 3-spike
        // polygon at ratio 0.69 is a squashed triangle, not a full square.
        let shape_ratio = geom.ratio.clamp(0.0, 1.0);
        // Krita: ratio 0 → máscara vazia (KisMaskGenerator::isEmpty)
        if shape_ratio == 0.0 {
            return AutoBrushMask { extent_x: 0.0, extent_y: 0.0, width: 1, height: 1, data: vec![0.0] };
        }
        let (hx, hy, _, _) = dab_grid_bounds(radius, geom, tip.spikes);
        let (width, height) = dab_mask_size(hx, hy, subpixel);
        let (sin, cos) = geom.rotation.sin_cos();
        let rx = radius;
        let ry = radius * shape_ratio;

        // Krita: setScale — xcoef = 1/r efetivo
        let xcoef = 1.0 / rx;
        let ycoef = 1.0 / ry;
        // Krita: fade 0 tem coef especial 1 (não infinito)
        let xfadecoef = if fade_h == 0.0 { 1.0 } else { 1.0 / (fade_h * rx) };
        let yfadecoef = if fade_v == 0.0 { 1.0 } else { 1.0 / (fade_v * ry) };
        // Krita: setSoftness — safeSoftnessCoeff = 1/max(0.01, softness)
        let safe_softness = 1.0 / geom.softness.max(0.01);
        let tfade_x = xfadecoef * safe_softness;
        let tfade_y = yfadecoef * safe_softness;
        let gauss = GaussCircle::new((fade_h + fade_v) * 0.5, radius, shape_ratio);
        let soft_curve = transform_softness_curve(&tip.softness_curve, geom.softness);

        // Krita mede o AA (`+1 px`) e o limiar de supersampling em **pixels
        // de documento**. O buffer do canvas é físico; `device_scale` leva
        // essa largura para px físicos (preview lógico = 1.0). 0 = sem AA.
        let aa = if tip.antialias { geom.device_scale.max(1.0) } else { 0.0 };

        // Krita: KisAntialiasingFadeMaker1D — only with antialiasEdges.
        let soft_fade = Fade1D::square_norm(xcoef, ycoef, aa);
        let gauss_fade = Fade1D::radius(rx, aa);

        let mut data = vec![0.0f32; width * height];
        // Krita: shouldSupersample — dabs menores que 10 px de documento usam
        // 3×3, menores que 1 px usam 6×6 (aplicador escalar). Em px físicos:
        // `10·aa` e `1·aa`.
        let src_w = 2.0 * radius;
        let src_h = 2.0 * radius * shape_ratio;
        // Krita's rules first; the Crita `tip.supersample` quality knob (>=1)
        // raises the factor for every dab (opt-in, off by default).
        let supersample = (supersample_factor(src_w, src_h, aa) * tip.supersample.max(1))
            .min(16);
        let inv = 1.0 / supersample as f32;

        for my in 0..height {
            for mx in 0..width {
                let mut sum = 0.0;
                for sy in 0..supersample {
                    for sx in 0..supersample {
                        // Krita (kis_brush_mask_scalar_applicator.h):
                        //   x + sx·invss − centerX,  centerX = hotSpot − 0.5 + subPixel
                        // so the sub-sample offset is `sx/n`, with the −0.5
                        // living in the center. `hx` is hotSpot in device px.
                        let center_x = hx - 0.5 + subpixel[0];
                        let center_y = hy - 0.5 + subpixel[1];
                        let dx = mx as f32 + sx as f32 * inv - center_x;
                        let dy = my as f32 + sy as f32 * inv - center_y;
                        // rotação do dab (Krita: MaskProcessingData cosa/sina)
                        let rx_ = cos * dx - sin * dy;
                        let ry_ = sin * dx + cos * dy;
                        // Krita's fixRotation is fed differently per mask:
                        // - default rectangle: qAbs(x), qAbs(y) before folding
                        // - circle and soft/gauss masks: signed x, qAbs(y)
                        // Folding with signed x in the default rectangle left
                        // the polygon asymmetric (a square with a bite).
                        let (x, y) = if tip.mask_type == MaskType::Default
                            && tip.shape == TipShape::Rectangle
                        {
                            fold_spikes(rx_.abs(), ry_.abs(), tip.spikes)
                        } else {
                            fold_spikes(rx_, ry_.abs(), tip.spikes)
                        };
                        sum += match tip.mask_type {
                            MaskType::Default => match tip.shape {
                                TipShape::Circle => circle_value(
                                    x,
                                    y,
                                    xcoef,
                                    ycoef,
                                    tfade_x,
                                    tfade_y,
                                    aa,
                                ),
                                TipShape::Rectangle => rect_value(
                                    x,
                                    y,
                                    xcoef,
                                    ycoef,
                                    tfade_x,
                                    tfade_y,
                                    aa,
                                ),
                            },
                            MaskType::Soft => {
                                // Krita: KisCurveCircleMaskGenerator — o fade
                                // maker usa a norma ao quadrado (dist = n) e
                                // a curva é avaliada em sqrt(dist).
                                let n = (x * xcoef) * (x * xcoef) + (y * ycoef) * (y * ycoef);
                                soft_fade.alpha(n, |d| soft_curve.value(f64::from(d.max(0.0).sqrt())) as f32)
                            }
                            MaskType::Gaussian => {
                                // Krita: dist em px — sqrt(x² + (y/ratio)²),
                                // depois escalado por distfactor.
                                let ycoef_px = 1.0 / shape_ratio.max(1e-6);
                                let dist = (x * x + (y * ycoef_px) * (y * ycoef_px)).sqrt();
                                gauss_fade.alpha(dist, |d| gauss.value(d))
                            }
                        };
                    }
                }
                let mut alpha = sum / (supersample * supersample) as f32;
                let cell = (my * width + mx) as u64;
                if tip.randomness > 0.0 {
                    let r = tip.randomness.clamp(0.0, 1.0);
                    alpha *= (1.0 - r) + r * rand01(seed, cell);
                }
                if tip.density < 1.0 && alpha > 0.0 && tip.density.clamp(0.0, 1.0) < rand01(seed ^ 0xdead_beef, cell) {
                    alpha = 0.0;
                }
                data[my * width + mx] = alpha;
            }
        }
        if geom.mirror_h || geom.mirror_v {
            mirror(&mut data, width, height, geom.mirror_h, geom.mirror_v);
        }
        AutoBrushMask { extent_x: hx, extent_y: hy, width, height, data }
    }

    /// Intensidade (0..1) da máscara na célula (x, y) da grade.
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 1e-4;

    #[test]
    fn nucleo_opaco_borda_transparente() {
        // r=10, hardness 0.8: núcleo opaco até 8px, zero fora do raio
        let m = AutoBrushMask::new(10.0, 0.8);
        assert_eq!(m.at(10, 10), 1.0);
        assert!(m.at(19, 10) > 0.0, "falloff na borda do núcleo");
        assert_eq!(m.at(0, 0), 0.0);
        assert_eq!(m.at(10, 0), 0.0, "fora do raio");
    }

    #[test]
    fn falloff_e_a_formula_algebrica_do_krita() {
        // r=10, h=0.8, ponto a d=9 do centro no eixo x:
        // n = (9/10)² = 0.81; fade: xra=10, yra=1, tf=1/(0.8·10)=0.125 →
        // nf = (10·0.125)² + (1·0.125)² = 1.578125
        // alpha = 1 − 0.81·(0.578125)/(1.578125−0.81) ≈ 0.39036
        let m = AutoBrushMask::new(10.0, 0.8);
        let v = m.at(19, 10);
        assert!((v - 0.39036).abs() < EPS, "falloff do Krita em d=9, obteve {v}");
    }

    #[test]
    fn ratio_achata_a_elipse() {
        let m = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { ratio: 0.5, ..Default::default() });
        assert_eq!(m.width, 21);
        assert_eq!(m.height, 11);
        assert_eq!(m.at(10, 5), 1.0, "centro");
        assert_eq!(m.at(10, 0), 0.0, "acima de ry=5");
        assert!(m.at(19, 5) > 0.0, "eixo longo alcança rx=10");
    }

    #[test]
    fn rotacao_90_graus_transpoe_a_elipse() {
        let plana = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { ratio: 0.5, ..Default::default() });
        let girada = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry {
            ratio: 0.5,
            rotation: std::f32::consts::FRAC_PI_2,
            ..Default::default()
        });
        assert_eq!(girada.width, plana.height);
        assert_eq!(girada.height, plana.width);
        for y in 0..plana.height {
            for x in 0..plana.width {
                assert!((girada.at(y, x) - plana.at(x, y)).abs() < EPS, "({x}, {y})");
            }
        }
    }

    #[test]
    fn softness_menor_antecipa_o_fade() {
        let dura = AutoBrushMask::new(10.0, 0.8);
        let macia = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { softness: 0.2, ..Default::default() });
        let (a, b) = (dura.at(19, 10), macia.at(19, 10));
        assert!(b < a, "softness 0.2 deveria suavizar d=9: {a} vs {b}");
        assert_eq!(macia.at(10, 10), 1.0, "centro continua opaco");
    }

    #[test]
    fn espelho_em_circulo_e_identidade() {
        let m = AutoBrushMask::new(10.0, 0.8);
        let e = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { mirror_h: true, mirror_v: true, ..Default::default() });
        assert_eq!(m.data, e.data, "círculo é simétrico ao espelho");
    }

    #[test]
    fn espelho_inverte_a_ordem_das_celulas() {
        let base = DabGeometry { ratio: 0.5, rotation: 0.7, ..Default::default() };
        let m = AutoBrushMask::with_geometry(10.0, 0.8, &base);
        let h = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { mirror_h: true, ..base });
        let v = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { mirror_v: true, ..base });
        for y in 0..m.height {
            for x in 0..m.width {
                assert_eq!(h.at(x, y), m.at(m.width - 1 - x, y));
                assert_eq!(v.at(x, y), m.at(x, m.height - 1 - y));
            }
        }
    }

    #[test]
    fn ratio_zero_e_mascara_vazia() {
        let m = AutoBrushMask::with_geometry(10.0, 0.8, &DabGeometry { ratio: 0.0, ..Default::default() });
        assert_eq!(m.at(0, 0), 0.0);
    }

    // ---- Brush Tip (ADR-0002, item 4) ----

    fn tip(mask_type: MaskType, shape: TipShape) -> BrushTip {
        BrushTip { mask_type, shape, ..BrushTip::default() }
    }

    #[test]
    fn spikes_sao_rotacionalmente_simetricos() {
        // Krita's fixRotation receives qAbs(y) (and qAbs(x) for the default
        // rectangle). Folding with signed coordinates left half the polygon
        // unfolded, producing an asymmetric shape with a "bitten" corner.
        for shape in [TipShape::Rectangle, TipShape::Circle] {
            for spikes in [3u32, 4, 5, 6, 7, 9, 10] {
                let tip = BrushTip {
                    mask_type: MaskType::Default,
                    shape,
                    spikes,
                    fade_h: 1.0,
                    fade_v: 1.0,
                    ..Default::default()
                };
                let m = AutoBrushMask::with_tip(60.0, &DabGeometry::default(), &tip, 0, [0.5, 0.5]);
                let alpha_at = |dx: f32, dy: f32| -> f32 {
                    let x = (m.extent_x + dx).round();
                    let y = (m.extent_y + dy).round();
                    if x < 0.0 || y < 0.0 || x as usize >= m.width || y as usize >= m.height {
                        return 0.0;
                    }
                    m.at(x as usize, y as usize)
                };
                for i in 0..48 {
                    let a = i as f32 * TAU / 48.0;
                    let b = a + TAU / spikes as f32;
                    for radius in [12.0f32, 30.0, 50.0] {
                        let va = alpha_at(radius * a.cos(), radius * a.sin());
                        let vb = alpha_at(radius * b.cos(), radius * b.sin());
                        assert!(
                            (va - vb).abs() < 0.02,
                            "{shape:?} spikes={spikes}: {va} != {vb} a {radius}px"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn gaussiana_opaca_no_centro_e_transparente_na_borda() {
        // Fade 0.5 explícito: o default do tip agora é 1.0 (borda dura, como
        // o Fade 100 % do Krita), que na gaussiana vira quase um círculo.
        let soft = BrushTip {
            fade_h: 0.5,
            fade_v: 0.5,
            mask_type: MaskType::Gaussian,
            shape: TipShape::Circle,
            ..BrushTip::default()
        };
        let m = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &soft, 0, [0.5, 0.5]);
        assert!(m.at(10, 10) > 0.99, "centro: {}", m.at(10, 10));
        // a gaussiana tem cauda longa: cai bem, mas não zera no raio
        assert!(m.at(19, 10) < 0.5, "borda: {}", m.at(19, 10));
        // monotônica do centro para fora
        let inner = m.at(14, 10);
        let outer = m.at(17, 10);
        assert!(inner > outer, "{inner} deveria ser > {outer}");
    }

    #[test]
    fn soft_e_linear_no_raio() {
        let m = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry::default(),
            &tip(MaskType::Soft, TipShape::Circle),
            0,
            [0.5, 0.5],
        );
        // dist 0.5 → alpha ≈ 0.5; centro 1; borda 0
        assert_eq!(m.at(10, 10), 1.0);
        let v = m.at(15, 10);
        assert!((v - 0.5).abs() < 0.02, "soft em r/2: {v}");
        assert_eq!(m.at(20, 10), 0.0);
    }

    #[test]
    fn retangulo_tem_cantos_transparentes_e_centro_opaco() {
        let m = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry::default(),
            &BrushTip { fade_h: 1.0, fade_v: 1.0, shape: TipShape::Rectangle, ..BrushTip::default() },
            0,
            [0.5, 0.5],
        );
        assert_eq!(m.at(10, 10), 1.0);
        assert_eq!(m.at(0, 0), 0.0, "canto fora do quadrado");
        assert!(m.at(19, 10) > 0.0, "borda do quadrado");
    }

    #[test]
    fn spikes_mantem_grid_quadrado_mas_mascara_respeita_o_ratio() {
        // KisBrush::lieAboutDabShape squares only the grid (maskWidth/Height)
        // for spikes > 2. The mask itself is generated with setScale using the
        // real ratio, so at ratio 0.5 the painted area must shrink.
        let mut t = tip(MaskType::Default, TipShape::Rectangle);
        t.spikes = 5;
        let wide = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry { ratio: 1.0, ..Default::default() },
            &t,
            0,
            [0.5, 0.5],
        );
        let squashed = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry { ratio: 0.5, ..Default::default() },
            &t,
            0,
            [0.5, 0.5],
        );
        assert_eq!(squashed.width, squashed.height, "grid continua quadrado");
        assert_eq!(wide.width, squashed.width, "grid não depende do ratio");
        assert!(squashed.at(squashed.width / 2, squashed.height / 2) > 0.99);

        let area = |m: &AutoBrushMask| m.data.iter().sum::<f32>();
        assert!(
            area(&squashed) < area(&wide) * 0.99,
            "ratio 0.5 deveria achatar a máscara: {} vs {}",
            area(&squashed),
            area(&wide)
        );
        assert_ne!(squashed.data, wide.data, "a máscara depende do ratio");
    }

    #[test]
    fn density_zero_apaga_tudo_e_um_preserva_a_mascara() {
        let base = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &BrushTip::default(), 7, [0.5, 0.5]);
        let mut t = BrushTip { density: 1.0, ..BrushTip::default() };
        let full = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &t, 7, [0.5, 0.5]);
        for i in 0..base.data.len() {
            assert_eq!(base.data[i], full.data[i]);
        }
        t.density = 0.0;
        let empty = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &t, 7, [0.5, 0.5]);
        assert!(empty.data.iter().all(|a| *a == 0.0));
    }

    #[test]
    fn fademaker_liga_com_o_antialias_no_soft_e_gauss() {
        // Krita: KisAntialiasingFadeMaker1D. Com antialiasEdges ligado, a
        // borda do Soft/Gaussian ganha a rampa de 1 px; desligado, a máscara
        // é a própria curva/gaussiana (sem rampa extra).
        for mask in [MaskType::Soft, MaskType::Gaussian] {
            let on = AutoBrushMask::with_tip(
                10.0,
                &DabGeometry::default(),
                &BrushTip { mask_type: mask, fade_h: 0.5, fade_v: 0.5, antialias: true, ..Default::default() },
                0,
                [0.0, 0.0],
            );
            let off = AutoBrushMask::with_tip(
                10.0,
                &DabGeometry::default(),
                &BrushTip { mask_type: mask, fade_h: 0.5, fade_v: 0.5, antialias: false, ..Default::default() },
                0,
                [0.0, 0.0],
            );
            // Integer cursor: center = hotSpot − 0.5 → the last pixel centre is
            // at dist 9.5, inside the 1 px AA band (r = 10).
            let rim_on = on.at(19, 10);
            let rim_off = off.at(19, 10);
            match mask {
                // Gaussian has its own falloff; the 1 px AA band replaces the
                // rim with a linear ramp from `base(start)`, so it differs from
                // the raw curve (Krita: needFade returns before d->value).
                MaskType::Gaussian => {
                    assert!((rim_on - rim_off).abs() > 1e-3, "Gaussian: AA muda a borda ({rim_on} vs {rim_off})");
                }
                // Soft's descending curve IS the fade; the FadeMaker reproduces
                // it (base(start) ramped to 0), so AA on/off match — as Krita.
                MaskType::Soft => {
                    assert!((rim_on - rim_off).abs() < 0.02, "Soft: curva já é o fade ({rim_on} vs {rim_off})");
                }
                MaskType::Default => unreachable!(),
            }
            // O centro não muda.
            assert!((on.at(10, 10) - off.at(10, 10)).abs() < 1e-6, "{mask:?}: centro igual");
        }
    }

    #[test]
    fn device_scale_alarga_o_aa_em_pixels_fisicos() {
        // O AA do Krita é 1 px de documento; num buffer físico 2x a rampa tem
        // 2 px físicos. A largura do traço (ponto de 50%) fica igual.
        let tip = BrushTip { fade_h: 1.0, fade_v: 1.0, antialias: true, ..Default::default() };
        let band = |scale: f32| {
            let m = AutoBrushMask::with_tip(
                20.0,
                &DabGeometry { device_scale: scale, ..Default::default() },
                &tip,
                0,
                [0.0, 0.0],
            );
            // Linha central: quantos pixels ficam estritamente entre 1% e 99%.
            let y = m.height / 2;
            (0..m.width).filter(|&x| {
                let a = m.at(x, y);
                a > 0.01 && a < 0.99
            }).count()
        };
        let one = band(1.0);
        let two = band(2.0);
        assert!((1..=3).contains(&one), "1 px de documento → 1 rampa: {one}");
        assert!(two >= one * 2 - 1 && two <= one * 2 + 2, "2x → rampa de ~2 px: {one} vs {two}");

        // 50%: a borda fica no mesmo raio (20 px de documento) nos dois.
        let m1 = AutoBrushMask::with_tip(20.0, &DabGeometry { device_scale: 1.0, ..Default::default() }, &tip, 0, [0.0, 0.0]);
        let m2 = AutoBrushMask::with_tip(20.0, &DabGeometry { device_scale: 2.0, ..Default::default() }, &tip, 0, [0.0, 0.0]);
        let edge = |m: &AutoBrushMask, y: usize| {
            (0..m.width).find(|&x| m.at(x, y) < 0.5).map(|x| x as f32).unwrap_or(0.0)
        };
        let e1 = 20.0 - edge(&m1, m1.height / 2);
        let e2 = 20.0 - edge(&m2, m2.height / 2);
        assert!((e1 - e2).abs() < 1.0, "ponto de 50% no mesmo raio: {e1} vs {e2}");
    }

    #[test]
    fn supersampling_usa_limiar_em_pixels_logicos() {
        // Krita: < 10 px de documento → 3×3; < 1 px → 6×6. Em px físicos o
        // limiar escala com device_scale.
        assert_eq!(supersample_factor(11.0, 11.0, 1.0), 1);
        assert_eq!(supersample_factor(11.0, 11.0, 2.0), 3);
        assert_eq!(supersample_factor(9.0, 9.0, 1.0), 3);
        assert_eq!(supersample_factor(1.5, 1.5, 2.0), 6);
        assert_eq!(supersample_factor(5.0, 5.0, 0.0), 1, "AA off não supersampleia");
    }

    #[test]
    fn antialias_desligado_torna_a_borda_binaria() {
        // Krita: o offset de +1 px em valueAt é condicionado a
        // antialiasEdges(); o checkbox do Brush Tip controla a rampa de
        // cobertura, não só o supersampling.
        let hard = BrushTip { fade_h: 1.0, fade_v: 1.0, ..BrushTip::default() };
        let with_aa = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &hard, 0, [0.5, 0.5]);
        let without_aa = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry::default(),
            &BrushTip { antialias: false, ..hard },
            0,
            [0.5, 0.5],
        );
        let partial = |m: &AutoBrushMask| {
            m.data.iter().filter(|a| **a > 1e-4 && **a < 0.999).count()
        };
        assert!(partial(&with_aa) > 20, "AA ligado deve ter rampa: {}", partial(&with_aa));
        assert_eq!(partial(&without_aa), 0, "AA desligado deve ser 0/1");
        assert_eq!(without_aa.at(10, 10), 1.0);
        assert_eq!(without_aa.at(0, 0), 0.0);
    }

    #[test]
    fn antialias_desligado_preserva_o_fade_do_tip() {
        // Desligar o AA remove só a rampa de borda: o fade do tip continua
        // valendo (Krita: antialiasEdges não altera hfade/vfade).
        let soft = BrushTip {
            fade_h: 0.5,
            fade_v: 0.5,
            antialias: false,
            ..BrushTip::default()
        };
        let m = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &soft, 0, [0.5, 0.5]);
        let partial = m.data.iter().filter(|a| **a > 1e-4 && **a < 0.999).count();
        assert!(partial > 10, "fade 0.5 sem AA ainda tem gradiente: {partial}");
    }

    #[test]
    fn randomness_varia_o_alpha_por_celula() {
        let base = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &BrushTip::default(), 42, [0.5, 0.5]);
        let t = BrushTip { randomness: 1.0, ..BrushTip::default() };
        let noisy = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &t, 42, [0.5, 0.5]);
        let mut different = 0;
        for (a, b) in base.data.iter().zip(noisy.data.iter()) {
            if (*a - *b).abs() > 0.05 {
                different += 1;
            }
        }
        assert!(different > 20, "randomness deveria variar células: {different}");
        // determinístico para a mesma seed
        let again = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &t, 42, [0.5, 0.5]);
        assert_eq!(noisy.data, again.data);
    }
}

#[cfg(test)]
mod aa_tests {
    use super::*;

    fn rect_tip(antialias: bool) -> BrushTip {
        BrushTip {
            shape: TipShape::Rectangle,
            mask_type: MaskType::Default,
            ratio: 0.52,
            angle: 0.0,
            antialias,
            fade_h: 1.0,
            fade_v: 1.0,
            ..BrushTip::default()
        }
    }

    fn geom(rotation: f32) -> DabGeometry {
        DabGeometry { ratio: 0.52, rotation, softness: 1.0, device_scale: 1.0, ..Default::default() }
    }

    /// Fraction of cells with a partial alpha (a real AA band) — the edge of a
    /// rectangle must not be a binary 0/1 step.
    fn partial_fraction(m: &AutoBrushMask) -> f32 {
        let (mut partial, mut total) = (0, 0);
        for y in 0..m.height {
            for x in 0..m.width {
                let a = m.at(x, y);
                total += 1;
                if a > 0.02 && a < 0.98 {
                    partial += 1;
                }
            }
        }
        partial as f32 / total as f32
    }

    #[test]
    fn rectangle_edge_is_anti_aliased_not_binary() {
        // Unrotated rectangle: the border sits on pixel boundaries, so the
        // interior stays fully opaque (a fully-coverable straight edge). The
        // important guarantee is that the *corners* are rounded by AA instead
        // of a hard 0/1 step — `rectangle_corner_is_smooth` covers that. Here
        // we assert the AA produces a genuine partial band at all (>= 2%).
        let with_aa = AutoBrushMask::with_tip(43.0, &geom(0.6), &rect_tip(true), 0, [0.3, 0.4]);
        let band = partial_fraction(&with_aa);
        assert!(band > 0.02, "o retângulo com AA tem banda parcial: {band:.3}");
        // No AA: the same rotated rectangle is a binary step (no partial band).
        let without = AutoBrushMask::with_tip(43.0, &geom(0.6), &rect_tip(false), 0, [0.3, 0.4]);
        assert_eq!(partial_fraction(&without), 0.0, "sem AA a borda é 0/1");
    }

    #[test]
    fn rectangle_corner_is_smooth_not_squared_off() {
        // The corner cell of the rotated rectangle must carry partial alpha
        // (rounded by the AA), not a hard inside/outside decision.
        let m = AutoBrushMask::with_tip(43.0, &geom(std::f32::consts::FRAC_PI_4), &rect_tip(true), 0, [0.0, 0.0]);
        // Scan the top edge; at least one cell on each side is partial.
        let mut found = false;
        for x in 0..m.width {
            let a = m.at(x, 0);
            if a > 0.02 && a < 0.98 {
                found = true;
                break;
            }
        }
        assert!(found, "a borda superior tem cobertura parcial (canto suave)");
    }

    #[test]
    fn quality_supersampling_is_opt_in_and_refines_the_edge() {
        // Default (supersample = 1) keeps Krita's behaviour: no extra sampling
        // for a large dab, so the grid equals `dab_mask_size`.
        let base = AutoBrushMask::with_tip(43.0, &geom(0.0), &rect_tip(true), 0, [0.0, 0.0]);
        // Opt-in 3× supersampling: same footprint, but more distinct edge values
        // (a finer coverage ramp).
        let mut tip = rect_tip(true);
        tip.supersample = 3;
        let hi = AutoBrushMask::with_tip(43.0, &geom(0.0), &tip, 0, [0.0, 0.0]);
        assert_eq!((base.width, base.height), (hi.width, hi.height), "supersampling não muda o footprint");

        // Count unique partial alpha levels on a left edge column: the 3×
        // version samples more sub-positions, so the ramp is finer.
        let levels = |m: &AutoBrushMask, x: usize| {
            let mut v: Vec<u32> = (0..m.height)
                .map(|y| (m.at(x, y) * 1000.0) as u32)
                .filter(|&a| a > 20 && a < 980)
                .collect();
            v.sort_unstable();
            v.dedup();
            v.len()
        };
        assert!(levels(&hi, 0) >= levels(&base, 0), "supersampling opt-in refina a rampa");
    }
}

#[cfg(test)]
mod angle_tests {
    use super::*;

    /// Physical major/minor semi-axes of the rasterized shape (alpha > 0.5),
    /// via second moments — rotation-invariant. For a filled rectangle with
    /// half-length A and half-width B: var_major = A²/3, var_minor = B²/3.
    fn axes(m: &AutoBrushMask) -> (f32, f32) {
        let mut w = 0.0f64;
        let (mut cx, mut cy) = (0.0f64, 0.0f64);
        for y in 0..m.height {
            for x in 0..m.width {
                if m.at(x, y) > 0.5 {
                    w += 1.0;
                    cx += x as f64;
                    cy += y as f64;
                }
            }
        }
        assert!(w > 0.0, "máscara vazia");
        cx /= w;
        cy /= w;
        let (mut sxx, mut syy, mut sxy) = (0.0f64, 0.0, 0.0);
        for y in 0..m.height {
            for x in 0..m.width {
                if m.at(x, y) > 0.5 {
                    let dx = x as f64 - cx;
                    let dy = y as f64 - cy;
                    sxx += dx * dx;
                    syy += dy * dy;
                    sxy += dx * dy;
                }
            }
        }
        sxx /= w;
        syy /= w;
        sxy /= w;
        let tr = sxx + syy;
        let det = sxx * syy - sxy * sxy;
        let disc = (tr * tr * 0.25 - det).max(0.0).sqrt();
        let l1 = tr * 0.5 + disc;
        let l2 = (tr * 0.5 - disc).max(0.0);
        ((3.0 * l1).sqrt() as f32, (3.0 * l2).sqrt() as f32)
    }

    fn make(shape: TipShape, ratio: f32, angle: f32, radius: f32) -> AutoBrushMask {
        let tip = BrushTip {
            shape,
            mask_type: MaskType::Default,
            ratio,
            angle,
            antialias: true,
            fade_h: 1.0,
            fade_v: 1.0,
            ..BrushTip::default()
        };
        let geom = DabGeometry { ratio, rotation: angle, softness: 1.0, device_scale: 1.0, ..Default::default() };
        AutoBrushMask::with_tip(radius, &geom, &tip, 0, [0.0, 0.0])
    }

    #[test]
    fn shape_is_rotation_invariant_only_the_aabb_grows() {
        let r = 50.0f32;
        for (ratio, label) in [(0.22f32, "rect .22"), (1.0, "circle")] {
            let shape = if ratio < 1.0 { TipShape::Rectangle } else { TipShape::Circle };
            let (ma0, mi0) = axes(&make(shape, ratio, 0.0, r));
            let (ma45, mi45) = axes(&make(shape, ratio, std::f32::consts::FRAC_PI_4, r));
            // Físico invariante (tolerância subpixel + amostragem dos momentos).
            assert!((ma0 - ma45).abs() < 1.0, "{label}: eixo maior mudou com o ângulo: {ma0} vs {ma45}");
            assert!((mi0 - mi45).abs() < 1.0, "{label}: eixo menor mudou com o ângulo: {mi0} vs {mi45}");
            if ratio < 1.0 {
                // Retângulo preenchido: semieixo maior = r (var = A²/3).
                assert!((ma0 - r).abs() < 3.0, "{label}: eixo maior ~ raio: {ma0}");
            }
        }
    }

    #[test]
    fn rotated_aabb_follows_the_formula() {
        let r = 50.0f32;
        let ratio = 0.22f32;
        // w_rot = 2r(|cos| + ratio·|sin|), h_rot = 2r(|sin| + ratio·|cos|).
        let expect = |angle: f32| {
            let (s, c) = angle.sin_cos();
            let wr = 2.0 * r * (c.abs() + ratio * s.abs());
            let hr = 2.0 * r * (s.abs() + ratio * c.abs());
            (wr, hr)
        };
        for (angle, label) in [(0.0f32, "0°"), (std::f32::consts::FRAC_PI_4, "45°")] {
            let m = make(TipShape::Rectangle, ratio, angle, r);
            let (wr, hr) = expect(angle);
            // Buffer = ceil(AABB); tolerância de 1 px (alinhamento).
            assert!((m.width as f32 - wr).abs() <= 1.0, "{label}: w {} vs AABB {wr}", m.width);
            assert!((m.height as f32 - hr).abs() <= 1.0, "{label}: h {} vs AABB {hr}", m.height);
        }
        // O AABB cresce de 0° para 45° (a forma é que não muda).
        let m0 = make(TipShape::Rectangle, ratio, 0.0, r);
        let m45 = make(TipShape::Rectangle, ratio, std::f32::consts::FRAC_PI_4, r);
        assert!(m45.height > m0.height && m45.width < m0.width, "AABB deve girar: {}x{} -> {}x{}", m0.width, m0.height, m45.width, m45.height);
    }
}
