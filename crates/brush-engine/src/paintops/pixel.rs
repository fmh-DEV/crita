//! Pixel Brush — port de plugins/paintops/defaultpaintops (KisBrushOp, Krita).
//!
//! Comportamento do Krita, sem extensões: carimba dabs da máscara ao longo do
//! traço com spacing × diâmetro e compõe cada dab em "alpha darken" (o modo
//! Normal dos brushes do Krita, variante wash — ver `blend::alpha_darken`),
//! NÃO em src-over: o alfa converge para a opacidade do dab e o flow
//! controla a taxa de aproximação. SEM smudge — isso é outro paint op
//! (`paintops::colorsmudge`).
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

use crate::blend::alpha_darken;
use crate::mask::{AutoBrushMask, DabGeometry};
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
#[derive(Clone, Debug)]
pub struct PixelBrushParams {
    pub size: f32,     // diâmetro em px (Krita: "Size")
    pub hardness: f32, // 0..1 (Krita: "Hardness", da máscara auto brush)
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
        PixelBrushParams {
            size: 24.0,
            hardness: 0.8,
            opacity: 1.0,
            spacing: 0.15,
            color: Rgba::BLACK,
            size_option: CurveOption::new("Size").with_pressure_default(),
            opacity_option,
            flow_option: CurveOption::new("Flow"),
            ratio_option,
            softness_option,
            rotation_option,
            mirror_option: MirrorOption::new(),
        }
    }
}

pub struct PixelBrush {
    pub params: PixelBrushParams,
    state: StrokeState,
    metrics: StrokeMetrics,
    stroke_seed: u64,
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

/// Os valores dinâmicos de um dab (Krita: o conjunto que
/// KisBrushOp::paintAt avalia por dab — scale/ratio/rotation viram o
/// KisDabShape, softness vai para o KisAutoBrush, mirror espelha o dab).
struct DabDynamics {
    size: f32,
    opacity: f32,
    flow: f32,
    geometry: DabGeometry,
}

fn dynamics(params: &PixelBrushParams, input: &SensorInput, metrics: &StrokeMetrics) -> DabDynamics {
    let (mirror_h, mirror_v) = params.mirror_option.apply(input, metrics);
    DabDynamics {
        size: option_scale(&params.size_option, input, metrics),
        opacity: option_scale(&params.opacity_option, input, metrics),
        flow: flow_scale(&params.flow_option, input, metrics),
        geometry: DabGeometry {
            ratio: option_scale(&params.ratio_option, input, metrics),
            rotation: rotation_angle(&params.rotation_option, input, metrics),
            softness: option_scale(&params.softness_option, input, metrics),
            mirror_h,
            mirror_v,
        },
    }
}

impl PixelBrush {
    pub fn new(params: PixelBrushParams) -> Self {
        PixelBrush {
            params,
            state: StrokeState::default(),
            metrics: StrokeMetrics::new(0),
            stroke_seed: 0,
        }
    }

    /// Carimba um dab isolado em (x, y): atalho que avalia as opções
    /// dinâmicas com um StrokeMetrics descartável (sem histórico de traço).
    pub fn dab<S: ?Sized + Surface>(&self, surface: &mut S, x: f32, y: f32, pressure: f32) {
        let mut metrics = StrokeMetrics::new(1);
        let sample = PenSample { pressure, ..PenSample::mouse(x, y) };
        let input = metrics.register_dab(&sample);
        let dyn_ = dynamics(&self.params, &input, &metrics);
        Self::dab_with(&self.params, surface, x, y, &dyn_);
    }

    /// Carimba um dab em (x, y): alpha darken da cor do pincel com a máscara
    /// (gerada na geometria do dab) × opacidade e taxa flow, pixel a pixel.
    fn dab_with<S: ?Sized + Surface>(params: &PixelBrushParams, surface: &mut S, x: f32, y: f32, dyn_: &DabDynamics) {
        let radius = (params.size * dyn_.size * 0.5).max(0.5);
        let opacity = params.opacity * dyn_.opacity;
        let mask = AutoBrushMask::with_geometry(radius, params.hardness, &dyn_.geometry);
        let src = params.color;

        let left = (x - mask.extent_x) as i32;
        let top = (y - mask.extent_y) as i32;
        for my in 0..mask.height {
            for mx in 0..mask.width {
                let px = left + mx as i32;
                let py = top + my as i32;
                if px < 0 || py < 0 || px >= surface.width() as i32 || py >= surface.height() as i32 {
                    continue;
                }
                let msk = mask.at(mx, my);
                if msk * opacity * src.a <= f32::EPSILON {
                    continue;
                }
                let dst = surface.get(px as usize, py as usize);
                surface.set_pixel(px as usize, py as usize, alpha_darken(dst, src, msk, opacity, dyn_.flow));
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
        self.stroke_seed += 1;
        self.metrics = StrokeMetrics::new(self.stroke_seed);
    }

    /// Continua o traço até `sample.pos`, posicionando dabs com o spacing
    /// configurado e avaliando as opções dinâmicas em cada dab (Krita:
    /// paintAt com KisPaintInformation por dab).
    fn line_to(&mut self, surface: &mut dyn Surface, sample: &PenSample) {
        let params = self.params.clone();
        // spacing acompanha o diâmetro corrente (Krita: spacing é fração do
        // diâmetro efetivo) — "espia" os sensores sem registrar o dab
        let step = {
            let mut peek = self.metrics.clone();
            let input = peek.register_dab(sample);
            let scale = option_scale(&params.size_option, &input, &peek);
            (params.size * scale * params.spacing).max(1.0)
        };
        let metrics = &mut self.metrics;
        self.state.line_to(step, sample.pos.0, sample.pos.1, |dx, dy| {
            let dab_sample = PenSample { pos: (dx, dy), ..*sample };
            let input = metrics.register_dab(&dab_sample);
            let dyn_ = dynamics(&params, &input, metrics);
            Self::dab_with(&params, surface, dx, dy, &dyn_);
        });
    }
}
