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

mod gaussian;
mod tip;

pub use tip::{
    dab_bounds, dab_grid_bounds, dab_mask_size, BrushTip, DabGeometry, MaskType, TipShape,
};

use gaussian::*;
use tip::*;

pub struct AutoBrushMask {
    /// Meias-extensões do dab em px após ratio e rotação (centro da grade;
    /// Krita: metade do bounding box transformado).
    pub extent_x: f32,
    pub extent_y: f32,
    pub width: usize,
    pub height: usize,
    data: Vec<f32>,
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
        let mut buf = Vec::new();
        Self::with_tip_into(&mut buf, radius, geom, tip, seed, subpixel)
    }

    /// Same as [`with_tip`](Self::with_tip) but reuses `buf` as the mask
    /// scratch (zero heap allocation after the first dab). The caller reclaims
    /// the buffer via [`AutoBrushMask::into_data`] after the dab.
    pub fn with_tip_into(
        buf: &mut Vec<f32>,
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

        let mut data = std::mem::take(buf);
        data.clear();
        data.resize(width * height, 0.0);
        // Krita: shouldSupersample — dabs menores que 10 px de documento usam
        // 3×3, menores que 1 px usam 6×6 (aplicador escalar). Em px físicos:
        // `10·aa` e `1·aa`.
        let src_w = 2.0 * radius;
        let src_h = 2.0 * radius * shape_ratio;
        // Krita's rules first; the Crita `tip.supersample` quality knob (>=1)
        // raises the factor for every dab (opt-in, off by default).
        let supersample = (supersample_factor(src_w, src_h, aa) * tip.supersample.max(1)).min(16);
        let inv = 1.0 / supersample as f32;

        // Hoist every loop-invariant out of the per-pixel / per-subsample
        // loops: the dab centre (constant for the whole mask!), the fold mode,
        // and the (mask_type, shape) specialization. Previously `center_x/
        // center_y` were recomputed for every supersample (supersample² per
        // pixel) and the `mask_type`/`shape` matched in the innermost loop.
        let center_x = hx - 0.5 + subpixel[0];
        let center_y = hy - 0.5 + subpixel[1];
        // Krita's fixRotation folds differently for the default rectangle
        // (qAbs both axes) vs circle/soft/gauss (signed x, qAbs y). Precompute.
        let fold_both_abs = tip.mask_type == MaskType::Default && tip.shape == TipShape::Rectangle;
        // A small enum so the hot loop has one `match` (no nested match).
        #[derive(Clone, Copy)]
        enum Kind {
            DefCircle,
            DefRect,
            SoftCircle,
            SoftRect,
            GaussCircle,
            GaussRect,
        }
        let kind = match (tip.mask_type, tip.shape) {
            (MaskType::Default, TipShape::Circle) => Kind::DefCircle,
            (MaskType::Default, TipShape::Rectangle) => Kind::DefRect,
            (MaskType::Soft, TipShape::Rectangle) => Kind::SoftRect,
            (MaskType::Soft, TipShape::Circle) => Kind::SoftCircle,
            (MaskType::Gaussian, TipShape::Rectangle) => Kind::GaussRect,
            (MaskType::Gaussian, TipShape::Circle) => Kind::GaussCircle,
        };
        // Precompute the separable per-subsample offsets so the inner loop is a
        // few multiply-adds.
        let mut sx_off = [0.0f32; 16];
        let mut sy_off = [0.0f32; 16];
        let ss = supersample as usize;
        for i in 0..ss {
            sx_off[i] = i as f32 * inv - center_x;
            sy_off[i] = i as f32 * inv - center_y;
        }

        for my in 0..height {
            let base_y = my as f32;
            for mx in 0..width {
                let base_x = mx as f32;
                let mut sum = 0.0;
                for &sy in sy_off.iter().take(ss) {
                    let dy = base_y + sy;
                    for &sx in sx_off.iter().take(ss) {
                        let dx = base_x + sx;
                        // rotação do dab (Krita: MaskProcessingData cosa/sina)
                        let rx_ = cos * dx - sin * dy;
                        let ry_ = sin * dx + cos * dy;
                        let (x, y) = if fold_both_abs {
                            fold_spikes(rx_.abs(), ry_.abs(), tip.spikes)
                        } else {
                            fold_spikes(rx_, ry_.abs(), tip.spikes)
                        };
                        sum += match kind {
                            Kind::DefCircle => {
                                circle_value(x, y, xcoef, ycoef, tfade_x, tfade_y, aa)
                            }
                            Kind::DefRect => rect_value(x, y, xcoef, ycoef, tfade_x, tfade_y, aa),
                            // Krita: KisCurveRectangleMaskGenerator — perfil
                            // separável por eixo (cantos e lados retos
                            // preservados) + fade 2D na borda.
                            Kind::SoftRect => {
                                let curve = |sv: f32| soft_curve.value(f64::from(sv)) as f32;
                                let base =
                                    |bx: f32, by: f32| soft_rect_value(bx, by, xcoef, ycoef, curve);
                                if aa_rect > 0.0 {
                                    match rect_fade_2d(x, y, rect_hw, rect_hh, base) {
                                        Some(v) => v,
                                        None => base(x, y),
                                    }
                                } else {
                                    base(x, y)
                                }
                            }
                            // Krita: KisCurveCircleMaskGenerator — o fade maker
                            // usa a norma ao quadrado e a curva em sqrt(dist).
                            Kind::SoftCircle => {
                                let n = (x * xcoef) * (x * xcoef) + (y * ycoef) * (y * ycoef);
                                soft_fade.alpha(n, |d| {
                                    soft_curve.value(f64::from(d.max(0.0).sqrt())) as f32
                                })
                            }
                            // Krita: KisGaussRectangleMaskGenerator — erf
                            // separável por eixo + fade 2D na borda.
                            Kind::GaussRect => {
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
                            // Krita: dist em px — sqrt(x² + (y/ratio)²), depois
                            // escalado por distfactor.
                            Kind::GaussCircle => {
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

    /// Reclaims the backing buffer (for per-stroke scratch reuse).
    pub(crate) fn into_data(self) -> Vec<f32> {
        self.data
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
        let mut buf = Vec::new();
        Self::from_sampled_into(&mut buf, radius, geom, tip, subpixel)
    }

    /// Same as [`from_sampled`](Self::from_sampled) but reuses `buf` (zero heap
    /// allocation after the first dab); reclaim via `into_data`.
    pub fn from_sampled_into(
        buf: &mut Vec<f32>,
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
        let mut data = std::mem::take(buf);
        data.clear();
        data.resize(width * height, 0.0);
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
pub(crate) use gaussian::GaussRect;
#[cfg(test)]
pub(crate) use std::f32::consts::TAU;

#[cfg(test)]
mod tests;
