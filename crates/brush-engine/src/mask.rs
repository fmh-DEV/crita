//! Máscara do "auto brush" — port de libs/image/kis_circle_mask_generator.cpp
//! (KisCircleMaskGenerator::valueAt, caso circle/Default com spikes=2 e
//! antialiasEdges) e da geometria do dab de libs/brush (KisDabShape:
//! scale/ratio/rotation; o espelho é o `mirror()` do dab em
//! KisDabCacheUtils::generateDab). Krita: Cyrille Berger, Lukáš Tvrdý,
//! Sven Langkamp, Dmitry Kazakov. Original GPL-2.0-or-later; o projeto é
//! GPL-3.0-or-later.
//!
//! Nas coordenadas do dab (x, y relativos ao centro, já rotacionados):
//!   n  = (x·xcoef)² + (y·ycoef)²
//!   n > 1  → 0 (fora do dab)
//!   nf < 1 → 1 (núcleo opaco; nf usa os coeficientes de fade×softness e o
//!              offset de anti-alias de +1px do Krita)
//!   senão  → 1 − n·(nf−1)/(nf−n)   (falloff algébrico do Krita)
//!
//! Divergências conscientes (ficam para a evolução do Brush Tip — ADR-0002,
//! item 4):
//! - shape sempre círculo/elipse: Mask Types Soft/Gaussian/predefinida,
//!   polígonos (spikes), randomness, density e o ratio/ângulo DO TIP são
//!   item 4 — aqui entra só a geometria do paint op (item 3c);
//! - sem supersampling 3x3/6x6 de dabs minúsculos
//!   (KisMaskGenerator::shouldSupersample) — também item 4;
//! - grade ímpar centrada no dab (2·ceil(extent)+1); o Krita deriva o
//!   tamanho do bounding box transformado (KisQImagePyramid::calculateParams).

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
}

impl Default for DabGeometry {
    fn default() -> Self {
        DabGeometry { ratio: 1.0, rotation: 0.0, softness: 1.0, mirror_h: false, mirror_v: false }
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

/// KisCircleMaskGenerator::valueAt (spikes=2, antialiasEdges=true), com os
/// coeficientes pré-computados de setScale/setSoftness.
fn value_at(x: f32, y: f32, xcoef: f32, ycoef: f32, tfade_x: f32, tfade_y: f32) -> f32 {
    let yr = y.abs();
    let n = (x * xcoef) * (x * xcoef) + (yr * ycoef) * (yr * ycoef);
    if n > 1.0 {
        return 0.0;
    }
    // anti-alias do Krita: o fade usa as coordenadas +1px
    let xa = x.abs() + 1.0;
    let ya = yr + 1.0;
    let nf = (xa * tfade_x) * (xa * tfade_x) + (ya * tfade_y) * (ya * tfade_y);
    if nf < 1.0 {
        return 1.0;
    }
    // Krita: alpha = 255 − valueAt, valueAt = 255·n·(nf−1)/(nf−n)
    1.0 - n * (nf - 1.0) / (nf - n)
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
    let width = (snap(hx).ceil() as usize) * 2 + 1;
    let height = (snap(hy).ceil() as usize) * 2 + 1;
    (hx, hy, width, height)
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

impl AutoBrushMask {
    /// Máscara circular sem rotação nem espelho (atalho de
    /// `with_geometry` com a geometria default). Cachear por
    /// (raio, hardness) — o Krita faz o mesmo com KisBrush.
    pub fn new(radius: f32, hardness: f32) -> AutoBrushMask {
        AutoBrushMask::with_geometry(radius, hardness, &DabGeometry::default())
    }

    /// Gera a máscara para raio, hardness (0..1 — fração do raio que é
    /// núcleo opaco; o hfade/vfade do .kpp) e geometria do dab.
    pub fn with_geometry(radius: f32, hardness: f32, geom: &DabGeometry) -> AutoBrushMask {
        assert!(radius > 0.0, "raio deve ser positivo");
        let hardness = hardness.clamp(0.0, 1.0);
        let ratio = geom.ratio.clamp(0.0, 1.0);
        // Krita: ratio 0 → máscara vazia (KisMaskGenerator::isEmpty)
        if ratio == 0.0 {
            return AutoBrushMask { extent_x: 0.0, extent_y: 0.0, width: 1, height: 1, data: vec![0.0] };
        }
        let (hx, hy, width, height) = dab_bounds(radius, geom);
        let (sin, cos) = geom.rotation.sin_cos();
        let rx = radius;
        let ry = radius * ratio;

        // Krita: setScale — xcoef = 2/largura efetiva, ycoef = 2/altura
        // efetiva (a altura já inclui o ratio)
        let xcoef = 1.0 / rx;
        let ycoef = 1.0 / ry;
        // Krita: fade 0 tem coef especial 1 (não infinito)
        let xfadecoef = if hardness == 0.0 { 1.0 } else { 1.0 / (hardness * rx) };
        let yfadecoef = if hardness == 0.0 { 1.0 } else { 1.0 / (hardness * ry) };
        // Krita: setSoftness — safeSoftnessCoeff = 1/max(0.01, softness)
        let safe_softness = 1.0 / geom.softness.max(0.01);
        let tfade_x = xfadecoef * safe_softness;
        let tfade_y = yfadecoef * safe_softness;

        let mut data = vec![0.0f32; width * height];
        for my in 0..height {
            for mx in 0..width {
                let dx = mx as f32 - hx;
                let dy = my as f32 - hy;
                // rotação do dab (Krita: MaskProcessingData cosa/sina no
                // aplicador da máscara)
                let sx = cos * dx - sin * dy;
                let sy = sin * dx + cos * dy;
                data[my * width + mx] = value_at(sx, sy, xcoef, ycoef, tfade_x, tfade_y);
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
        // ratio 0.5: ry = rx/2 — grade mais larga que alta, centro opaco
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
        // softness 1: fade começa em hardness·r; softness 0.2: começa em
        // 0.2·hardness·r — o ponto médio do falloff fica mais fraco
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
}
