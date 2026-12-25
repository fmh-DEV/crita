//! The Pixel brush paint op: the registry `FACTORY`, the `PixelBrush` state
//! machine and its `PaintOp` implementation (dab stepping, airbrush, per-dab
//! mixing). Behaviour is unchanged from the single-file version.

use crate::color::mix_colors_stable;
use crate::mask::{dab_grid_bounds, AutoBrushMask};
use crate::paintops::{PaintOp, PaintOpFactory, StrokeState};
use crate::pen::PenSample;
use crate::sensors::StrokeMetrics;
use crate::surface::{Rgba, SampleMode, Surface};

use super::coverage::*;
use super::dynamics::*;
use super::params::*;

// TEST-ONLY: when set, disables the row fast paths so the generic per-pixel
// loop runs — lets tests prove fast path == generic loop bit-for-bit without
// changing any pixel math (unlike toggling dither/source, which DO alter the
// output). No effect in production builds.
#[cfg(test)]
thread_local! {
    pub(crate) static FORCE_GENERIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_force_generic(v: bool) {
    FORCE_GENERIC.with(|c| c.set(v));
}

#[inline]
fn force_generic_loop() -> bool {
    #[cfg(test)]
    {
        FORCE_GENERIC.with(|c| c.get())
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Entrada desta engine no registry (ADR-0006).
pub const FACTORY: PaintOpFactory = PaintOpFactory {
    id: "defaultbrush",
    name: "Pixel Brush",
    create: || Box::new(PixelBrush::new(PixelBrushParams::default())),
};

pub struct PixelBrush {
    pub params: PixelBrushParams,
    state: StrokeState,
    metrics: StrokeMetrics,
    stroke_seed: u64,
    /// Cor efetiva do traço atual (auto-mix já aplicado), fixada no
    /// primeiro dab — `None` fora de um traço / antes da amostragem.
    stroke_color: Option<Rgba>,
    /// Média móvel da opacidade do traço (Krita: `averageOpacity`), usada
    /// pela composite Creamy (`alpha_darken_alpha`).
    average_opacity: f32,
    /// Acumulador do Airbrush/Rate: tempo (s) desde o último dab emitido por
    /// tempo. Zero quando o airbrush está desligado (fast path).
    airbrush_accum: f32,
    /// Último ponto/entrada do traço, para o airbrush re-emitir no lugar
    /// (`airbrush_tick` com o ponteiro parado). Guarda pressão/tilt para as
    /// dinâmicas de tamanho/cor dos dabs por tempo.
    airbrush_last: Option<PenSample>,
    /// Relógio (ms) dos dabs emitidos por tempo: avança `period·1000` por dab
    /// para os sensores dependentes de tempo (`stroke_time_ms`) verem o tempo
    /// passar mesmo com o ponteiro parado. Atualizado para o tempo real em
    /// `line_to`, para nunca andar para trás.
    airbrush_time_ms: f64,
    /// Cor efetiva do último dab (para a interpolação de cor entre dabs em
    /// brush grande). `None` fora de traço.
    last_dab_color: Option<Rgba>,
    /// Posição do último dab (para o eixo de interpolação de cor).
    last_dab_pos: Option<(f32, f32)>,
    /// Valor da curva de Hue no último dab (para interpolar o matiz por pixel
    /// ao longo do segmento — continuidade do Hue em brush grande).
    last_dab_h: Option<f32>,
    /// Passa-baixa (média móvel) dos fatores de dinâmica de cor por dab
    /// `[darken, mix, hsv]`, para remover o degrau residual entre dabs em
    /// brush grande. -1 = não inicializado (primeiro dab salta direto).
    color_ema: [f32; 5],
    /// Cor **carregada** do traço (estado persistente entre dabs) para a
    /// mistura por dab: começa na cor do pincel e, a cada dab, absorve uma
    /// fração (`Mix amount`) da cor amostrada do canvas sob o dab. Pinta
    /// `loaded ⊕ cor pura` (reposição gradual ao longo do percurso), em vez de
    /// pintar a amostra crua de cada dab (que com dabs sobrepostos e
    /// `Opacity=100%` voltaria à cor pura já em poucos dabs). `None` fora de
    /// traço / sem mistura. Zero alocação (4 floats).
    loaded: Option<Rgba>,
    /// Distância percorrida no traço desde o último **reset** da carga (px),
    /// para a reposição gradual da cor pura (quanto mais longe sem tocar
    /// tinta nova, mais a cor volta ao foreground).
    loaded_dist: f32,
    /// Masked Brush: buffer esparso de cobertura da segunda ponta (vazio /
    /// inativo quando `masked_brush.enabled == false`).
    mask_buffer: super::masked::MaskingBuffer,
    /// Masked Brush: estado de spacing próprio da segunda ponta.
    mask_state: super::masked::MaskedStroke,
    /// Wash: buffer indireto por traço (baseline + stroke tiles), vazio quando
    /// o modo efetivo não é Wash.
    wash: super::wash::WashBuffer,
    /// Texture: per-stroke random offset (Krita: `isRandomOffsetX/Y`), drawn
    /// once in `reset_stroke` from `stroke_seed` so a whole stroke shares it.
    texture_stroke_offset: (f32, f32),
    /// Reusable scratch for the per-dab mask buffer (`with_tip_into`), so the
    /// hot paint path does not allocate a fresh `Vec<f32>` on every dab. Taken
    /// out (`mem::take`) around the dab and reclaimed via `into_data`.
    mask_scratch: Vec<f32>,
    /// Reusable scratch for the Wash span fast path: per-row coverages and the
    /// emitted (x, y, pixel) list. Cleared (not reallocated) each row/dab so the
    /// fast path allocates nothing per dab.
    wash_covs: Vec<f32>,
    wash_out: Vec<(usize, usize, Rgba)>,
    /// Reusable per-row scratch for the masked-brush source (`get_row`) — one
    /// tile lookup per 64 px instead of per pixel. Cleared/reused per row.
    masked_row_scratch: Vec<f32>,
    /// Reusable per-row scratch for the pre-sampled texture bitmap values
    /// (`sample_texture_bitmap_row`), avoiding a `Vec::new()` per dab.
    tex_row_scratch: Vec<f32>,
    /// Reusable per-row scratch for the pixel-center x's fed to
    /// `sample_texture_bitmap_row` (avoids a `Vec` allocation per row).
    tex_xs_scratch: Vec<f32>,
}

impl PixelBrush {
    pub fn new(params: PixelBrushParams) -> Self {
        PixelBrush {
            params,
            state: StrokeState::default(),
            metrics: StrokeMetrics::new(0),
            stroke_seed: 0,
            stroke_color: None,
            average_opacity: 0.0,
            airbrush_accum: 0.0,
            airbrush_last: None,
            airbrush_time_ms: 0.0,
            last_dab_color: None,
            last_dab_pos: None,
            last_dab_h: None,
            color_ema: [-1.0; 5],
            loaded: None,
            loaded_dist: 0.0,
            mask_buffer: super::masked::MaskingBuffer::default(),
            mask_state: super::masked::MaskedStroke::default(),
            wash: super::wash::WashBuffer::default(),
            texture_stroke_offset: (0.0, 0.0),
            mask_scratch: Vec::new(),
            wash_covs: Vec::new(),
            wash_out: Vec::new(),
            masked_row_scratch: Vec::new(),
            tex_row_scratch: Vec::new(),
            tex_xs_scratch: Vec::new(),
        }
    }

    /// Total of dabs this brush has stamped since creation (`StrokeMetrics`
    /// counter). Used by the headless benchmark to report `ms/100dabs`.
    /// TEST-ONLY: read the per-stroke masked-brush buffer (asserts the Krita
    /// mask advance reached the segment end).
    #[cfg(test)]
    pub(crate) fn mask_buffer_for_test(&self) -> &super::masked::MaskingBuffer {
        &self.mask_buffer
    }

    pub fn dab_count(&self) -> u32 {
        self.metrics.dab_count()
    }

    /// Mistura por dab com **estado de carga** persistente ("pincel sujo" /
    /// dulling, ADR-0005). Chamado uma vez por dab, ANTES de pintar:
    ///
    /// - Amostra a cor do canvas sob o dab numa região de raio
    ///   `mix_sample_scale · raio_do_dab` (`RegionMean`, zero-alocação) — maior
    ///   que o dab para pegar a vizinhança e não apenas a tinta recém-depositada;
    ///   no vazio (`None`) mantém a carga.
    /// - `amount = color_mix_amount` governa a absorção: a cor carregada move
    ///   para `mix(loaded, amostra, amount)` (com `loaded` começando na cor do
    ///   pincel), então a carga "acumula" o canvas ao longo do traço em vez de
    ///   resetar a cada dab.
    /// - A cor **pintada** é `mix(loaded, cor_pura, refill)`: uma reposição
    ///   gradual da cor pura (\(1-amount\) por dab), para o traço não voltar de
    ///   imediato ao foreground mas também não ficar "sujo" para sempre.
    ///
    /// Com `mix_per_dab == false` ou `color_mix_mode == None`/`amount == 0`,
    /// devolve `pure` sem amostrar (fast path) e não toca no estado.
    fn mix_dab_color<S: ?Sized + Surface>(
        params: &PixelBrushParams,
        loaded: &mut Option<Rgba>,
        loaded_dist: &mut f32,
        surface: &S,
        pos: (f32, f32),
        radius: f32,
        pure: Rgba,
    ) -> Rgba {
        let (x, y) = pos;
        let mix = &params.color_mix_mode;
        let amount = params.color_mix_amount.clamp(0.0, 1.0);
        if !params.mix_per_dab || !mix.is_active() || amount <= 0.0 {
            return pure;
        }
        // Taxa de reposição da cor pura por dab quando há tinta sob o dab:
        // pequena, senão o traço colapsa ao foreground em poucos dabs (o bug).
        // Calibrado (~0.18) para manter a transição verde ao longo de um traço
        // longo sobre uma zona colorida e repor o foreground só devagar.
        const REFILL_K: f32 = 0.18;
        let loaded = loaded.get_or_insert(pure);
        // Amostra ANTES de depositar: o dab atual ainda não está no canvas.
        let sample_r = (radius * params.mix_sample_scale.max(0.05)).max(0.5);
        let mut refill;
        if let Some(canvas) = surface.sampled_color_mode(x, y, sample_r, SampleMode::RegionMean) {
            let l = [loaded.r, loaded.g, loaded.b];
            let c = [canvas.r, canvas.g, canvas.b];
            let m = mix_colors_stable(*mix, l, c, amount);
            *loaded = Rgba {
                r: m[0],
                g: m[1],
                b: m[2],
                a: pure.a,
            };
            *loaded_dist = 0.0;
            refill = (1.0 - amount) * REFILL_K;
        } else {
            // Vazio: a carga não muda; acumula "distância seca" e repõe a cor
            // pura mais rápido, voltando ao foreground ao sair da tinta.
            *loaded_dist += 1.0;
            refill = (1.0 - amount) * REFILL_K + *loaded_dist * 0.01;
        }
        refill = refill.clamp(0.0, 1.0);
        let l = [loaded.r, loaded.g, loaded.b];
        let p = [pure.r, pure.g, pure.b];
        let m = mix_colors_stable(*mix, l, p, refill);
        Rgba {
            r: m[0],
            g: m[1],
            b: m[2],
            a: pure.a,
        }
    }

    /// Cor efetiva do traço: sem auto-mix, a do pincel; com auto-mix, a cor
    /// do pincel misturada (K-M/Oklab) com a tinta já depositada sob o
    /// primeiro dab. Amostra uma única vez por traço e cacheia.
    fn resolve_color<S: ?Sized + Surface>(
        params: &PixelBrushParams,
        surface: &S,
        pos: (f32, f32),
        cached: &mut Option<Rgba>,
    ) -> Rgba {
        if let Some(c) = *cached {
            return c;
        }
        // Cor do traço (constante por traço / memoizada). Com mistura por dab,
        // o dab amostra e mistura no `dab_with_prev`; aqui fica a cor do pincel
        // pura (usada no vazio e como base). Sem `auto_mix`, é sempre a cor
        // pura — o fast path do dab não faz amostragem.
        let color = match params.auto_mix {
            Some(am) if am.amount > 0.0 && !params.mix_per_dab => {
                match surface.sampled_color_mode(pos.0, pos.1, am.sample_radius, am.sample_mode) {
                    Some(canvas) => {
                        let mixed = mix_colors_stable(
                            params.color_mix_mode,
                            [params.color.r, params.color.g, params.color.b],
                            [canvas.r, canvas.g, canvas.b],
                            am.amount.clamp(0.0, 1.0),
                        );
                        Rgba {
                            r: mixed[0],
                            g: mixed[1],
                            b: mixed[2],
                            a: params.color.a,
                        }
                    }
                    None => params.color,
                }
            }
            _ => params.color,
        };
        *cached = Some(color);
        color
    }

    /// Carimba um dab isolado em (x, y): atalho que avalia as opções
    /// dinâmicas com um StrokeMetrics descartável (sem histórico de traço).
    pub fn dab<S: ?Sized + Surface>(&self, surface: &mut S, x: f32, y: f32, pressure: f32) {
        let mut metrics = StrokeMetrics::new(1);
        let sample = PenSample {
            pressure,
            ..PenSample::mouse(x, y)
        };
        let input = metrics.register_dab(&sample);
        let dyn_ = dynamics(&self.params, &input, &mut metrics);
        let mut cached = None;
        let color = Self::resolve_color(&self.params, surface, (x, y), &mut cached);
        let mut avg = 0.0;
        Self::dab_with(&self.params, surface, x, y, &dyn_, color, &mut avg);
    }

    /// Carimba um dab em (x, y) compondo direto no surface com a
    /// `KoCompositeOpAlphaDarken` Creamy do Krita: a cor é interpolada por
    /// `mask·opacity` e o alfa é a união dos dabs em direção a `averageOpacity`
    /// (média móvel do traço). Sem buffer por-traço: custo O(área do dab).
    #[allow(clippy::too_many_arguments)]
    fn dab_with<S: ?Sized + Surface>(
        params: &PixelBrushParams,
        surface: &mut S,
        x: f32,
        y: f32,
        dyn_: &DabDynamics,
        color: Rgba,
        average_opacity: &mut f32,
    ) {
        Self::dab_with_prev(
            params,
            surface,
            x,
            y,
            dyn_,
            color,
            color,
            0.0,
            0.0,
            (0.0, 0.0),
            (0.0, 0.0),
            0.0,
            average_opacity,
            None,
            1.0,
            None,
            (0.0, 0.0),
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }

    /// Like [`dab_with`], but blends the colour from `color_prev` to `color`
    /// across the dab along the stroke direction `seg` (length `len`), so a
    /// large dab does not stamp one flat colour that shows up as overlapping
    /// disks. Used only when a colour dynamic is active (fast path passes the
    /// same colour twice → the blend is a no-op).
    #[allow(clippy::too_many_arguments)]
    fn dab_with_prev<S: ?Sized + Surface>(
        params: &PixelBrushParams,
        surface: &mut S,
        x: f32,
        y: f32,
        dyn_: &DabDynamics,
        color_prev: Rgba,
        color: Rgba,
        h_prev: f32,
        h_cur: f32,
        seg_start: (f32, f32),
        seg_dir: (f32, f32),
        seg_len: f32,
        average_opacity: &mut f32,
        mask_buffer: Option<&super::masked::MaskingBuffer>,
        mask_opacity_hint: f32,
        mut wash: Option<&mut super::wash::WashBuffer>,
        texture_offset: (f32, f32),
        scrub: Option<&mut Vec<f32>>,
        wash_covs: Option<&mut Vec<f32>>,
        wash_out: Option<&mut Vec<(usize, usize, Rgba)>>,
        masked_row_scratch: Option<&mut Vec<f32>>,
        tex_row_scratch: Option<&mut Vec<f32>>,
        tex_xs_scratch: Option<&mut Vec<f32>>,
    ) {
        let radius = (params.size * dyn_.size * 0.5).max(0.5);
        // Wash (Krita): a opacidade por dab vem da curva sem o strength do
        // preset; o strength é aplicado uma vez no merge final do buffer.
        let wash_mode = wash.is_some();
        let opacity = params.opacity * dyn_.opacity;
        let x = x + dyn_.scatter.0;
        let y = y + dyn_.scatter.1;
        // Krita: subPixelX/Y — a grade começa no pixel inteiro e a máscara é
        // gerada deslocada pela fração da posição. Sem isso o dab encaixa em
        // pixels inteiros e traços diagonais ficam serrilhados.
        // Krita: a grade do dab começa em floor(centro − meia-extensão) e a
        // máscara amostra sub-células em (k+0.5)/n. A fração da posição
        // (subPixel) desloca a máscara, tirando o serrilhado de encaixe.
        let (hx, hy, _, _) = dab_grid_bounds(radius, &dyn_.geometry, params.tip.spikes);
        // Krita: KisPaintOp::splitCoordinate on `cursor − hotSpot`: the device
        // origin is `floor`, and the mask is generated with
        // `center = hotSpot − 0.5 + subPixel` (kis_auto_brush.cpp). `round`
        // here shifted the dab by half a pixel at fractional positions.
        let pt_x = x - hx;
        let pt_y = y - hy;
        let left_f = pt_x.floor();
        let top_f = pt_y.floor();
        let raw_subpixel = [pt_x - left_f, pt_y - top_f];
        // Precision (Krita: KisPrecisionOption): com <1 o centro do dab é
        // puxado para o pixel inteiro. Fast path quando precision >= 1 (default).
        let subpixel = apply_precision(raw_subpixel, dyn_.precision);
        // The mask grid shifts by `subpixel` (Krita maskWidth/maskHeight take
        // it), so the device origin moves by the floored subpixel to keep the
        // mask center on the dab center (kis_dab_cache_base.cpp: `x` is the
        // integral part of `cursor − hotSpot`). Precision may push the
        // fractional part out of [0,1), so the origin absorbs its floor.
        let left_f = left_f + subpixel[0].floor();
        let top_f = top_f + subpixel[1].floor();
        let subpixel = [subpixel[0].fract(), subpixel[1].fract()];
        // Reuse the stroke's scratch buffer for the mask when available
        // (`with_tip_into` / `from_sampled_into`): zero heap allocation after
        // the first dab. The mask is immutable during the pixel loop; the buffer
        // is reclaimed right after (`into_data` -> `put_back`).
        let mut scratch = scrub;
        let mut local_scratch = Vec::new();
        let buf = scratch.as_deref_mut().unwrap_or(&mut local_scratch);
        let mask = match params.brush_type {
            crate::tip::BrushType::Auto => AutoBrushMask::with_tip_into(
                buf,
                radius,
                &dyn_.geometry,
                &params.tip,
                dyn_.tip_seed,
                subpixel,
            ),
            // Predefined and Text: a sampled bitmap. A multi-frame `.gih` picks a
            // frame per dab (`dyn_.gih_frame`, chosen in `dynamics`); frame 0 is
            // used otherwise (identical to before for single-frame tips).
            crate::tip::BrushType::Predefined | crate::tip::BrushType::Text => {
                if params.sampled.has_multiple_frames() {
                    // Selected frame passed directly (no SampledTip/GrayTile clone).
                    let frame = params.sampled.frame_at(dyn_.gih_frame);
                    AutoBrushMask::from_sampled_tile_into(
                        buf,
                        radius,
                        &dyn_.geometry,
                        &params.sampled,
                        frame,
                        subpixel,
                    )
                } else {
                    AutoBrushMask::from_sampled_into(
                        buf,
                        radius,
                        &dyn_.geometry,
                        &params.sampled,
                        subpixel,
                    )
                }
            }
        };
        // Fonte de cor (Krita colorSource): Plain/Gradient/UUniform resolvem
        // aqui (uma cor por dab); Total/Pattern/Locked variam por pixel abaixo.
        let src = source_color(
            dyn_.source_mode,
            color,
            dyn_.background,
            dyn_.source_factor,
            dyn_.source_seed,
        );
        // Cor contínua entre dabs: quando há dinâmica de cor ativa, o dab
        // mistura de `color_prev` a `src` ao longo do eixo do segmento, para
        // que um dab grande não carimbe um disco de cor única (que aparece
        // como sobreposição/anel no traço). Sem dinâmica, prev == src.
        let blend_colour = params.color_dynamics.is_active() && seg_len > 1e-3;
        let per_pixel_source = matches!(
            dyn_.source_mode,
            SourceMode::TotalRandom | SourceMode::Pattern | SourceMode::LockedPattern
        );
        // Dither only for LUMA-style ramps (Darken/Mix), where an 8-bit slow
        // ramp bands on the zoomed display. NOT for Hue/Saturation: on a croma
        // transition the per-pixel dither noise shows up as colour grain
        // (measured: half the "dab step" residual in Saturation came from it).
        let dither =
            params.color_dynamics.darken.is_checked || params.color_dynamics.mix.is_checked;
        // Transparent color: subtract coverage (destination-out) instead of
        // depositing paint. Coverage (`msk·opacity·src.a`) is what removes alpha;
        // colour dynamics/pickup are irrelevant in this mode.
        let erase = params.color_dynamics.painting_mode.is_erase()
            || params.composite_op == crate::composite::BrushCompositeOp::Erase;
        let left = left_f as i32;
        let top = top_f as i32;
        let (sw, sh) = (surface.width() as i32, surface.height() as i32);
        if left >= sw || top >= sh || left + mask.width as i32 <= 0 || top + mask.height as i32 <= 0
        {
            return;
        }
        // Krita: averageOpacity entra com a opacidade deste dab ANTES de
        // compor (KoCompositeOp::ParameterInfo::updateOpacityAndAverage).
        let average_opacity = update_average_opacity(
            average_opacity,
            if wash_mode { dyn_.opacity } else { opacity },
        );
        let flow = dyn_.flow.clamp(0.0, 1.0);
        // Textura: só amostra o padrão quando ativa (fast path intacto).
        let tex_strength = dyn_.texture_strength.clamp(0.0, 1.0);
        let texture = &params.texture;
        let tex_active = tex_strength > 0.0 && texture.enabled;
        // Masked Brush: a cobertura secundária já foi rasterizada no buffer do
        // traço (antes deste dab) pela segunda ponta. Aqui só compomos `dst`
        // (cobertura primária) com `src` (buffer) via o composite op + opacity.
        let masked = &params.masked_brush;
        // Always compose when the masked brush is enabled: src = 0 where the
        // buffer was never painted (isEmpty() must NOT disable compose — with
        // opacity/flow 0 in Krita+Multiply the buffer can be empty yet the
        // primary must still be masked to 0).
        let masked_active = masked.is_active() && mask_buffer.is_some();
        // Wash + Krita masking: the secondary buffer is composited in the
        // WashBuffer PROJECTION (`updateProjection`), not folded into per-dab
        // coverage. Coverage then carries only texture/cutoff; the masked
        // compose happens at projection using the (already advanced) mask.
        let wash_krita_mask = wash_mode
            && masked.enabled
            && masked.behavior == crate::paintops::pixel::params::MaskingBehavior::Krita
            && mask_buffer.is_some();
        let masked_in_coverage = masked_active && !wash_krita_mask;
        let mask_opacity = mask_opacity_hint;
        // Neither texture nor masked brush active → the coverage is just
        // `apply_sharpness(mask)`, kept inline in the hot row loops (calling the
        // 17-arg `dab_coverage_at` per pixel measurably regressed big plain
        // dabs). Only the (rarer) textured/masked cases pay the helper call.
        let plain_cov = !tex_active && !masked_in_coverage;
        let tex_lightness = tex_active && texture.mode == TexturingMode::Lightness;
        let has_gradient = params.gradient.as_ref().is_some_and(|g| !g.is_empty());
        let tex_gradient = tex_active && texture.mode == TexturingMode::Gradient && has_gradient;
        let eff_app = if params.brush_type == crate::tip::BrushType::Predefined {
            params.sampled.effective_application()
        } else {
            crate::tip::BrushApplication::AlphaMask
        };
        let color_tile = if matches!(
            eff_app,
            crate::tip::BrushApplication::ColorImage
                | crate::tip::BrushApplication::LightnessMap
                | crate::tip::BrushApplication::GradientMap
        ) {
            params.sampled.color_frame_at(dyn_.gih_frame)
        } else {
            None
        };
        let tip_color_image =
            eff_app == crate::tip::BrushApplication::ColorImage && color_tile.is_some();
        let tip_lightness_map =
            eff_app == crate::tip::BrushApplication::LightnessMap && color_tile.is_some();
        let tip_gradient_map = eff_app == crate::tip::BrushApplication::GradientMap
            && color_tile.is_some()
            && has_gradient;
        let tip_colored = tip_color_image || tip_lightness_map || tip_gradient_map;
        let lightness_strength = dyn_.lightness_strength.clamp(0.0, 1.0);
        // Row pre-sampling only applies to a bound BITMAP texture (procedural
        // patterns keep the scalar per-pixel `texture_pattern_value_at`).
        let tex_bitmap_row = tex_active && texture.bitmap.as_ref().is_some_and(|b| b.is_valid());

        // Clip the dab's mask bbox to the canvas ONCE, then iterate only the
        // visible sub-rectangle. Previously every pixel of the (unclipped) grid
        // tested `px/py` bounds and `continue`d — for a brush near the canvas
        // edge most of the mask was skipped one pixel at a time, and the bounds
        // check ran for the whole grid. Here `mx0..mx1`/`my0..my1` are the
        // mask-local indices that land inside the canvas, so the loop has no
        // per-pixel bounds branch.
        let (mw_i, mh_i) = (mask.width as i32, mask.height as i32);
        let mx0 = (0 - left).max(0);
        let my0 = (0 - top).max(0);
        let mx1 = ((sw - left).min(mw_i)).max(mx0);
        let my1 = ((sh - top).min(mh_i)).max(my0);
        if mx1 <= mx0 || my1 <= my0 {
            // Dab entirely off-canvas: nothing to paint, reclaim the buffer.
            if let Some(slot) = scratch {
                *slot = mask.into_data();
            }
            return;
        }
        // Fast Wash path: when the dab colour is uniform (no per-pixel source,
        // no per-position hue blending, no dither, not erasing, no masked brush)
        // and a wash buffer is bound, paint each visible row as ONE span — the
        // tile map is resolved once per 64-px tile instead of 3× per pixel.
        // Otherwise fall back to the general per-pixel loop below.
        // The masked brush and texture are folded into the per-texel coverage
        // via `dab_coverage_at`, so they no longer force the slow per-pixel
        // loop when the dab colour is uniform.
        let wash_span = wash.is_some()
            && !erase
            && !dither
            && !per_pixel_source
            && !blend_colour
            && !tex_lightness
            && !tip_colored
            && !tex_gradient
            && !force_generic_loop();
        if wash_span {
            let uniform = Rgba {
                r: src.r,
                g: src.g,
                b: src.b,
                a: 1.0,
            };
            let eff_opacity = if wash_mode {
                src.a.clamp(0.0, 1.0)
            } else {
                (opacity * src.a).clamp(0.0, 1.0)
            };
            let flow_c = flow.clamp(0.0, 1.0);
            let avg_op = average_opacity;
            // Reusable scratch (no per-dab allocation): taken out of `self` at
            // the call sites, cleared here.
            let mut covs_local = Vec::new();
            let mut out_local = Vec::new();
            let covs = wash_covs.unwrap_or(&mut covs_local);
            let out = wash_out.unwrap_or(&mut out_local);
            covs.clear();
            out.clear();
            let w = wash.as_deref_mut().unwrap();
            let mut masked_row_local;
            let mut tex_row_local;
            let masked_row_buf: &mut Vec<f32> = match masked_row_scratch {
                Some(v) => v,
                None => {
                    masked_row_local = Vec::new();
                    &mut masked_row_local
                }
            };
            let tex_row_buf: &mut Vec<f32> = match tex_row_scratch {
                Some(v) => v,
                None => {
                    tex_row_local = Vec::new();
                    &mut tex_row_local
                }
            };
            let mut tex_xs_local;
            let tex_xs_buf: &mut Vec<f32> = match tex_xs_scratch {
                Some(v) => v,
                None => {
                    tex_xs_local = Vec::new();
                    &mut tex_xs_local
                }
            };
            let span = (mx1 - mx0) as usize;
            for my in my0..my1 {
                let py = top + my;
                covs.clear();
                let mut any = false;
                // Fetch the whole masked-brush source row once (1 tile lookup
                // per 64 px) instead of a HashMap `get` per pixel.
                let masked_row: Option<&[f32]> = if masked_active {
                    masked_row_buf.clear();
                    masked_row_buf.resize(span, 0.0);
                    mask_buffer.unwrap().get_row(left + mx0, py, masked_row_buf);
                    Some(&*masked_row_buf)
                } else {
                    None
                };
                // Pre-sample the bitmap texture for the whole row (one row
                // sampler call instead of one scalar sample per pixel).
                let tex_row: Option<&[f32]> = if tex_bitmap_row {
                    sample_tex_row(
                        texture,
                        texture_offset,
                        left + mx0,
                        span,
                        py,
                        &mut *tex_xs_buf,
                        tex_row_buf,
                    );
                    Some(&*tex_row_buf)
                } else {
                    None
                };
                for mx in mx0..mx1 {
                    let px = left + mx;
                    let k = (mx - mx0) as usize;
                    let msk = if plain_cov {
                        apply_sharpness(
                            mask.at(mx as usize, my as usize),
                            dyn_.sharpness,
                            params.sharpness_softness,
                        )
                    } else {
                        dab_coverage_at(
                            &mask,
                            mx,
                            my,
                            px,
                            py,
                            dyn_.sharpness,
                            params.sharpness_softness,
                            masked,
                            mask_buffer,
                            masked_in_coverage,
                            mask_opacity,
                            masked_row.map(|r| r[k]),
                            tex_row.map(|t| t[k]),
                            texture,
                            tex_active,
                            erase,
                            tex_strength,
                            texture_offset,
                        )
                    };
                    if msk > f32::EPSILON {
                        any = true;
                    }
                    // Store the raw mask; `compose_texel` applies opacity/flow.
                    covs.push(msk);
                }
                // Skip fully-transparent rows (dab caps/tips) and no-op opacity/
                // flow — no baseline tile allocated, no compose, no write.
                if !any || eff_opacity <= f32::EPSILON || flow_c <= f32::EPSILON {
                    continue;
                }
                if wash_krita_mask {
                    w.paint_span_uniform_masked(
                        surface,
                        left + mx0,
                        left + mx1 - 1,
                        py,
                        covs,
                        uniform,
                        eff_opacity,
                        flow_c,
                        avg_op,
                        params.opacity,
                        params.composite_op,
                        masked,
                        mask_buffer.unwrap(),
                        out,
                    );
                } else {
                    w.paint_span_uniform_with_op(
                        surface,
                        left + mx0,
                        left + mx1 - 1,
                        py,
                        covs,
                        uniform,
                        eff_opacity,
                        flow_c,
                        avg_op,
                        params.opacity,
                        params.composite_op,
                        out,
                    );
                }
            }
            // Upload changed pixels: one row slice at a time when available.
            if !out.is_empty() {
                if let Some((slice, stride)) = surface.rows_mut(0, surface.height()) {
                    for &(ux, uy, c) in out.iter() {
                        slice[uy * stride + ux] = c;
                    }
                } else {
                    for &(ux, uy, c) in out.iter() {
                        surface.set_pixel(ux, uy, c);
                    }
                }
            }
            if let Some(slot) = scratch {
                *slot = mask.into_data();
            }
            return;
        }
        // BuildUp row-slice fast path: direct (non-Wash, non-Erase) composition
        // with a uniform colour, no per-pixel dynamics — paint each visible row
        // straight into `surface.row_mut(py)` over `&mut dst[px0..px1]`, reading
        // the matching mask row slice, with no per-pixel `get`/`set_pixel`.
        // `Normal` stays bit-for-bit identical to the generic loop; non-Normal
        // uses the full `blend_pixel_with_op` (including `out.a`).
        // Masked brush and texture are folded into the coverage (`dab_coverage_at`).
        let buildup_fast = wash.is_none()
            && !erase
            && !dither
            && !per_pixel_source
            && !blend_colour
            && !tex_lightness
            && !tip_colored
            && !tex_gradient
            && !force_generic_loop();
        if buildup_fast && surface.row_mut(my0.max(0) as usize).is_some() {
            let is_normal = params.composite_op == crate::composite::BrushCompositeOp::Normal;
            let span = (mx1 - mx0) as usize;
            let mut masked_row_local;
            let mut tex_row_local;
            let masked_row_buf: &mut Vec<f32> = match masked_row_scratch {
                Some(v) => v,
                None => {
                    masked_row_local = Vec::new();
                    &mut masked_row_local
                }
            };
            let tex_row_buf: &mut Vec<f32> = match tex_row_scratch {
                Some(v) => v,
                None => {
                    tex_row_local = Vec::new();
                    &mut tex_row_local
                }
            };
            let mut tex_xs_local;
            let tex_xs_buf: &mut Vec<f32> = match tex_xs_scratch {
                Some(v) => v,
                None => {
                    tex_xs_local = Vec::new();
                    &mut tex_xs_local
                }
            };
            for my in my0..my1 {
                let py = top + my;
                let Some(dst_row) = surface.row_mut(py as usize) else {
                    continue;
                };
                let masked_row: Option<&[f32]> = if masked_active {
                    masked_row_buf.clear();
                    masked_row_buf.resize(span, 0.0);
                    // Borrow ends before `dst_row` (already borrowed mutably
                    // above); `mask_buffer` is a separate shared ref.
                    mask_buffer.unwrap().get_row(left + mx0, py, masked_row_buf);
                    Some(&*masked_row_buf)
                } else {
                    None
                };
                let tex_row: Option<&[f32]> = if tex_bitmap_row {
                    sample_tex_row(
                        texture,
                        texture_offset,
                        left + mx0,
                        span,
                        py,
                        &mut *tex_xs_buf,
                        tex_row_buf,
                    );
                    Some(&*tex_row_buf)
                } else {
                    None
                };
                for mx in mx0..mx1 {
                    let px = left + mx;
                    if px < 0 || (px as usize) >= dst_row.len() {
                        continue;
                    }
                    let k = (mx - mx0) as usize;
                    let msk = if plain_cov {
                        apply_sharpness(
                            mask.at(mx as usize, my as usize),
                            dyn_.sharpness,
                            params.sharpness_softness,
                        )
                    } else {
                        dab_coverage_at(
                            &mask,
                            mx,
                            my,
                            px,
                            py,
                            dyn_.sharpness,
                            params.sharpness_softness,
                            masked,
                            mask_buffer,
                            masked_in_coverage,
                            mask_opacity,
                            masked_row.map(|r| r[k]),
                            tex_row.map(|t| t[k]),
                            texture,
                            tex_active,
                            erase,
                            tex_strength,
                            texture_offset,
                        )
                    };
                    let cov = msk * opacity * src.a;
                    if cov <= f32::EPSILON {
                        continue;
                    }
                    let src_alpha = cov.clamp(0.0, 1.0);
                    let dst = dst_row[px as usize];
                    let out = if is_normal {
                        let a = alpha_darken_alpha(
                            flow,
                            opacity,
                            average_opacity,
                            src_alpha,
                            dst.a,
                            msk,
                        )
                        .clamp(0.0, 1.0);
                        let (r, g, b) = if dst.a > f32::EPSILON {
                            (
                                dst.r + (src.r - dst.r) * src_alpha,
                                dst.g + (src.g - dst.g) * src_alpha,
                                dst.b + (src.b - dst.b) * src_alpha,
                            )
                        } else {
                            (src.r, src.g, src.b)
                        };
                        Rgba { r, g, b, a }
                    } else {
                        crate::blend::blend_pixel_with_op(params.composite_op, dst, src, src_alpha)
                    };
                    dst_row[px as usize] = out;
                }
            }
            if let Some(slot) = scratch {
                *slot = mask.into_data();
            }
            return;
        }
        for my in my0..my1 {
            let py = top + my;
            for mx in mx0..mx1 {
                let px = left + mx;
                let msk = dab_coverage_at(
                    &mask,
                    mx,
                    my,
                    px,
                    py,
                    dyn_.sharpness,
                    params.sharpness_softness,
                    masked,
                    mask_buffer,
                    masked_in_coverage,
                    mask_opacity,
                    None,
                    None,
                    texture,
                    tex_active,
                    erase,
                    tex_strength,
                    texture_offset,
                );
                // Modo por-pixel (Total/Pattern/Locked): cor varia por pixel.
                // `pattern` usa coords de canvas; `locked`/`total` usam coords
                // locais do dab (textura acompanha a ponta).
                let src = if per_pixel_source {
                    let (wx, wy) = match dyn_.source_mode {
                        SourceMode::Pattern => (px.max(0) as u32, py.max(0) as u32),
                        _ => (mx as u32, my as u32),
                    };
                    source_pixel_color(dyn_.source_mode, src, dyn_.source_seed, wx, wy)
                } else {
                    src
                };
                // Hue CONTÍNUO por posição: o valor da curva de Hue é
                // interpolado por pixel entre as extremidades do segmento
                // (h_prev → h_cur pela projeção `t` no eixo). Qualquer dab que
                // cubra o mesmo pixel enxerga o mesmo `t`/`h`, então a
                // sobreposição de dabs não salta de matiz — era a causa do
                // degrau/faceta quando o Hue variava. Ancorado na cor base
                // (`src`, que leva só darken/mix; sem ler o canvas).
                let src = if blend_colour {
                    let dxp = (px as f32 + 0.5) - seg_start.0;
                    let dyp = (py as f32 + 0.5) - seg_start.1;
                    let along = dxp * seg_dir.0 + dyp * seg_dir.1;
                    let t = (along / seg_len).clamp(0.0, 1.0);
                    if params.color_dynamics.hsv.is_checked {
                        // HUE: rotação de matiz por PIXEL pela posição absoluta
                        // no segmento (mesmo t/h p/ qualquer dab que cubra o
                        // pixel → sem banda na sobreposição). Interpola a
                        // rotação (-1..1, Krita: rotationLikeValue) entre dabs;
                        // ±1 = ±180°.
                        let rot = h_prev + (h_cur - h_prev) * t;
                        let (h0, s0, v0) = rgb_to_hsv([src.r, src.g, src.b]);
                        let hh = (h0 + rot.clamp(-1.0, 1.0) * 0.5).rem_euclid(1.0);
                        let cc = hsv_to_rgb(hh, s0, v0);
                        Rgba {
                            r: cc[0],
                            g: cc[1],
                            b: cc[2],
                            a: src.a,
                        }
                    } else {
                        // MIX/DARKEN: interpolação prev→src (RGB) por posição,
                        // como antes, para suavizar a cor entre dabs.
                        Rgba {
                            r: color_prev.r + (src.r - color_prev.r) * t,
                            g: color_prev.g + (src.g - color_prev.g) * t,
                            b: color_prev.b + (src.b - color_prev.b) * t,
                            a: src.a,
                        }
                    }
                } else {
                    src
                };
                if msk * opacity * src.a <= f32::EPSILON {
                    continue;
                }
                // Cor: lerp(dst, src, msk·opacity·src.a)
                let src_alpha = (msk * opacity * src.a).clamp(0.0, 1.0);
                if erase {
                    let dst = surface.get(px as usize, py as usize);
                    // Transparent color (CSP): destination-out. Subtract coverage
                    // by `src_alpha`; keep the destination colour (straight alpha
                    // surface, so only `a` shrinks). Nothing on empty canvas.
                    let a = (dst.a * (1.0 - src_alpha)).clamp(0.0, 1.0);
                    surface.set_pixel(
                        px as usize,
                        py as usize,
                        Rgba {
                            r: dst.r,
                            g: dst.g,
                            b: dst.b,
                            a,
                        },
                    );
                    continue;
                }
                // Colour tips (`ColorImage`/`LightnessMap`): recolour the dab
                // from the tip's straight-RGBA bitmap at this texel, before the
                // texture-lightness remap. `msk`/alpha are untouched.
                let src = if tip_colored && msk > 0.0 {
                    if let Some(tile) = color_tile {
                        if let Some((u, v)) = crate::mask::sampled_tip_uv(
                            tile.width,
                            tile.height,
                            radius,
                            &dyn_.geometry,
                            mask.width,
                            mask.height,
                            subpixel,
                            mx as usize,
                            my as usize,
                        ) {
                            let [tr, tg, tb, _ta] = tile.sample_bilinear(u, v);
                            if tip_color_image {
                                // Tip alpha already folded into `msk`; don't
                                // multiply `src.a` twice.
                                Rgba {
                                    r: tr,
                                    g: tg,
                                    b: tb,
                                    a: src.a,
                                }
                            } else if tip_gradient_map {
                                // GradientMap: adjusted tip lightness indexes
                                // the gradient; mix toward it by strength×alpha.
                                let raw_l = crate::color::get_lightness_hsl([tr, tg, tb]);
                                let adj_l = params.sampled.adjust(raw_l);
                                if let Some(grad) = params.gradient.as_ref() {
                                    let gc = grad.sample(adj_l);
                                    let s = (lightness_strength * gc.a).clamp(0.0, 1.0);
                                    Rgba {
                                        r: src.r + (gc.r - src.r) * s,
                                        g: src.g + (gc.g - src.g) * s,
                                        b: src.b + (gc.b - src.b) * s,
                                        a: src.a,
                                    }
                                } else {
                                    src
                                }
                            } else {
                                // LightnessMap: adjust the tip's HSL lightness,
                                // then remap the active colour via the shared
                                // primitive (uses the effective lightness strength).
                                let raw_l = crate::color::get_lightness_hsl([tr, tg, tb]);
                                let adj_l = params.sampled.adjust(raw_l);
                                let rgb = crate::color::apply_lightness_map(
                                    [src.r, src.g, src.b],
                                    adj_l,
                                    lightness_strength,
                                );
                                Rgba {
                                    r: rgb[0],
                                    g: rgb[1],
                                    b: rgb[2],
                                    a: src.a,
                                }
                            }
                        } else {
                            src
                        }
                    } else {
                        src
                    }
                } else {
                    src
                };
                // Krita TexturingMode::Lightness: remap the dab RGB via the
                // adjusted texture sample while leaving alpha/msk untouched.
                let src = if tex_lightness && msk > 0.0 {
                    let t = texture.adjust(
                        texture_pattern_value_at(
                            texture,
                            px as f32 + 0.5,
                            py as f32 + 0.5,
                            texture_offset,
                        ),
                        erase,
                    );
                    let rgb =
                        crate::color::apply_lightness_map([src.r, src.g, src.b], t, tex_strength);
                    Rgba {
                        r: rgb[0],
                        g: rgb[1],
                        b: rgb[2],
                        a: src.a,
                    }
                } else {
                    src
                };
                // Krita TexturingMode::Gradient: adjusted texture sample indexes
                // the gradient; mix toward it by strength×alpha, alpha untouched.
                let src = if tex_gradient && msk > 0.0 {
                    if let Some(grad) = params.gradient.as_ref() {
                        let t = texture.adjust(
                            texture_pattern_value_at(
                                texture,
                                px as f32 + 0.5,
                                py as f32 + 0.5,
                                texture_offset,
                            ),
                            erase,
                        );
                        let gc = grad.sample(t);
                        let s = (tex_strength * gc.a).clamp(0.0, 1.0);
                        Rgba {
                            r: src.r + (gc.r - src.r) * s,
                            g: src.g + (gc.g - src.g) * s,
                            b: src.b + (gc.b - src.b) * s,
                            a: src.a,
                        }
                    } else {
                        src
                    }
                } else {
                    src
                };
                // Wash: indirect painting — accumulate the pure stroke colour
                // (`src`, no `dst` lerp) into the stroke channel and recompose
                // the visible pixel over the untouched baseline. Mixing with
                // `dst` here (which already holds the composite of earlier dabs
                // + baseline) would feed the accumulated alpha back in and
                // darken anti-aliased edges each dab; the stroke channel is the
                // single source of truth. Only the sub-level dither, if any, is
                // applied here, directly on `src`.
                if let Some(w) = wash.as_deref_mut() {
                    let (r, g, b) = if dither {
                        const L: f32 = 1.0 / 255.0;
                        let (ux, uy) = (px as u32, py as u32);
                        (
                            (src.r + dither_level(ux, uy, 0) * L).clamp(0.0, 1.0),
                            (src.g + dither_level(ux, uy, 1) * L).clamp(0.0, 1.0),
                            (src.b + dither_level(ux, uy, 2) * L).clamp(0.0, 1.0),
                        )
                    } else {
                        (src.r, src.g, src.b)
                    };
                    let (iw, ih) = (surface.width(), surface.height());
                    let eff_opacity = if wash_mode {
                        src.a.clamp(0.0, 1.0)
                    } else {
                        (opacity * src.a).clamp(0.0, 1.0)
                    };
                    let orig = |qx: i32, qy: i32| {
                        let x = (qx.max(0) as usize).min(iw - 1);
                        let y = (qy.max(0) as usize).min(ih - 1);
                        surface.get(x, y)
                    };
                    let out = if wash_krita_mask {
                        w.paint_texel_masked(
                            px,
                            py,
                            orig,
                            Rgba { r, g, b, a: 1.0 },
                            msk,
                            eff_opacity,
                            flow,
                            average_opacity,
                            params.opacity,
                            params.composite_op,
                            masked,
                            mask_buffer.unwrap(),
                        )
                    } else {
                        w.paint_texel_with_op(
                            px,
                            py,
                            orig,
                            Rgba { r, g, b, a: 1.0 },
                            msk,
                            eff_opacity,
                            flow,
                            average_opacity,
                            params.opacity,
                            params.composite_op,
                        )
                    };
                    // `None` = the composed pixel is byte-identical to what is
                    // already on the canvas (a dab overlapping a saturated area):
                    // skip the store entirely — the exact, cheap fast path for
                    // Wash, whose dabs overlap heavily.
                    if let Some(out) = out {
                        surface.set_pixel(px as usize, py as usize, out);
                    }
                    continue;
                }
                let dst = surface.get(px as usize, py as usize);
                // Alfa + cor por modo. `Normal` mantém o caminho anterior
                // bit-a-bit: lerp `dst -> src` por cobertura, alfa por
                // alpha-darken Creamy (união). Os demais modos usam o blend
                // funcional + Porter-Duff completo — inclusive `out.a` — para que
                // o alfa reflita a composição real do modo (não só a união), como
                // no Krita. (O caminho Normal NÃO muda.)
                let (r, g, b, a) = if params.composite_op
                    == crate::composite::BrushCompositeOp::Normal
                {
                    let a =
                        alpha_darken_alpha(flow, opacity, average_opacity, src_alpha, dst.a, msk)
                            .clamp(0.0, 1.0);
                    let (r, g, b) = if dst.a > f32::EPSILON {
                        (
                            dst.r + (src.r - dst.r) * src_alpha,
                            dst.g + (src.g - dst.g) * src_alpha,
                            dst.b + (src.b - dst.b) * src_alpha,
                        )
                    } else {
                        (src.r, src.g, src.b)
                    };
                    (r, g, b, a)
                } else {
                    let out =
                        crate::blend::blend_pixel_with_op(params.composite_op, dst, src, src_alpha);
                    (out.r, out.g, out.b, out.a)
                };
                // Dithering sub-nível da cor (só com dinâmica ativa) para
                // matar o banding de 8-bit no zoom; ±0.5 nível hashed/pixel.
                let (r, g, b) = if dither {
                    const L: f32 = 1.0 / 255.0;
                    let (ux, uy) = (px as u32, py as u32);
                    (
                        (r + dither_level(ux, uy, 0) * L).clamp(0.0, 1.0),
                        (g + dither_level(ux, uy, 1) * L).clamp(0.0, 1.0),
                        (b + dither_level(ux, uy, 2) * L).clamp(0.0, 1.0),
                    )
                } else {
                    (r, g, b)
                };
                surface.set_pixel(px as usize, py as usize, Rgba { r, g, b, a });
            }
        }
        // Reclaim the mask buffer for the next dab (zero alloc across a stroke).
        // `buf`'s borrow of `scratch` ends here, so `scratch` can be moved.
        if let Some(slot) = scratch {
            *slot = mask.into_data();
        }
    }
}

impl PixelBrush {
    /// Airbrush: avança o relógio do traço (`dt_s` = tempo real do frame) e
    /// emite dabs por **tempo** no cursor atual — a cadência do Airbrush do
    /// Krita (`KisAirbrushOptionProperties::rate`), que continua pintando com
    /// o ponteiro parado. Os dabs por **movimento** (spacing) saem de
    /// `line_to`, no mesmo `surface`; os dois gatilhos coexistem.
    ///
    /// Um `dt_s` inválido (`NaN`/`inf`/`≤ 0`) contribui com `0`; um `dt`
    /// muito grande é clampado a [`AIRBRUSH_DT_CLAMP_S`] e o excedente é
    /// descartado (*shedding*) — um stall longo nunca vira um *burst*. A taxa
    /// efetiva é clampada em `1.00..1000.00` e modulada pela opção Rate
    /// (sensores/curvas) quando marcada, uma vez por tick (a taxa muda em
    /// escala de frame, não de dab).
    ///
    /// Retorna `(dabs emitidos, min, max)`: a bbox (inclusive, px do
    /// documento) de tudo que foi pintado, para a UI marcar o dirty rect (a
    /// engine conhece o bbox; a UI só re-uploada).
    pub fn airbrush_tick(
        &mut self,
        surface: &mut dyn Surface,
        dt_s: f32,
    ) -> (u32, [usize; 2], [usize; 2]) {
        let none = (0u32, [0, 0], [0, 0]);
        let Some(last) = self.airbrush_last else {
            return none;
        };
        // Fast path: desligado não toca no relógio nem no acumulador.
        if !self.params.airbrush.enabled {
            return none;
        }
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s.min(AIRBRUSH_DT_CLAMP_S)
        } else {
            0.0
        };
        self.airbrush_accum += dt;
        // Taxa efetiva (com clamp 1..1000 e a modulação dinâmica) uma vez por
        // tick, a partir do último sample real do traço (pressão/tilt).
        let rate = {
            let mut peek = self.metrics.clone();
            let inp = peek.register_dab(&last);
            self.params.airbrush.effective_rate(&inp, &peek)
        };
        let period = 1.0 / rate.max(AIRBRUSH_RATE_MIN);
        if self.airbrush_accum < period {
            return none;
        }
        let mut emitted = 0u32;
        let mut bmin = [usize::MAX, usize::MAX];
        let mut bmax = [0usize, 0usize];
        let size = [surface.width(), surface.height()];
        // Relógio base DESTE tick e tempo decorrido desde ele: cada dab recebe
        // `base + elapsed` (um único avanço por dab, sem somar duas vezes). O
        // relógio persistente só é atualizado ao final do tick.
        let base_ms = self.airbrush_time_ms;
        let period_ms = f64::from(period) * 1000.0;
        let mut elapsed_ms = 0.0f64;
        while self.airbrush_accum >= period && emitted < AIRBRUSH_MAX_DABS_PER_EMIT {
            elapsed_ms += period_ms;
            let mut sample = last;
            sample.time_ms = base_ms + elapsed_ms;
            let input = self.metrics.register_dab(&sample);
            let dyn_ = dynamics(&self.params, &input, &mut self.metrics);
            let base =
                Self::resolve_color(&self.params, surface, sample.pos, &mut self.stroke_color);
            let dab_radius = (self.params.size * dyn_.size * 0.5).max(0.5);
            let base = Self::mix_dab_color(
                &self.params,
                &mut self.loaded,
                &mut self.loaded_dist,
                surface,
                sample.pos,
                dab_radius,
                base,
            );
            let f = eval_color_dynamics(&self.params.color_dynamics, &input, &self.metrics);
            let color = apply_color_dynamics(
                &self.params.color_dynamics,
                base,
                self.params.background,
                f,
                0.0,
            );
            // Masked Brush: advance the secondary tip to the airbrush dab
            // position before painting, so the buffer is in sync with the dab.
            if self.params.masked_brush.enabled {
                let master_size = if self.params.masked_brush.behavior
                    == crate::paintops::pixel::params::MaskingBehavior::CspPhotoshop
                {
                    self.mask_buffer.reset();
                    self.params.size * dyn_.size
                } else {
                    self.params.size
                };
                super::masked::rasterize_secondary_segment(
                    &self.params.masked_brush,
                    &self.params,
                    &mut self.mask_buffer,
                    &mut self.mask_state,
                    &sample,
                    master_size,
                );
            }
            let mask_ref = if self.params.masked_brush.enabled {
                Some(&self.mask_buffer)
            } else {
                None
            };
            let mut avg = self.average_opacity;
            let wash_active = matches!(
                super::dynamics::effective_painting_mode(&self.params),
                crate::paintops::PaintingMode::Wash
            );
            Self::dab_with_prev(
                &self.params,
                surface,
                sample.pos.0,
                sample.pos.1,
                &dyn_,
                color,
                color,
                0.0,
                0.0,
                (0.0, 0.0),
                (0.0, 0.0),
                0.0,
                &mut avg,
                mask_ref,
                self.mask_state.last_eff_opacity,
                if wash_active {
                    Some(&mut self.wash)
                } else {
                    None
                },
                self.texture_stroke_offset,
                Some(&mut self.mask_scratch),
                Some(&mut self.wash_covs),
                Some(&mut self.wash_out),
                Some(&mut self.masked_row_scratch),
                Some(&mut self.tex_row_scratch),
                Some(&mut self.tex_xs_scratch),
            );
            self.average_opacity = avg;
            let (min, max) = dab_bbox(&self.params, &dyn_, sample.pos, size);
            bmin[0] = bmin[0].min(min[0]);
            bmin[1] = bmin[1].min(min[1]);
            bmax[0] = bmax[0].max(max[0]);
            bmax[1] = bmax[1].max(max[1]);
            self.airbrush_accum -= period;
            emitted += 1;
        }
        if emitted == 0 {
            return none;
        }
        self.airbrush_time_ms = base_ms + elapsed_ms;
        // Shedding: se o teto foi atingido, zera o excedente para o próximo
        // frame não continuar o burst de um stall longo.
        if self.airbrush_accum >= period {
            self.airbrush_accum = 0.0;
        }
        (emitted, bmin, bmax)
    }
}

impl PaintOp for PixelBrush {
    fn id(&self) -> &'static str {
        FACTORY.id
    }

    fn reset_stroke(&mut self) {
        self.state.reset();
        self.average_opacity = 0.0;
        self.stroke_seed += 1;
        self.metrics = StrokeMetrics::new(self.stroke_seed);
        // Secondary tip: own deterministic metrics seeded per stroke (replay
        // reproduces identical secondary dabs, isolated from the primary).
        self.mask_state
            .reset_with_seed(self.stroke_seed ^ 0x9E37_79B9_7F4A_7C15);
        self.stroke_color = None;
        self.airbrush_accum = 0.0;
        self.airbrush_last = None;
        self.airbrush_time_ms = 0.0;
        self.last_dab_color = None;
        self.last_dab_pos = None;
        self.color_ema = [-1.0; 5];
        self.loaded = None;
        self.loaded_dist = 0.0;
        self.mask_buffer.reset();
        self.wash.reset();
        // Texture: draw the per-stroke random offset once (deterministic in the
        // stroke seed, so a replayed stroke reproduces the same grain).
        self.texture_stroke_offset = stroke_texture_offset(&self.params.texture, self.stroke_seed);
    }

    /// Continua o traço até `sample.pos`, posicionando dabs com o spacing
    /// configurado e avaliando as opções dinâmicas em cada dab (Krita:
    /// paintAt com KisPaintInformation por dab).
    fn line_to(&mut self, surface: &mut dyn Surface, sample: &PenSample) {
        let params = self.params.clone();
        // Krita: com Airbrush ligado + "Override Spacing" (ignoreSpacing), o
        // spacing por distância é desligado: o traço só carimba o dab inicial
        // do press e o resto sai do `airbrush_tick` (dabs por tempo). Sem isso
        // o traço se comportaria como um pincel normal por distância e o
        // Override não teria efeito. Para reaproveitar o caminho de dab/pintura
        // existente sem duplicar a lógica de cor/dinâmica, usamos um passo
        // efetivamente infinito: o 1º ponto (origem) pinta pelo ramo `last ==
        // None`, e nenhum outro dab por distância é disparado ao mover.
        let dist_spacing = distance_spacing_enabled(&params.airbrush);
        // Espaçamento inicial (só para o primeiro ponto): depois, cada dab
        // devolve o step recalculado com a pressão interpolada NAQUELE ponto
        // (Krita: effectiveSpacing é chamado em paintAt, por dab). Com o
        // spacing por distância desligado, um passo gigante faz só a origem
        // pintar e o movimento apenas avançar `state.last`.
        let (step_x, step_y) = if dist_spacing {
            let mut peek = self.metrics.clone();
            let input = peek.register_dab(sample);
            let dyn_ = dynamics(&params, &input, &mut peek);
            spacing_for(&params, &dyn_, &input, &peek)
        } else {
            (1.0e9, 1.0e9)
        };
        // Krita: KisPaintInformation::mix(t, pi1, pi2) — o ângulo do traço é
        // interpolado ao longo do segmento. Sem isso a rotação fica constante
        // por segmento e salta nas junções, serrilhando o bordo de um stamp
        // retangular.
        let seg_start = self.state.last().unwrap_or(sample.pos);
        let seg_dx = sample.pos.0 - seg_start.0;
        let seg_dy = sample.pos.1 - seg_start.1;
        let seg_len = seg_dx.hypot(seg_dy);
        let start_angle = self.metrics.last_angle();
        let end_angle = if seg_len > 1e-6 {
            f64::from(seg_dy).atan2(f64::from(seg_dx))
        } else {
            start_angle
        };
        let prev_sample = self.metrics.last_sample().unwrap_or(*sample);
        let metrics = &mut self.metrics;
        let stroke_color = &mut self.stroke_color;
        let average_opacity = &mut self.average_opacity;
        let last_dab_color = &mut self.last_dab_color;
        let last_dab_pos = &mut self.last_dab_pos;
        let last_dab_h = &mut self.last_dab_h;
        let color_ema = &mut self.color_ema;
        let loaded = &mut self.loaded;
        let loaded_dist = &mut self.loaded_dist;
        let mask_buffer = &mut self.mask_buffer;
        let mask_state = &mut self.mask_state;
        let mask_scratch = &mut self.mask_scratch;
        let wash_covs = &mut self.wash_covs;
        let wash_out = &mut self.wash_out;
        let masked_row_scratch = &mut self.masked_row_scratch;
        let tex_row_scratch = &mut self.tex_row_scratch;
        let tex_xs_scratch = &mut self.tex_xs_scratch;
        let wash = &mut self.wash;
        let wash_active = matches!(
            crate::paintops::pixel::dynamics::effective_painting_mode(&params),
            crate::paintops::PaintingMode::Wash
        );
        let fan_step = fan_corners_step(&params);
        let mut last_step = (step_x, step_y);
        // Masked Brush (Krita behavior): advance the secondary tip ONCE per
        // line_to up to `sample.pos`, mirroring
        // `KisMaskedFreehandStrokePainter::paintLine(pi1, pi2)` which drives the
        // mask painter with the stroke SEGMENT (independent of the primary dab
        // spacing). The masked compose then happens in the WashBuffer projection
        // (`updateProjection`), so the mask is advanced BEFORE the primary dabs
        // are projected. Diameter uses the size dynamics at the segment end.
        if params.masked_brush.enabled
            && params.masked_brush.behavior
                == crate::paintops::pixel::params::MaskingBehavior::Krita
        {
            if let Some(dirty) = super::masked::rasterize_secondary_segment(
                &params.masked_brush,
                &params,
                mask_buffer,
                mask_state,
                sample,
                params.size,
            ) {
                if wash_active {
                    wash.reproject_masked_rect(
                        surface,
                        dirty,
                        params.opacity,
                        params.composite_op,
                        &params.masked_brush,
                        mask_buffer,
                    );
                }
            }
        }
        self.state
            .line_to_aniso_dyn(step_x, step_y, sample.pos.0, sample.pos.1, |dx, dy| {
                let dab_sample = PenSample {
                    pos: (dx, dy),
                    ..*sample
                };
                let prev_pos = metrics.last_pos();
                let prev_angle = metrics.last_angle();
                let t = if seg_len > 1e-6 {
                    (f64::from(dx - seg_start.0).hypot(f64::from(dy - seg_start.1))
                        / f64::from(seg_len))
                    .clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let angle = if seg_len > 1e-6 {
                    Some(lerp_angle(start_angle, end_angle, t))
                } else {
                    None
                };
                // Krita: KisPaintInformation::mix interpola pressão e tilt ao longo
                // do segmento. Sem isso o tamanho (via Size/pressão) salta a cada
                // amostra e o bordo vira degraus com brushes grandes.
                let tf = t as f32;
                let prev = prev_sample;
                let mixed = PenSample {
                    pos: (dx, dy),
                    pressure: prev.pressure + (sample.pressure - prev.pressure) * tf,
                    tilt: (
                        prev.tilt.0 + (sample.tilt.0 - prev.tilt.0) * tf,
                        prev.tilt.1 + (sample.tilt.1 - prev.tilt.1) * tf,
                    ),
                    rotation: prev.rotation + (sample.rotation - prev.rotation) * tf,
                    tangential_pressure: prev.tangential_pressure
                        + (sample.tangential_pressure - prev.tangential_pressure) * tf,
                    perspective: prev.perspective + (sample.perspective - prev.perspective) * tf,
                    time_ms: prev.time_ms + (sample.time_ms - prev.time_ms) * f64::from(tf),
                    tip_type: sample.tip_type,
                };
                let input = metrics.register_dab_angled(&mixed, angle);
                // Krita: paintFan — a sharp turn sweeps the stamp instead of
                // jumping its angle: extra dabs along the segment, angle stepped.
                if let (Some(step_rad), Some(prev)) = (fan_step, prev_pos) {
                    let delta = shortest_angle(prev_angle, input.drawing_angle);
                    let n = (delta.abs() / step_rad).floor() as usize;
                    if n > 0 {
                        let sign = delta.signum();
                        for i in 1..=n {
                            let t = i as f32 / (n + 1) as f32;
                            let (x, y) = (prev.0 + (dx - prev.0) * t, prev.1 + (dy - prev.1) * t);
                            let angle = prev_angle + sign * step_rad * i as f64;
                            let s = PenSample {
                                pos: (x, y),
                                ..dab_sample
                            };
                            let fi = metrics.register_dab_angled(&s, Some(angle));
                            let fdyn = dynamics(&params, &fi, metrics);
                            let fbase = Self::resolve_color(&params, surface, (x, y), stroke_color);
                            let fr = (params.size * fdyn.size * 0.5).max(0.5);
                            let fbase = Self::mix_dab_color(
                                &params,
                                loaded,
                                loaded_dist,
                                surface,
                                (x, y),
                                fr,
                                fbase,
                            );
                            let ff = eval_color_dynamics(&params.color_dynamics, &fi, metrics);
                            let fphase = (fi.stroke_length as f32 * 0.02).fract();
                            let fcolor = apply_color_dynamics(
                                &params.color_dynamics,
                                fbase,
                                params.background,
                                ff,
                                fphase,
                            );
                            Self::dab_with(&params, surface, x, y, &fdyn, fcolor, average_opacity);
                            *last_dab_color = Some(fcolor);
                            *last_dab_pos = Some((x, y));
                            last_step = spacing_for(&params, &fdyn, &fi, metrics);
                        }
                    }
                }
                let dyn_ = dynamics(&params, &input, metrics);
                // Com o spacing por distância desligado, o callback mantém o passo
                // gigante: só a origem pintou (ramo `last == None`) e o movimento
                // não dispara mais dabs por distância (os dabs por tempo saem do
                // `airbrush_tick`).
                last_step = if dist_spacing {
                    spacing_for(&params, &dyn_, &input, metrics)
                } else {
                    (1.0e9, 1.0e9)
                };
                let base = Self::resolve_color(&params, surface, (dx, dy), stroke_color);
                // Mistura por dab com carga persistente: amostra ANTES de pintar
                // (o dab atual ainda não está no canvas), atualiza a carga e pinta
                // `loaded ⊕ cor pura` (reposição gradual). Fast path quando off.
                let dab_radius = (params.size * dyn_.size * 0.5).max(0.5);
                let base = Self::mix_dab_color(
                    &params,
                    loaded,
                    loaded_dist,
                    surface,
                    (dx, dy),
                    dab_radius,
                    base,
                );
                let f = eval_color_dynamics(&params.color_dynamics, &input, metrics);
                // Passa-baixa dos fatores de cor (média móvel) para remover o
                // degrau residual entre dabs em brush grande; só nas dinâmicas
                // ativas. A mesma constante (suavidade uniforme).
                let f = smooth_color_factors(color_ema, &params.color_dynamics, f);
                let stroke_phase = (input.stroke_length as f32 * 0.02).fract();
                // Hue é aplicado por PIXEL em `dab_with_prev` (contínuo por
                // posição); aqui a cor leva darken/mix/saturation/value (hue
                // neutro = rotação 0).
                let f_dab = ColorFactors { hue: 0.0, ..f };
                let h = f.hue;
                let color = apply_color_dynamics(
                    &params.color_dynamics,
                    base,
                    params.background,
                    f_dab,
                    stroke_phase,
                );
                // Cor contínua entre dabs (só com dinâmica de cor ativa).
                let (prev_color, seg_v, seg_l) = match (*last_dab_color, *last_dab_pos) {
                    (Some(pc), Some((lx, ly))) => {
                        let v = (dx - lx, dy - ly);
                        (pc, v, (v.0 * v.0 + v.1 * v.1).sqrt())
                    }
                    _ => (color, (0.0, 0.0), 0.0),
                };
                // Hue contínuo por pixel: interpola o VALOR da curva entre o dab
                // anterior e o atual ao longo do segmento (mesmo `t` de qualquer
                // dab que cubra o pixel → mesmo matiz na sobreposição).
                let h_prev = last_dab_h.unwrap_or(h);
                // Direção e comprimento do SEGMENTO inteiro (não do par de dabs),
                // para o t absoluto do Hue por pixel.
                let seg_dir = if seg_len > 1e-6 {
                    (seg_dx / seg_len, seg_dy / seg_len)
                } else {
                    (0.0, 0.0)
                };
                let _ = (seg_v, seg_l);
                // Masked Brush (Krita behavior): the secondary tip is advanced
                // ONCE per `line_to` to `sample.pos` AFTER the primary dabs are
                // painted (see below), mirroring KisMaskedFreehandStrokePainter::
                // paintLine(pi1, pi2), which drives the mask painter with the
                // stroke segment, not with each primary dab.
                // CSP/Photoshop dual brush acts per primary dab: start each dab
                // from a clean secondary buffer so old dabs' coverage doesn't
                // leak in (behavior unchanged).
                if params.masked_brush.enabled
                    && params.masked_brush.behavior
                        == crate::paintops::pixel::params::MaskingBehavior::CspPhotoshop
                {
                    mask_buffer.reset();
                    super::masked::rasterize_secondary_segment(
                        &params.masked_brush,
                        &params,
                        mask_buffer,
                        mask_state,
                        &mixed,
                        params.size * dyn_.size,
                    );
                }
                let mask_ref = if params.masked_brush.enabled {
                    Some(&*mask_buffer)
                } else {
                    None
                };
                Self::dab_with_prev(
                    &params,
                    surface,
                    dx,
                    dy,
                    &dyn_,
                    prev_color,
                    color,
                    h_prev,
                    h,
                    seg_start,
                    seg_dir,
                    seg_len,
                    average_opacity,
                    mask_ref,
                    mask_state.last_eff_opacity,
                    if wash_active { Some(&mut *wash) } else { None },
                    self.texture_stroke_offset,
                    Some(&mut *mask_scratch),
                    Some(&mut *wash_covs),
                    Some(&mut *wash_out),
                    Some(&mut *masked_row_scratch),
                    Some(&mut *tex_row_scratch),
                    Some(&mut *tex_xs_scratch),
                );
                *last_dab_color = Some(color);
                *last_dab_pos = Some((dx, dy));
                *last_dab_h = Some(h);
                last_step
            });
        // Guarda o cursor atual para o airbrush emitir no lugar. O relógio do
        // traço é re-sincronizado com o tempo real (nunca anda para trás).
        // O acumulador de tempo zera **só quando há movimento real E o spacing
        // por distância está ativo**: nesse caso o deslocamento já foi coberto
        // pelo spacing. Com "Override Spacing" (ou com o ponteiro parado) o
        // tempo NÃO zera — é ele que emite os dabs por tempo continuamente.
        if self.params.airbrush.enabled {
            let moved = self.airbrush_last.is_none_or(|prev| {
                let dx = sample.pos.0 - prev.pos.0;
                let dy = sample.pos.1 - prev.pos.1;
                dx * dx + dy * dy > 1e-6
            });
            self.airbrush_last = Some(*sample);
            self.airbrush_time_ms = self.airbrush_time_ms.max(sample.time_ms);
            if moved && dist_spacing {
                self.airbrush_accum = 0.0;
            }
        }
    }

    /// Avança o relógio do Airbrush e pinta os dabs por tempo (a UI chama isto
    /// por frame enquanto o traço com Airbrush está ativo). Delegado ao método
    /// inerente, que devolve a bbox do que foi pintado.
    fn airbrush_tick(
        &mut self,
        surface: &mut dyn Surface,
        dt_s: f32,
    ) -> Option<([usize; 2], [usize; 2])> {
        let (n, min, max) = PixelBrush::airbrush_tick(self, surface, dt_s);
        if n > 0 {
            Some((min, max))
        } else {
            None
        }
    }
}
