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
                    (radius * cos.abs() + ry * sin.abs()).max(radius * sin.abs() + ry * cos.abs())
                }
            }
        }
    }
}

/// Curva default do Mask Type Soft: 1 no centro, 0 na borda (o Krita
/// guarda isso no `softness_curve` do preset; identidade aqui daria um anel).
fn descending_curve() -> CubicCurve {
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
fn transform_softness_curve(curve: &CubicCurve, softness: f32) -> CubicCurve {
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
fn rect_value(x: f32, y: f32, xcoef: f32, ycoef: f32, tfade_x: f32, tfade_y: f32, aa: f32) -> f32 {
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
        GaussCircle {
            center,
            alphafactor,
            distfactor,
        }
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
        Fade1D {
            radius: 1.0,
            start,
            enabled: aa > 0.0,
        }
    }

    /// `setRadius`: `dist` em pixels (gaussiana), raio em pixels.
    /// `aa` é a banda de anti-alias em px físicos (0 desliga).
    fn radius(radius: f32, aa: f32) -> Fade1D {
        Fade1D {
            radius,
            start: (radius - aa).max(0.0),
            enabled: aa > 0.0,
        }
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

/// Krita: `KisAntialiasingFadeMaker2D` — o fade de 1 px ao longo de cada eixo
/// local (retângulo), aplicado por cima da curva/gaussiana. Gated por
/// `antialiasEdges`. `x,y` em px locais (centro = 0); os limites são meias
/// larguras. Devolve `Some(alpha)` quando dentro da banda de fade (ou fora,
/// 0); `None` quando fora de qualquer banda (usar o `base`).
fn rect_fade_2d(
    x: f32,
    y: f32,
    half_w: f32,
    half_h: f32,
    base: impl Fn(f32, f32) -> f32,
) -> Option<f32> {
    let x = x.abs();
    let y = y.abs();
    if x > half_w || y > half_h {
        return Some(0.0);
    }
    let xs = half_w - 1.0;
    let ys = half_h - 1.0;
    let xf = 1.0 / (half_w - xs).max(1e-6);
    let yf = 1.0 / (half_h - ys).max(1e-6);
    let fx = x > xs;
    let fy = y > ys;
    if !fx && !fy {
        return None;
    }
    // O Krita (`apply2DFader`) trabalha em **transparência** `tr` (255 =
    // transparente): `tr' = tr + (1 − tr)·t`, que sobe a 1 na borda. Em alpha
    // (`a = 1 − tr`) isso é `a' = a·(1 − t)` — o alpha **decai** de `base` até
    // 0 na borda. (A versão anterior somava `b + (1−b)·t`, subindo para 1 =
    // opaco, e a ponta/lado cortava duro em `half_w`.) Com os dois eixos na
    // banda os fatores multiplicam (`a·(1−tx)·(1−ty)`).
    let b = base(x, y);
    let mut a = b;
    if fx {
        a *= 1.0 - ((x - xs) * xf).clamp(0.0, 1.0);
    }
    if fy {
        a *= 1.0 - ((y - ys) * yf).clamp(0.0, 1.0);
    }
    Some(a.clamp(0.0, 1.0))
}

/// Krita: `KisCurveRectangleMaskGenerator::Private::value` — perfil separável
/// por eixo: `blend = c(sx)·(1−c(sx_inv))·c(ty)·(1−c(ty_inv))`, onde
/// `sx=|x|/rx`, `ty=|y|/ry` e o índice invertido espelha a curva (`c(res−s)`).
/// `curve` devolve o `curveData` normalizado (0..1). alpha = `1 − blend`.
fn soft_rect_value(x: f32, y: f32, xcoef: f32, ycoef: f32, curve_data: impl Fn(f32) -> f32) -> f32 {
    let sx = (x.abs() * xcoef).clamp(0.0, 1.0);
    let ty = (y.abs() * ycoef).clamp(0.0, 1.0);
    // Krita `KisCurveRectangleMaskGenerator`: `curveData` é a curva
    // **descendente** (1 no centro → 0 na borda) — exatamente o
    // `softness_curve` do Crita. `blend = cd(sx)·(1−cd(1−sx))·cd(ty)·(1−cd(1−ty))`
    // e `alpha = blend` (o `value` do Krita é `(1−blend)·255` e o aplicador
    // faz `alpha = 255 − value = blend·255`). Inverter/mirrorar a curva (como
    // antes) achatava o perfil em 1 e cortava duro na ponta (o bug dos cantos
    // duros / recorte abrupto); com a descendente, o perfil cai suavemente ao
    // longo da curva.
    let cd = |s: f32| curve_data(s).clamp(0.0, 1.0);
    let blend = cd(sx) * (1.0 - cd(1.0 - sx)) * cd(ty) * (1.0 - cd(1.0 - ty));
    blend.clamp(0.0, 1.0)
}

/// Parâmetros do `KisGaussRectangleMaskGenerator` (por eixo). `half_w/half_h`
/// já descontam o `2.5·fade`; `xfade/yfade` são `1/(√2·fade_eixo)`.
struct GaussRect {
    half_w: f32,
    half_h: f32,
    xfade: f32,
    yfade: f32,
    alphafactor: f32,
}

impl GaussRect {
    /// Krita: `setScale` — usa `effectiveSrcWidth/Height` (diâmetro) e o
    /// fade horizontal/vertical do tip. `_ratio` não entra direto (o eixo já
    /// vem em px), mantido por paridade de assinatura.
    fn new(width: f32, height: f32, fade_h: f32, fade_v: f32) -> GaussRect {
        // Krita: `xfade = (1 − horizontalFade/2)·width·0.1` (a meia-largura em
        // que o erf decai); `xfadecoeff = 1/(√2·xfade)`; `halfWidth =
        // width/2 − 2.5·xfade` (desconta 2.5·desvio). Antes eu usava
        // `2.5·(1/xfadecoeff)` = `2.5·√2·xfade`, encolhendo a metade em ~1.41×
        // e deslocando o decaimento para dentro (borda "dura" cedo demais).
        let xfade_var = (width * 0.1 * (1.0 - fade_h * 0.5)).max(1e-6);
        let yfade_var = (height * 0.1 * (1.0 - fade_v * 0.5)).max(1e-6);
        let xfade = 1.0 / (std::f32::consts::SQRT_2 * xfade_var);
        let yfade = 1.0 / (std::f32::consts::SQRT_2 * yfade_var);
        let half_w = width * 0.5 - 2.5 * xfade_var;
        let half_h = height * 0.5 - 2.5 * yfade_var;
        let denom = 4.0 * erf(half_w * xfade) * erf(half_h * yfade);
        let alphafactor = if denom.is_finite() && denom.abs() > 1e-12 {
            255.0 / denom
        } else {
            0.0
        };
        GaussRect {
            half_w,
            half_h,
            xfade,
            yfade,
            alphafactor,
        }
    }

    /// Krita: `Private::value` — perfil separável `erf(±)` por eixo. 0..1.
    fn value(&self, x: f32, y: f32) -> f32 {
        let ret = self.alphafactor
            * (erf((self.half_w + x) * self.xfade) + erf((self.half_w - x) * self.xfade))
            * (erf((self.half_h + y) * self.yfade) + erf((self.half_h - y) * self.yfade));
        // Krita: alpha = 255 − value = ret (ret já em escala 0..255).
        (ret / 255.0).clamp(0.0, 1.0)
    }
}

/// Krita: `KisMaskGenerator::shouldSupersample`/`shouldSupersample6x6`.
/// `src_w/src_h` are physical px; `aa` is physical px per document px, so the
/// thresholds (10 document px and 1 document px) scale with it.
fn supersample_factor(src_w: f32, src_h: f32, aa: f32) -> u32 {
    if aa <= 0.0 || !(src_w < 10.0 * aa || src_h < 10.0 * aa) {
        return 1;
    }
    if src_w < aa || src_h < aa {
        6
    } else {
        3
    }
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
        let tip = BrushTip {
            fade_h: hardness,
            fade_v: hardness,
            ..BrushTip::default()
        };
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
            return AutoBrushMask {
                extent_x: 0.0,
                extent_y: 0.0,
                width: 1,
                height: 1,
                data: vec![0.0],
            };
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
        let xfadecoef = if fade_h == 0.0 {
            1.0
        } else {
            1.0 / (fade_h * rx)
        };
        let yfadecoef = if fade_v == 0.0 {
            1.0
        } else {
            1.0 / (fade_v * ry)
        };
        // Krita: setSoftness — safeSoftnessCoeff = 1/max(0.01, softness)
        let safe_softness = 1.0 / geom.softness.max(0.01);
        let tfade_x = xfadecoef * safe_softness;
        let tfade_y = yfadecoef * safe_softness;
        let gauss = GaussCircle::new((fade_h + fade_v) * 0.5, radius, shape_ratio);
        let soft_curve = transform_softness_curve(&tip.softness_curve, geom.softness);

        // Krita mede o AA (`+1 px`) e o limiar de supersampling em **pixels
        // de documento**. O buffer do canvas é físico; `device_scale` leva
        // essa largura para px físicos (preview lógico = 1.0). 0 = sem AA.
        let aa = if tip.antialias {
            geom.device_scale.max(1.0)
        } else {
            0.0
        };

        // Krita: KisAntialiasingFadeMaker1D — only with antialiasEdges.
        let soft_fade = Fade1D::square_norm(xcoef, ycoef, aa);
        let gauss_fade = Fade1D::radius(rx, aa);
        // Retângulo Soft/Gauss (Krita: KisCurveRectangleMaskGenerator /
        // KisGaussRectangleMaskGenerator): perfil separável por eixo, mais o
        // fade 2D nas bordas. Só instanciado quando o shape é Rectangle.
        let aa_rect = aa; // px físicos da banda de AA no fade 2D
        let gauss_rect = GaussRect::new(2.0 * rx, 2.0 * ry.max(1e-6), fade_h, fade_v);
        let rect_hw = rx;
        let rect_hh = ry.max(1e-6);

        let mut data = vec![0.0f32; width * height];
        // Krita: shouldSupersample — dabs menores que 10 px de documento usam
        // 3×3, menores que 1 px usam 6×6 (aplicador escalar). Em px físicos:
        // `10·aa` e `1·aa`.
        let src_w = 2.0 * radius;
        let src_h = 2.0 * radius * shape_ratio;
        // Krita's rules first; the Crita `tip.supersample` quality knob (>=1)
        // raises the factor for every dab (opt-in, off by default).
        let supersample = (supersample_factor(src_w, src_h, aa) * tip.supersample.max(1)).min(16);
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
                                TipShape::Circle => {
                                    circle_value(x, y, xcoef, ycoef, tfade_x, tfade_y, aa)
                                }
                                TipShape::Rectangle => {
                                    rect_value(x, y, xcoef, ycoef, tfade_x, tfade_y, aa)
                                }
                            },
                            MaskType::Soft => match tip.shape {
                                // Krita: KisCurveRectangleMaskGenerator —
                                // perfil separável por eixo (cantos e lados
                                // retos preservados) + fade 2D na borda.
                                TipShape::Rectangle => {
                                    // `curveData` = curva descendente (softness
                                    // aplicado), exatamente o `softness_curve`.
                                    let curve = |sv: f32| soft_curve.value(f64::from(sv)) as f32;
                                    let base = |bx: f32, by: f32| {
                                        soft_rect_value(bx, by, xcoef, ycoef, curve)
                                    };
                                    if aa_rect > 0.0 {
                                        match rect_fade_2d(x, y, rect_hw, rect_hh, base) {
                                            Some(v) => v,
                                            None => base(x, y),
                                        }
                                    } else {
                                        base(x, y)
                                    }
                                }
                                // Krita: KisCurveCircleMaskGenerator — o fade
                                // maker usa a norma ao quadrado (dist = n) e
                                // a curva é avaliada em sqrt(dist).
                                TipShape::Circle => {
                                    let n = (x * xcoef) * (x * xcoef) + (y * ycoef) * (y * ycoef);
                                    soft_fade.alpha(n, |d| {
                                        soft_curve.value(f64::from(d.max(0.0).sqrt())) as f32
                                    })
                                }
                            },
                            MaskType::Gaussian => match tip.shape {
                                // Krita: KisGaussRectangleMaskGenerator —
                                // erf separável por eixo + fade 2D na borda.
                                TipShape::Rectangle => {
                                    let base = |bx: f32, by: f32| gauss_rect.value(bx, by);
                                    if aa_rect > 0.0 {
                                        match rect_fade_2d(x, y, rect_hw, rect_hh, base) {
                                            Some(v) => v,
                                            None => base(x, y),
                                        }
                                    } else {
                                        base(x, y)
                                    }
                                }
                                // Krita: dist em px — sqrt(x² + (y/ratio)²),
                                // depois escalado por distfactor.
                                TipShape::Circle => {
                                    let ycoef_px = 1.0 / shape_ratio.max(1e-6);
                                    let dist = (x * x + (y * ycoef_px) * (y * ycoef_px)).sqrt();
                                    gauss_fade.alpha(dist, |d| gauss.value(d))
                                }
                            },
                        };
                    }
                }
                let mut alpha = sum / (supersample * supersample) as f32;
                let cell = (my * width + mx) as u64;
                if tip.randomness > 0.0 {
                    let r = tip.randomness.clamp(0.0, 1.0);
                    alpha *= (1.0 - r) + r * rand01(seed, cell);
                }
                if tip.density < 1.0
                    && alpha > 0.0
                    && tip.density.clamp(0.0, 1.0) < rand01(seed ^ 0xdead_beef, cell)
                {
                    alpha = 0.0;
                }
                data[my * width + mx] = alpha;
            }
        }
        if geom.mirror_h || geom.mirror_v {
            mirror(&mut data, width, height, geom.mirror_h, geom.mirror_v);
        }
        AutoBrushMask {
            extent_x: hx,
            extent_y: hy,
            width,
            height,
            data,
        }
    }

    /// Intensidade (0..1) da máscara na célula (x, y) da grade.
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    /// Generates the mask from a **sampled bitmap** tip (`Predefined`/`Text`,
    /// Krita: `KisImageMaskGenerator`/`KisGbrBrush`). The bitmap is treated as a
    /// square-ish source scaled to the dab diameter; each grid texel is mapped
    /// back through the dab's rotation/ratio (the inverse of the placement used
    /// by `with_tip`), sampled bilinearly at the bitmap's centre, then run
    /// through the brush-mode adjustments. `ratio` shrinks along y, `rotation`
    /// turns the tip. Non-stamping paths never call this.
    pub fn from_sampled(
        radius: f32,
        geom: &DabGeometry,
        tip: &crate::tip::SampledTip,
        subpixel: [f32; 2],
    ) -> AutoBrushMask {
        assert!(radius > 0.0, "raio deve ser positivo");
        let ratio = geom.ratio.clamp(0.0, 1.0);
        if ratio == 0.0 || !tip.bitmap.is_valid() {
            return AutoBrushMask {
                extent_x: 0.0,
                extent_y: 0.0,
                width: 1,
                height: 1,
                data: vec![0.0],
            };
        }
        let (hx, hy, width, height) = dab_bounds(radius, geom);
        let (sin, cos) = geom.rotation.sin_cos();
        let rx = radius;
        let ry = radius * ratio;
        let bmp = &tip.bitmap;
        let mut data = vec![0.0f32; width * height];
        for my in 0..height {
            for mx in 0..width {
                // Same texel-centre convention as `with_tip`: the grid cell
                // (mx,my) sits at (mx+sx/n) and the centre is hotSpot−0.5.
                let dx = mx as f32 + 0.5 - hx - subpixel[0];
                let dy = my as f32 + 0.5 - hy - subpixel[1];
                // Inverse rotate, then normalise by the (ratio-scaled) radii to
                // [0,1] tip space centred at 0.5.
                let lx = cos * dx + sin * dy;
                let ly = -sin * dx + cos * dy;
                let u = lx / (2.0 * rx) + 0.5;
                let v = ly / (2.0 * ry) + 0.5;
                let coverage = if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                    bilinear(bmp, u, v)
                } else {
                    0.0
                };
                let mut a = tip.adjust(coverage);
                if a < 0.0 {
                    a = 0.0;
                }
                data[my * width + mx] = a;
            }
        }
        if geom.mirror_h || geom.mirror_v {
            mirror(&mut data, width, height, geom.mirror_h, geom.mirror_v);
        }
        AutoBrushMask {
            extent_x: hx,
            extent_y: hy,
            width,
            height,
            data,
        }
    }
}

/// Bilinear sample of a `GrayTile` at normalised (u, v) in [0,1] (edges clamp).
#[inline]
fn bilinear(bmp: &crate::tip::GrayTile, u: f32, v: f32) -> f32 {
    let w = bmp.width as f32;
    let h = bmp.height as f32;
    let x = (u * w - 0.5).clamp(0.0, w - 1.0);
    let y = (v * h - 0.5).clamp(0.0, h - 1.0);
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(bmp.width.saturating_sub(1));
    let y1 = (y0 + 1).min(bmp.height.saturating_sub(1));
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let top = bmp.get(x0, y0) * (1.0 - fx) + bmp.get(x1, y0) * fx;
    let bot = bmp.get(x0, y1) * (1.0 - fx) + bmp.get(x1, y1) * fx;
    top * (1.0 - fy) + bot * fy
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
        assert!(
            (v - 0.39036).abs() < EPS,
            "falloff do Krita em d=9, obteve {v}"
        );
    }

    #[test]
    fn ratio_achata_a_elipse() {
        let m = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                ratio: 0.5,
                ..Default::default()
            },
        );
        assert_eq!(m.width, 21);
        assert_eq!(m.height, 11);
        assert_eq!(m.at(10, 5), 1.0, "centro");
        assert_eq!(m.at(10, 0), 0.0, "acima de ry=5");
        assert!(m.at(19, 5) > 0.0, "eixo longo alcança rx=10");
    }

    #[test]
    fn rotacao_90_graus_transpoe_a_elipse() {
        let plana = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                ratio: 0.5,
                ..Default::default()
            },
        );
        let girada = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                ratio: 0.5,
                rotation: std::f32::consts::FRAC_PI_2,
                ..Default::default()
            },
        );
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
        let macia = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                softness: 0.2,
                ..Default::default()
            },
        );
        let (a, b) = (dura.at(19, 10), macia.at(19, 10));
        assert!(b < a, "softness 0.2 deveria suavizar d=9: {a} vs {b}");
        assert_eq!(macia.at(10, 10), 1.0, "centro continua opaco");
    }

    #[test]
    fn espelho_em_circulo_e_identidade() {
        let m = AutoBrushMask::new(10.0, 0.8);
        let e = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                mirror_h: true,
                mirror_v: true,
                ..Default::default()
            },
        );
        assert_eq!(m.data, e.data, "círculo é simétrico ao espelho");
    }

    #[test]
    fn espelho_inverte_a_ordem_das_celulas() {
        let base = DabGeometry {
            ratio: 0.5,
            rotation: 0.7,
            ..Default::default()
        };
        let m = AutoBrushMask::with_geometry(10.0, 0.8, &base);
        let h = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                mirror_h: true,
                ..base
            },
        );
        let v = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                mirror_v: true,
                ..base
            },
        );
        for y in 0..m.height {
            for x in 0..m.width {
                assert_eq!(h.at(x, y), m.at(m.width - 1 - x, y));
                assert_eq!(v.at(x, y), m.at(x, m.height - 1 - y));
            }
        }
    }

    #[test]
    fn ratio_zero_e_mascara_vazia() {
        let m = AutoBrushMask::with_geometry(
            10.0,
            0.8,
            &DabGeometry {
                ratio: 0.0,
                ..Default::default()
            },
        );
        assert_eq!(m.at(0, 0), 0.0);
    }

    // ---- Brush Tip (ADR-0002, item 4) ----

    fn tip(mask_type: MaskType, shape: TipShape) -> BrushTip {
        BrushTip {
            mask_type,
            shape,
            ..BrushTip::default()
        }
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
            &BrushTip {
                fade_h: 1.0,
                fade_v: 1.0,
                shape: TipShape::Rectangle,
                ..BrushTip::default()
            },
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
            &DabGeometry {
                ratio: 1.0,
                ..Default::default()
            },
            &t,
            0,
            [0.5, 0.5],
        );
        let squashed = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry {
                ratio: 0.5,
                ..Default::default()
            },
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
        let base = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry::default(),
            &BrushTip::default(),
            7,
            [0.5, 0.5],
        );
        let mut t = BrushTip {
            density: 1.0,
            ..BrushTip::default()
        };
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
                &BrushTip {
                    mask_type: mask,
                    fade_h: 0.5,
                    fade_v: 0.5,
                    antialias: true,
                    ..Default::default()
                },
                0,
                [0.0, 0.0],
            );
            let off = AutoBrushMask::with_tip(
                10.0,
                &DabGeometry::default(),
                &BrushTip {
                    mask_type: mask,
                    fade_h: 0.5,
                    fade_v: 0.5,
                    antialias: false,
                    ..Default::default()
                },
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
                    assert!(
                        (rim_on - rim_off).abs() > 1e-3,
                        "Gaussian: AA muda a borda ({rim_on} vs {rim_off})"
                    );
                }
                // Soft's descending curve IS the fade; the FadeMaker reproduces
                // it (base(start) ramped to 0), so AA on/off match — as Krita.
                MaskType::Soft => {
                    assert!(
                        (rim_on - rim_off).abs() < 0.02,
                        "Soft: curva já é o fade ({rim_on} vs {rim_off})"
                    );
                }
                MaskType::Default => unreachable!(),
            }
            // O centro não muda.
            assert!(
                (on.at(10, 10) - off.at(10, 10)).abs() < 1e-6,
                "{mask:?}: centro igual"
            );
        }
    }

    #[test]
    fn device_scale_alarga_o_aa_em_pixels_fisicos() {
        // O AA do Krita é 1 px de documento; num buffer físico 2x a rampa tem
        // 2 px físicos. A largura do traço (ponto de 50%) fica igual.
        let tip = BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            antialias: true,
            ..Default::default()
        };
        let band = |scale: f32| {
            let m = AutoBrushMask::with_tip(
                20.0,
                &DabGeometry {
                    device_scale: scale,
                    ..Default::default()
                },
                &tip,
                0,
                [0.0, 0.0],
            );
            // Linha central: quantos pixels ficam estritamente entre 1% e 99%.
            let y = m.height / 2;
            (0..m.width)
                .filter(|&x| {
                    let a = m.at(x, y);
                    a > 0.01 && a < 0.99
                })
                .count()
        };
        let one = band(1.0);
        let two = band(2.0);
        assert!((1..=3).contains(&one), "1 px de documento → 1 rampa: {one}");
        assert!(
            two >= one * 2 - 1 && two <= one * 2 + 2,
            "2x → rampa de ~2 px: {one} vs {two}"
        );

        // 50%: a borda fica no mesmo raio (20 px de documento) nos dois.
        let m1 = AutoBrushMask::with_tip(
            20.0,
            &DabGeometry {
                device_scale: 1.0,
                ..Default::default()
            },
            &tip,
            0,
            [0.0, 0.0],
        );
        let m2 = AutoBrushMask::with_tip(
            20.0,
            &DabGeometry {
                device_scale: 2.0,
                ..Default::default()
            },
            &tip,
            0,
            [0.0, 0.0],
        );
        let edge = |m: &AutoBrushMask, y: usize| {
            (0..m.width)
                .find(|&x| m.at(x, y) < 0.5)
                .map(|x| x as f32)
                .unwrap_or(0.0)
        };
        let e1 = 20.0 - edge(&m1, m1.height / 2);
        let e2 = 20.0 - edge(&m2, m2.height / 2);
        assert!(
            (e1 - e2).abs() < 1.0,
            "ponto de 50% no mesmo raio: {e1} vs {e2}"
        );
    }

    #[test]
    fn supersampling_usa_limiar_em_pixels_logicos() {
        // Krita: < 10 px de documento → 3×3; < 1 px → 6×6. Em px físicos o
        // limiar escala com device_scale.
        assert_eq!(supersample_factor(11.0, 11.0, 1.0), 1);
        assert_eq!(supersample_factor(11.0, 11.0, 2.0), 3);
        assert_eq!(supersample_factor(9.0, 9.0, 1.0), 3);
        assert_eq!(supersample_factor(1.5, 1.5, 2.0), 6);
        assert_eq!(
            supersample_factor(5.0, 5.0, 0.0),
            1,
            "AA off não supersampleia"
        );
    }

    #[test]
    fn antialias_desligado_torna_a_borda_binaria() {
        // Krita: o offset de +1 px em valueAt é condicionado a
        // antialiasEdges(); o checkbox do Brush Tip controla a rampa de
        // cobertura, não só o supersampling.
        let hard = BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..BrushTip::default()
        };
        let with_aa = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &hard, 0, [0.5, 0.5]);
        let without_aa = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry::default(),
            &BrushTip {
                antialias: false,
                ..hard
            },
            0,
            [0.5, 0.5],
        );
        let partial =
            |m: &AutoBrushMask| m.data.iter().filter(|a| **a > 1e-4 && **a < 0.999).count();
        assert!(
            partial(&with_aa) > 20,
            "AA ligado deve ter rampa: {}",
            partial(&with_aa)
        );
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
        assert!(
            partial > 10,
            "fade 0.5 sem AA ainda tem gradiente: {partial}"
        );
    }

    #[test]
    fn randomness_varia_o_alpha_por_celula() {
        let base = AutoBrushMask::with_tip(
            10.0,
            &DabGeometry::default(),
            &BrushTip::default(),
            42,
            [0.5, 0.5],
        );
        let t = BrushTip {
            randomness: 1.0,
            ..BrushTip::default()
        };
        let noisy = AutoBrushMask::with_tip(10.0, &DabGeometry::default(), &t, 42, [0.5, 0.5]);
        let mut different = 0;
        for (a, b) in base.data.iter().zip(noisy.data.iter()) {
            if (*a - *b).abs() > 0.05 {
                different += 1;
            }
        }
        assert!(
            different > 20,
            "randomness deveria variar células: {different}"
        );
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
        DabGeometry {
            ratio: 0.52,
            rotation,
            softness: 1.0,
            device_scale: 1.0,
            ..Default::default()
        }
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
        assert!(
            band > 0.02,
            "o retângulo com AA tem banda parcial: {band:.3}"
        );
        // No AA: the same rotated rectangle is a binary step (no partial band).
        let without = AutoBrushMask::with_tip(43.0, &geom(0.6), &rect_tip(false), 0, [0.3, 0.4]);
        assert_eq!(partial_fraction(&without), 0.0, "sem AA a borda é 0/1");
    }

    #[test]
    fn rectangle_corner_is_smooth_not_squared_off() {
        // The corner cell of the rotated rectangle must carry partial alpha
        // (rounded by the AA), not a hard inside/outside decision.
        let m = AutoBrushMask::with_tip(
            43.0,
            &geom(std::f32::consts::FRAC_PI_4),
            &rect_tip(true),
            0,
            [0.0, 0.0],
        );
        // Scan the top edge; at least one cell on each side is partial.
        let mut found = false;
        for x in 0..m.width {
            let a = m.at(x, 0);
            if a > 0.02 && a < 0.98 {
                found = true;
                break;
            }
        }
        assert!(
            found,
            "a borda superior tem cobertura parcial (canto suave)"
        );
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
        assert_eq!(
            (base.width, base.height),
            (hi.width, hi.height),
            "supersampling não muda o footprint"
        );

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
        assert!(
            levels(&hi, 0) >= levels(&base, 0),
            "supersampling opt-in refina a rampa"
        );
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
        let geom = DabGeometry {
            ratio,
            rotation: angle,
            softness: 1.0,
            device_scale: 1.0,
            ..Default::default()
        };
        AutoBrushMask::with_tip(radius, &geom, &tip, 0, [0.0, 0.0])
    }

    #[test]
    fn shape_is_rotation_invariant_only_the_aabb_grows() {
        let r = 50.0f32;
        for (ratio, label) in [(0.22f32, "rect .22"), (1.0, "circle")] {
            let shape = if ratio < 1.0 {
                TipShape::Rectangle
            } else {
                TipShape::Circle
            };
            let (ma0, mi0) = axes(&make(shape, ratio, 0.0, r));
            let (ma45, mi45) = axes(&make(shape, ratio, std::f32::consts::FRAC_PI_4, r));
            // Físico invariante (tolerância subpixel + amostragem dos momentos).
            assert!(
                (ma0 - ma45).abs() < 1.0,
                "{label}: eixo maior mudou com o ângulo: {ma0} vs {ma45}"
            );
            assert!(
                (mi0 - mi45).abs() < 1.0,
                "{label}: eixo menor mudou com o ângulo: {mi0} vs {mi45}"
            );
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
            assert!(
                (m.width as f32 - wr).abs() <= 1.0,
                "{label}: w {} vs AABB {wr}",
                m.width
            );
            assert!(
                (m.height as f32 - hr).abs() <= 1.0,
                "{label}: h {} vs AABB {hr}",
                m.height
            );
        }
        // O AABB cresce de 0° para 45° (a forma é que não muda).
        let m0 = make(TipShape::Rectangle, ratio, 0.0, r);
        let m45 = make(TipShape::Rectangle, ratio, std::f32::consts::FRAC_PI_4, r);
        assert!(
            m45.height > m0.height && m45.width < m0.width,
            "AABB deve girar: {}x{} -> {}x{}",
            m0.width,
            m0.height,
            m45.width,
            m45.height
        );
    }
}

#[cfg(test)]
mod rect_mask_tests {
    //! Soft/Gaussian `Rectangle`: o formato retangular (cantos/lados retos)
    //! deve ser preservado — antes de divergir, os ramos Soft/Gauss eram
    //! sempre radiais (`sqrt`), virando elipse.
    use super::*;

    const R: f32 = 20.0;

    fn geom(ratio: f32, rot: f32) -> DabGeometry {
        DabGeometry {
            ratio,
            rotation: rot,
            ..Default::default()
        }
    }
    fn rect_tip(mask: MaskType) -> BrushTip {
        BrushTip {
            mask_type: mask,
            shape: TipShape::Rectangle,
            ..BrushTip::default()
        }
    }
    fn circle_tip(mask: MaskType) -> BrushTip {
        BrushTip {
            mask_type: mask,
            shape: TipShape::Circle,
            ..BrushTip::default()
        }
    }
    /// Alpha no centro do grid.
    fn center(m: &AutoBrushMask) -> f32 {
        m.at(m.width / 2, m.height / 2)
    }
    /// Alpha num ponto local (px), mapeado ao grid (centro = célula central,
    /// hotspot em `width/2 - 0.5`). Aproximação suficiente em f32.
    fn at_local(m: &AutoBrushMask, lx: f32, ly: f32) -> f32 {
        // Krita: centerX = hotSpot − 0.5; a célula central do grid fica em
        // width/2 − 0.5 (mesma convenção do loop de geração).
        let cx = m.width as f32 / 2.0 - 0.5;
        let cy = m.height as f32 / 2.0 - 0.5;
        let x = (cx + lx).round() as isize;
        let y = (cy + ly).round() as isize;
        if x < 0 || y < 0 || x as usize >= m.width || y as usize >= m.height {
            return 0.0;
        }
        m.at(x as usize, y as usize)
    }

    #[test]
    fn soft_rect_center_is_opaque_not_inverted() {
        // A conversão curva (descendente→ascendente) não pode inverter o
        // blend: o centro é opaco (=1), não um buraco.
        for mask in [MaskType::Soft, MaskType::Gaussian] {
            let m = AutoBrushMask::with_tip(R, &geom(1.0, 0.0), &rect_tip(mask), 0, [0.0, 0.0]);
            // Centro do grid ≈ 0.5 px fora do hot-spot exato → ~0.86 com curva
            // linear; o valor exato em (0,0) é 1 (cd(0)·(1−cd(1)) = 1·1). Basta
            // ser claramente opaco (não um buraco/invertido).
            assert!(
                center(&m) > 0.8,
                "{mask:?} rect: centro deveria ser opaco, veio {}",
                center(&m)
            );
        }
    }

    #[test]
    fn rect_preserves_corner_where_ellipse_would_be_empty() {
        // Ponto perto do canto do retângulo (0.9rx, 0.9ry): o retângulo o
        // cobre (alpha > 0), a elipse o exclui (x²+y²>1). É a assinatura do
        // bug: com métrica radial o canto some e vira elipse.
        let (rx, ry) = (R, R * 0.5);
        let (lx, ly) = (0.9 * rx, 0.9 * ry);
        assert!(
            lx * lx / (rx * rx) + ly * ly / (ry * ry) > 1.0,
            "o ponto é externo à elipse"
        );
        // O retângulo **cobre** o canto geométrico (alpha > 0, ainda que
        // suave pela curva); a elipse o exclui (alpha 0). É a assinatura da
        // métrica retangular vs radial.
        for mask in [MaskType::Soft, MaskType::Gaussian, MaskType::Default] {
            let m = AutoBrushMask::with_tip(R, &geom(0.5, 0.0), &rect_tip(mask), 0, [0.0, 0.0]);
            let v = at_local(&m, lx, ly);
            assert!(
                v > 0.0,
                "{mask:?} rect: canto deveria ter cobertura (retângulo), veio {v}"
            );
        }
    }

    #[test]
    fn rect_soft_and_gauss_differ_from_circle_at_corner() {
        // No mesmo ponto de canto, o retângulo é opaco e o círculo é vazio —
        // prova que a métrica passou a ser retangular (não radial).
        let (rx, ry) = (R, R * 0.5);
        let (lx, ly) = (0.9 * rx, 0.9 * ry);
        for mask in [MaskType::Soft, MaskType::Gaussian] {
            let rect = AutoBrushMask::with_tip(R, &geom(0.5, 0.0), &rect_tip(mask), 0, [0.0, 0.0]);
            let circle =
                AutoBrushMask::with_tip(R, &geom(0.5, 0.0), &circle_tip(mask), 0, [0.0, 0.0]);
            let (rv, cv) = (at_local(&rect, lx, ly), at_local(&circle, lx, ly));
            assert!(rv > 0.0, "{mask:?}: retângulo deve cobrir o canto ({rv})");
            assert!(cv < 0.02, "{mask:?}: círculo deve excluir o canto ({cv})");
            assert!(
                rv > cv,
                "{mask:?}: retângulo ≠ elipse no canto ({rv} vs {cv})"
            );
        }
    }

    #[test]
    fn rect_soft_border_is_soft_and_edges_straight() {
        // Perfil separável: no meio do lado (x≈rx, y=0) o alpha cai suave
        // (0<v<1 em algum ponto da borda) e é aproximadamente constante ao
        // longo do lado reto (y variando), como no Krita.
        let m =
            AutoBrushMask::with_tip(R, &geom(0.5, 0.0), &rect_tip(MaskType::Soft), 0, [0.0, 0.0]);
        // Centro opaco.
        assert!(at_local(&m, 0.0, 0.0) > 0.8, "centro opaco");
        // Perfil separável (Krita: cd(sx)·…·cd(ty)·…): no mesmo |x|, avançar em
        // y reduz o alpha de forma suave (não é um corte nem constante).
        let x = 0.7 * R;
        let a0 = at_local(&m, x, 0.0);
        let a1 = at_local(&m, x, 0.5 * R * 0.5);
        assert!(a0 > 0.0 && a1 >= 0.0, "valores válidos ({a0}, {a1})");
        assert!(
            a1 <= a0 + 1e-3,
            "perfil separável decresce com y ({a0} vs {a1})"
        );
    }

    #[test]
    fn rect_rotated_soft_matches_rotation() {
        // Rotacionar 90° transpõe o retângulo (ratio 0.5 → 2:1 vira 1:2).
        let plana =
            AutoBrushMask::with_tip(R, &geom(0.5, 0.0), &rect_tip(MaskType::Soft), 0, [0.0, 0.0]);
        let girada = AutoBrushMask::with_tip(
            R,
            &geom(0.5, std::f32::consts::FRAC_PI_2),
            &rect_tip(MaskType::Soft),
            0,
            [0.0, 0.0],
        );
        assert_eq!(girada.width, plana.height);
        assert_eq!(girada.height, plana.width);
        for y in 0..plana.height {
            for x in 0..plana.width {
                assert!((girada.at(y, x) - plana.at(x, y)).abs() < 2e-2, "({x},{y})");
            }
        }
    }
}

#[cfg(test)]
mod gauss_rect_tests {
    use super::GaussRect;

    fn gr(ratio: f32, fade: f32) -> GaussRect {
        // width/height = 2·rx, 2·ry (rx=40, ry=40·ratio)
        GaussRect::new(80.0, 80.0 * ratio, fade, fade)
    }

    #[test]
    fn center_is_opaque_and_symmetric() {
        let g = gr(0.45, 1.0);
        assert!(
            (g.value(0.0, 0.0) - 1.0).abs() < 1e-3,
            "centro opaco: {}",
            g.value(0.0, 0.0)
        );
        // Simetria nos quatro quadrantes.
        let (x, y) = (10.0, 5.0);
        let a = g.value(x, y);
        for (sx, sy) in [(-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
            assert!(
                (g.value(sx * x, sy * y) - a).abs() < 1e-4,
                "simetria ({sx},{sy})"
            );
        }
    }

    #[test]
    fn boundary_at_half_extent_is_about_half() {
        // Em `x = half_w` (o limite do erf) o alpha cai a ~0.5 (Krita: o
        // `alfafactor` normaliza 2·erf(0)=0 no outro lado). Fora, ~0.
        let g = gr(0.45, 1.0);
        let mid = g.value(g.half_w, 0.0);
        assert!(
            (mid - 0.5).abs() < 0.06,
            "borda em half_w ≈ 0.5, veio {mid}"
        );
        assert!(g.value(g.half_w + 5.0, 0.0) < 0.15, "logo além cai (~0.1)");
        assert!(g.value(0.0, g.half_h + 5.0) < 0.15, "idem no eixo y");
    }

    #[test]
    fn matches_krita_reference_profile() {
        // Referência portada da fórmula do Krita (kis_gauss_rect) para
        // rx=40, ratio=0.45, fade H=V=1.0: alpha em x={0.5,0.75,0.9}·rx.
        // (Antes do fix do half_w o decaimento era ~1.4× cedo demais.)
        let g = gr(0.45, 1.0);
        let rx = 40.0f32;
        let a50 = g.value(0.50 * rx, 0.0);
        let a75 = g.value(0.75 * rx, 0.0);
        let a90 = g.value(0.90 * rx, 0.0);
        assert!((a50 - 0.994).abs() < 0.06, "x=0.50rx: {a50} ~0.994");
        assert!((a75 - 0.500).abs() < 0.12, "x=0.75rx: {a75} ~0.500");
        assert!((a90 - 0.067).abs() < 0.06, "x=0.90rx: {a90} ~0.067");
    }
}

#[cfg(test)]
mod rect_controls_tests {
    //! Audita o mapeamento dos controles da Brush Tip (`Rectangle`): Ratio,
    //! Angle, Fade (Default/Gaussian) e Softness (Soft), nos três Mask Types,
    //! contra o modelo do Krita.
    use super::*;

    fn geom(ratio: f32, rot_deg: f32, softness: f32) -> DabGeometry {
        DabGeometry {
            ratio,
            rotation: rot_deg.to_radians(),
            softness,
            ..Default::default()
        }
    }
    fn tip(mask: MaskType, fade: f32) -> BrushTip {
        BrushTip {
            mask_type: mask,
            shape: TipShape::Rectangle,
            fade_h: fade,
            fade_v: fade,
            antialias: false,
            ..BrushTip::default()
        }
    }
    /// Extensão do núcleo (alpha > 0.5) ao longo do eixo local u (rotação).
    fn core_half_extent(m: &AutoBrushMask, ang: f32, axis_u: bool) -> f32 {
        let (s, c) = ang.sin_cos();
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for y in 0..m.height {
            for x in 0..m.width {
                if m.at(x, y) > 0.5 {
                    let dx = x as f32 + 0.5 - m.width as f32 / 2.0;
                    let dy = y as f32 + 0.5 - m.height as f32 / 2.0;
                    let (u, v) = (dx * c - dy * s, dx * s + dy * c);
                    let w = if axis_u { u } else { v };
                    lo = lo.min(w);
                    hi = hi.max(w);
                }
            }
        }
        (hi - lo) * 0.5
    }

    #[test]
    fn ratio_sets_aspect_for_all_mask_types() {
        // extent_u/extent_v ≈ 1/ratio (40 vs 40·ratio) nos três modos.
        for mask in [MaskType::Default, MaskType::Soft, MaskType::Gaussian] {
            let m =
                AutoBrushMask::with_tip(40.0, &geom(0.5, 0.0, 1.0), &tip(mask, 1.0), 0, [0.0, 0.0]);
            let eu = core_half_extent(&m, 0.0, true);
            let ev = core_half_extent(&m, 0.0, false);
            let ar = eu / ev;
            assert!(
                (ar - 2.0).abs() < 0.25,
                "{mask:?}: aspect ~1/ratio=2, veio {ar} (u={eu} v={ev})"
            );
        }
    }

    #[test]
    fn angle_rotates_rectangle() {
        // 90° troca u/v (aspect 2:1 vira 1:2).
        for mask in [MaskType::Default, MaskType::Soft, MaskType::Gaussian] {
            let a =
                AutoBrushMask::with_tip(40.0, &geom(0.5, 0.0, 1.0), &tip(mask, 1.0), 0, [0.0, 0.0]);
            let b = AutoBrushMask::with_tip(
                40.0,
                &geom(0.5, 90.0, 1.0),
                &tip(mask, 1.0),
                0,
                [0.0, 0.0],
            );
            assert_eq!(a.width, b.height, "{mask:?}");
            assert_eq!(a.height, b.width, "{mask:?}");
        }
    }

    #[test]
    fn default_and_gaussian_fade_softens_while_core_shrinks_or_softens() {
        // Fade menor (0.5) suaviza a borda: a média de alpha cai (mais
        // transparente na rampa) em Default e Gaussian.
        for mask in [MaskType::Default, MaskType::Gaussian] {
            let hard = AutoBrushMask::with_tip(
                40.0,
                &geom(0.45, 0.0, 1.0),
                &tip(mask, 1.0),
                0,
                [0.0, 0.0],
            );
            let soft = AutoBrushMask::with_tip(
                40.0,
                &geom(0.45, 0.0, 1.0),
                &tip(mask, 0.5),
                0,
                [0.0, 0.0],
            );
            let avg = |m: &AutoBrushMask| m.data.iter().sum::<f32>() / m.data.len() as f32;
            assert!(
                avg(&soft) < avg(&hard) + 1e-4,
                "{mask:?}: fade 0.5 não deve endurecer ({:.3} vs {:.3})",
                avg(&soft),
                avg(&hard)
            );
        }
    }

    #[test]
    fn soft_ignores_fade_but_respects_softness() {
        // Krita: a curva do Soft É o falloff; o `fade_h/v` não muda a máscara.
        let f1 = AutoBrushMask::with_tip(
            40.0,
            &geom(0.45, 0.0, 1.0),
            &tip(MaskType::Soft, 1.0),
            0,
            [0.0, 0.0],
        );
        let f0 = AutoBrushMask::with_tip(
            40.0,
            &geom(0.45, 0.0, 1.0),
            &tip(MaskType::Soft, 0.4),
            0,
            [0.0, 0.0],
        );
        for (a, b) in f1.data.iter().zip(f0.data.iter()) {
            assert!(
                (a - b).abs() < 1e-4,
                "Soft: fade não deveria mudar a máscara"
            );
        }
        // Softness != 1 muda a máscara (Krita: `setY(y·softness)` na curva
        // ascendente). Não afirmamos a direção (depende da curva); só que o
        // controle tem efeito e que softness=1 é o caso exato do Krita.
        let s1 = AutoBrushMask::with_tip(
            40.0,
            &geom(0.45, 0.0, 1.0),
            &tip(MaskType::Soft, 1.0),
            0,
            [0.0, 0.0],
        );
        let s02 = AutoBrushMask::with_tip(
            40.0,
            &geom(0.45, 0.0, 0.2),
            &tip(MaskType::Soft, 1.0),
            0,
            [0.0, 0.0],
        );
        let avg = |m: &AutoBrushMask| m.data.iter().sum::<f32>() / m.data.len() as f32;
        assert!(
            (avg(&s02) - avg(&s1)).abs() > 1e-3,
            "softness deveria alterar a máscara ({:.3} vs {:.3})",
            avg(&s02),
            avg(&s1)
        );
    }
}

#[cfg(test)]
mod soft_rect_smooth_tests {
    //! `Rectangle` + `Soft`: a transição ao longo das bordas e pontas deve
    //! ser **suave e monotônica** (curva de Softness), sem o recorte abrupto
    //! ("cantos duros / entalhe") que uma curva invertida causava. Com
    //! `Angle != 0` as amostras seguem os eixos locais rotacionados.
    use super::*;
    use crate::curve::{CubicCurve, CurvePoint};

    fn linear() -> CubicCurve {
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
    fn step() -> CubicCurve {
        // Degrau: 1 até ~meio, cai a 0.
        CubicCurve::from_points(&[
            CurvePoint {
                x: 0.0,
                y: 1.0,
                is_corner: false,
            },
            CurvePoint {
                x: 0.5,
                y: 1.0,
                is_corner: false,
            },
            CurvePoint {
                x: 0.5001,
                y: 0.0,
                is_corner: false,
            },
            CurvePoint {
                x: 1.0,
                y: 0.0,
                is_corner: false,
            },
        ])
    }
    fn soft_tip(curve: CubicCurve) -> BrushTip {
        BrushTip {
            mask_type: MaskType::Soft,
            shape: TipShape::Rectangle,
            softness_curve: curve,
            antialias: true,
            ..BrushTip::default()
        }
    }
    /// Alpha num ponto local (u,v) rotacionado, direto via `with_tip`.
    struct Sampler<'a> {
        m: &'a AutoBrushMask,
        s: f32,
        c: f32,
        cx: f32,
        cy: f32,
    }
    impl Sampler<'_> {
        fn at(&self, u: f32, v: f32) -> f32 {
            let dx = self.c * u + self.s * v;
            let dy = -self.s * u + self.c * v;
            let gx = (self.cx + dx).round() as isize;
            let gy = (self.cy + dy).round() as isize;
            if gx < 0 || gy < 0 || gx as usize >= self.m.width || gy as usize >= self.m.height {
                return -1.0;
            }
            self.m.at(gx as usize, gy as usize)
        }
    }
    fn sampler<'a>(m: &'a AutoBrushMask, ang_deg: f32) -> Sampler<'a> {
        let (s, c) = ang_deg.to_radians().sin_cos();
        Sampler {
            m,
            s,
            c,
            cx: m.width as f32 / 2.0 - 0.5,
            cy: m.height as f32 / 2.0 - 0.5,
        }
    }

    /// Amostra ao longo de um eixo e devolve a sequência de alpha.
    fn profile(sm: &Sampler, axis_len: f32, along_u: bool) -> Vec<f32> {
        let mut out = Vec::new();
        for i in 0..=20 {
            let f = i as f32 / 20.0 * 1.05;
            let a = if along_u {
                sm.at(f * axis_len, 0.0)
            } else {
                sm.at(0.0, f * axis_len)
            };
            out.push(a.max(0.0));
        }
        out
    }

    fn assert_smooth_monotonic(name: &str, p: &[f32]) {
        // Monotônica não-crescente (perfil cai do centro à borda).
        for w in p.windows(2) {
            assert!(
                w[1] <= w[0] + 0.06,
                "{name}: não-monotônica (subiu {:.3}→{:.3}): {p:?}",
                w[0],
                w[1]
            );
        }
        // Sem "penhasco": nenhum passo cai mais que ~0.6 entre amostras
        // vizinhas (1/20 do raio) — o corte antigo caía de 1 para 0 de golpe.
        for w in p.windows(2) {
            assert!(
                w[0] - w[1] <= 0.6,
                "{name}: salto abrupto {:.3}→{:.3}: {p:?}",
                w[0],
                w[1]
            );
        }
        // Centro opaco.
        assert!(p[0] > 0.75, "{name}: centro não opaco ({:.3})", p[0]);
    }

    #[test]
    fn soft_rect_linear_curve_is_smooth_at_angle() {
        for ang in [0.0f32, 30.0, 70.0] {
            let (r, ratio) = (60.0f32, 0.36f32);
            let geom = DabGeometry {
                ratio,
                rotation: ang.to_radians(),
                softness: 1.0,
                ..Default::default()
            };
            let m = AutoBrushMask::with_tip(r, &geom, &soft_tip(linear()), 0, [0.0, 0.0]);
            let sm = sampler(&m, ang);
            assert_smooth_monotonic(
                &format!("linear ang={ang} U(ponta)"),
                &profile(&sm, r, true),
            );
            assert_smooth_monotonic(
                &format!("linear ang={ang} V(lado)"),
                &profile(&sm, r * ratio, false),
            );
        }
    }

    #[test]
    fn soft_rect_step_curve_is_monotonic_at_angle() {
        // Uma curva em degrau É um degrau (o usuário pediu borda dura): não
        // exigimos passo pequeno, só que a métrica retangular não introduza
        // ARTEFATO — nada de subir-depois-descer (o bug invertia a curva), e
        // que o degrau caia numa posição coerente com a curva (~0.5·raio).
        for ang in [0.0f32, 30.0] {
            let (r, ratio) = (60.0f32, 0.36f32);
            let geom = DabGeometry {
                ratio,
                rotation: ang.to_radians(),
                softness: 1.0,
                ..Default::default()
            };
            let m = AutoBrushMask::with_tip(r, &geom, &soft_tip(step()), 0, [0.0, 0.0]);
            let sm = sampler(&m, ang);
            for (name, p) in [
                (format!("step ang={ang} U"), profile(&sm, r, true)),
                (format!("step ang={ang} V"), profile(&sm, r * ratio, false)),
            ] {
                // Monotônica não-crescente (sem "sobe de novo").
                for w in p.windows(2) {
                    assert!(
                        w[1] <= w[0] + 0.06,
                        "{name}: não-monotônica ({:.3}→{:.3}): {p:?}",
                        w[0],
                        w[1]
                    );
                }
                assert!(p[0] > 0.75, "{name}: centro não opaco");
                // O degrau não pode ficar colado na borda (métrica radial o
                // empurrava errado): em ~0.6·raio o alpha já deve ter caído.
                let at60 = if name.contains('U') {
                    sm.at(0.6 * r, 0.0)
                } else {
                    sm.at(0.0, 0.6 * r * ratio)
                };
                assert!(
                    at60 < 0.4,
                    "{name}: degrau tardio (0.6·raio={at60:.3}), métrica suspeita"
                );
            }
        }
    }

    #[test]
    fn soft_rect_extremities_not_clipped_and_finite() {
        // Varre a linha central inteira: nada de NaN e a ponta decai a ~0
        // dentro do bounding box (não é cortada por ele antes do fade).
        let (r, ratio, ang) = (60.0f32, 0.36f32, 30.0f32);
        let geom = DabGeometry {
            ratio,
            rotation: ang.to_radians(),
            softness: 1.0,
            ..Default::default()
        };
        let m = AutoBrushMask::with_tip(r, &geom, &soft_tip(linear()), 0, [0.0, 0.0]);
        for y in 0..m.height {
            for x in 0..m.width {
                let a = m.at(x, y);
                assert!(
                    a.is_finite() && (0.0..=1.0).contains(&a),
                    "alpha inválido ({x},{y}) = {a}"
                );
            }
        }
        let sm = sampler(&m, ang);
        // Logo além da ponta é 0 (fora), e a ponta (1.0) é ≤ logo dentro (0.95):
        // decaimento contínuo, sem "entalhe".
        let inside = sm.at(0.95 * r, 0.0).max(0.0);
        let at_tip = sm.at(1.0 * r, 0.0).max(0.0);
        assert!(
            at_tip <= inside + 0.05,
            "ponta deveria ser ≤ interior ({at_tip} vs {inside})"
        );
    }
    #[test]
    fn sampled_solid_tip_fills_its_footprint() {
        use crate::tip::{GrayTile, SampledTip};
        // A solid bitmap is scaled to the dab as a filled square (Krita scales
        // the tip bitmap to the dab; there is no circular clip for a sampled tip).
        let tip = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 1.0),
            ..SampledTip::default()
        };
        let geom = DabGeometry {
            ratio: 1.0,
            ..DabGeometry::default()
        };
        let m = AutoBrushMask::from_sampled(10.0, &geom, &tip, [0.0, 0.0]);
        assert!(
            m.at(m.width / 2, m.height / 2) > 0.95,
            "miolo deve ser opaco"
        );
        assert!(
            m.at(1, 1) > 0.95,
            "bitmap sólido preenche o quadrado do dab"
        );
    }

    #[test]
    fn sampled_circular_bitmap_is_round() {
        use crate::tip::{GrayTile, SampledTip};
        // A round bitmap (1 inside radius, 0 outside) gives a round dab.
        let tip = SampledTip {
            bitmap: GrayTile::from_fn(32, 32, |x, y| {
                let (dx, dy) = (x as f32 + 0.5 - 16.0, y as f32 + 0.5 - 16.0);
                if (dx * dx + dy * dy).sqrt() <= 15.0 {
                    1.0
                } else {
                    0.0
                }
            }),
            ..SampledTip::default()
        };
        let geom = DabGeometry::default();
        let m = AutoBrushMask::from_sampled(10.0, &geom, &tip, [0.0, 0.0]);
        assert!(m.at(m.width / 2, m.height / 2) > 0.95, "miolo opaco");
        assert!(m.at(0, 0) < 0.05, "canto vazio (bitmap redondo)");
    }

    #[test]
    fn sampled_half_tile_is_covered_only_where_the_bitmap_has_ink() {
        use crate::tip::{GrayTile, SampledTip};
        // Left half opaque, right half empty.
        let tip = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |x, _| if x < 8 { 1.0 } else { 0.0 }),
            ..SampledTip::default()
        };
        let geom = DabGeometry::default();
        let m = AutoBrushMask::from_sampled(8.0, &geom, &tip, [0.0, 0.0]);
        let midx = m.width / 2;
        let midy = m.height / 2;
        assert!(m.at(midx / 2, midy) > 0.9, "lado esquerdo do bitmap pinta");
        assert!(
            m.at(midx + midx / 2, midy) < 0.1,
            "lado direito do bitmap é vazio"
        );
    }

    #[test]
    fn sampled_brightness_adjust_lifts_coverage() {
        use crate::tip::{BrushApplication, GrayTile, SampledTip, TipKind};
        let geom = DabGeometry::default();
        // Adjustments apply only to the lightness modes (Krita: brightness/
        // contrast live under Lightness/Gradient map, not Alpha mask).
        let base = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 0.4),
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            ..SampledTip::default()
        };
        let mut lifted = base.clone();
        lifted.brightness = 0.3;
        let a = AutoBrushMask::from_sampled(8.0, &geom, &base, [0.0, 0.0]);
        let b = AutoBrushMask::from_sampled(8.0, &geom, &lifted, [0.0, 0.0]);
        let c = a.width / 2;
        let d = a.height / 2;
        assert!(
            b.at(c, d) > a.at(c, d) + 0.2,
            "brightness deve clarear a cobertura"
        );
    }
    #[test]
    fn from_sampled_uses_auto_midpoint_when_enabled() {
        use crate::tip::{BrushApplication, GrayTile, SampledTip, TipKind};
        let geom = DabGeometry::default();
        // A dim tip (mean 0.2). Lightness map with auto-midpoint should remap the
        // 0.2 mean to 0.5 (brighter at the "neutral" point) vs manual 0.5 no-op.
        let base = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 0.2),
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            auto_midpoint: false,
            midpoint: 128, // ~0.5 → no remap
            ..SampledTip::default()
        };
        let mut auto = base.clone();
        auto.auto_midpoint = true;
        auto.refresh_auto_midpoint(); // mean ~0.2
        let manual_mask = AutoBrushMask::from_sampled(8.0, &geom, &base, [0.0, 0.0]);
        let auto_mask = AutoBrushMask::from_sampled(8.0, &geom, &auto, [0.0, 0.0]);
        let c = manual_mask.width / 2;
        let d = manual_mask.height / 2;
        // Auto remaps mean 0.2 -> 0.5, so the centre is brighter than manual.
        assert!(
            auto_mask.at(c, d) > manual_mask.at(c, d) + 0.1,
            "auto midpoint deve remapear a média para 0.5"
        );
    }
}
