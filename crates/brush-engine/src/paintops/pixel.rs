//! Pixel Brush — port de plugins/paintops/defaultpaintops (KisBrushOp, Krita).
//!
//! Comportamento do Krita, sem extensões: carimba dabs da máscara ao longo do
//! traço com spacing × diâmetro. O traço acumula a **cobertura máxima** por
//! pixel (wash/clamp, ver `StrokeCoverage`) e aplica opacidade e flow uma vez
//! sobre ela: `a = base + (opacity − base)·coverage`, nunca em src-over.
//! Compor cada dab direto no layer saturava a rampa de AA/fade em 1.0 depois
//! de dezenas de dabs sobrepostos e endurecia o bordo. A cor é misturada por
//! dab. SEM smudge — isso é outro paint op (`paintops::colorsmudge`).
//!
//! Dinâmica (Krita: KisPressureSizeOption / KisFlowOpacityOption2): Size,
//! Opacity e Flow são `CurveOption`s — strength + sensores com curva,
//! avaliados por dab sobre os acumulados do traço (`StrokeMetrics`). Opção
//! desmarcada (`is_checked = false`) é noop, como o checkbox do brush editor
//! do Krita — exceto Flow, que é NotCheckable no Krita (sempre aplicada).
//! O alfa final do dab é máscara × opacity × flow (Krita: dabOpacity ×
//! dabFlow em KisBrushOp::paintAt).
//!
//! Geometria do dab (ADR-0002, item 3c — Krita: KisDabShape + espelho do
//! KisDabCacheUtils): Ratio (escala vertical), Softness (fade da máscara),
//! Rotation (ângulo do dab, `rotationLikeValue` — o sensor DrawingAngle
//! alinha a elipse ao traço) e Mirror (espelho do dab) também são
//! `CurveOption`s avaliados por dab; desmarcados são noop (ratio 1,
//! softness 1, rotação 0, sem espelho), como no Krita.
//!
//! General do brush editor: além da geometria, Spacing (multiplica o passo,
//! KisSpacingOption), Scatter (offset aleatório por dab, KisScatterOption +
//! AxisX/AxisY) e Sharpness (limiar do alfa da máscara, KisSharpnessOption).
//! Sharpness porta só o `applyThreshold`: `alignOutlinePixels` depende de
//! posicionamento subpixel do dab, que a grade inteira desta engine não tem.
//! Lightness Strength não é portado: o auto brush do Krita ignora
//! `lightnessStrength` (KisAutoBrush::mask, Q_UNUSED); a opção só atua em
//! brush tips com Lightness mode — item 4 do ADR-0002.

use crate::color::{mix_colors, ColorMixMode};
use crate::mask::{dab_grid_bounds, AutoBrushMask, BrushTip, DabGeometry};
use crate::paintops::{PaintOp, PaintOpFactory, StrokeState};
use crate::pen::PenSample;
use crate::sensors::{wrap_value, CurveOption, MirrorOption, SensorInput, StrokeMetrics};
use crate::surface::{Rgba, Surface};

/// Entrada desta engine no registry (ADR-0006).
pub const FACTORY: PaintOpFactory = PaintOpFactory {
    id: "defaultbrush",
    name: "Pixel Brush",
    create: || Box::new(PixelBrush::new(PixelBrushParams::default())),
};

/// Parâmetros do Pixel Brush (subset dos que o preset .kpp expõe para
/// `paintopid="defaultbrush"`). Crescer aqui = seguir o .kpp, não inventar.
#[derive(Clone, Debug, PartialEq)]
pub struct PixelBrushParams {
    pub size: f32,     // diâmetro em px (Krita: "Size")
    pub opacity: f32,  // 0..1 (Krita: "Opacity")
    pub spacing: f32,  // fração do diâmetro (Krita: "Spacing"; 0.25 = dab a cada ¼)
    pub color: Rgba,   // cor de foreground (vem do seletor, não do preset)
    /// Dinâmica do diâmetro (Krita: KisPressureSizeOption). Default: sensor
    /// Pressure com curva identidade — diâmetro ∝ pressão.
    pub size_option: CurveOption,
    /// Dinâmica da opacidade (Krita: KisOpacityOption). Default:
    /// presente mas desmarcada, como nos presets básicos do Krita.
    pub opacity_option: CurveOption,
    /// Dinâmica do flow (Krita: KisFlowOption — parte do
    /// KisFlowOpacityOption2). NotCheckable no Krita: sempre aplicada;
    /// `is_checked` é ignorado. Default: strength 1.0 sem sensores.
    pub flow_option: CurveOption,
    /// Dinâmica do espaçamento entre dabs (Krita: KisSpacingOption):
    /// multiplica o spacing base; desmarcada → 1.0.
    pub spacing_option: CurveOption,
    /// Dinâmica do ratio do dab — escala vertical (Krita: KisRatioOption;
    /// desmarcada → 1.0, círculo).
    pub ratio_option: CurveOption,
    /// Dinâmica do softness do fade da máscara (Krita: KisSoftnessOption,
    /// range 0.1..1; desmarcada → 1.0, fade normal).
    pub softness_option: CurveOption,
    /// Dinâmica da rotação do dab (Krita: KisRotationOption; desmarcada →
    /// ângulo 0). Com o sensor DrawingAngle ativo, a elipse alinha o eixo
    /// longo à direção do traço.
    pub rotation_option: CurveOption,
    /// Espelho do dab por sensor (Krita: KisMirrorOption).
    pub mirror_option: MirrorOption,
    /// Scatter (Krita: KisScatterOption + mixin Scatter/AxisX/AxisY):
    /// desloca cada dab por um offset aleatório proporcional ao diâmetro
    /// efetivo. Desmarcada ou sem eixos → sem deslocamento.
    pub scatter_option: CurveOption,
    pub scatter_x: bool,
    pub scatter_y: bool,
    /// Sharpness (Krita: KisSharpnessOption::applyThreshold): fora da faixa
    /// suave, o alfa da máscara vira 0/1. Desmarcada → máscara intacta.
    pub sharpness_option: CurveOption,
    /// Faixa suave preservada pelo Sharpness em % (Krita:
    /// "Sharpness/softness", 0..100).
    pub sharpness_softness: u8,
    /// Brush Tip: mask type, shape, spikes, randomness, density, antialias
    /// (Krita: KisAutoBrush/KisMaskGenerator; ADR-0002 item 4).
    pub tip: BrushTip,
    /// Extensão Crita (não existe no Krita, ADR-0005): a cada traço a cor
    /// do pincel "suja" com a cor já depositada no canvas, misturada como
    /// pigmento. `None` = comportamento fiel ao Krita.
    pub auto_mix: Option<AutoMix>,
    /// Pixels físicos por pixel lógico (pixels per point). O buffer do canvas
    /// é físico, mas o AA (`+1 px`) e o limiar de supersampling (`< 10 px`) do
    /// Krita são em px de documento; `dynamics` leva este fator ao
    /// `DabGeometry`. Preview lógico = 1.0.
    pub device_scale: f32,
}

/// Auto-mix da cor do pincel com o canvas (modelo ColorPlus, ADR-0005).
/// Amostra uma vez por traço, antes do primeiro dab: o traço inteiro usa a
/// cor misturada (bordas nítidas, sem arrasto de tinta — isso é colorsmudge).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoMix {
    /// Fração da cor do canvas no resultado (0..1).
    pub amount: f32,
    /// Raio de amostragem em px ao redor do primeiro dab.
    pub sample_radius: f32,
    pub mode: ColorMixMode,
}

impl Default for PixelBrushParams {
    fn default() -> Self {
        // Krita (KisCurveOptionData): opções checkable nascem desmarcadas,
        // strength = max do range
        let mut opacity_option = CurveOption::new("Opacity").with_pressure_default();
        opacity_option.is_checked = false;
        let mut ratio_option = CurveOption::new("Ratio");
        ratio_option.is_checked = false;
        let mut softness_option = CurveOption::new("Softness");
        softness_option.is_checked = false;
        softness_option.strength_min = 0.1;
        let mut rotation_option = CurveOption::new("Rotation");
        rotation_option.is_checked = false;
        let mut spacing_option = CurveOption::new("Spacing");
        spacing_option.is_checked = false;
        let mut scatter_option = CurveOption::new("Scatter");
        scatter_option.is_checked = false;
        // Krita: KisScatterOptionData — range 0..5, strength default = max
        scatter_option.strength = 5.0;
        scatter_option.strength_max = 5.0;
        let mut sharpness_option = CurveOption::new("Sharpness");
        sharpness_option.is_checked = false;
        PixelBrushParams {
            size: 24.0,
            opacity: 1.0,
            spacing: 0.15,
            color: Rgba::BLACK,
            size_option: CurveOption::new("Size").with_pressure_default(),
            opacity_option,
            flow_option: CurveOption::new("Flow"),
            spacing_option,
            ratio_option,
            softness_option,
            rotation_option,
            mirror_option: MirrorOption::new(),
            scatter_option,
            scatter_x: true,
            scatter_y: true,
            sharpness_option,
            sharpness_softness: 0,
            tip: BrushTip::default(),
            auto_mix: None,
            device_scale: 1.0,
        }
    }
}

pub struct PixelBrush {
    pub params: PixelBrushParams,
    state: StrokeState,
    metrics: StrokeMetrics,
    stroke_seed: u64,
    /// Cor efetiva do traço atual (auto-mix já aplicado), fixada no
    /// primeiro dab — `None` fora de um traço / antes da amostragem.
    stroke_color: Option<Rgba>,
    /// Cobertura máxima por pixel dentro do traço (wash/clamp).
    stroke: StrokeCoverage,
}

/// Valor da opção para este dab (Krita: KisCurveOption::computeSizeLikeValue
/// com strength). Opção desmarcada não escala nada (noop = 1.0).
fn option_scale(option: &CurveOption, input: &SensorInput, metrics: &StrokeMetrics) -> f32 {
    if option.is_checked {
        option.size_like_value(input, metrics, true) as f32
    } else {
        1.0
    }
}

/// Valor do flow para este dab (Krita: KisFlowOption.apply — NotCheckable,
/// sempre com strength, mesmo quando desmarcado).
fn flow_scale(option: &CurveOption, input: &SensorInput, metrics: &StrokeMetrics) -> f32 {
    option.size_like_value(input, metrics, true) as f32
}

/// `KisPaintOpUtils::calcAutoSpacing`: `coeff·(d<1 ? d : √d)`.
fn auto_spacing_coeff(d: f32, coeff: f32) -> f32 {
    coeff * if d < 1.0 { d } else { d.sqrt() }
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
fn effective_spacing_px(
    params: &PixelBrushParams,
    scale: f32,
    spacing_val: f32,
) -> (f32, f32) {
    let ds = params.device_scale.max(1.0);
    let width_doc = (params.size * scale) / ds;
    let (wx_doc, wy_doc) = if params.tip.spikes > 2 {
        (width_doc, width_doc)
    } else {
        (width_doc, width_doc * params.tip.ratio.clamp(0.0, 1.0))
    };
    let (base_x, base_y) = if params.tip.auto_spacing {
        // Krita: em auto spacing o valor da opção Spacing não se aplica
        // (`calcAutoSpacing` já devolve a distância em px de documento).
        (
            auto_spacing_coeff(wx_doc, params.tip.auto_spacing_coeff),
            auto_spacing_coeff(wy_doc, params.tip.auto_spacing_coeff),
        )
    } else {
        (wx_doc * params.spacing * spacing_val, wy_doc * params.spacing * spacing_val)
    };
    let min = 0.5 * ds;
    ((base_x * ds).max(min), (base_y * ds).max(min))
}

/// Ângulo do dab em radianos (Krita: KisRotationOption::apply com
/// canvasRotation = 0 e sem mirror de canvas — não existem no core:
/// normalizedBaseAngle = 0, absoluteAxesFlipped = false,
/// scalingPartCoeff = -1; resultado passa por `value = 1 − value` e
/// normalizeAngle(value·π)). Opção desmarcada → 0.
fn rotation_angle(option: &CurveOption, input: &SensorInput, metrics: &StrokeMetrics) -> f32 {
    if !option.is_checked {
        return 0.0;
    }
    let v = option.rotation_like_value(input, metrics, 0.0, false, -1.0, false);
    wrap_value((1.0 - v) * std::f64::consts::PI, 0.0, std::f64::consts::TAU) as f32
}

/// Offset aleatório do dab (Krita: KisScatterOption::apply). O Krita usa o
/// randomSource do KisPaintInformation; aqui, o RNG determinístico do
/// StrokeMetrics. Desmarcada ou sem eixos → (0, 0), sem consumir sorteios.
fn scatter_offset(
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
    let jitter = |metrics: &mut StrokeMetrics| {
        (2.0 * metrics.random_normalized() - 1.0) * diameter * amount
    };
    if params.scatter_x && params.scatter_y {
        let x = jitter(metrics);
        let y = jitter(metrics);
        (x as f32, y as f32)
    } else if params.scatter_x {
        let j = jitter(metrics);
        ((j * input.drawing_angle.cos()) as f32, (j * input.drawing_angle.sin()) as f32)
    } else {
        let j = jitter(metrics);
        ((-j * input.drawing_angle.sin()) as f32, (j * input.drawing_angle.cos()) as f32)
    }
}

/// Krita: KisSharpnessOption::applyThreshold — fora da faixa suave, o alfa
/// vira 0/1. `sharpness` é o valor já computado da opção (0..1).
fn apply_sharpness(alpha: f32, sharpness: Option<f32>, softness: u8) -> f32 {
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
struct DabDynamics {
    size: f32,
    opacity: f32,
    flow: f32,
    geometry: DabGeometry,
    scatter: (f32, f32),
    sharpness: Option<f32>,
    /// Seed per-dab para randomness/density do Brush Tip (0 = sem sorteio).
    tip_seed: u64,
}

/// Krita: KisPaintOpUtils::paintFan — step (radians) of the drawing-angle
/// sensor with fan corners on, if any option has one active.
fn fan_corners_step(params: &PixelBrushParams) -> Option<f64> {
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
        option.sensors.iter().find(|s| {
            s.is_active && s.id == crate::sensors::SensorId::DrawingAngle && s.fan_corners
        }).map(|s| f64::from(s.fan_corners_step.max(1)) * std::f64::consts::PI / 180.0)
    })
}

/// Interpolates two angles the short way (radians).
fn lerp_angle(a: f64, b: f64, t: f64) -> f64 {
    a + shortest_angle(a, b) * t
}

/// Shortest signed angular distance, in (-pi, pi].
fn shortest_angle(from: f64, to: f64) -> f64 {
    let d = (to - from).rem_euclid(std::f64::consts::TAU);
    if d > std::f64::consts::PI { d - std::f64::consts::TAU } else { d }
}

fn dynamics(params: &PixelBrushParams, input: &SensorInput, metrics: &mut StrokeMetrics) -> DabDynamics {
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
    let scatter = scatter_offset(params, input, metrics, radius, &geometry);
    let sharpness = if params.sharpness_option.is_checked {
        Some(params.sharpness_option.size_like_value(input, metrics, true) as f32)
    } else {
        None
    };
    let tip_seed = if params.tip.randomness > 0.0 || params.tip.density < 1.0 {
        (metrics.random_normalized() * u64::MAX as f64) as u64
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
    }
}

/// Cobertura por traço: a máscara máxima que cada pixel recebeu desde o
/// começo do traço. No modo wash/clamp do Krita, dabs sobrepostos não
/// acumulam o alfa (senão a rampa de AA/fade satura em 1.0 depois de dezenas
/// de dabs); o traço aplica a opacidade uma vez sobre a cobertura máxima.
///
/// A janela cresce com os dabs (não aloca o documento inteiro) e guarda o
/// alfa do layer no primeiro toque, para que a composição seja
/// `base + (opacity − base)·coverage` e não dependa de quantos dabs passaram
/// pelo mesmo pixel.
#[derive(Default)]
struct StrokeCoverage {
    origin: [i32; 2],
    width: usize,
    height: usize,
    /// Alfa do destino no primeiro dab deste traço, por pixel da janela.
    base_alpha: Vec<f32>,
    /// Cobertura máxima (0..1); -1 = pixel ainda não tocado neste traço.
    coverage: Vec<f32>,
}

impl StrokeCoverage {
    fn clear(&mut self) {
        *self = StrokeCoverage::default();
    }

    /// Expande a janela para conter `[x0, x1) × [y0, y1)` em pixels de device.
    /// Devolve `false` para região vazia.
    fn ensure(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        if self.width == 0 {
            self.origin = [x0, y0];
            self.width = (x1 - x0) as usize;
            self.height = (y1 - y0) as usize;
            self.base_alpha = vec![0.0; self.width * self.height];
            self.coverage = vec![-1.0; self.width * self.height];
            return true;
        }
        let mut nx0 = self.origin[0].min(x0);
        let mut ny0 = self.origin[1].min(y0);
        let mut nx1 = (self.origin[0] + self.width as i32).max(x1);
        let mut ny1 = (self.origin[1] + self.height as i32).max(y1);
        if nx0 == self.origin[0] && ny0 == self.origin[1]
            && nx1 == self.origin[0] + self.width as i32
            && ny1 == self.origin[1] + self.height as i32
        {
            return true;
        }
        // Cresce com margem geométrica para um traço longo não realocar a
        // janela a cada dab (cópia amortizada O(área do traço)).
        let margin = (self.width.max(self.height) / 2).max(32) as i32;
        nx0 -= margin;
        ny0 -= margin;
        nx1 += margin;
        ny1 += margin;
        let nw = (nx1 - nx0) as usize;
        let nh = (ny1 - ny0) as usize;
        let mut base = vec![0.0; nw * nh];
        let mut cov = vec![-1.0; nw * nh];
        // Copy the old window into the new one. Capture the OLD dimensions and
        // origin first: the loop below must index the source with the old
        // width, not the already-updated `self.width` (that mismatch copied
        // garbage/whitespace into the grown window and painted spurious
        // coverage where nothing had been painted — visible as a hard alpha
        // step at the seam after the coverage window grows).
        let (old_w, old_h, old_origin) = (self.width, self.height, self.origin);
        for y in 0..old_h {
            for x in 0..old_w {
                let sx = old_origin[0] + x as i32;
                let sy = old_origin[1] + y as i32;
                let di = (sy - ny0) as usize * nw + (sx - nx0) as usize;
                let si = y * old_w + x;
                base[di] = self.base_alpha[si];
                cov[di] = self.coverage[si];
            }
        }
        self.origin = [nx0, ny0];
        self.width = nw;
        self.height = nh;
        self.base_alpha = base;
        self.coverage = cov;
        true
    }

    fn index(&self, x: i32, y: i32) -> usize {
        (y - self.origin[1]) as usize * self.width + (x - self.origin[0]) as usize
    }
}

impl PixelBrush {
    pub fn new(params: PixelBrushParams) -> Self {
        PixelBrush {
            params,
            state: StrokeState::default(),
            metrics: StrokeMetrics::new(0),
            stroke_seed: 0,
            stroke_color: None,
            stroke: StrokeCoverage::default(),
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
        let color = match params.auto_mix {
            Some(am) if am.amount > 0.0 => match surface.sampled_color(pos.0, pos.1, am.sample_radius) {
                Some(canvas) => {
                    let mixed = mix_colors(
                        am.mode,
                        [params.color.r, params.color.g, params.color.b],
                        [canvas.r, canvas.g, canvas.b],
                        am.amount.clamp(0.0, 1.0),
                    );
                    Rgba { r: mixed[0], g: mixed[1], b: mixed[2], a: params.color.a }
                }
                // canvas vazio: a brush não suja (ADR-0005)
                None => params.color,
            },
            _ => params.color,
        };
        *cached = Some(color);
        color
    }

    /// Carimba um dab isolado em (x, y): atalho que avalia as opções
    /// dinâmicas com um StrokeMetrics descartável (sem histórico de traço).
    pub fn dab<S: ?Sized + Surface>(&self, surface: &mut S, x: f32, y: f32, pressure: f32) {
        let mut metrics = StrokeMetrics::new(1);
        let sample = PenSample { pressure, ..PenSample::mouse(x, y) };
        let input = metrics.register_dab(&sample);
        let dyn_ = dynamics(&self.params, &input, &mut metrics);
        let mut cached = None;
        let color = Self::resolve_color(&self.params, surface, (x, y), &mut cached);
        let mut coverage = StrokeCoverage::default();
        Self::dab_with(&self.params, surface, x, y, &dyn_, color, &mut coverage);
    }

    /// Carimba um dab em (x, y): mistura a cor do pincel com a máscara
    /// (gerada na geometria do dab) e acumula a cobertura do traço, aplicando
    /// opacidade × flow uma vez sobre ela, pixel a pixel.
    fn dab_with<S: ?Sized + Surface>(
        params: &PixelBrushParams,
        surface: &mut S,
        x: f32,
        y: f32,
        dyn_: &DabDynamics,
        color: Rgba,
        stroke: &mut StrokeCoverage,
    ) {
        let radius = (params.size * dyn_.size * 0.5).max(0.5);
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
        let subpixel = [pt_x - left_f, pt_y - top_f];
        // The mask grid shifts by `subpixel` (Krita maskWidth/maskHeight take
        // it), so the device origin moves by the floored subpixel to keep the
        // mask center on the dab center (kis_dab_cache_base.cpp: `x` is the
        // integral part of `cursor − hotSpot`).
        let left_f = left_f + subpixel[0].floor();
        let top_f = top_f + subpixel[1].floor();
        let subpixel = [subpixel[0].fract(), subpixel[1].fract()];
        let mask = AutoBrushMask::with_tip(
            radius,
            &dyn_.geometry,
            &params.tip,
            dyn_.tip_seed,
            subpixel,
        );
        let src = color;
        let left = left_f as i32;
        let top = top_f as i32;
        let cx0 = left.max(0);
        let cy0 = top.max(0);
        let cx1 = (left + mask.width as i32).min(surface.width() as i32);
        let cy1 = (top + mask.height as i32).min(surface.height() as i32);
        if !stroke.ensure(cx0, cy0, cx1, cy1) {
            return;
        }

        for my in 0..mask.height {
            for mx in 0..mask.width {
                let px = left + mx as i32;
                let py = top + my as i32;
                if px < 0 || py < 0 || px >= surface.width() as i32 || py >= surface.height() as i32 {
                    continue;
                }
                let msk = apply_sharpness(mask.at(mx, my), dyn_.sharpness, params.sharpness_softness);
                if msk * opacity * src.a <= f32::EPSILON {
                    continue;
                }
                let dst = surface.get(px as usize, py as usize);
                let i = stroke.index(px, py);
                if stroke.coverage[i] < 0.0 {
                    // Primeiro toque neste pixel: guarda o alfa do layer para
                    // que o traço inteiro componha a partir dele.
                    stroke.coverage[i] = 0.0;
                    stroke.base_alpha[i] = dst.a;
                }
                let flow = dyn_.flow.clamp(0.0, 1.0);
                let cov = &mut stroke.coverage[i];
                *cov = (*cov + (msk - *cov).max(0.0) * flow).clamp(0.0, 1.0);
                let base = stroke.base_alpha[i];
                // Wash/clamp: opacidade aplicada uma vez sobre a cobertura
                // máxima; nunca regride o alfa já pintado.
                let a = dst.a.max(base + (opacity - base) * *cov).clamp(0.0, 1.0);
                let src_alpha = (msk * opacity).clamp(0.0, 1.0);
                let (r, g, b) = if dst.a > f32::EPSILON {
                    (
                        dst.r + (src.r - dst.r) * src_alpha,
                        dst.g + (src.g - dst.g) * src_alpha,
                        dst.b + (src.b - dst.b) * src_alpha,
                    )
                } else {
                    (src.r, src.g, src.b)
                };
                surface.set_pixel(px as usize, py as usize, Rgba { r, g, b, a });
            }
        }
    }
}

impl PaintOp for PixelBrush {
    fn id(&self) -> &'static str {
        FACTORY.id
    }

    fn reset_stroke(&mut self) {
        self.state.reset();
        self.stroke.clear();
        self.stroke_seed += 1;
        self.metrics = StrokeMetrics::new(self.stroke_seed);
        self.stroke_color = None;
    }

    /// Continua o traço até `sample.pos`, posicionando dabs com o spacing
    /// configurado e avaliando as opções dinâmicas em cada dab (Krita:
    /// paintAt com KisPaintInformation por dab).
    fn line_to(&mut self, surface: &mut dyn Surface, sample: &PenSample) {
        let params = self.params.clone();
        // spacing acompanha o diâmetro corrente (Krita: spacing é fração do
        // diâmetro efetivo) — "espia" os sensores sem registrar o dab
        let (step_x, step_y) = {
            let mut peek = self.metrics.clone();
            let input = peek.register_dab(sample);
            let scale = option_scale(&params.size_option, &input, &peek);
            let spacing = option_scale(&params.spacing_option, &input, &peek);
            effective_spacing_px(&params, scale, spacing)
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
        let stroke = &mut self.stroke;
        let fan_step = fan_corners_step(&params);
        self.state.line_to_aniso(step_x, step_y, sample.pos.0, sample.pos.1, |dx, dy| {
            let dab_sample = PenSample { pos: (dx, dy), ..*sample };
            let prev_pos = metrics.last_pos();
            let prev_angle = metrics.last_angle();
            let t = if seg_len > 1e-6 {
                (f64::from(dx - seg_start.0).hypot(f64::from(dy - seg_start.1)) / f64::from(seg_len))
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
                        let s = PenSample { pos: (x, y), ..dab_sample };
                        let fi = metrics.register_dab_angled(&s, Some(angle));
                        let fdyn = dynamics(&params, &fi, metrics);
                        let fcolor = Self::resolve_color(&params, surface, (x, y), stroke_color);
                        Self::dab_with(&params, surface, x, y, &fdyn, fcolor, stroke);
                    }
                }
            }
            let dyn_ = dynamics(&params, &input, metrics);
            let color = Self::resolve_color(&params, surface, (dx, dy), stroke_color);
            Self::dab_with(&params, surface, dx, dy, &dyn_, color, stroke);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto(params: &mut PixelBrushParams, size: f32, ratio: f32, ds: f32) {
        params.size = size;
        params.device_scale = ds;
        params.tip.auto_spacing = true;
        params.tip.auto_spacing_coeff = 1.0;
        params.tip.spikes = 2;
        params.tip.ratio = ratio;
    }

    #[test]
    fn auto_spacing_is_per_axis_with_low_ratio() {
        let mut p = PixelBrushParams::default();
        auto(&mut p, 170.0, 0.19, 2.0);
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        // doc: largura 85, altura 85·0.19 = 16.15; √ → 9.22 / 4.02; ×ds=2.
        assert!((sx - 2.0 * 85.0f32.sqrt()).abs() < 1e-3, "sx={sx}");
        assert!((sy - 2.0 * 16.15f32.sqrt()).abs() < 1e-3, "sy={sy}");
        assert!(sy < sx, "eixo curto anda menos: {sx} vs {sy}");
    }

    #[test]
    fn auto_spacing_is_isotropic_for_a_square_tip() {
        let mut p = PixelBrushParams::default();
        auto(&mut p, 80.0, 1.0, 1.0);
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        assert!((sx - sy).abs() < 1e-5, "ratio 1 → espaçamento igual: {sx} vs {sy}");
        assert!((sx - 80.0f32.sqrt()).abs() < 1e-4);
    }

    #[test]
    fn auto_spacing_squares_the_metric_above_two_spikes() {
        let mut p = PixelBrushParams::default();
        auto(&mut p, 80.0, 0.2, 1.0);
        p.tip.spikes = 3;
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        // lieAboutDabShape: spikes > 2 usa a métrica quadrada (max axis).
        assert!((sx - sy).abs() < 1e-5, "spikes>2 quadrado: {sx} vs {sy}");
        assert!((sx - 80.0f32.sqrt()).abs() < 1e-4);
    }

    #[test]
    fn manual_spacing_uses_the_ratio_on_the_short_axis() {
        let mut p = PixelBrushParams::default();
        p.size = 100.0;
        p.device_scale = 1.0;
        p.tip.auto_spacing = false;
        p.tip.spikes = 2;
        p.tip.ratio = 0.25;
        p.spacing = 0.1;
        let (sx, sy) = effective_spacing_px(&p, 1.0, 1.0);
        assert!((sx - 10.0).abs() < 1e-4, "sx={sx}");
        assert!((sy - 2.5).abs() < 1e-4, "sy={sy}");
    }

    #[test]
    fn auto_spacing_ignores_the_spacing_option_value() {
        // Krita: com autoSpacingActive o valor da opção Spacing não multiplica.
        let mut p = PixelBrushParams::default();
        auto(&mut p, 64.0, 1.0, 1.0);
        assert_eq!(effective_spacing_px(&p, 1.0, 1.0), effective_spacing_px(&p, 1.0, 4.0));
    }

    // ---- A/B/C coverage: composição em espaçamento denso e realocação ----

    #[test]
    fn dense_spacing_does_not_overshoot_opacity_or_darken() {
        use crate::{Image, TipShape};
        // Red brush, opacity 1: a single dab vs a dense short stroke through the
        // same center. Alpha must stay a soft ramp (no >1), and every painted
        // pixel must keep the brush colour (no artificial darkening).
        let mut p = PixelBrushParams::default();
        p.size = 60.0;
        p.opacity = 1.0;
        p.spacing = 0.05;
        p.device_scale = 1.0;
        p.color = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 };
        p.tip.shape = TipShape::Circle;
        p.tip.auto_spacing = false;

        let mut one = Image::new(160, 160, Rgba::TRANSPARENT);
        PixelBrush::new(p.clone()).dab(&mut one, 80.0, 80.0, 1.0);

        let mut many = Image::new(160, 160, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        for i in 0..=80 {
            b.line_to(&mut many, &PenSample::mouse(80.0, 76.0 + i as f32 * 0.1));
        }

        let mut soft_edge = 0;
        for y in 0..160 {
            for x in 0..160 {
                let c = many.get(x, y);
                assert!(c.a <= 1.0 + 1e-5, "alfa não pode passar de 1 em ({x},{y})");
                if c.a > 0.02 {
                    // Colour stays the brush red — dense overlaps never darken it.
                    assert!((c.r - 1.0).abs() < 1e-3 && c.g.abs() < 1e-3, "cor contaminada em ({x},{y}): {c:?}");
                }
                if c.a > 0.05 && c.a < 0.95 {
                    soft_edge += 1;
                }
            }
        }
        assert!(soft_edge > 0, "a borda densa continua suave (há pixels de alfa parcial)");
        // The fully-covered centre is identical to a single dab (wash/clamp):
        // overlapping dabs do not build alpha past the target.
        assert!((many.get(80, 80).a - one.get(80, 80).a).abs() < 1e-4);
    }

    #[test]
    fn stroke_coverage_growth_preserves_the_window() {
        let mut cov = StrokeCoverage::default();
        assert!(cov.ensure(10, 10, 20, 20));
        // Simulate painted state on the old window.
        for i in 0..cov.coverage.len() {
            cov.coverage[i] = 0.25;
            cov.base_alpha[i] = 0.5;
        }
        let (old_origin, old_w, old_h) = (cov.origin, cov.width, cov.height);
        let old_cov = cov.coverage.clone();
        let old_base = cov.base_alpha.clone();
        // Force a large growth (adds a margin).
        assert!(cov.ensure(-50, -50, 200, 200));
        assert!(cov.width > old_w && cov.height > old_h, "a janela cresceu");
        // Every old cell keeps its base/coverage at its new index; the new
        // margin is untouched (-1 / 0). This is the invariant that prevents a
        // hard alpha step / light seam when the stroke window reallocates.
        for y in 0..old_h {
            for x in 0..old_w {
                let sx = old_origin[0] + x as i32;
                let sy = old_origin[1] + y as i32;
                let i = cov.index(sx, sy);
                let si = y * old_w + x;
                assert_eq!(cov.coverage[i], old_cov[si], "coverage preservada em ({sx},{sy})");
                assert_eq!(cov.base_alpha[i], old_base[si], "base preservada em ({sx},{sy})");
            }
        }
    }

}
