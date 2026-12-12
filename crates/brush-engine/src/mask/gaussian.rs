//! Mask falloff / shape evaluation (Krita: KisCircleMaskGenerator,
//! KisRectangleMaskGenerator, KisGaussCircleMaskGenerator,
//! KisCurveCircleMaskGenerator, plus the AA fades and supersample factor).

/// KisCircleMaskGenerator::valueAt (spikes=2), com os coeficientes
/// pré-computados de setScale/setSoftness. `antialias` é o
/// `antialiasEdges` do Krita: só com ele o fade usa o offset de +1 px.
/// Retorna alpha (1 = opaco), ao contrário do Krita, que retorna 255 =
/// transparente.
pub(crate) fn circle_value(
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
pub(crate) fn rect_value(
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
pub(crate) fn erf(x: f32) -> f32 {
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
pub(crate) struct GaussCircle {
    center: f32,
    alphafactor: f32,
    distfactor: f32,
}

impl GaussCircle {
    pub(crate) fn new(hardness: f32, radius: f32, ratio: f32) -> GaussCircle {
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

    pub(crate) fn value(&self, dist: f32) -> f32 {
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
pub(crate) struct Fade1D {
    radius: f32,
    start: f32,
    enabled: bool,
}

impl Fade1D {
    /// `setSquareNormCoeffs`: `dist` é a norma ao quadrado (n), raio 1.
    /// `aa` é a banda de anti-alias em px físicos (0 desliga).
    pub(crate) fn square_norm(xcoef: f32, ycoef: f32, aa: f32) -> Fade1D {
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
    pub(crate) fn radius(radius: f32, aa: f32) -> Fade1D {
        Fade1D {
            radius,
            start: (radius - aa).max(0.0),
            enabled: aa > 0.0,
        }
    }

    /// Alpha na amostra: `base` recebe `dist` e devolve o alpha da máscara
    /// sem AA. Fora do raio é transparente; dentro do fade de 1 px, cai
    /// linearmente até 0 na borda (Krita: `needFade` + `fadeStartValue`).
    pub(crate) fn alpha(&self, dist: f32, base: impl Fn(f32) -> f32) -> f32 {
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
pub(crate) fn rect_fade_2d(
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
pub(crate) fn soft_rect_value(
    x: f32,
    y: f32,
    xcoef: f32,
    ycoef: f32,
    curve_data: impl Fn(f32) -> f32,
) -> f32 {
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
pub(crate) struct GaussRect {
    pub(crate) half_w: f32,
    pub(crate) half_h: f32,
    pub(crate) xfade: f32,
    pub(crate) yfade: f32,
    pub(crate) alphafactor: f32,
}

impl GaussRect {
    /// Krita: `setScale` — usa `effectiveSrcWidth/Height` (diâmetro) e o
    /// fade horizontal/vertical do tip. `_ratio` não entra direto (o eixo já
    /// vem em px), mantido por paridade de assinatura.
    pub(crate) fn new(width: f32, height: f32, fade_h: f32, fade_v: f32) -> GaussRect {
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
    pub(crate) fn value(&self, x: f32, y: f32) -> f32 {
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
pub(crate) fn supersample_factor(src_w: f32, src_h: f32, aa: f32) -> u32 {
    if aa <= 0.0 || !(src_w < 10.0 * aa || src_h < 10.0 * aa) {
        return 1;
    }
    if src_w < aa || src_h < aa {
        6
    } else {
        3
    }
}
