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

/// Above this many dab pixels the `parallel` feature splits the mask fill into
/// per-row-band rayon chunks (below it, the thread-pool hop costs more than it
/// saves — stays single-thread). ~128x128 px.
pub const PARALLEL_PIXEL_THRESHOLD: usize = 16_384;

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
        Self::with_tip_into_impl(buf, radius, geom, tip, seed, subpixel, false)
    }

    #[allow(dead_code)]
    /// Test-only: force the sequential fill even above the parallel threshold,
    /// to compare bit-for-bit against the parallel path.
    #[cfg(test)]
    pub(crate) fn with_tip_sequential_for_test(
        radius: f32,
        geom: &DabGeometry,
        tip: &BrushTip,
        seed: u64,
        subpixel: [f32; 2],
    ) -> AutoBrushMask {
        let mut buf = Vec::new();
        Self::with_tip_into_impl(&mut buf, radius, geom, tip, seed, subpixel, true)
    }

    fn with_tip_into_impl(
        buf: &mut Vec<f32>,
        radius: f32,
        geom: &DabGeometry,
        tip: &BrushTip,
        seed: u64,
        subpixel: [f32; 2],
        force_sequential: bool,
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

        // All the per-pixel coefficients are bundled into a `MaskGen` so the
        // fill can be a pure function of (rows, y0) — reused by the sequential
        // path now and (behind the `parallel` feature) by per-band chunks later.
        let gen = MaskGen {
            width,
            center_x: hx - 0.5 + subpixel[0],
            center_y: hy - 0.5 + subpixel[1],
            sin,
            cos,
            spike_count: tip.spikes,
            fold_both_abs: tip.mask_type == MaskType::Default && tip.shape == TipShape::Rectangle,
            kind: Kind::of(tip.mask_type, tip.shape),
            xcoef,
            ycoef,
            tfade_x,
            tfade_y,
            aa,
            aa_rect,
            rect_hw,
            rect_hh,
            soft_curve,
            soft_fade,
            gauss_fade,
            gauss_rect,
            gauss,
            shape_ratio,
            ss: supersample as usize,
            inv,
            seed,
            randomness: tip.randomness,
            density: tip.density,
            rotation: geom.rotation,
        };
        // Parallel band fill (opt-in `parallel` feature) when the dab is large
        // enough to amortise the thread-pool hop. Each chunk is a disjoint row
        // range written to the same `&mut data` via `par_chunks_mut`, and every
        // cell's randomness/density is keyed on its GLOBAL index (`my*width+mx`)
        // — so the result is bit-for-bit identical to the sequential fill.
        #[cfg(feature = "parallel")]
        {
            const ROWS_PER_CHUNK: usize = 16;
            if width * height >= PARALLEL_PIXEL_THRESHOLD && !force_sequential {
                use rayon::prelude::*;
                let chunk_len = width * ROWS_PER_CHUNK;
                data.par_chunks_mut(chunk_len)
                    .enumerate()
                    .for_each(|(ci, chunk)| {
                        let y_base = ci * ROWS_PER_CHUNK;
                        let rows = chunk.len() / width;
                        gen.fill_band_at(chunk, y_base, 0, rows);
                    });
            } else {
                gen.fill_range(&mut data, 0, height);
            }
        }
        #[cfg(not(feature = "parallel"))]
        {
            let _ = force_sequential;
            gen.fill_range(&mut data, 0, height);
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
    /// by `with_tip`) and sampled bilinearly as the tip's alpha coverage (brush
    /// lightness adjustments apply only to RGB luma, never to alpha). `ratio`
    /// shrinks along y, `rotation` turns the tip. Non-stamping paths never call this.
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
        // Use tip.bitmap (frame 0) — no clone; the multi-frame path calls
        // `from_sampled_tile_into` with the selected frame directly.
        Self::from_sampled_tile_into(buf, radius, geom, tip, &tip.bitmap, subpixel)
    }

    /// Like [`from_sampled_into`](Self::from_sampled_into) but with the bitmap
    /// supplied explicitly (e.g. the frame selected for THIS dab of a multi-frame
    /// `.gih`), so no `GrayTile`/`SampledTip` is cloned per dab.
    pub fn from_sampled_tile_into(
        buf: &mut Vec<f32>,
        radius: f32,
        geom: &DabGeometry,
        _tip: &crate::tip::SampledTip,
        bmp: &crate::tip::GrayTile,
        subpixel: [f32; 2],
    ) -> AutoBrushMask {
        assert!(radius > 0.0, "raio deve ser positivo");
        let ratio = geom.ratio.clamp(0.0, 1.0);
        if ratio == 0.0 || !bmp.is_valid() {
            return AutoBrushMask {
                extent_x: 0.0,
                extent_y: 0.0,
                width: 1,
                height: 1,
                data: vec![0.0],
            };
        }
        // Preserve the tip's NATIVE aspect ratio. The predefined `size` is
        // `max(bmp_w, bmp_h)` (kpp: Krita `KisBrush::scale`), so the long axis
        // spans the full diameter and the short axis is scaled by
        // `min/max` (a 117x512 spine stays tall & narrow instead of being
        // stretched into a square). `ratio` (the Ratio dynamics) still squeezes
        // the vertical axis on top of that, as in Krita's predefined brush.
        let aspect = if bmp.width >= bmp.height {
            if bmp.width == 0 {
                1.0
            } else {
                bmp.height as f32 / bmp.width as f32
            }
        } else if bmp.height == 0 {
            1.0
        } else {
            bmp.width as f32 / bmp.height as f32
        };
        // Half-extents in tip space: the LONG axis spans `radius`; the SHORT
        // axis is `radius * (short/long)`, then the Ratio dynamics still squeezes
        // the vertical by `geom.ratio`. Wide tip -> squeeze Y; tall tip -> squeeze X.
        let short_frac = aspect; // min/max in (0,1]
        let gr = geom.ratio.clamp(0.0, 1.0);
        let (rx, ry) = if bmp.width >= bmp.height {
            (radius, radius * short_frac * gr)
        } else {
            (radius * short_frac, radius * gr)
        };
        // bbox of the rotated ellipse with (rx, ry) — same formula as `dab_bounds`
        // but with independent radii (Krita: mapRect of the scaled brush rect).
        let (sin, cos) = geom.rotation.sin_cos();
        let snap = |v: f32| {
            let r = v.round();
            if (v - r).abs() < 1e-4 {
                r
            } else {
                v
            }
        };
        let hx = rx * cos.abs() + ry * sin.abs();
        let hy = rx * sin.abs() + ry * cos.abs();
        let width = tip::aligned_len(2.0 * snap(hx));
        let height = tip::aligned_len(2.0 * snap(hy));
        let mut data = std::mem::take(buf);
        data.clear();
        data.resize(width * height, 0.0);
        // When the tip is taller than wide, the LONG axis is vertical; map the
        // full [0,1] bitmap across the long (2r) extent and the short axis across
        // 2r*aspect. Here `rx` is the horizontal radius (2r if wide, else
        // 2r*aspect) and `ry` the vertical.
        let (rw, rh) = (rx, ry);
        for my in 0..height {
            for mx in 0..width {
                // Same texel-centre convention as `with_tip`: the grid cell
                // (mx,my) sits at (mx+sx/n) and the centre is hotSpot−0.5.
                let dx = mx as f32 + 0.5 - hx - subpixel[0];
                let dy = my as f32 + 0.5 - hy - subpixel[1];
                // Inverse rotate, then normalise by the (aspect/ratio-scaled)
                // radii to [0,1] tip space centred at 0.5.
                // Same rotation convention as `with_tip_into_impl`
                // (rx = cos*dx - sin*dy, ry = sin*dx + cos*dy): CCW in screen
                // (Y-down) coords, matching Krita. The previous inverse rotation
                // turned rotated Predefined/Text tips the wrong way (e.g. the
                // 117x512 `books*.gih` spine drew `|||` instead of `===`).
                let lx = cos * dx - sin * dy;
                let ly = sin * dx + cos * dy;
                let u = lx / (2.0 * rw) + 0.5;
                let v = ly / (2.0 * rh) + 0.5;
                let coverage = if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                    bilinear(bmp, u, v)
                } else {
                    0.0
                };
                // Tip brightness/contrast/midpoint adjustments apply ONLY to RGB
                // lightness (`pixel/dab.rs` for LightnessMap/GradientMap), never
                // to the alpha coverage mask (Krita uses unmodified tip alpha
                // via `copyOpacityU8`; adjusting alpha turns transparent border
                // pixels into solid boxes when contrast < 0).
                data[my * width + mx] = coverage.clamp(0.0, 1.0);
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

/// Map a mask texel `(mx, my)` of the dab to normalised `(u, v)` in the tip
/// bitmap for `ColorImage`/`LightnessMap` sampling. Replicates exactly the
/// coordinate math of [`AutoBrushMask::from_sampled_tile_into`] (native aspect,
/// `ratio` squeeze, rotation AABB, inverse rotation, subpixel and mirroring),
/// but only returns the `(u, v)` when it falls inside `[0,1]^2` (else `None`,
/// so the caller keeps the flat dab colour there).
#[allow(clippy::too_many_arguments)]
pub(crate) fn sampled_tip_uv(
    bmp_w: u32,
    bmp_h: u32,
    radius: f32,
    geom: &DabGeometry,
    mask_w: usize,
    mask_h: usize,
    subpixel: [f32; 2],
    mx: usize,
    my: usize,
) -> Option<(f32, f32)> {
    if bmp_w == 0 || bmp_h == 0 || radius <= 0.0 || mask_w == 0 || mask_h == 0 {
        return None;
    }
    let aspect = bmp_w.min(bmp_h) as f32 / bmp_w.max(bmp_h) as f32;
    let gr = geom.ratio.clamp(0.0, 1.0);
    let (rx, ry) = if bmp_w >= bmp_h {
        (radius, radius * aspect * gr)
    } else {
        (radius * aspect, radius * gr)
    };
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let (sin, cos) = geom.rotation.sin_cos();
    let hx = rx * cos.abs() + ry * sin.abs();
    let hy = rx * sin.abs() + ry * cos.abs();
    // Inverse mirroring: the mask is mirrored after generation (Krita `mirror`),
    // so map a mirrored output texel back to the unmirrored tip coordinate.
    let smx = if geom.mirror_h { mask_w - 1 - mx } else { mx };
    let smy = if geom.mirror_v { mask_h - 1 - my } else { my };
    let dx = smx as f32 + 0.5 - hx - subpixel[0];
    let dy = smy as f32 + 0.5 - hy - subpixel[1];
    let lx = cos * dx - sin * dy;
    let ly = sin * dx + cos * dy;
    let u = lx / (2.0 * rx) + 0.5;
    let v = ly / (2.0 * ry) + 0.5;
    if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
        Some((u, v))
    } else {
        None
    }
}

/// The six mask generators the auto-brush port supports, resolved once.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    DefCircle,
    DefRect,
    SoftCircle,
    SoftRect,
    GaussCircle,
    GaussRect,
}

impl Kind {
    fn of(mask_type: MaskType, shape: TipShape) -> Kind {
        match (mask_type, shape) {
            (MaskType::Default, TipShape::Circle) => Kind::DefCircle,
            (MaskType::Default, TipShape::Rectangle) => Kind::DefRect,
            (MaskType::Soft, TipShape::Rectangle) => Kind::SoftRect,
            (MaskType::Soft, TipShape::Circle) => Kind::SoftCircle,
            (MaskType::Gaussian, TipShape::Rectangle) => Kind::GaussRect,
            (MaskType::Gaussian, TipShape::Circle) => Kind::GaussCircle,
        }
    }
}

/// All the per-dab, per-pixel coefficients of one mask, bundled so the fill is
/// a pure function of `(rows, y0)` — no `&mut self`, no brush state. This is
/// what lets the same code fill a band sequentially (now) or by rayon chunks
/// (behind the `parallel` feature). `fill_range` writes rows `y0..y0+rows/width`.
struct MaskGen {
    width: usize,
    center_x: f32,
    center_y: f32,
    sin: f32,
    cos: f32,
    spike_count: u32,
    fold_both_abs: bool,
    kind: Kind,
    xcoef: f32,
    ycoef: f32,
    tfade_x: f32,
    tfade_y: f32,
    aa: f32,
    aa_rect: f32,
    rect_hw: f32,
    rect_hh: f32,
    soft_curve: crate::curve::CubicCurve,
    soft_fade: Fade1D,
    gauss_fade: Fade1D,
    gauss_rect: GaussRect,
    gauss: GaussCircle,
    shape_ratio: f32,
    ss: usize,
    inv: f32,
    seed: u64,
    randomness: f32,
    density: f32,
    rotation: f32,
}

impl MaskGen {
    /// Fill all rows of `data` (length `width*height`), then apply the per-pixel
    /// randomness/density. `data` is the full mask buffer (the sequential case);
    /// the parallel path calls [`fill_band`](Self::fill_band) per chunk instead.
    fn fill_range(&self, data: &mut [f32], y0: usize, y1: usize) {
        self.fill_band_at(data, 0, y0, y1);
    }

    /// Pure band fill: writes rows `y0..y1` of the **full** buffer `data`
    /// (indexed `my*width+mx`). `with_rng` applies randomness/density (always
    /// done for the whole mask; kept as a flag so a caller could split the
    /// deterministic mask from the RNG pass). Deterministic per global cell, so
    /// chunked calls over disjoint `y0..y1` reconstruct the identical buffer.
    fn fill_band_at(&self, data: &mut [f32], y_base: usize, y0: usize, y1: usize) {
        let w = self.width;
        // --- Specialized hot paths: no supersampling, single spike pair ---
        if self.ss == 1 && self.spike_count == 2 {
            let center_x = self.center_x;
            let center_y = self.center_y;
            let no_rot = self.rotation == 0.0;
            match self.kind {
                Kind::DefCircle => {
                    for my in y0..y1 {
                        let dy = (y_base + my) as f32 - center_y;
                        let row = &mut data[my * w..my * w + w];
                        for (mx, out) in row.iter_mut().enumerate() {
                            let dx = mx as f32 - center_x;
                            let (rx_, ry_) = if no_rot {
                                (dx, dy)
                            } else {
                                (self.cos * dx - self.sin * dy, self.sin * dx + self.cos * dy)
                            };
                            let v = circle_value(
                                rx_,
                                ry_.abs(),
                                self.xcoef,
                                self.ycoef,
                                self.tfade_x,
                                self.tfade_y,
                                self.aa,
                            );
                            *out = v;
                        }
                    }
                    self.apply_rng(data, y_base, y0, y1);
                    return;
                }
                Kind::DefRect => {
                    for my in y0..y1 {
                        let dy = (y_base + my) as f32 - center_y;
                        let row = &mut data[my * w..my * w + w];
                        for (mx, out) in row.iter_mut().enumerate() {
                            let dx = mx as f32 - center_x;
                            let (rx_, ry_) = if no_rot {
                                (dx, dy)
                            } else {
                                (self.cos * dx - self.sin * dy, self.sin * dx + self.cos * dy)
                            };
                            let v = rect_value(
                                rx_.abs(),
                                ry_.abs(),
                                self.xcoef,
                                self.ycoef,
                                self.tfade_x,
                                self.tfade_y,
                                self.aa,
                            );
                            *out = v;
                        }
                    }
                    self.apply_rng(data, y_base, y0, y1);
                    return;
                }
                _ => {}
            }
        }
        // --- Generic fallback (supersampling, multi-spike, soft/gauss) ---
        let ss = self.ss;
        let mut sx_off = [0.0f32; 16];
        let mut sy_off = [0.0f32; 16];
        for i in 0..ss {
            sx_off[i] = i as f32 * self.inv - self.center_x;
            sy_off[i] = i as f32 * self.inv - self.center_y;
        }
        let inv_area = 1.0 / (ss * ss) as f32;
        for my in y0..y1 {
            let base_y = (y_base + my) as f32;
            let row = &mut data[my * w..my * w + w];
            for (mx, out) in row.iter_mut().enumerate() {
                let base_x = mx as f32;
                let mut sum = 0.0;
                for &sy in sy_off.iter().take(ss) {
                    let dy = base_y + sy;
                    for &sx in sx_off.iter().take(ss) {
                        let dx = base_x + sx;
                        let rx_ = self.cos * dx - self.sin * dy;
                        let ry_ = self.sin * dx + self.cos * dy;
                        let (x, y) = if self.fold_both_abs {
                            fold_spikes(rx_.abs(), ry_.abs(), self.spike_count)
                        } else {
                            fold_spikes(rx_, ry_.abs(), self.spike_count)
                        };
                        sum += self.eval_kind(x, y);
                    }
                }
                *out = sum * inv_area;
            }
        }
        self.apply_rng(data, y_base, y0, y1);
    }

    #[inline]
    fn eval_kind(&self, x: f32, y: f32) -> f32 {
        match self.kind {
            Kind::DefCircle => circle_value(
                x,
                y,
                self.xcoef,
                self.ycoef,
                self.tfade_x,
                self.tfade_y,
                self.aa,
            ),
            Kind::DefRect => rect_value(
                x,
                y,
                self.xcoef,
                self.ycoef,
                self.tfade_x,
                self.tfade_y,
                self.aa,
            ),
            Kind::SoftRect => {
                let curve = |sv: f32| self.soft_curve.value(f64::from(sv)) as f32;
                let base =
                    |bx: f32, by: f32| soft_rect_value(bx, by, self.xcoef, self.ycoef, curve);
                if self.aa_rect > 0.0 {
                    match rect_fade_2d(x, y, self.rect_hw, self.rect_hh, base) {
                        Some(v) => v,
                        None => base(x, y),
                    }
                } else {
                    base(x, y)
                }
            }
            Kind::SoftCircle => {
                let n = (x * self.xcoef) * (x * self.xcoef) + (y * self.ycoef) * (y * self.ycoef);
                self.soft_fade.alpha(n, |d| {
                    self.soft_curve.value(f64::from(d.max(0.0).sqrt())) as f32
                })
            }
            Kind::GaussRect => {
                let base = |bx: f32, by: f32| self.gauss_rect.value(bx, by);
                if self.aa_rect > 0.0 {
                    match rect_fade_2d(x, y, self.rect_hw, self.rect_hh, base) {
                        Some(v) => v,
                        None => base(x, y),
                    }
                } else {
                    base(x, y)
                }
            }
            Kind::GaussCircle => {
                let ycoef_px = 1.0 / self.shape_ratio.max(1e-6);
                let dist = (x * x + (y * ycoef_px) * (y * ycoef_px)).sqrt();
                self.gauss_fade.alpha(dist, |d| self.gauss.value(d))
            }
        }
    }

    /// Applies the per-pixel randomness and density (kept OUT of the pure mask
    /// fill: only runs when a knob is active, avoiding RNG/branch per pixel in
    /// the common Opaque-Brush case). Deterministic per global cell index.
    fn apply_rng(&self, data: &mut [f32], y_base: usize, y0: usize, y1: usize) {
        let w = self.width;
        let random = self.randomness > 0.0;
        let dense = self.density < 1.0;
        if !random && !dense {
            return;
        }
        let r = self.randomness.clamp(0.0, 1.0);
        let dens = self.density.clamp(0.0, 1.0);
        for my in y0..y1 {
            let row = &mut data[my * w..my * w + w];
            for (mx, out) in row.iter_mut().enumerate() {
                let cell = ((y_base + my) * w + mx) as u64;
                if random {
                    *out *= (1.0 - r) + r * rand01(self.seed, cell);
                }
                if dense && *out > 0.0 && dens < rand01(self.seed ^ 0xdead_beef, cell) {
                    *out = 0.0;
                }
            }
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
