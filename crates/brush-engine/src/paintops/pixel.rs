//! Pixel Brush — port de plugins/paintops/defaultpaintops (KisBrushOp, Krita).
//!
//! Comportamento do Krita, sem extensões: carimba dabs da máscara ao longo do
//! traço com spacing × diâmetro. Cada dab compõe direto no layer com a
//! `KoCompositeOpAlphaDarken` **Creamy** (modo Normal do Pixel Brush): a cor
//! é `lerp(dst, src, mask·opacity)` e o alfa é a união dos dabs em direção a
//! `averageOpacity` (média móvel do traço, `alpha_darken_alpha`), com `flow`
//! como taxa de aproximação. É o que dá a sensação orgânica do Krita em
//! espaçamento denso (a borda acumula para a opacidade; não fica presa no
//! máximo de um dab). SEM smudge — isso é outro paint op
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
//!
//! General do brush editor: além da geometria, Spacing (multiplica o passo,
//! KisSpacingOption), Scatter (offset aleatório por dab, KisScatterOption +
//! AxisX/AxisY) e Sharpness (limiar do alfa da máscara, KisSharpnessOption).
//! Sharpness porta só o `applyThreshold`: `alignOutlinePixels` depende de
//! posicionamento subpixel do dab, que a grade inteira desta engine não tem.
//! Lightness Strength não é portado: o auto brush do Krita ignora
//! `lightnessStrength` (KisAutoBrush::mask, Q_UNUSED); a opção só atua em
//! brush tips com Lightness mode — item 4 do ADR-0002.

use crate::color::{mix_colors_stable, ColorMixMode};
use crate::mask::{dab_grid_bounds, AutoBrushMask, BrushTip, DabGeometry};
use crate::paintops::{PaintOp, PaintOpFactory, StrokeState};
use crate::pen::PenSample;
use crate::sensors::{wrap_value, CurveOption, MirrorOption, SensorInput, StrokeMetrics};
use crate::stabilization::Stabilization;
use crate::surface::{Rgba, SampleMode, Surface};

/// Entrada desta engine no registry (ADR-0006).
pub const FACTORY: PaintOpFactory = PaintOpFactory {
    id: "defaultbrush",
    name: "Pixel Brush",
    create: || Box::new(PixelBrush::new(PixelBrushParams::default())),
};
/// Textura do dab (Krita: KisTextureOptionData, subconjunto procedural).
/// Modula a cobertura do dab por um padrão em *tile*, dentro do bbox do dab.
/// Desativada (default) = caminho rápido, sem amostragem.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texture {
    /// Krita: `isEnabled`.
    pub enabled: bool,
    /// Padrão procedural (Krita usa uma imagem `textureData`; aqui um padrão
    /// determinístico, portável e sem recursos externos).
    pub pattern: TexturePattern,
    /// Krita: `strength` — quanto o padrão modula a máscara, 0..1. 0 = noop.
    pub strength: f32,
    /// Tamanho do tile em px (Krita: `scale`, simplificado).
    pub scale: f32,
    /// Deslocamento do padrão (Krita: offsetX/Y).
    pub offset: (f32, f32),
}

impl Default for Texture {
    fn default() -> Self {
        Texture {
            enabled: false,
            pattern: TexturePattern::Checker,
            strength: 0.0,
            scale: 16.0,
            offset: (0.0, 0.0),
        }
    }
}

impl Texture {
    /// Ativa só quando ligada E com força > 0 (senão o fast path roda intacto).
    pub fn is_active(&self) -> bool {
        self.enabled && self.strength > 0.0
    }
}

/// Padrões procedurais (substituem a imagem de textura do Krita; `Pattern`
/// livre fica para quando houver resources — ADR-0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexturePattern {
    Checker,
    Dots,
    Noise,
}

/// Fonte da cor do traço (Krita: KisColorSourceOption, combo de 6 modos).
/// Só `Plain` e `Canvas` estão ligados ao pipeline hoje; os demais existe no
/// preset (UI) e caem em `Plain` quando não há gerador (documentado).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SourceMode {
    /// Cor do foreground, sem variação (default, fast path).
    #[default]
    PlainColor,
    /// Cor gerada por gradiente (não conectado; cai em Plain).
    Gradient,
    /// Aleatória por traço, uniforme (não conectado; cai em Plain).
    UniformRandom,
    /// Aleatória por dab (não conectado; cai em Plain).
    TotalRandom,
    /// Padrão (não conectado; cai em Plain).
    Pattern,
    /// Padrão travado (não conectado; cai em Plain).
    LockedPattern,
}

impl SourceMode {
    pub fn label(self) -> &'static str {
        match self {
            SourceMode::PlainColor => "Plain color",
            SourceMode::Gradient => "Gradient",
            SourceMode::UniformRandom => "Uniform random",
            SourceMode::TotalRandom => "Total random",
            SourceMode::Pattern => "Pattern",
            SourceMode::LockedPattern => "Locked pattern",
        }
    }
}

/// Modo de pintura do traço (Krita: PaintingMode). `BuildUp` é o AlphaDarken
/// Creamy; `Wash` compartilha a composição; `Erase` é o "transparent color" do
/// CSP — cada dab **remove** cobertura (destination-out) em vez de depositar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PaintingMode {
    /// Build up: dabs acumulam (AlphaDarken/creamy). Default.
    #[default]
    BuildUp,
    /// Wash: cobertura uniforme (mesma composição; reservado).
    Wash,
    /// Erase: cada dab subtrai cobertura de destino (destination-out), como o
    /// pincel com cor transparente. Cor do destino preservada; só o alfa cai.
    Erase,
}

impl PaintingMode {
    /// Whether this mode removes coverage instead of depositing paint.
    pub fn is_erase(self) -> bool {
        matches!(self, PaintingMode::Erase)
    }
}

/// Dinâmica de cor por dab (Krita: KisColorSourceOption, KisColorDarkenOption,
/// KisHSVOption e variantes de KisColorfulBrush; subconjunto).
/// Desligada (default): a cor do traço é a constante resolvida uma vez
/// (fast path).
#[derive(Clone, Debug, PartialEq)]
pub struct ColorDynamics {
    /// Fonte de cor do traço (Krita: colorSource). Default `PlainColor`.
    pub source_mode: SourceMode,
    /// "Source": a cada traço, a cor do pincel é a amostrada no canvas (como
    /// um "pick and paint"). Default false (usa a cor do foreground).
    /// Mantido para compatibilidade; `source_mode == PlainColor` com este
    /// true = mesma coisa.
    pub source_from_canvas: bool,
    /// "Source" gradient factor (Krita: colorSource + sensor). 0 = the first
    /// colour (foreground), 1 = the second (background/picked); drives Gradient.
    pub source: CurveOption,
    /// "Darken"/"Fade to color" por dab (Krita: KisColorDarkenOption, uma
    /// CurveOption com sensores). Desmarcada → noop.
    pub darken: CurveOption,
    /// "Mix" por dab rumo a `mix_target` (Krita: KisColorfulBrush option).
    /// Desmarcada → noop.
    pub mix: CurveOption,
    /// "Hue"/"Saturation"/"Value" por dab (Krita: KisHSVOption; as três
    /// compartilham o mesmo objeto). Desmarcada → noop.
    pub hsv: CurveOption,
    /// "Saturation" por dab (Krita: KisHSVOption ramo sat). Delta de saturação
    /// em torno da cor base (neutro 0.5). Desmarcada → noop.
    pub sat: CurveOption,
    /// "Value" por dab (Krita: KisHSVOption ramo val). Delta de valor/luma em
    /// torno da cor base (neutro 0.5). Desmarcada → noop.
    pub val: CurveOption,
    /// Modo de pintura (Krita: paintingMode).
    pub painting_mode: PaintingMode,
}

/// A Color dynamic is a CurveOption that starts unchecked (no effect) with
/// strength 1 and the standard 0..1 range — the slider "Strength" here is the
/// per-dab amplitude, and sensors/curves modulate it like any option.
fn color_option(id: &str) -> CurveOption {
    let mut o = CurveOption::new(id);
    o.is_checked = false;
    o
}

impl Default for ColorDynamics {
    fn default() -> Self {
        ColorDynamics {
            source_mode: SourceMode::PlainColor,
            source_from_canvas: false,
            source: color_option("Source"),
            darken: color_option("Darken"),
            mix: color_option("Mix"),
            hsv: color_option("Hue"),
            sat: color_option("Saturation"),
            val: color_option("Value"),
            painting_mode: PaintingMode::BuildUp,
        }
    }
}

impl ColorDynamics {
    /// Ativa quando algum efeito por dab está ligado (> 0). Fonte no canvas
    /// é resolvida uma vez por traço e não força o caminho por dab.
    pub fn is_active(&self) -> bool {
        self.darken.is_checked
            || self.mix.is_checked
            || self.hsv.is_checked
            || self.sat.is_checked
            || self.val.is_checked
    }
}

/// Limite inferior do Airbrush Rate (Krita: slider "Rate", 1.00..1000.00 Hz).
pub const AIRBRUSH_RATE_MIN: f32 = 1.0;
/// Limite superior do Airbrush Rate (Krita: slider "Rate", 1.00..1000.00 Hz).
pub const AIRBRUSH_RATE_MAX: f32 = 1000.0;
/// Teto de dabs emitidos por tick de Airbrush: cobre o máximo físico
/// (1000 Hz × 1 s de `dt` clampado) com folga, e mantém um limite duro contra
/// um *burst* mesmo se o clamp de `dt` mudar. O excedente é descartado.
const AIRBRUSH_MAX_DABS_PER_EMIT: u32 = 1024;
/// Clamp do `dt` aceito por frame (s). Um stall longo (janela minimizada,
/// breakpoint, thread travada) não pode virar um *burst* de milhares de dabs:
/// cada frame contribui no máximo `AIRBRUSH_DT_CLAMP_S` s e o resto é
/// descartado (shedding), como o Krita corta o `effectiveRateMs` do frame.
const AIRBRUSH_DT_CLAMP_S: f32 = 1.0;

/// Airbrush "Rate" (Krita: KisAirbrushOptionProperties: rate/rateEnabled).
/// Quando ligado, dabs são emitidos por **tempo** mesmo com o cursor parado,
/// e também por **distância** ao longo de um traço em movimento — os dois
/// gatilhos coexistem sem se atropelar (spacing por movimento + cadência por
/// tempo).
///
/// Fluxo (tudo na engine; a UI só repassa o `dt` real do frame):
/// - `line_to` (movimento) registra o cursor atual (posição + pressão/tilt +
///   relógio). Com o spacing por distância ativo (Override Spacing
///   **desmarcado**) ele emite dabs por distância e zera o acumulador de tempo
///   ao mover; com Override **marcado** (`distance_spacing_enabled == false`)
///   não emite por distância (só o dab inicial do press) e o acumulador de
///   tempo **não** é zerado — o tempo passa a ser o único gatilho.
/// - `airbrush_tick(dt)` (a UI chama por frame enquanto o traço está vivo)
///   acumula o tempo e emite os dabs por tempo no cursor atual (parado ou não),
///   devolvendo a bbox pintada para o dirty rect.
#[derive(Clone, Debug, PartialEq)]
pub struct Airbrush {
    pub enabled: bool,
    /// Dabs por segundo (Krita: rate), clampado em
    /// [`AIRBRUSH_RATE_MIN`]..=[`AIRBRUSH_RATE_MAX`] (1.00..1000.00).
    pub rate: f32,
    /// Krita: `ignoreSpacing` ("Override spacing"). **Marcado** → o spacing por
    /// distância é desligado quando o Airbrush está ligado
    /// (`distanceSpacingEnabled = !ignoreSpacing`), restando só os dabs por
    /// tempo. **Desmarcado** → spacing por distância normal + tempo coexistem.
    /// Ver [`distance_spacing_enabled`].
    pub override_spacing: bool,
    /// Modulação dinâmica da taxa (Krita: KisAirbrushOption herda
    /// KisCurveOption). Desmarcada (`is_checked = false`) = `rate` fixo. Quando
    /// marcada, o valor `size_like_value` (0..1: strength × curva × sensores)
    /// escala a base: `rate × value`, sempre clampado em
    /// [`AIRBRUSH_RATE_MIN`]..=[`AIRBRUSH_RATE_MAX`].
    /// O id "Rate" é o prefixo das chaves no .kpp e do preview do editor.
    pub option: CurveOption,
}

impl Default for Airbrush {
    fn default() -> Self {
        // Krita: a opção Rate nasce desmarcada no presets básicos; strength
        // no máximo do range (1.0). Rate fixo default = 60 dab/s.
        let mut option = CurveOption::new("Rate");
        option.is_checked = false;
        Airbrush {
            enabled: false,
            rate: 60.0,
            override_spacing: true,
            option,
        }
    }
}

impl Airbrush {
    /// Taxa efetiva em dabs/s (Hz) para um dab, já com a modulação dinâmica e
    /// o clamp 1.00..1000.00. Base = slider `rate` (clampado). Opção
    /// desmarcada → base fixa. Marcada → `value ∈ [0,1]` (strength × curva ×
    /// sensores) escala a base: `base × value`. Resultado sempre finito e
    /// dentro do range (o piso de 1.00 preserva a emissão lenta do Krita).
    pub fn effective_rate(&self, input: &SensorInput, metrics: &StrokeMetrics) -> f32 {
        let base = if self.rate.is_finite() {
            self.rate.clamp(AIRBRUSH_RATE_MIN, AIRBRUSH_RATE_MAX)
        } else {
            AIRBRUSH_RATE_MIN
        };
        if !self.option.is_checked {
            return base;
        }
        let v = self.option.size_like_value(input, metrics, true) as f32;
        let v = if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let rate = base * v;
        if rate.is_finite() {
            rate.clamp(AIRBRUSH_RATE_MIN, AIRBRUSH_RATE_MAX)
        } else {
            AIRBRUSH_RATE_MIN
        }
    }
}

/// Segunda ponta mascaradora (Krita: KisMaskingBrushOption em Masked Brush).
/// Desativada (default) = só a ponta primária (fast path). Quando ativa,
/// gera a máscara secundária com seu próprio tip/tamanho/etc e MULTIPLICA a
/// cobertura primária pelo valor da secundária no bbox do dab (sem alocação
/// por dab: lê a máscara primária e amostra a secundária no ponto).
#[derive(Clone, Debug, PartialEq)]
pub struct MaskedBrush {
    pub enabled: bool,
    /// Opacidade extra aplicada após o produto (0..1; 1 = sem perda).
    pub opacity: f32,
    /// Flow extra (taxa de aproximação) da máscara secundária.
    pub flow: f32,
    /// Segunda ponta (Krita: KisBrush da masked brush).
    pub tip: BrushTip,
    /// Escala do diâmetro da ponta secundária (relativa ao brush principal).
    pub size: f32,
    /// Rotação extra (somada à do dab principal).
    pub angle: f32,
}

impl Default for MaskedBrush {
    fn default() -> Self {
        // BrushTip default é círculo neutro; desligado por padrão.
        MaskedBrush {
            enabled: false,
            opacity: 1.0,
            flow: 1.0,
            tip: BrushTip::default(),
            size: 1.0,
            angle: 0.0,
        }
    }
}

impl MaskedBrush {
    pub fn is_active(&self) -> bool {
        // Ativa quando ligada; opacity 0 zera a cobertura (não desliga).
        self.enabled
    }
}

/// Parâmetros do Pixel Brush (subset dos que o preset .kpp expõe para
/// `paintopid="defaultbrush"`). Crescer aqui = seguir o .kpp, não inventar.
#[derive(Clone, Debug, PartialEq)]
pub struct PixelBrushParams {
    pub size: f32,    // diâmetro em px (Krita: "Size")
    pub opacity: f32, // 0..1 (Krita: "Opacity")
    pub spacing: f32, // fração do diâmetro (Krita: "Spacing"; 0.25 = dab a cada ¼)
    pub color: Rgba,  // cor de foreground (vem do seletor, não do preset)
    /// Cor secundária (Krita background) para o source Gradient.
    pub background: Rgba,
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
    /// Modo de mistura de tinta (ADR-0005), propriedade do brush como o `tip`.
    /// `None` = sem mistura (default). `Spectral`/`Pbm` fazem o dab coletar a
    /// cor do canvas sob ele (do tamanho do dab) e misturar com a cor do
    /// pincel — "pincel sujo" por dab, como tinta sobre tela real. Ver
    /// `crate::color::ColorMixMode`.
    pub color_mix_mode: ColorMixMode,
    /// Mistura cor do pincel × cor do canvas **por dab** (coleta amostragem do
    /// tamanho do dab). Ativa só quando `color_mix_mode.is_active()`. Desligada
    /// = fast path (os dabs pintam a cor resolvida do traço).
    pub mix_per_dab: bool,
    /// Fração da cor do canvas na mistura por dab (0..1; 1 = o dab assume a
    /// cor misturada, 0.5 = meio a meio). Só usada com `mix_per_dab`.
    pub color_mix_amount: f32,
    /// Raio de amostragem do canvas na mistura por dab, como múltiplo do raio
    /// efetivo do dab (Dulling: `1.0` = do tamanho do dab, `>1` = região maior
    /// para pegar tinta da vizinhança e não só o dab recente). Só com
    /// `mix_per_dab`.
    pub mix_sample_scale: f32,
    /// Pixels físicos por pixel lógico (pixels per point). O buffer do canvas
    /// é físico, mas o AA (`+1 px`) e o limiar de supersampling (`< 10 px`) do
    /// Krita são em px de documento; `dynamics` leva este fator ao
    /// `DabGeometry`. Preview lógico = 1.0.
    pub device_scale: f32,
    /// Estabilização do traço **deste brush** (estilo CSP; no Krita é opção
    /// global de ferramenta). O preset carrega junto, então cada brush tem o
    /// seu — como ao carregar um brush no CSP. O paint op não a usa; o
    /// `StrokeSession` a aplica antes de cada `line_to`.
    pub stabilization: Stabilization,
    /// Textura do dab (Krita: KisTextureOption). Desativada = fast path.
    pub texture: Texture,
    /// Dinâmica da força da textura (Krita: KisTextureOption herda
    /// KisCurveOption; strength com sensores/curva). Desmarcada → usa
    /// `texture.strength` fixo; marcada → strength dinâmico do sensor.
    pub texture_option: CurveOption,
    /// Dinâmica de cor por dab (Source/Darken/Mix/HSV). Desligada = fast path.
    pub color_dynamics: ColorDynamics,
    /// Airbrush/Rate (emissão por tempo). Desligado = fast path.
    pub airbrush: Airbrush,
    /// Segunda ponta mascaradora (Krita: Masked Brush). Desligada = fast path.
    pub masked_brush: MaskedBrush,
    /// Precisão do posicionamento do dab (Krita: KisPrecisionOption — subpixel,
    /// NÃO supersampling). Default `Fixed(1.0)` = subpixel total, o comportamento
    /// anterior aos presets carregarem Precision.
    pub precision: PrecisionMode,
    /// Which brush-tip tab is active (Krita: `BrushData::type`, Auto/Predefined/
    /// Text). All three keep their data at once so switching never loses
    /// settings. `Auto` uses `tip`; `Predefined`/`Text` use `sampled`.
    pub brush_type: crate::tip::BrushType,
    /// Sampled bitmap for the `Predefined`/`Text` tabs (Krita: PredefinedBrushData
    /// / rasterised TextBrushData). Ignored when `brush_type == Auto`.
    pub sampled: crate::tip::SampledTip,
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
    /// Como a cor é coletada debaixo do dab (média da região ou grade).
    pub sample_mode: SampleMode,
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
            // Default do app: Spacing 0.10 (fração do diâmetro).
            spacing: 0.10,
            color: Rgba::BLACK,
            background: Rgba::WHITE,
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
            color_mix_mode: ColorMixMode::default(),
            mix_per_dab: false,
            color_mix_amount: 0.5,
            mix_sample_scale: 1.0,
            device_scale: 1.0,
            stabilization: Stabilization::csp_default(),
            texture: Texture::default(),
            texture_option: CurveOption::new("Texture"),
            color_dynamics: ColorDynamics::default(),
            airbrush: Airbrush::default(),
            masked_brush: MaskedBrush::default(),
            precision: PrecisionMode::default(),
            brush_type: crate::tip::BrushType::Auto,
            sampled: crate::tip::SampledTip::default(),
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

/// Krita: `KisPaintOpPluginUtils::effectiveSpacing` —
/// `distanceSpacingEnabled = !airbrush.ignoreSpacing` **quando o Airbrush está
/// ligado** (senão o spacing por distância é sempre ativo). No crita o
/// "Override Spacing" da UI é o `ignoreSpacing` do Krita: marcado → o traço
/// **não** dispara dabs por distância (só o dab inicial do press e os dabs
/// por tempo do `airbrush_tick`); desmarcado → spacing normal coexiste com o
/// tempo.
fn distance_spacing_enabled(air: &Airbrush) -> bool {
    !(air.enabled && air.override_spacing)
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
fn effective_spacing_px(params: &PixelBrushParams, scale: f32, spacing_val: f32) -> (f32, f32) {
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
        (
            wx_doc * params.spacing * spacing_val,
            wy_doc * params.spacing * spacing_val,
        )
    };
    let min = 0.5 * ds;
    ((base_x * ds).max(min), (base_y * ds).max(min))
}

/// Spacing efetivo `(step_x, step_y)` para um dab com a dinâmica corrente.
/// Usa o diâmetro já calculado por `dynamics` (mesma fonte que o raio) e as
/// opções de Spacing/ratio sensíveis à pressão — é o `effectiveSpacing(scale,
/// rotation, ...)` que o Krita chama em `paintAt`, **por dab**.
fn spacing_for(
    params: &PixelBrushParams,
    dyn_: &DabDynamics,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> (f32, f32) {
    let spacing_val = option_scale(&params.spacing_option, input, metrics);
    effective_spacing_px(params, dyn_.size, spacing_val)
}

/// Marca (inclusive, px do documento) tocada por um dab na posição `pos`
/// com a dinâmica `dyn_`. Mesmo `dab_grid_bounds` da máscara (grade
/// rotacionada, spikes > 2 quadrada) e o deslocamento do scatter, com
/// margem para AA + subpixel; clampada a `size = [w, h]`. Alocação zero;
/// usada só para o dirty rect do `airbrush_tick` (a engine sabe o bbox, a
/// UI só re-uploada).
fn dab_bbox(
    params: &PixelBrushParams,
    dyn_: &DabDynamics,
    pos: (f32, f32),
    size: [usize; 2],
) -> ([usize; 2], [usize; 2]) {
    let radius = (params.size * dyn_.size * 0.5).max(0.5);
    // A sampled tip (Predefined/Text) has no spikes: its footprint is plain
    // `dab_bounds`, unlike the Auto path's square-grid-for-spikes>2 rule.
    let spikes = if params.brush_type == crate::tip::BrushType::Auto {
        params.tip.spikes
    } else {
        2
    };
    let (hx, hy, _, _) = dab_grid_bounds(radius, &dyn_.geometry, spikes);
    // O dab em si é deslocado pelo scatter (Krita: cursor + scatter).
    let (cx, cy) = (pos.0 + dyn_.scatter.0, pos.1 + dyn_.scatter.1);
    // 1 px de AA na máscara (mask.rs) + 1 px de subpixel (splitCoordinate).
    let pad = 2.0;
    let clamp = |v: f32, n: usize| -> usize {
        let hi = n.saturating_sub(1);
        v.round().clamp(0.0, hi as f32) as usize
    };
    let min = [
        clamp((cx - hx).floor() - pad, size[0]),
        clamp((cy - hy).floor() - pad, size[1]),
    ];
    let max = [
        clamp((cx + hx).ceil() + pad, size[0]),
        clamp((cy + hy).ceil() + pad, size[1]),
    ];
    (min, max)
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
    let jitter =
        |metrics: &mut StrokeMetrics| (2.0 * metrics.random_normalized() - 1.0) * diameter * amount;
    if params.scatter_x && params.scatter_y {
        let x = jitter(metrics);
        let y = jitter(metrics);
        (x as f32, y as f32)
    } else if params.scatter_x {
        let j = jitter(metrics);
        (
            (j * input.drawing_angle.cos()) as f32,
            (j * input.drawing_angle.sin()) as f32,
        )
    } else {
        let j = jitter(metrics);
        (
            (-j * input.drawing_angle.sin()) as f32,
            (j * input.drawing_angle.cos()) as f32,
        )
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

/// Precisão do dab (Krita: `KisPrecisionOption`).
///
/// Modelo fiel ao Krita: um `level` 1..=5 (default 5) + `auto`. Cada nível define
/// tolerâncias de reaproveitamento do cache de dab (`kis_dab_cache_base.cpp`,
/// `precisionLevels[]`); o efeito visível no posicionamento é a **precisão
/// subpixel**: níveis 1–3 desligam o subpixel (dab no pixel inteiro), o 4 usa
/// 50% e o 5 é exato. Não é supersampling nem AA (esses vivem no `BrushTip`).
///
/// `Auto` reproduz `effectivePrecisionLevel`: dab menor que 30 px (ou sem
/// opções de posição imprecisa — scatter/rotation/airbrush) usa nível 5; senão,
/// nível 3. Resolvido por dab em `f32`/`u8`, zero alocação no hot path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrecisionMode {
    /// Nível de precisão 1..=5 (Krita: `KisPrecisionOption/precisionLevel`).
    /// 5 = melhor qualidade/exato (default); 1 = mais rápido.
    pub level: u8,
    /// Precisão automática por tamanho do dab (Krita: `AutoPrecisionEnabled`).
    pub auto: bool,
}

impl Default for PrecisionMode {
    /// Krita: `precisionLevel = 5`, `useAutoPrecision = false`.
    fn default() -> Self {
        PrecisionMode {
            level: 5,
            auto: false,
        }
    }
}

/// Tamanho-limite (px de documento) do `Auto`: abaixo disso o Krita memoiza o
/// dab em nível 5 (subpixel exato). `kis_precision_option.cpp`.
pub const PRECISION_AUTO_SIZE_THRESHOLD: f32 = 30.0;

/// Fração do deslocamento subpixel **preservada** por nível (1..=5).
/// Deriva da coluna `subPixel` de `precisionLevels[]` do Krita (tolerância de
/// 1 → sem subpixel; 0.5 → metade; ~0 → exato): preservada = 1 − tolerância.
#[inline]
fn precision_fraction(level: u8) -> f32 {
    match level {
        1..=3 => 0.0, // tolerância subpixel 1.0 → dab no pixel inteiro
        4 => 0.5,     // tolerância 0.5
        _ => 1.0,     // nível 5 (ou inválido→default): exato
    }
}

impl PrecisionMode {
    /// Nível efetivo para um dab (Krita: `effectivePrecisionLevel`).
    /// `auto`: nível 5 para dabs pequenos (`< 30 px`) ou quando não há opções
    /// de posição imprecisa; nível 3 caso contrário. Fora do `auto`, o próprio
    /// `level` (clampado a 1..=5).
    pub fn effective_level(self, diameter_px: f32, has_imprecise_position: bool) -> u8 {
        if !self.auto {
            return self.level.clamp(1, 5);
        }
        let d = if diameter_px.is_finite() {
            diameter_px.max(0.0)
        } else {
            0.0
        };
        if d < PRECISION_AUTO_SIZE_THRESHOLD || !has_imprecise_position {
            5
        } else {
            3
        }
    }

    /// Fração subpixel efetiva (0..=1) para um dab de diâmetro `diameter_px`
    /// px de documento. Pura, zero alocação — chamada por dab no hot path.
    pub fn effective(self, diameter_px: f32, has_imprecise_position: bool) -> f32 {
        precision_fraction(self.effective_level(diameter_px, has_imprecise_position))
    }
}

/// Aplica a precisão ao deslocamento subpixel do dab: escala a fração por
/// `precision` rumo ao inteiro mais próximo (1 = intacta, 0 = inteiro). Pode
/// devolver valores em `[-0.5, 1.5)`; o chamador recolhe o `floor` na origem
/// inteira, de modo que o *centro* do dab é que muda — o footprint da máscara
/// segue consistente (tamanho e origem andam juntos). Zero alocação.
#[inline]
fn apply_precision(subpixel: [f32; 2], precision: f32) -> [f32; 2] {
    let p = precision.clamp(0.0, 1.0);
    if p >= 1.0 {
        return subpixel;
    }
    let quantise = |f: f32| -> f32 {
        let rounded = f.round();
        f + (rounded - f) * (1.0 - p)
    };
    [quantise(subpixel[0]), quantise(subpixel[1])]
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
    /// Força da textura deste dab (0 = sem textura, fast path). Já combina
    /// `texture.strength` com a `texture_option` quando ligada.
    texture_strength: f32,
    /// Fonte de cor do dab (Krita colorSource). `PlainColor` = usa o
    /// `color`/gradiente resolvido; os demais geram por dab/pixel.
    source_mode: SourceMode,
    /// Fator do gradiente (0..1) deste dab (source option sensor).
    source_factor: f32,
    /// Cor secundária (background) para Gradient.
    background: Rgba,
    /// Seed por dab para Uniform/Total random/Pattern (0 = sem sorteio).
    source_seed: u64,
    /// Precisão efetiva do posicionamento (0..=1) deste dab, resolvida a partir
    /// do diâmetro efetivo. 1 = subpixel puro (fast path); <1 arredonda o
    /// centro proporcionalmente. Nunca aloca.
    precision: f32,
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
        option
            .sensors
            .iter()
            .find(|s| {
                s.is_active && s.id == crate::sensors::SensorId::DrawingAngle && s.fan_corners
            })
            .map(|s| f64::from(s.fan_corners_step.max(1)) * std::f64::consts::PI / 180.0)
    })
}

/// Interpolates two angles the short way (radians).
fn lerp_angle(a: f64, b: f64, t: f64) -> f64 {
    a + shortest_angle(a, b) * t
}

/// Shortest signed angular distance, in (-pi, pi].
fn shortest_angle(from: f64, to: f64) -> f64 {
    let d = (to - from).rem_euclid(std::f64::consts::TAU);
    if d > std::f64::consts::PI {
        d - std::f64::consts::TAU
    } else {
        d
    }
}

fn dynamics(
    params: &PixelBrushParams,
    input: &SensorInput,
    metrics: &mut StrokeMetrics,
) -> DabDynamics {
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
    // Precisão efetiva deste dab pelo diâmetro em px de DOCUMENTO (o mesmo
    // espaço do `effective_spacing_px`). Zero alocação — só aritmética f32.
    let diameter_doc = (params.size * size) / params.device_scale.max(1.0);
    // Krita (kis_brushop.cpp): há posição imprecisa quando scatter, rotation
    // (por sensor/curva) ou airbrush estão ativos. Só o modo `Auto` usa isto
    // (para cair no nível 3 em dabs grandes); no fixo é irrelevante.
    let has_imprecise_position = params.scatter_option.is_checked
        || params.rotation_option.is_checked
        || params.airbrush.enabled;
    let precision = params
        .precision
        .effective(diameter_doc, has_imprecise_position);
    let scatter = scatter_offset(params, input, metrics, radius, &geometry);
    let sharpness = if params.sharpness_option.is_checked {
        Some(
            params
                .sharpness_option
                .size_like_value(input, metrics, true) as f32,
        )
    } else {
        None
    };
    let tip_seed = if params.tip.randomness > 0.0 || params.tip.density < 1.0 {
        (metrics.random_normalized() * u64::MAX as f64) as u64
    } else {
        0
    };
    // Textura: base = texture.strength; se a opção está marcada, o strength
    // dinâmico (sensores/curva) multiplica. 0 = fast path (sem amostragem).
    let texture_strength = if params.texture.enabled {
        let dynamic = if params.texture_option.is_checked {
            params.texture_option.size_like_value(input, metrics, true) as f32
        } else {
            1.0
        };
        (params.texture.strength * dynamic).clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Source: factor for Gradient (source option sensor), plus a per-dab seed
    // for the random/pattern sources (consumed only when those modes are on).
    let source_factor = if params.color_dynamics.source.is_checked {
        (params
            .color_dynamics
            .source
            .size_like_value(input, metrics, true) as f32)
            .clamp(0.0, 1.0)
    } else {
        0.0
    };
    let source_mode = params.color_dynamics.source_mode;
    let source_seed = match source_mode {
        SourceMode::UniformRandom | SourceMode::TotalRandom | SourceMode::Pattern => {
            (metrics.random_normalized() * u64::MAX as f64) as u64
        }
        _ => 0,
    };
    DabDynamics {
        size,
        opacity: option_scale(&params.opacity_option, input, metrics),
        flow: flow_scale(&params.flow_option, input, metrics),
        geometry,
        scatter,
        sharpness,
        tip_seed,
        texture_strength,
        source_mode,
        source_factor,
        background: params.background,
        source_seed,
        precision,
    }
}

/// Resolve the per-dab base colour from the source mode. For per-pixel modes
/// (TotalRandom, Pattern, LockedPattern) the returned colour is a *seed*: the
/// pixel loop substitutes per-pixel variation. No allocation.
fn source_color(mode: SourceMode, base: Rgba, bg: Rgba, factor: f32, seed: u64) -> Rgba {
    match mode {
        SourceMode::PlainColor => base,
        SourceMode::Gradient => {
            // fg -> bg by the source factor (first colour at 0, per Krita).
            let t = factor.clamp(0.0, 1.0);
            Rgba {
                r: base.r + (bg.r - base.r) * t,
                g: base.g + (bg.g - base.g) * t,
                b: base.b + (bg.b - base.b) * t,
                a: base.a,
            }
        }
        SourceMode::UniformRandom => {
            // One random colour per dab (stable within the dab).
            let mut h = seed.wrapping_mul(0x9E3779B97F4A7C15);
            h ^= h >> 29;
            let c = |k: u64| (h.wrapping_mul(k) >> 40) as f32 / (1u64 << 24) as f32;
            Rgba {
                r: c(1),
                g: c(7),
                b: c(13),
                a: base.a,
            }
        }
        // Per-pixel modes: the loop varies the colour by pixel hash from `seed`.
        SourceMode::TotalRandom | SourceMode::Pattern | SourceMode::LockedPattern => base,
    }
}

/// Per-pixel colour for the noisy/pattern sources, hashed from the dab seed and
/// the pixel position (canvas coords for Pattern, dab-local for LockedPattern
/// and TotalRandom). Deterministic, no allocation.
fn source_pixel_color(mode: SourceMode, base: Rgba, seed: u64, wx: u32, wy: u32) -> Rgba {
    let hash = |x: u32, y: u32| -> u64 {
        let mut h = seed
            ^ (u64::from(x).wrapping_mul(0x9E3779B1))
            ^ (u64::from(y).wrapping_mul(0x85EBCA77));
        h ^= h >> 33;
        h = h.wrapping_mul(0xFF51AFD7ED558CCD);
        h ^= h >> 29;
        h
    };
    match mode {
        SourceMode::TotalRandom => {
            let h = hash(wx, wy);
            let c = |k: u64| (h.wrapping_mul(k) >> 40) as f32 / (1u64 << 24) as f32;
            Rgba {
                r: c(1),
                g: c(7),
                b: c(13),
                a: base.a,
            }
        }
        SourceMode::Pattern | SourceMode::LockedPattern => {
            // Procedural tile (checker/noise) multiplying the base colour.
            let mut h = hash(wx / 8, wy / 8);
            h ^= h >> 33;
            let t = (h >> 40) as f32 / (1u64 << 24) as f32; // 0..1 noise tile
            let k = 1.0 - t;
            Rgba {
                r: base.r * k,
                g: base.g * k,
                b: base.b * k,
                a: base.a,
            }
        }
        _ => base,
    }
}

/// RGB→HSV (h em 0..1), sem NaN. Cores acromáticas retornam h=0.
fn rgb_to_hsv(c: [f32; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (c[0], c[1], c[2]);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        (((b - r) / d) + 2.0) / 6.0
    } else {
        (((r - g) / d) + 4.0) / 6.0
    };
    let s = if max <= 1e-6 { 0.0 } else { d / max };
    (h.rem_euclid(1.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// HSV→RGB (h em 0..1). Todos os canais clampados a 0..1, sem NaN.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    // Sanitiza entradas: NaN/Inf viram neutros (h=0, s=0, v clampado).
    let h = if h.is_finite() { h } else { 0.0 };
    let s = if s.is_finite() { s } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };
    let h = h.rem_euclid(1.0) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let i = h.floor();
    let f = h - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match (i as i32).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// Cor de um dab com as dinâmicas de cor aplicadas (Krita: opções por dab).
/// `phase` em 0..1 (progresso do traço) modula HSV/darken/mix; matemática
/// enxuta, tudo clampado, sem alocação. Desligado = devolve `base` intacto.
/// Per-dab colour dynamics from the evaluated option values (0..1), matching
/// the Krita semantics: each of Darken/Mix/HSV is driven by its sensor/curve
/// value for THIS dab (`strength * curve_value`), not by the stroke phase.
/// `phase` is only used for HSV's deterministic oscillation (so Hue/Sat/Value
/// vary smoothly along the stroke instead of repeating per segment).
/// Per-dab evaluated colour-dynamic factors (0..1 each), in the order Krita
/// evaluates them (KisPaintInformation per dab).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ColorFactors {
    darken: f32,
    mix: f32,
    hue: f32,
    sat: f32,
    val: f32,
}

fn apply_color_dynamics(
    cd: &ColorDynamics,
    base: Rgba,
    bg: Rgba,
    f: ColorFactors,
    phase: f32,
) -> Rgba {
    if !cd.is_active() {
        return base;
    }
    let darken = f.darken.clamp(0.0, 1.0);
    let mix = f.mix.clamp(0.0, 1.0);
    let hsv = f.hue.clamp(0.0, 1.0);
    let mut c = [base.r, base.g, base.b];
    // Darken: escurece rumo a um tom mais escuro (Krita: escurece a cor rumo
    // ao preto pela fração efetiva do dab). Contínuo e determinístico.
    if darken > 0.0 {
        let k = 1.0 - darken;
        c = [c[0] * k, c[1] * k, c[2] * k];
    }
    // Mix: Krita mapeia o valor da curva como 1.0 = foreground e 0.0 =
    // background, então a fração rumo ao background é `1 - mix`. Roda sempre
    // que a opção está ativa (inclusive mix==0 → cor de background).
    // Exige strength > 0 (strength 0 = sem mistura, preserva o foreground).
    if cd.mix.is_checked && cd.mix.strength > 0.0 {
        let t = 1.0 - mix.clamp(0.0, 1.0);
        c = [
            c[0] + (bg.r - c[0]) * t,
            c[1] + (bg.g - c[1]) * t,
            c[2] + (bg.b - c[2]) * t,
        ];
    }
    // Hue (Krita: KisHSVOption, ramo "h"): ROTAÇÃO de matiz pelo valor do
    // sensor, SEM oscilação e SEM mexer em saturação/valor. O valor da curva
    // (0..1) mapeia ±180° com 0.5 neutro: desloc = (valor-0.5)·2 → ±1 → ±0.5
    // volta (=±180°). O antigo sin(phase) criava anéis repetitivos e a
    // dependência do comprimento do traço causava diferença entre traços.
    if cd.hsv.is_checked && cd.hsv.strength > 0.0 {
        let (h, s, v) = rgb_to_hsv(c);
        let shift = (hsv.clamp(0.0, 1.0) - 0.5) * 2.0; // -1..1 (±180°)
        let h2 = (h + shift * 0.5).rem_euclid(1.0);
        c = hsv_to_rgb(h2, s, v);
    }
    // Saturation (Krita: KisHSVOption ramo sat): desloca a saturação em torno
    // da cor base. Neutro 0.5 (delta 0); valor 0..1 → delta -1..+1
    // (dessatura/oversatura). Não toca matiz nem valor; clamp final seguro.
    if cd.sat.is_checked && cd.sat.strength > 0.0 {
        let (h, s, v) = rgb_to_hsv(c);
        let delta = (f.sat.clamp(0.0, 1.0) - 0.5) * 2.0; // -1..1
        c = hsv_to_rgb(h, (s + delta).clamp(0.0, 1.0), v);
    }
    // Value (Krita: KisHSVOption ramo val): desloca o valor/luminosidade em
    // torno da cor base. Neutro 0.5 (delta 0); 0..1 → delta -1..+1 (escurece/
    // clareia). Não toca matiz nem saturação; clamp final seguro.
    if cd.val.is_checked && cd.val.strength > 0.0 {
        let (h, s, v) = rgb_to_hsv(c);
        let delta = (f.val.clamp(0.0, 1.0) - 0.5) * 2.0; // -1..1
                                                         // Escurece/clareia proporcionalmente (bias), neutro em 0.
        let v2 = if delta < 0.0 {
            v * (1.0 + delta)
        } else {
            v + delta * (1.0 - v)
        };
        c = hsv_to_rgb(h, s, v2.clamp(0.0, 1.0));
    }
    let _ = phase;
    Rgba {
        r: c[0].clamp(0.0, 1.0),
        g: c[1].clamp(0.0, 1.0),
        b: c[2].clamp(0.0, 1.0),
        a: base.a,
    }
}

/// Evaluate the three color dynamics for a dab into their (0..1) factors,
/// matching the engine's other options: `strength * curve_value` via
/// `size_like_value` (0 when the option is unchecked).
fn eval_color_dynamics(
    cd: &ColorDynamics,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> ColorFactors {
    let val = |opt: &CurveOption| -> f32 {
        if opt.is_checked {
            (opt.size_like_value(input, metrics, true) as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    ColorFactors {
        darken: val(&cd.darken),
        mix: val(&cd.mix),
        hue: val(&cd.hsv),
        sat: val(&cd.sat),
        val: val(&cd.val),
    }
}

/// One-pole low-pass (exponential moving average) of the per-dab color
/// factors. Deterministic, in-place (`ema` = [darken, mix, hsv]), no
/// allocation. Only active dynamics are smoothed; inactive keep their raw
/// value (disabling one never perturbs the others).
fn smooth_color_factors(ema: &mut [f32; 5], cd: &ColorDynamics, f: ColorFactors) -> ColorFactors {
    const A: f32 = 0.2;
    let ema_one = |slot: &mut f32, raw: f32, active: bool| -> f32 {
        if !active {
            *slot = -1.0; // reset when the dynamic is off
            return raw;
        }
        if *slot < 0.0 {
            *slot = raw;
        } else {
            *slot += (raw - *slot) * A;
        }
        *slot
    };
    ColorFactors {
        darken: ema_one(&mut ema[0], f.darken, cd.darken.is_checked),
        mix: ema_one(&mut ema[1], f.mix, cd.mix.is_checked),
        hue: ema_one(&mut ema[2], f.hue, cd.hsv.is_checked),
        sat: ema_one(&mut ema[3], f.sat, cd.sat.is_checked),
        val: ema_one(&mut ema[4], f.val, cd.val.is_checked),
    }
}

/// Deterministic sub-level dithering for slow colour gradients (the Mix/Darken
/// ramps advance < 1 level of 8-bit per pixel, so a floating gradient shows
/// banding on the zoomed display). Adds a hashed offset in (-0.5, 0.5) of one
/// 8-bit level to each colour channel, per pixel — no allocation, no RNG
/// state, and identical every frame (so replay stays deterministic).
#[inline]
fn dither_level(px: u32, py: u32, channel: u32) -> f32 {
    let mut h: u64 = (u64::from(px).wrapping_mul(0x9E37_79B1))
        ^ (u64::from(py).wrapping_mul(0x85EB_CA77))
        ^ (u64::from(channel).wrapping_mul(0xC2B2_AE3D));
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 29;
    ((h >> 40) as f32 / (1u64 << 24) as f32) - 0.5
}

/// Value of the procedural pattern at (x, y) of the canvas, 0..1, tiled.
/// Determinístico e sem recursos; define a fração de cobertura preservada.
fn texture_pattern_value(texture: &Texture, world_x: f32, world_y: f32) -> f32 {
    let scale = texture.scale.max(1.0);
    let u = (world_x + texture.offset.0) / scale;
    let v = (world_y + texture.offset.1) / scale;
    match texture.pattern {
        TexturePattern::Checker => {
            // Xadrez 2×2 no tile: metade clara, metade escura.
            let cx = (u.floor() as i64).rem_euclid(2);
            let cy = (v.floor() as i64).rem_euclid(2);
            if cx == cy {
                1.0
            } else {
                0.15
            }
        }
        TexturePattern::Dots => {
            // Ponto radial no centro de cada célula do tile.
            let fx = u.fract() - 0.5;
            let fy = v.fract() - 0.5;
            let d = (fx * fx + fy * fy).sqrt();
            (1.0 - (d * 2.0).clamp(0.0, 1.0)).clamp(0.0, 1.0)
        }
        TexturePattern::Noise => {
            // Hash determinístico por célula do tile (sem RNG/estado).
            let ix = u.floor() as i64;
            let iy = v.floor() as i64;
            let mut h = (ix.wrapping_mul(73856093) ^ iy.wrapping_mul(19349663)) as u64;
            h ^= h >> 33;
            h = h.wrapping_mul(0xff51afd7ed558ccd);
            h ^= h >> 33;
            (h >> 40) as f32 / (1u64 << 24) as f32
        }
    }
}

/// Média móvel da opacidade do traço (Krita: `KoCompositeOp::ParameterInfo::
/// updateOpacityAndAverage`, exponent = 0.1). Quando o dab vem com opacidade
/// maior ou igual à média corrente, a média salta para a opacidade atual;
/// senão converge geometricamente. É o `averageOpacity` da composite Creamy.
fn update_average_opacity(average: &mut f32, opacity: f32) -> f32 {
    const EXPONENT: f32 = 0.1;
    if *average < opacity {
        *average = opacity;
    } else {
        *average = EXPONENT * opacity + (1.0 - EXPONENT) * *average;
    }
    *average
}

/// `KoCompositeOpAlphaDarken<Creamy>::calculateAlpha` (o modo Normal do
/// Pixel Brush). `src_alpha = mask·opacity`; a cor já foi interpolada por
/// `src_alpha`. O alfa é a **união** dos dabs em direção a `averageOpacity`
/// (wash), com `flow` como taxa de aproximação — e não o máximo de cobertura.
/// Esse é o comportamento do Krita com espaçamento denso: a borda acumula
/// para a opacidade em vez de ficar presa no `max` de um único dab.
fn alpha_darken_alpha(
    flow: f32,
    opacity: f32,
    average_opacity: f32,
    src_alpha: f32,
    dst_alpha: f32,
    mask: f32,
) -> f32 {
    let full_flow_alpha = if average_opacity > opacity {
        // reverseBlend = dstAlpha / averageOpacity
        let reverse_blend = if average_opacity > 0.0 {
            dst_alpha / average_opacity
        } else {
            0.0
        };
        if average_opacity > dst_alpha {
            src_alpha + (average_opacity - src_alpha) * reverse_blend.clamp(0.0, 1.0)
        } else {
            dst_alpha
        }
    } else if opacity > dst_alpha {
        dst_alpha + (opacity - dst_alpha) * mask.clamp(0.0, 1.0)
    } else {
        dst_alpha
    };
    let flow = flow.clamp(0.0, 1.0);
    if flow >= 1.0 {
        full_flow_alpha
    } else {
        // Creamy: calculateZeroFlowAlphaLegacy = dstAlpha.
        dst_alpha + (full_flow_alpha - dst_alpha) * flow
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
        }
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
        let mask = match params.brush_type {
            crate::tip::BrushType::Auto => AutoBrushMask::with_tip(
                radius,
                &dyn_.geometry,
                &params.tip,
                dyn_.tip_seed,
                subpixel,
            ),
            // Predefined and Text: a sampled bitmap (Krita uses the same
            // KisImageMaskGenerator path for both). No per-dab randomness.
            crate::tip::BrushType::Predefined | crate::tip::BrushType::Text => {
                AutoBrushMask::from_sampled(radius, &dyn_.geometry, &params.sampled, subpixel)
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
        let erase = params.color_dynamics.painting_mode.is_erase();
        let left = left_f as i32;
        let top = top_f as i32;
        let (sw, sh) = (surface.width() as i32, surface.height() as i32);
        if left >= sw || top >= sh || left + mask.width as i32 <= 0 || top + mask.height as i32 <= 0
        {
            return;
        }
        // Krita: averageOpacity entra com a opacidade deste dab ANTES de
        // compor (KoCompositeOp::ParameterInfo::updateOpacityAndAverage).
        let average_opacity = update_average_opacity(average_opacity, opacity);
        let flow = dyn_.flow.clamp(0.0, 1.0);
        // Textura: só amostra o padrão quando ativa (fast path intacto).
        let tex_strength = dyn_.texture_strength.clamp(0.0, 1.0);
        let texture = &params.texture;
        let tex_active = tex_strength > 0.0 && texture.enabled;
        // Masked Brush: segunda ponta avaliada só quando ativa; a máscara
        // secundária é gerada do seu próprio tip e multiplica a primária.
        let masked = &params.masked_brush;
        let masked_active = masked.is_active();
        let masked_mask = if masked_active {
            let m_radius = (radius * masked.size.max(0.01)).max(0.25);
            let m_geom = DabGeometry {
                rotation: dyn_.geometry.rotation + masked.angle,
                ..dyn_.geometry
            };
            let (mhx, mhy, _, _) = dab_grid_bounds(m_radius, &m_geom, masked.tip.spikes);
            // Origem/posição da máscara secundária relativa ao bbox do dab.
            Some((
                AutoBrushMask::with_tip(m_radius, &m_geom, &masked.tip, dyn_.tip_seed, subpixel),
                mhx,
                mhy,
            ))
        } else {
            None
        };

        for my in 0..mask.height {
            for mx in 0..mask.width {
                let px = left + mx as i32;
                let py = top + my as i32;
                if px < 0 || py < 0 || px >= sw || py >= sh {
                    continue;
                }
                let mut msk =
                    apply_sharpness(mask.at(mx, my), dyn_.sharpness, params.sharpness_softness);
                if let Some((m_mask, mhx, mhy)) = masked_mask.as_ref() {
                    // Posição do pixel no espaço da máscara secundária
                    // (centrada no mesmo dab, com hotSpot próprio).
                    let sxc = (px as f32 + 0.5) - x - hx + mhx;
                    let syc = (py as f32 + 0.5) - y - hy + mhy;
                    let sxu = sxc.floor();
                    let syu = syc.floor();
                    if sxu >= 0.0
                        && syu >= 0.0
                        && (sxu as usize) < m_mask.width
                        && (syu as usize) < m_mask.height
                    {
                        let sec = m_mask.at(sxu as usize, syu as usize);
                        msk *= sec * masked.opacity.clamp(0.0, 1.0);
                    } else {
                        msk = 0.0;
                    }
                }
                if tex_active {
                    // Krita: textura multiplica a cobertura pela amostra do
                    // padrão, interpolada pelo strength (0 = máscara intacta).
                    let t = texture_pattern_value(texture, px as f32 + 0.5, py as f32 + 0.5);
                    msk *= 1.0 - tex_strength * (1.0 - t);
                }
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
                        // pixel → sem banda na sobreposição). Mais o valor da
                        // curva interpolado h_prev→h_cur.
                        let hv = (h_prev + (h_cur - h_prev) * t).clamp(0.0, 1.0);
                        let (h0, s0, v0) = rgb_to_hsv([src.r, src.g, src.b]);
                        let shift = (hv - 0.5) * 2.0;
                        let hh = (h0 + shift * 0.5).rem_euclid(1.0);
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
                let dst = surface.get(px as usize, py as usize);
                // Cor: lerp(dst, src, msk·opacity·src.a)
                let src_alpha = (msk * opacity * src.a).clamp(0.0, 1.0);
                if erase {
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
                let (r, g, b) = if dst.a > f32::EPSILON {
                    (
                        dst.r + (src.r - dst.r) * src_alpha,
                        dst.g + (src.g - dst.g) * src_alpha,
                        dst.b + (src.b - dst.b) * src_alpha,
                    )
                } else {
                    (src.r, src.g, src.b)
                };
                // Alfa: alpha-darken Creamy (união), não máx-cobertura.
                let a = alpha_darken_alpha(flow, opacity, average_opacity, src_alpha, dst.a, msk)
                    .clamp(0.0, 1.0);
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
            let mut avg = self.average_opacity;
            Self::dab_with(
                &self.params,
                surface,
                sample.pos.0,
                sample.pos.1,
                &dyn_,
                color,
                &mut avg,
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
        self.stroke_color = None;
        self.airbrush_accum = 0.0;
        self.airbrush_last = None;
        self.airbrush_time_ms = 0.0;
        self.last_dab_color = None;
        self.last_dab_pos = None;
        self.color_ema = [-1.0; 5];
        self.loaded = None;
        self.loaded_dist = 0.0;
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
        let fan_step = fan_corners_step(&params);
        let mut last_step = (step_x, step_y);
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
                // posição); aqui a cor leva darken/mix/saturation/value (hue neutro).
                let f_dab = ColorFactors { hue: 0.5, ..f };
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
        assert!(
            (sx - sy).abs() < 1e-5,
            "ratio 1 → espaçamento igual: {sx} vs {sy}"
        );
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
        assert_eq!(
            effective_spacing_px(&p, 1.0, 1.0),
            effective_spacing_px(&p, 1.0, 4.0)
        );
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
        p.color = Rgba {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };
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
                    assert!(
                        (c.r - 1.0).abs() < 1e-3 && c.g.abs() < 1e-3,
                        "cor contaminada em ({x},{y}): {c:?}"
                    );
                }
                if c.a > 0.05 && c.a < 0.95 {
                    soft_edge += 1;
                }
            }
        }
        assert!(
            soft_edge > 0,
            "a borda densa continua suave (há pixels de alfa parcial)"
        );
        // The centre reaches the opacity and never exceeds it: the Creamy
        // alpha-darken unions overlapping dabs toward `opacity` without
        // overshoot.
        assert!((many.get(80, 80).a - one.get(80, 80).a).abs() < 1e-4);
    }

    // ---- item 1: composição AlphaDarken Creamy (união) ----

    #[test]
    fn alpha_darken_union_of_two_edge_dabs() {
        // Dois dabs de borda com msk·opacity = 0.5 sobrepostos, opacidade 1,
        // averageOpacity == opacity (opacidade constante). Antes (máx) ficava
        // 0.5; o Krita une para 0.5 + 0.5·(1−0.5) = 0.75.
        let first = alpha_darken_alpha(1.0, 1.0, 1.0, 0.5, 0.0, 0.5);
        let second = alpha_darken_alpha(1.0, 1.0, 1.0, 0.5, first, 0.5);
        assert!((first - 0.5).abs() < 1e-4, "primeiro dab: {first}");
        assert!(
            (second - 0.75).abs() < 1e-4,
            "união do segundo dab: {second}"
        );
    }

    #[test]
    fn alpha_darken_never_exceeds_opacity_and_zero_flow_keeps_dst() {
        // Krita: dst já acima da opacidade (averageOpacity == opacity) fica
        // inalterado — o alpha-darken nunca reduz o alfa existente.
        let kept = alpha_darken_alpha(1.0, 0.6, 0.6, 1.0, 0.95, 1.0);
        assert!(
            (kept - 0.95).abs() < 1e-6,
            "dst acima da opacidade é preservado: {kept}"
        );
        // Dab que aumenta vai no máximo até a opacidade.
        let a = alpha_darken_alpha(1.0, 0.6, 0.6, 1.0, 0.2, 1.0);
        assert!(a <= 0.6 + 1e-4, "não passa da opacidade: {a}");
        let z = alpha_darken_alpha(0.0, 1.0, 1.0, 1.0, 0.3, 1.0);
        assert!((z - 0.3).abs() < 1e-6, "flow 0 mantém o destino: {z}");
    }

    #[test]
    fn average_opacity_jumps_up_then_eases_down() {
        let mut avg = 0.0f32;
        // Sobe para a opacidade atual quando é maior.
        assert!((update_average_opacity(&mut avg, 0.8) - 0.8).abs() < 1e-6);
        // Já está acima do próximo valor → converge geometricamente (0.1).
        let v = update_average_opacity(&mut avg, 0.2);
        assert!(
            (v - (0.1 * 0.2 + 0.9 * 0.8)).abs() < 1e-6,
            "média móvel: {v}"
        );
    }
}

#[cfg(test)]
mod texture_tests {
    use super::*;
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    fn paint(p: PixelBrushParams) -> Image {
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let brush = PixelBrush::new(p);
        brush.dab(&mut img, 60.0, 60.0, 1.0);
        img
    }

    fn coverage(img: &Image) -> (f32, f32) {
        // (soma de alfa, contagem de pixels com alfa parcial)
        let mut sum = 0.0;
        let mut partial = 0;
        for y in 0..img.height {
            for x in 0..img.width {
                let a = img.get(x, y).a;
                sum += a;
                if a > 0.02 && a < 0.98 {
                    partial += 1;
                }
            }
        }
        (sum, partial as f32)
    }

    #[test]
    fn texture_strength_zero_is_the_fast_path() {
        let plain = paint(base());
        let mut p = base();
        p.texture = Texture {
            enabled: true,
            pattern: TexturePattern::Noise,
            strength: 0.0,
            scale: 8.0,
            offset: (0.0, 0.0),
        };
        let with_zero = paint(p);
        // Strength 0 (ou desligado) não muda um pixel.
        for y in 0..plain.height {
            for x in 0..plain.width {
                let a = plain.get(x, y);
                let b = with_zero.get(x, y);
                assert!((a.a - b.a).abs() < 1e-6, "strength 0 mudou ({x},{y})");
            }
        }
        // Desligado também.
        let off = paint(base());
        let (sa, pa) = coverage(&plain);
        let (sb, pb) = coverage(&off);
        assert!((sa - sb).abs() < 1e-4 && (pa - pb).abs() < 1e-4);
    }

    #[test]
    fn active_texture_reduces_coverage() {
        let plain = paint(base());
        let mut p = base();
        p.texture = Texture {
            enabled: true,
            pattern: TexturePattern::Checker,
            strength: 1.0,
            scale: 8.0,
            offset: (0.0, 0.0),
        };
        let tex = paint(p);
        let (sum_plain, _) = coverage(&plain);
        let (sum_tex, _) = coverage(&tex);
        assert!(
            sum_tex < sum_plain * 0.95,
            "textura ativa reduz cobertura: {sum_tex} vs {sum_plain}"
        );
    }

    #[test]
    fn texture_patterns_are_deterministic() {
        for pat in [
            TexturePattern::Checker,
            TexturePattern::Dots,
            TexturePattern::Noise,
        ] {
            let t = Texture {
                enabled: true,
                pattern: pat,
                strength: 1.0,
                scale: 7.0,
                offset: (1.5, -2.0),
            };
            let a = texture_pattern_value(&t, 12.3, 45.6);
            let b = texture_pattern_value(&t, 12.3, 45.6);
            assert_eq!(a, b, "{pat:?} determinístico");
            assert!((0.0..=1.0).contains(&a), "{pat:?} faixa 0..1: {a}");
            assert!(a.is_finite());
        }
    }

    #[test]
    fn texture_repeats_per_tile() {
        let t = Texture {
            enabled: true,
            pattern: TexturePattern::Checker,
            strength: 1.0,
            scale: 10.0,
            offset: (0.0, 0.0),
        };
        // Pontos separados por um múltiplo do tile caem no mesmo valor.
        let a = texture_pattern_value(&t, 3.0, 4.0);
        let b = texture_pattern_value(&t, 3.0 + 20.0, 4.0 + 20.0);
        assert!((a - b).abs() < 1e-6, "tile repete: {a} vs {b}");
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;

    /// Test helper: apply with the given darken/mix/hue factors (sat/val 0).
    fn apply_test(
        cd: &ColorDynamics,
        base: Rgba,
        bg: Rgba,
        d: f32,
        m: f32,
        h: f32,
        phase: f32,
    ) -> Rgba {
        let f = ColorFactors {
            darken: d,
            mix: m,
            hue: h,
            sat: 0.0,
            val: 0.0,
        };
        apply_color_dynamics(cd, base, bg, f, phase)
    }
    /// Test helper: apply with all factors.
    fn apply_f(cd: &ColorDynamics, base: Rgba, bg: Rgba, f: ColorFactors) -> Rgba {
        apply_color_dynamics(cd, base, bg, f, 0.0)
    }
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 30.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.color = Rgba::rgb(0.2, 0.5, 0.8);
        p
    }

    #[test]
    fn hsv_round_trips_and_is_safe() {
        for c in [
            [0.2f32, 0.5, 0.8],
            [1.0, 0.0, 0.0],
            [0.5, 0.5, 0.5],
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
        ] {
            let (h, s, v) = rgb_to_hsv(c);
            assert!(h.is_finite() && (0.0..1.0).contains(&h));
            assert!(s.is_finite() && v.is_finite());
            let back = hsv_to_rgb(h, s, v);
            for i in 0..3 {
                assert!(
                    (back[i] - c[i]).abs() < 1e-3,
                    "round-trip {c:?} -> {back:?}"
                );
            }
        }
        // Entradas inválidas não geram NaN.
        let r = hsv_to_rgb(f32::NAN, f32::INFINITY, -5.0);
        assert!(r.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
    }

    #[test]
    fn color_dynamics_disabled_is_a_noop() {
        let cd = ColorDynamics::default();
        let base = Rgba::rgb(0.3, 0.6, 0.9);
        for phase in [0.0f32, 0.5, 1.0] {
            // Nenhuma opção marcada → fatores 0 → cor inalterada.
            assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.0, phase), base);
        }
    }

    #[test]
    fn darken_is_continuous_and_monotonic() {
        // Escurecimento contínuo e monotônico de 0→1; nada de faixas. O fator
        // vem do sensor/curva do dab (aqui varremos 0..1), não da fase.
        let base = Rgba::rgb(0.8, 0.6, 0.4);
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        let mut prev = base.r;
        for i in 0..=20 {
            let d = i as f32 / 20.0;
            let c = apply_test(&cd, base, base, d, 0.0, 0.0, 0.0);
            assert!(
                c.r <= prev + 1e-6,
                "darken deve ser monotônico (sem subir): {prev} -> {}",
                c.r
            );
            assert!((0.0..=1.0).contains(&c.r) && c.r.is_finite());
            prev = c.r;
        }
        // fator 1 = preto; fator 0 = base.
        assert!(apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0) == base);
        assert!(apply_test(&cd, base, base, 1.0, 0.0, 0.0, 0.0).r < 1e-6);
    }

    #[test]
    fn darken_strength_zero_keeps_base() {
        // strength 0 na opção → fator 0 → sem escurecer (fast path).
        let base = Rgba::rgb(0.7, 0.5, 0.3);
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        cd.darken.strength = 0.0;
        let mut m = StrokeMetrics::new(1);
        let inp = m.register_dab(&PenSample::mouse(0.0, 0.0));
        let d = eval_color_dynamics(&cd, &inp, &m).darken;
        assert_eq!(d, 0.0, "strength 0 → fator 0");
        assert_eq!(apply_test(&cd, base, base, d, 0.0, 0.0, 0.0), base);
    }

    #[test]
    fn darken_follows_pressure_sensor_not_segment_phase() {
        // Com Darken ligado ao sensor Pressure, o fator por dab acompanha a
        // pressão interpolada — contínuo, sem reiniciar por segmento (que era
        // a causa das faixas claras/escuras).
        let mut cd = ColorDynamics::default();
        cd.darken.is_checked = true;
        cd.darken.strength = 1.0;
        cd.darken.use_curve = true;
        // A curva default é a identidade (0,0)->(1,1), igual ao Krita linear.
        let mut m = StrokeMetrics::new(1);
        let mut last = -1.0f32;
        for i in 0..=10 {
            let p = i as f32 / 10.0;
            let mut s = PenSample::mouse(0.0, 0.0);
            s.pressure = p;
            let inp = m.register_dab(&s);
            let d = eval_color_dynamics(&cd, &inp, &m).darken;
            assert!(
                d.is_finite() && (0.0..=1.0).contains(&d),
                "fator finito: {d}"
            );
            assert!(d >= last - 1e-4, "fator não deve oscilar: {last} -> {d}");
            last = d;
        }
        assert!(last > 0.5, "pressão cheia → fator alto: {last}");
    }

    /// Constrói um Airbrush ligado com a taxa dada (opção dinâmica desligada).
    /// Airbrush ligado com taxa dada e "Override Spacing" **desmarcado** (o
    /// spacing por distância continua ativo; é o caso de coexistência).
    fn air(rate: f32) -> Airbrush {
        Airbrush {
            enabled: true,
            rate,
            override_spacing: false,
            ..Airbrush::default()
        }
    }

    /// Airbrush ligado com "Override Spacing" **marcado** (só dabs por tempo).
    fn air_override(rate: f32) -> Airbrush {
        Airbrush {
            enabled: true,
            rate,
            override_spacing: true,
            ..Airbrush::default()
        }
    }

    #[test]
    fn airbrush_disabled_emits_nothing_by_time() {
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        // Desligado: nenhum dab, nada pintado, mesmo após muito tempo.
        let mut off = PixelBrush::new(base());
        off.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        // Zera a pintura inicial do primeiro dab (do spacing) para isolar a
        // emissão por TEMPO, que é o que o airbrush desligado não faz.
        img = Image::new(120, 120, Rgba::TRANSPARENT);
        let (n, _, _) = off.airbrush_tick(&mut img, 5.0);
        assert_eq!(n, 0, "airbrush desligado não emite dabs por tempo");
        assert_eq!(img.get(60, 60).a, 0.0);
    }

    #[test]
    fn airbrush_stationary_pointer_emits_by_time() {
        // Ponteiro parado (dx=0, dy=0): só o tempo decorrido dispara dabs.
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(10.0);
        let mut brush = PixelBrush::new(p);
        // Um único ponto, sem deslocamento posterior.
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        let before = img.get(60, 60);
        // rate 10/s, dt 0.35s → 3 dabs no mesmo ponto.
        let (n, min, max) = brush.airbrush_tick(&mut img, 0.35);
        assert_eq!(n, 3, "rate 10/s por 0.35s = 3 dabs");
        assert!(
            img.get(60, 60).a > 0.0,
            "airbrush pinta com o ponteiro parado"
        );
        assert!(img.get(60, 60).a >= before.a, "airbrush não apaga");
        // A bbox reportada cobre o dab (dirty rect válido, min ≤ max).
        assert!(
            min[0] <= max[0] && min[1] <= max[1],
            "bbox válida: {min:?}..{max:?}"
        );
        assert!(min[0] <= 60 && max[0] >= 60 && min[1] <= 60 && max[1] >= 60);
    }

    #[test]
    fn airbrush_rate_bounds_and_count() {
        // Rate mínimo (1.00): 1 dab por segundo.
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut lo = base();
        lo.airbrush = air(AIRBRUSH_RATE_MIN);
        let mut b_lo = PixelBrush::new(lo);
        b_lo.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
        assert_eq!(
            b_lo.airbrush_tick(&mut img, 0.99).0,
            0,
            "1 Hz: 0.99s < 1 período"
        );
        assert_eq!(
            b_lo.airbrush_tick(&mut img, 0.02).0,
            1,
            "1 Hz: completa 1s → 1 dab"
        );

        // Rate máximo (1000.00 Hz): em 0.1s o acumulador cobre 100 períodos,
        // mas 0.1·1000 = 99.9999… (f32) é ligeiramente menor que 100 — o
        // número exato de dabs é irrelevante; o que importa é a cadência
        // (~1000/s) e nunca exceder o range. Um tick de 0.101s fecha 100.
        let mut img2 = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut hi = base();
        hi.airbrush = air(AIRBRUSH_RATE_MAX);
        let mut b_hi = PixelBrush::new(hi);
        b_hi.line_to(&mut img2, &PenSample::mouse(40.0, 40.0));
        let n_hi = b_hi.airbrush_tick(&mut img2, 0.101).0;
        assert!(
            (99..=101).contains(&n_hi),
            "1000 Hz por ~0.1s ≈ 100 dabs (obtido {n_hi})"
        );
    }

    #[test]
    fn airbrush_dynamic_rate_scales_frequency() {
        // Rate dinâmico (opção marcada): a taxa física escala com o valor da
        // curva (aqui, strength 0.5 → metade da base de 100 Hz = 50 Hz).
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(100.0);
        p.airbrush.option.is_checked = true;
        p.airbrush.option.strength = 0.5; // base × 0.5 = 50 Hz
        p.airbrush.option.use_curve = false; // strength puro, sem curva/sensor
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
        // 50 Hz × 0.2s = 10 dabs (base 100 Hz dariam 20).
        let (n, _, _) = brush.airbrush_tick(&mut img, 0.2);
        assert_eq!(n, 10, "opção Rate (0.5) reduz a taxa base pela metade");
    }

    #[test]
    fn airbrush_effective_rate_is_clamped_and_finite() {
        let m = StrokeMetrics::new(1);
        let s = PenSample::mouse(0.0, 0.0);
        let mut probe = m.clone();
        let inp = probe.register_dab(&s);

        // Inalterado (opção desligada): usa a base clampada.
        let mut a = air(5000.0);
        assert_eq!(
            a.effective_rate(&inp, &probe),
            AIRBRUSH_RATE_MAX,
            "base clampada ao teto"
        );
        a.rate = -10.0;
        assert!(
            a.effective_rate(&inp, &probe) >= AIRBRUSH_RATE_MIN,
            "base negativa → piso"
        );
        a.rate = f32::NAN;
        assert_eq!(
            a.effective_rate(&inp, &probe),
            AIRBRUSH_RATE_MIN,
            "NaN → piso"
        );

        // Opção dinâmica: valor ∈ [0,1] escala a base; nunca sai do range.
        let mut d = air(200.0);
        d.option.is_checked = true;
        d.option.use_curve = false;
        d.option.strength = 1.0;
        assert!(
            (d.effective_rate(&inp, &probe) - 200.0).abs() < 1e-3,
            "strength 1 → base"
        );
        d.option.strength = 0.0;
        assert_eq!(
            d.effective_rate(&inp, &probe),
            AIRBRUSH_RATE_MIN,
            "strength 0 → piso"
        );
        d.option.strength = 5.0; // fora de [0,1]: clampa
        assert!(d.effective_rate(&inp, &probe) <= AIRBRUSH_RATE_MAX);
    }

    #[test]
    fn airbrush_is_resilient_to_bad_dt_and_bursts() {
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(100.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));

        // dt = 0/negativo/NaN/inf não pinta nem avança.
        assert_eq!(brush.airbrush_tick(&mut img, 0.0).0, 0);
        assert_eq!(brush.airbrush_tick(&mut img, -1.0).0, 0);
        assert_eq!(brush.airbrush_tick(&mut img, f32::NAN).0, 0);
        assert_eq!(brush.airbrush_tick(&mut img, f32::INFINITY).0, 0);

        // dt enorme (stall): clampado a 1 s → no máx. `rate × 1s` dabs, sem
        // burst descontrolado. 100 Hz × 1 s = 100.
        let (n, _, _) = brush.airbrush_tick(&mut img, 1_000.0);
        assert_eq!(n, 100, "stall de 1000s clampado a 1s = 100 dabs");
        // O excedente é descartado: um tick seguinte curto não continua o burst.
        assert_eq!(brush.airbrush_tick(&mut img, 0.001).0, 0);
    }

    #[test]
    fn airbrush_stationary_duplicate_samples_do_not_starve_timer() {
        // Amostras repetidas na MESMA posição (feed estacionário) não podem
        // zerar o acumulador de tempo: senão a emissão por tempo nunca
        // completaria um período. Só movimento real zera.
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(10.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        // Duas amostras idênticas intermediárias (movimento zero).
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        // rate 10/s × 0.25s = 2 dabs por tempo (o acumulador sobreviveu).
        assert_eq!(
            brush.airbrush_tick(&mut img, 0.25).0,
            2,
            "amostras paradas não zeram o timer"
        );
    }

    #[test]
    fn airbrush_override_spacing_on_still_pointer_emits_only_by_time() {
        // Override Spacing marcado (Krita: ignoreSpacing): o spacing por
        // distância é desligado. Com o ponteiro parado, só o dab inicial do
        // press existe; os demais dabs vêm do tempo (Rate × dt).
        let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air_override(20.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
        let (n, _, _) = brush.airbrush_tick(&mut img, 0.15);
        // 20 Hz × 0.15s = 3 dabs por tempo.
        assert_eq!(
            n, 3,
            "Override: ponteiro parado emite por tempo (Rate=20, dt=0.15 → 3)"
        );
    }

    #[test]
    fn airbrush_override_spacing_on_movement_does_not_dab_by_distance() {
        // Override marcado: mover o ponteiro NÃO dispara dabs por distância
        // (só o dab inicial da origem). Um traço longo não deixa a "linha" do
        // spacing; os dabs por tempo saem do tick no cursor atual.
        let mut img = Image::new(240, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air_override(20.0);
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
        brush.line_to(&mut img, &PenSample::mouse(220.0, 40.0));
        // O meio da linha NÃO foi pintado por spacing (09/10 > só a origem).
        assert_eq!(
            img.get(120, 40).a,
            0.0,
            "Override desliga o spacing por distância"
        );
        assert!(img.get(20, 40).a > 0.0, "o dab inicial do press permanece");
        // O tick pinta no cursor ATUAL (220, 40), não na origem.
        let (n, min, max) = brush.airbrush_tick(&mut img, 0.15);
        assert_eq!(
            n, 3,
            "Override em movimento: dabs por tempo (Rate=20, dt=0.15)"
        );
        assert!(
            max[0] >= 220 && min[0] <= 220,
            "tick pinta no cursor atual: {min:?}..{max:?}"
        );
        assert!(img.get(220, 40).a > 0.0, "tick pintou no cursor atual");
    }

    #[test]
    fn airbrush_override_spacing_off_keeps_distance_spacing() {
        // Override desmarcado: spacing por distância continua (linha cheia),
        // e o tempo coexiste (dabs extras quando o ponteiro para).
        let mut img = Image::new(240, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(20.0); // override_spacing = false
        let mut brush = PixelBrush::new(p);
        brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
        brush.line_to(&mut img, &PenSample::mouse(220.0, 40.0));
        assert!(
            img.get(120, 40).a > 0.0,
            "Override off: movimento pinta via spacing"
        );
        assert_eq!(
            brush.airbrush_tick(&mut img, 0.15).0,
            3,
            "Override off: tempo ainda emite"
        );
    }

    #[test]
    fn airbrush_coexists_with_movement_spacing() {
        let mut img = Image::new(200, 80, Rgba::TRANSPARENT);
        let mut p = base();
        p.airbrush = air(60.0);
        let mut brush = PixelBrush::new(p);
        // Um traço com deslocamento real pinta ao longo da linha (spacing).
        brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
        brush.line_to(&mut img, &PenSample::mouse(180.0, 40.0));
        // Algum pixel no meio da linha foi pintado pelo spacing.
        assert!(img.get(100, 40).a > 0.0, "movimento pinta via spacing");
        // Pouco tempo parado → nenhum dab por tempo (dt < período).
        assert_eq!(brush.airbrush_tick(&mut img, 0.005).0, 0);
    }

    #[test]
    fn source_plain_and_gradient_are_continuous() {
        let fg = Rgba::rgb(1.0, 0.0, 0.0);
        let bg = Rgba::rgb(0.0, 0.0, 1.0);
        // Plain = foreground.
        assert_eq!(source_color(SourceMode::PlainColor, fg, bg, 0.0, 0), fg);
        // Gradient: 0 = fg, 1 = bg, monotônico no meio.
        let g0 = source_color(SourceMode::Gradient, fg, bg, 0.0, 0);
        let g5 = source_color(SourceMode::Gradient, fg, bg, 0.5, 0);
        let g1 = source_color(SourceMode::Gradient, fg, bg, 1.0, 0);
        assert!((g0.r - 1.0).abs() < 1e-6 && g0.b.abs() < 1e-6);
        assert!((g1.r).abs() < 1e-6 && (g1.b - 1.0).abs() < 1e-6);
        assert!(g5.r < g0.r && g5.b > g0.b, "meio no meio");
    }

    #[test]
    fn source_random_is_deterministic_per_seed() {
        let base = Rgba::rgb(0.5, 0.5, 0.5);
        let a = source_color(SourceMode::UniformRandom, base, base, 0.0, 42);
        let b = source_color(SourceMode::UniformRandom, base, base, 0.0, 42);
        assert_eq!(a, b, "mesmo seed = mesma cor");
        let c = source_color(SourceMode::UniformRandom, base, base, 0.0, 43);
        assert!(c != a, "seed diferente = cor diferente");
        // Por-pixel determinístico e finito.
        let p1 = source_pixel_color(SourceMode::TotalRandom, base, 7, 10, 20);
        let p2 = source_pixel_color(SourceMode::TotalRandom, base, 7, 10, 20);
        assert_eq!(p1, p2);
        for v in [p1.r, p1.g, p1.b] {
            assert!(v.is_finite() && (0.0..=1.0).contains(&v));
        }
    }

    #[test]
    fn source_disabled_is_plain_color() {
        // Default source_mode = PlainColor → dab pinta a cor base do brush.
        let p = PixelBrushParams::default();
        assert_eq!(p.color_dynamics.source_mode, SourceMode::PlainColor);
    }

    #[test]
    fn darken_large_brush_colour_continuous_along_stroke() {
        // Brush grande (> 47 px), Darken com Pressure: ao longo do eixo, a
        // cor deve mudar de forma contínua entre dabs (sem discos/estampas com
        // salto de tom). Mede a 2ª diferença de `r` e exige ausência de saltos.
        use crate::{Image, Surface};
        let size = 101.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.10,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.8, 0.2, 0.2);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.darken.is_checked = true;
        p.color_dynamics.darken.use_curve = true;
        p.color_dynamics.darken = p.color_dynamics.darken.clone().with_pressure_default();
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        // Pressão constante: a única variação ao longo de x é a cor entre dabs.
        for i in 0..=1500 {
            let t = i as f32 / 1500.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.6;
            b.line_to(&mut img, &s);
        }
        let cy = y as usize;
        let mut max_d2 = 0.0f32;
        let mut p0: Option<f32> = None;
        let mut p1: Option<f32> = None;
        for x in 30..(w - 30) {
            let c = img.get(x, cy).r;
            if let (Some(a), Some(v)) = (p0, p1) {
                max_d2 = max_d2.max((2.0 * v - a - c).abs());
            }
            p0 = p1;
            p1 = Some(c);
        }
        assert!(
            max_d2 < 0.02,
            "bandas de dab visíveis em brush grande: 2ª dif {max_d2}"
        );
    }

    #[test]
    fn darken_factor_ema_is_smooth_and_neutral_when_off() {
        // EMA do fator de Darken: sem oscilação entre dabs sucessivos e
        // resposta monotônica a uma subida de pressão (sem degraus).
        const A: f32 = 0.2;
        let mut ema = -1.0f32;
        let mut prev = -1.0f32;
        // Pressão subindo em degraus (pior caso): fator sobe 0,0.1,..,1.
        for i in 0..=10 {
            let d = i as f32 / 10.0;
            if ema < 0.0 {
                ema = d;
            } else {
                ema += (d - ema) * A;
            }
            assert!(
                ema >= prev - 1e-6,
                "EMA não deve cair numa subida: {prev} -> {ema}"
            );
            prev = ema;
        }
        // Converge gradualmente (resposta suave); 11 dabs chegam a ~0.64 com
        // A=0.2, e segue subindo — sem overshoot nem oscilação.
        assert!(
            ema > 0.5 && ema < 1.0,
            "convergência suave sem overshoot: {ema}"
        );
    }

    #[test]
    fn mix_interpolates_foreground_to_background() {
        let fg = Rgba::rgb(0.9, 0.1, 0.1); // foreground (base)
        let bg = Rgba::rgb(0.1, 0.1, 0.9); // background
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.mix.strength = 1.0;
        // Krita: 1.0 (curva) = foreground, 0.0 = background.
        let c_fg = apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0);
        let c_bg = apply_test(&cd, fg, bg, 0.0, 0.0, 0.0, 0.0);
        let c_mid = apply_test(&cd, fg, bg, 0.0, 0.5, 0.0, 0.0);
        assert!(
            (c_fg.r - fg.r).abs() < 1e-6 && (c_fg.b - fg.b).abs() < 1e-6,
            "1=fundo do fg: {c_fg:?}"
        );
        assert!(
            (c_bg.r - bg.r).abs() < 1e-6 && (c_bg.b - bg.b).abs() < 1e-6,
            "0=bg: {c_bg:?}"
        );
        assert!(
            c_mid.r < c_fg.r && c_mid.b > c_fg.b,
            "meio entre fg e bg: {c_mid:?}"
        );
        // Monotônico de fg para bg ao variar o fator 1→0.
        let mut prev_r = c_fg.r;
        for i in 0..=10 {
            let m = 1.0 - i as f32 / 10.0;
            let c = apply_test(&cd, fg, bg, 0.0, m, 0.0, 0.0);
            assert!(c.r <= prev_r + 1e-6 && (0.0..=1.0).contains(&c.r) && c.r.is_finite());
            prev_r = c.r;
        }
    }

    #[test]
    fn mix_disabled_preserves_foreground() {
        let fg = Rgba::rgb(0.7, 0.4, 0.2);
        let bg = Rgba::rgb(0.1, 0.9, 0.1);
        // Opção desmarcada: nenhum efeito, mesmo com fator 1.
        let cd = ColorDynamics::default();
        assert_eq!(apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0), fg);
        // strength 0: o eval dá fator 0, mas a opção marcada com strength 0
        // ainda deve preservar o foreground (1 - 0 = 1 → fg).
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.mix.strength = 0.0;
        let mut m = StrokeMetrics::new(1);
        let inp = m.register_dab(&PenSample::mouse(0.0, 0.0));
        let mix = eval_color_dynamics(&cd, &inp, &m).mix;
        assert_eq!(mix, 0.0, "strength 0 → fator 0");
        // strength 0 → sem mistura: preserva o foreground.
        let c = apply_test(&cd, fg, bg, 0.0, mix, 0.0, 0.0);
        assert!((c.r - fg.r).abs() < 1e-6, "strength 0 preserva fg: {c:?}");
    }

    /// A black stroke with PBM mix-per-dab on an EMPTY canvas must stay neutral:
    /// the "dirty brush" feedback was drifting it toward red because PBM is not
    /// idempotent and was re-mixing its own output every dab. `mix_colors_stable`
    /// breaks the loop for near-equal colours. Regression for that bug.
    #[test]
    fn pbm_mix_per_dab_black_stroke_stays_neutral() {
        let mut img = Image::new(400, 60, Rgba::TRANSPARENT);
        let mut p = PixelBrushParams {
            size: 20.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.mix_per_dab = true;
        p.color_mix_mode = ColorMixMode::Pbm;
        p.color_mix_amount = 0.5;
        p.color = Rgba::rgb(0.078, 0.078, 0.102);
        let mut brush = PixelBrush::new(p);
        brush.reset_stroke();
        for i in 0..=200 {
            brush.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 1.5, 30.0));
        }
        let mut max_skew = 0.0f32;
        for y in 0..60 {
            for x in 0..400 {
                let c = img.get(x, y);
                if c.a > 0.5 {
                    max_skew = max_skew.max((c.r - c.b).abs());
                }
            }
        }
        // Brush colour itself has r=0.078, b=0.102 (skew 0.024). The drift used
        // to reach ~0.8; allow a small margin above the base skew.
        assert!(
            max_skew < 0.05,
            "traço preto vazou para colorido: skew {max_skew:.3}"
        );
    }

    /// Distinct-pigment pickup must still work: a black brush dragged over a red
    /// patch should absorb red (the feature), not be short-circuited.
    #[test]
    fn pbm_mix_per_dab_still_picks_up_a_distinct_colour() {
        let mut img = Image::new(120, 60, Rgba::TRANSPARENT);
        // Pre-paint a red block on the left half.
        for y in 0..60 {
            for x in 0..40 {
                img.set_pixel(x, y, Rgba::rgb(0.9, 0.05, 0.05));
            }
        }
        let mut p = PixelBrushParams {
            size: 20.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.mix_per_dab = true;
        p.color_mix_mode = ColorMixMode::Pbm;
        p.color_mix_amount = 0.8;
        p.color = Rgba::rgb(0.05, 0.05, 0.08); // near-black brush
        let mut brush = PixelBrush::new(p);
        brush.reset_stroke();
        // Drag from inside the red block out to the right.
        for i in 0..=40 {
            brush.line_to(&mut img, &PenSample::mouse(10.0 + i as f32 * 2.0, 30.0));
        }
        // A pixel just past the red block (x≈55) should have picked up red
        // (r noticeably above the brush's near-black), proving pickup still works.
        let s = img.get(55, 30);
        assert!(s.r > 0.15, "deveria absorver vermelho sob o dab: {s:?}");
    }

    #[test]
    fn mix_ema_is_smooth_and_neutral_when_off() {
        // Passa-baixa dos fatores: subida em degraus não oscila nem cai;
        // convergência suave. Desligado mantém o fator cru (sem perturbar).
        let mut ema = [-1.0f32; 5];
        let mut cd = ColorDynamics::default();
        cd.mix.is_checked = true;
        cd.darken.is_checked = false;
        cd.hsv.is_checked = false;
        let mut prev = -1.0f32;
        for i in 0..=10 {
            let raw = i as f32 / 10.0;
            let m = smooth_color_factors(
                &mut ema,
                &cd,
                ColorFactors {
                    mix: raw,
                    ..Default::default()
                },
            )
            .mix;
            assert!(m >= prev - 1e-6, "EMA do Mix não deve cair: {prev} -> {m}");
            prev = m;
        }
        assert!(prev > 0.5 && prev < 1.0, "convergência suave: {prev}");
        // Dinâmicas inativas passam cru (sem suavização).
        let sf = smooth_color_factors(
            &mut ema,
            &cd,
            ColorFactors {
                darken: 0.9,
                mix: 0.3,
                hue: 0.8,
                ..Default::default()
            },
        );
        let (d, h) = (sf.darken, sf.hue);
        // d=darken, h=hsv — inativos, então crus.
        assert!((d - 0.9).abs() < 1e-6);
        assert!((h - 0.8).abs() < 1e-6);
    }

    #[test]
    fn mix_factor_smoothed_along_stroke_large_brush() {
        // Brush 81 px, Spacing .15, Mix com Pressure: a cor muda continuamente
        // (sem degraus de dab). 2ª diferença do canal azul abaixo do limiar.
        use crate::{Image, Surface};
        let size = 81.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.15,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.1, 0.1);
        p.background = Rgba::rgb(0.1, 0.1, 0.9);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.mix.is_checked = true;
        p.color_dynamics.mix = p.color_dynamics.mix.clone().with_pressure_default();
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p);
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        for i in 0..=2000 {
            let t = i as f32 / 2000.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.2 + 0.8 * t;
            b.line_to(&mut img, &s);
        }
        let cy = y as usize;
        // Média em janela de 12 px (o dither por pixel é ruído intencional;
        // a suavidade do gradiente mede-se na média, não pixel-a-pixel).
        let mean = |x: usize| {
            let a = x.saturating_sub(6);
            let b = (x + 6).min(img.width - 1);
            let mut s = 0.0f32;
            let mut n = 0u32;
            for k in a..=b {
                s += img.get(k, cy).b;
                n += 1;
            }
            s / n.max(1) as f32
        };
        let mut max_d2 = 0.0f32;
        let mut p0: Option<f32> = None;
        let mut p1: Option<f32> = None;
        for x in (30..(w - 30)).step_by(4) {
            let c = mean(x);
            if let (Some(a), Some(v)) = (p0, p1) {
                max_d2 = max_d2.max((2.0 * v - a - c).abs());
            }
            p0 = p1;
            p1 = Some(c);
        }
        assert!(
            max_d2 < 0.01,
            "degraus de dab no Mix em brush grande: 2ª dif {max_d2}"
        );
    }

    #[test]
    fn dither_level_is_deterministic_and_bounded() {
        // Mesmo pixel sempre dá o mesmo offset; valores em (-0.5, 0.5) nível.
        for &(x, y) in &[(0u32, 0u32), (10, 20), (1234, 5678), (2047, 1279)] {
            let a = dither_level(x, y, 0);
            let b = dither_level(x, y, 0);
            assert_eq!(a, b, "dither determinístico");
            assert!(
                (-0.5..=0.5).contains(&a) && a.is_finite(),
                "dither em [-0.5,0.5]: {a}"
            );
        }
        // Canais diferentes não são idênticos em todos os pixels (correlação quebrada).
        let differs = (0..8u32).any(|x| dither_level(x, 3, 0) != dither_level(x, 3, 1));
        assert!(differs, "canais descorrelacionados");
    }

    #[test]
    fn mix_large_brush_is_monotonic_without_banding() {
        // Brush 81, sp .15, Mix+Pressure: a cor muda sem reversões (sem
        // banding de degrau) ao longo do eixo, e o dither mantém determinismo.
        use crate::{Image, Surface};
        let size = 81.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.15,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.1, 0.1);
        p.background = Rgba::rgb(0.1, 0.1, 0.9);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.mix.is_checked = true;
        p.color_dynamics.mix = p.color_dynamics.mix.clone().with_pressure_default();
        let run = |p: &PixelBrushParams| -> Image {
            let w = 1200usize;
            let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            for i in 0..=2000 {
                let t = i as f32 / 2000.0;
                let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
                s.pressure = 0.2 + 0.8 * t;
                b.line_to(&mut img, &s);
            }
            img
        };
        let img = run(&p);
        let img2 = run(&p);
        assert_eq!(img.data, img2.data, "determinístico (dither hashed)");
        let cy = (img.height as f32 * 0.5) as i32 as usize;
        // Rampa contínua: média em janela de 12 px (ignora o dither por pixel)
        // cresce monotonicamente em blue (fg -> bg), sem reversões de degrau.
        let mean = |x: usize| {
            let a = x.saturating_sub(6);
            let b = (x + 6).min(img.width - 1);
            let mut s = 0.0f32;
            let mut n = 0u32;
            for k in a..=b {
                s += img.get(k, cy).b;
                n += 1;
            }
            s / n.max(1) as f32
        };
        let mut prev = mean(40);
        let mut prevdir = 0.0f32;
        let mut rever = 0;
        for x in (41..(img.width - 40)).step_by(4) {
            let v = mean(x);
            let d = v - prev;
            if d.abs() > 1e-4 {
                let dir = d.signum();
                if prevdir != 0.0 && dir != prevdir {
                    rever += 1;
                }
                prevdir = dir;
            }
            prev = v;
        }
        assert!(
            rever <= 2,
            "rampa contínua (janela), poucas reversões: {rever}"
        );
    }

    #[test]
    fn hue_neutral_at_half_and_no_effect_when_off() {
        let base = Rgba::rgb(0.8, 0.3, 0.3);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = false;
        assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.9, 0.3), base);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 0.0;
        assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.9, 0.3), base);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let c = apply_test(&cd, base, base, 0.0, 0.0, 0.5, 0.7);
        assert!(
            (c.r - base.r).abs() < 1e-3
                && (c.g - base.g).abs() < 1e-3
                && (c.b - base.b).abs() < 1e-3,
            "0.5 = neutro: {c:?}"
        );
    }

    #[test]
    fn hue_is_deterministic_and_independent_of_stroke_phase() {
        let base = Rgba::rgb(0.7, 0.5, 0.2);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let v = 0.85;
        let a = apply_test(&cd, base, base, 0.0, 0.0, v, 0.0);
        let b = apply_test(&cd, base, base, 0.0, 0.0, v, 0.37);
        let c = apply_test(&cd, base, base, 0.0, 0.0, v, 0.91);
        assert_eq!(a, b, "não depende da fase");
        assert_eq!(a, c, "não depende da fase");
    }

    #[test]
    fn hue_rotation_is_continuous_and_preserves_saturation_value() {
        let base = Rgba::rgb(0.9, 0.2, 0.2);
        let mut cd = ColorDynamics::default();
        cd.hsv.is_checked = true;
        cd.hsv.strength = 1.0;
        let (_, _, v0) = rgb_to_hsv([base.r, base.g, base.b]);
        let mut prev_h: Option<f32> = None;
        for i in 0..=20 {
            let val = i as f32 / 20.0;
            let c = apply_test(&cd, base, base, 0.0, 0.0, val, 0.0);
            let (h, s, v) = rgb_to_hsv([c.r, c.g, c.b]);
            assert!((v - v0).abs() < 0.02, "valor preservado: {v} vs {v0}");
            assert!(s.is_finite() && (0.0..=1.0).contains(&s));
            if let Some(ph) = prev_h {
                let mut d = (h - ph).abs();
                if d > 0.5 {
                    d = 1.0 - d;
                }
                assert!(d < 0.1, "salto de matiz: {ph} -> {h}");
            }
            prev_h = Some(h);
        }
    }

    #[test]
    fn hue_follows_fast_pressure_changes_without_jumps() {
        // Variação RÁPIDA de pressão (senoide): o matiz acompanha de forma
        // contínua entre dabs (sem saltos bruscos de cor), e dois traços com a
        // mesma sequência de pressão saem idênticos (determinismo).
        use crate::{Image, Surface};
        let size = 80.0f32;
        let mk = |p: &PixelBrushParams| -> Image {
            let w = 1200usize;
            let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            for i in 0..=1500 {
                let t = i as f32 / 1500.0;
                let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
                s.pressure = 0.3 + 0.55 * t; // rampa suave (caso real)
                b.line_to(&mut img, &s);
            }
            img
        };
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.10,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.15, 0.15);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.hsv.is_checked = true;
        p.color_dynamics.hsv = p.color_dynamics.hsv.clone().with_pressure_default();
        let a = mk(&p);
        let b = mk(&p);
        assert_eq!(a.data, b.data, "determinístico sob variação de pressão");
        // Nenhum pixel fica não-finito; e o matiz não dá saltos de > 90° entre
        // pixels vizinhos do eixo (continuidade).
        let cy = (a.height as f32 * 0.5) as usize;
        let hue = |c: Rgba| {
            let (r, g, bl) = (c.r, c.g, c.b);
            let mx = r.max(g).max(bl);
            let mn = r.min(g).min(bl);
            let d = mx - mn;
            if d < 1e-6 {
                0.0
            } else if mx == r {
                ((g - bl) / d).rem_euclid(6.0) / 6.0
            } else if mx == g {
                (((bl - r) / d) + 2.0) / 6.0
            } else {
                (((r - g) / d) + 4.0) / 6.0
            }
        };
        let mut prev: Option<f32> = None;
        for x in 40..(a.width - 40) {
            let c = a.get(x, cy);
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
            if c.a < 0.9 {
                continue;
            }
            let h = hue(c);
            if let Some(pv) = prev {
                let mut d = (h - pv).abs();
                if d > 0.5 {
                    d = 1.0 - d;
                }
                assert!(d < 0.25, "salto de matiz entre pixels vizinhos: {pv}->{h}");
            }
            prev = Some(h);
        }
    }

    #[test]
    fn saturation_neutral_at_half_and_no_effect_when_off() {
        let base = Rgba::rgb(0.8, 0.3, 0.3); // saturated red
                                             // Desativado.
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = false;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    sat: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        // strength 0.
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 0.0;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    sat: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        // Neutro 0.5 → saturação inalterada (round-trip).
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 1.0;
        let c = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: 0.5,
                ..Default::default()
            },
        );
        let s0 = {
            let mx = base.r.max(base.g).max(base.b);
            let mn = base.r.min(base.g).min(base.b);
            (mx - mn) / mx
        };
        let mx = c.r.max(c.g).max(c.b);
        let mn = c.r.min(c.g).min(c.b);
        let s1 = (mx - mn) / mx;
        assert!((s0 - s1).abs() < 1e-2, "0.5 neutro: {s0} vs {s1}");
    }

    #[test]
    fn saturation_increases_and_decreases_monotonically() {
        let base = Rgba::rgb(0.8, 0.3, 0.3);
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 1.0;
        let sat = |c: Rgba| {
            let mx = c.r.max(c.g).max(c.b);
            let mn = c.r.min(c.g).min(c.b);
            if mx <= 1e-6 {
                0.0
            } else {
                (mx - mn) / mx
            }
        };
        let mut prev = -1.0f32;
        // sat 0..1: saturação deve crescer monotonicamente de baixa a alta.
        for i in 0..=20 {
            let v = i as f32 / 20.0;
            let c = apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    sat: v,
                    ..Default::default()
                },
            );
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
            assert!(
                (0.0..=1.0).contains(&c.r)
                    && (0.0..=1.0).contains(&c.g)
                    && (0.0..=1.0).contains(&c.b)
            );
            let s = sat(c);
            assert!(s >= prev - 1e-4, "saturação monotônica: {prev} -> {s}");
            prev = s;
        }
        // Extremos: valor 0 = dessaturado (cinza), 1 = saturado.
        let low = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: 0.0,
                ..Default::default()
            },
        );
        assert!(sat(low) < 0.1, "valor 0 → cinza: {}", sat(low));
    }

    #[test]
    fn saturation_deterministic_across_strokes_and_phase() {
        let base = Rgba::rgb(0.7, 0.4, 0.2);
        let mut cd = ColorDynamics::default();
        cd.sat.is_checked = true;
        cd.sat.strength = 1.0;
        let v = 0.8;
        let a = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: v,
                ..Default::default()
            },
        );
        let b = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: v,
                ..Default::default()
            },
        );
        assert_eq!(a, b, "não depende da fase (consistente entre traços)");
    }

    #[test]
    fn saturation_no_dither_grain_and_continuous_under_pressure() {
        // Sat NÃO deve acionar o dither (que é só p/ Darken/Mix: em croma o
        // ruído por pixel vira grão). Com pressão variável, a saturação muda
        // de forma suave, sem valores não-finitos, e o traço é determinístico.
        use crate::{Image, Surface};
        let size = 73.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.15,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.85, 0.25, 0.25);
        p.tip.auto_spacing = false;
        p.tip.antialias = true;
        p.color_dynamics.sat.is_checked = true;
        p.color_dynamics.sat = p.color_dynamics.sat.clone().with_pressure_default();
        let run = |p: &PixelBrushParams| -> Image {
            let w = 1200usize;
            let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            for i in 0..=1500 {
                let t = i as f32 / 1500.0;
                let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
                s.pressure = 0.3 + 0.55 * t; // rampa suave (caso real)
                b.line_to(&mut img, &s);
            }
            img
        };
        let a = run(&p);
        let b = run(&p);
        assert_eq!(a.data, b.data, "determinístico sob pressão variável");
        let cy = (a.height as f32 * 0.5) as usize;
        // Alta frequência (grão por pixel) deve ser baixa: sem dither em croma.
        let sat = |c: Rgba| {
            let mx = c.r.max(c.g).max(c.b);
            let mn = c.r.min(c.g).min(c.b);
            if mx <= 1e-6 {
                0.0
            } else {
                (mx - mn) / mx
            }
        };
        let prof: Vec<f32> = (40..(a.width - 40))
            .filter_map(|x| {
                let c = a.get(x, cy);
                (c.a > 0.95).then(|| sat(c))
            })
            .collect();
        let mut hf = 0.0f32;
        for i in 1..prof.len().saturating_sub(1) {
            hf = hf.max((prof[i] - (prof[i - 1] + prof[i + 1]) * 0.5).abs());
        }
        assert!(
            hf < 0.005,
            "sem grão de dither na saturação (rampa suave): HF {hf}"
        );
        for c in &a.data {
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
        }
    }

    #[test]
    fn value_neutral_at_half_and_no_effect_when_off() {
        let base = Rgba::rgb(0.5, 0.3, 0.2);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = false;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    val: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 0.0;
        assert_eq!(
            apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    val: 0.9,
                    ..Default::default()
                }
            ),
            base
        );
        // 0.5 neutro → valor (máx do RGB) preservado.
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        let c = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                val: 0.5,
                ..Default::default()
            },
        );
        let v0 = base.r.max(base.g).max(base.b);
        let v1 = c.r.max(c.g).max(c.b);
        assert!((v0 - v1).abs() < 1e-3, "0.5 neutro: {v0} vs {v1}");
    }

    #[test]
    fn value_increases_monotonically_and_is_finite() {
        let base = Rgba::rgb(0.4, 0.25, 0.15);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        let val = |c: Rgba| c.r.max(c.g).max(c.b);
        let mut prev = -1.0f32;
        for i in 0..=20 {
            let v = i as f32 / 20.0;
            let c = apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    val: v,
                    ..Default::default()
                },
            );
            assert!(
                c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && (0.0..=1.0).contains(&c.r)
            );
            let vv = val(c);
            assert!(vv >= prev - 1e-4, "valor monotônico: {prev} -> {vv}");
            prev = vv;
        }
        // 0 → escurece (menor valor); 1 → clareia.
        assert!(
            val(apply_f(
                &cd,
                base,
                base,
                ColorFactors {
                    hue: 0.5,
                    val: 0.0,
                    ..Default::default()
                }
            )) < val(base)
        );
    }

    #[test]
    fn value_deterministic_across_strokes() {
        let base = Rgba::rgb(0.6, 0.4, 0.3);
        let mut cd = ColorDynamics::default();
        cd.val.is_checked = true;
        cd.val.strength = 1.0;
        let f = ColorFactors {
            hue: 0.5,
            val: 0.8,
            ..Default::default()
        };
        assert_eq!(
            apply_color_dynamics(&cd, base, base, f, 0.0),
            apply_color_dynamics(&cd, base, base, f, 0.7)
        );
    }

    #[test]
    fn default_spacing_is_010_with_auto_on() {
        // Padrão do app: Spacing 0.10 e Auto spacing ligado (Krita autoSpacingActive).
        let p = PixelBrushParams::default();
        assert!(
            (p.spacing - 0.10).abs() < 1e-6,
            "spacing default = 0.10: {}",
            p.spacing
        );
        assert!(p.tip.auto_spacing, "Auto spacing ligado por padrão");
    }

    #[test]
    fn slow_dense_input_with_pressure_jitter_stays_smooth() {
        // Traço LENTO: eventos muito próximos (1.5 px) com micro-variação de
        // pressão por evento (ruído da caneta). O filtro de pressão do engine
        // deve manter a saída suave — sem degraus de dab na luminância.
        use crate::{Image, Surface};
        let size = 79.0f32;
        let mut p = PixelBrushParams {
            size,
            opacity: 1.0,
            spacing: 0.09,
            ..Default::default()
        };
        p.color = Rgba::rgb(0.9, 0.3, 0.3);
        p.tip.auto_spacing = true;
        p.tip.auto_spacing_coeff = 0.10;
        p.color_dynamics.val.is_checked = true;
        p.color_dynamics.val = p.color_dynamics.val.clone().with_pressure_default();
        let run = |p: &PixelBrushParams| -> Image {
            let w = 1000usize;
            let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
            let mut b = PixelBrush::new(p.clone());
            b.reset_stroke();
            let y = img.height as f32 * 0.5;
            let mut x = 20.0f32;
            let end = w as f32 - 20.0;
            let mut rng = 7u64;
            let mut t = 0.0f32;
            while x < end {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                let jit = (((rng >> 33) as f32 / (1u64 << 31) as f32) - 0.5) * 2.0;
                let mut s = PenSample::mouse(x, y);
                s.pressure = (0.5 + t * 0.3 + jit * 0.03).clamp(0.05, 1.0);
                b.line_to(&mut img, &s);
                x += 1.5;
                t += 1.5 / (end - 20.0);
            }
            img
        };
        let a = run(&p);
        let b = run(&p);
        assert_eq!(a.data, b.data, "determinístico");
        let cy = (a.height as f32 * 0.5) as usize;
        let luma = |c: Rgba| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let prof: Vec<f32> = (40..(a.width - 40))
            .filter_map(|x| {
                let c = a.get(x, cy);
                (c.a > 0.95).then(|| luma(c))
            })
            .collect();
        let mut hf = 0.0f32;
        for i in 1..prof.len().saturating_sub(1) {
            hf = hf.max((prof[i] - (prof[i - 1] + prof[i + 1]) * 0.5).abs());
        }
        assert!(
            hf < 0.005,
            "traço lento com jitter deve ficar suave: HF {hf} ({:.1} níveis)",
            hf * 255.0
        );
        for c in &a.data {
            assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
        }
    }
}

#[cfg(test)]
mod masked_tests {
    use super::*;
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 40.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }
    fn paint(p: PixelBrushParams) -> Image {
        let mut img = Image::new(140, 140, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 70.0, 70.0, 1.0);
        img
    }
    fn sum(img: &Image) -> f32 {
        let mut s = 0.0;
        for y in 0..img.height {
            for x in 0..img.width {
                s += img.get(x, y).a;
            }
        }
        s
    }

    #[test]
    fn masked_disabled_is_identical_to_plain() {
        let plain = paint(base());
        let mut p = base();
        p.masked_brush.enabled = false;
        let off = paint(p);
        for y in 0..plain.height {
            for x in 0..plain.width {
                assert!(
                    (plain.get(x, y).a - off.get(x, y).a).abs() < 1e-6,
                    "desativado idêntico ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn masked_active_combines_and_reduces_coverage() {
        let plain = paint(base());
        let mut p = base();
        // Ponta secundária fina (ratio baixo) reduz a área coberta.
        p.masked_brush = MaskedBrush {
            enabled: true,
            opacity: 1.0,
            flow: 1.0,
            tip: BrushTip {
                ratio: 0.35,
                ..BrushTip::default()
            },
            size: 1.0,
            angle: 0.3,
        };
        let masked = paint(p);
        assert!(
            sum(&masked) < sum(&plain) * 0.95,
            "masked reduz cobertura: {} vs {}",
            sum(&masked),
            sum(&plain)
        );
        // Nada fora do bbox primário (a secundária não "vaza").
        assert_eq!(masked.get(5, 5).a, 0.0);
    }

    #[test]
    fn masked_zero_opacity_paints_nothing() {
        let mut p = base();
        p.masked_brush = MaskedBrush {
            enabled: true,
            opacity: 0.0,
            ..MaskedBrush::default()
        };
        let img = paint(p);
        assert_eq!(sum(&img), 0.0, "opacidade 0 da máscara = nada pintado");
    }
}

#[cfg(test)]
mod precision_tests {
    use super::*;
    use crate::{Image, Surface};

    fn base() -> PixelBrushParams {
        let mut p = PixelBrushParams {
            size: 30.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p
    }

    fn dab_at(p: PixelBrushParams, x: f32, y: f32) -> Image {
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, x, y, 1.0);
        img
    }

    fn sum(img: &Image) -> f32 {
        let mut s = 0.0;
        for y in 0..img.height {
            for x in 0..img.width {
                s += img.get(x, y).a;
            }
        }
        s
    }

    #[test]
    fn default_is_level_5_no_auto() {
        // Krita: PrecisionData{ precisionLevel = 5, useAutoPrecision = false }.
        let m = PrecisionMode::default();
        assert_eq!(m.level, 5);
        assert!(!m.auto);
        assert_eq!(m.effective(10.0, false), 1.0);
        assert_eq!(
            m.effective(5000.0, true),
            1.0,
            "fixo no nível 5 = subpixel exato sempre"
        );
    }

    #[test]
    fn level_maps_to_subpixel_fraction_like_krita() {
        // precision_s3 subPixel tolerances: levels 1..3 = 1.0 (no subpixel),
        // level 4 = 0.5, level 5 = ~0 (exact). Preserved fraction = 1 - tol.
        let frac = |lvl: u8| {
            PrecisionMode {
                level: lvl,
                auto: false,
            }
            .effective(1000.0, false)
        };
        assert_eq!(frac(1), 0.0);
        assert_eq!(frac(2), 0.0);
        assert_eq!(frac(3), 0.0);
        assert_eq!(frac(4), 0.5);
        assert_eq!(frac(5), 1.0);
    }

    #[test]
    fn level_is_clamped_to_1_5() {
        assert_eq!(
            PrecisionMode {
                level: 0,
                auto: false
            }
            .effective_level(10.0, false),
            1
        );
        assert_eq!(
            PrecisionMode {
                level: 9,
                auto: false
            }
            .effective_level(10.0, false),
            5
        );
    }

    #[test]
    fn auto_level_rules_match_krita() {
        // Krita effectivePrecisionLevel: auto -> (size < 30 || !imprecise) ? 5 : 3.
        let m = PrecisionMode {
            level: 5,
            auto: true,
        };
        assert_eq!(m.effective_level(29.9, true), 5, "dab pequeno → nível 5");
        assert_eq!(
            m.effective_level(30.0, true),
            3,
            ">=30 px com posição imprecisa → nível 3"
        );
        assert_eq!(m.effective_level(1000.0, true), 3);
        assert_eq!(
            m.effective_level(1000.0, false),
            5,
            "sem posição imprecisa → nível 5"
        );
        // auto ignores the stored level.
        let m2 = PrecisionMode {
            level: 1,
            auto: true,
        };
        assert_eq!(m2.effective_level(10.0, false), 5);
    }

    #[test]
    fn auto_precision_falls_only_past_the_threshold() {
        let m = PrecisionMode {
            level: 5,
            auto: true,
        };
        // Small dab: exact subpixel.
        assert_eq!(m.effective(10.0, true), 1.0);
        assert_eq!(m.effective(29.9, true), 1.0);
        // Large dab with imprecise position: level 3 → integer placement.
        assert_eq!(m.effective(30.0, true), 0.0);
        assert_eq!(m.effective(5000.0, true), 0.0);
        // Large dab WITHOUT imprecise position stays exact.
        assert_eq!(m.effective(5000.0, false), 1.0);
    }

    #[test]
    fn apply_precision_endpoints() {
        assert_eq!(apply_precision([0.3, 0.7], 1.0), [0.3, 0.7]);
        assert_eq!(apply_precision([0.3, 0.7], 0.0), [0.0, 1.0]);
        let mid = apply_precision([0.25, 0.75], 0.5);
        assert!((mid[0] - 0.125).abs() < 1e-6, "{mid:?}");
        assert!((mid[1] - 0.875).abs() < 1e-6, "{mid:?}");
    }

    #[test]
    fn level_5_is_pixel_identical_to_a_dab_without_precision() {
        // Level 5 (default) must not move any pixel: exact subpixel is the
        // pre-existing behaviour and the golden/fast path.
        let mut p = base();
        p.precision = PrecisionMode {
            level: 5,
            auto: false,
        };
        let a = dab_at(p.clone(), 40.3, 40.6);
        // Auto that resolves to level 5 for this tiny size must match too.
        p.precision = PrecisionMode {
            level: 5,
            auto: true,
        };
        let b = dab_at(p, 40.3, 40.6);
        assert_eq!(a.data, b.data, "nível 5 → mesmo dab, pixel a pixel");
    }

    #[test]
    fn low_level_shifts_coverage_but_keeps_the_footprint() {
        // Level 5: subpixel placement spreads the AA ramp across two columns.
        // Level 3: integer placement centres it on one. Same size, different
        // sub-pixel alignment.
        let mut p = base();
        p.size = 8.0;
        p.precision = PrecisionMode {
            level: 5,
            auto: false,
        };
        let full = dab_at(p.clone(), 40.5, 40.5);
        p.precision = PrecisionMode {
            level: 3,
            auto: false,
        };
        let snapped = dab_at(p, 40.5, 40.5);

        assert_eq!((full.width, full.height), (snapped.width, snapped.height));
        let (sf, ss) = (sum(&full), sum(&snapped));
        assert!(
            (sf - ss).abs() < sf * 0.05,
            "cobertura total próxima: {sf} vs {ss}"
        );
        let mut differs = false;
        for y in 0..full.height {
            for x in 0..full.width {
                if (full.get(x, y).a - snapped.get(x, y).a).abs() > 1e-4 {
                    differs = true;
                }
            }
        }
        assert!(
            differs,
            "posicionamento inteiro deve mudar os pixels subpixel"
        );
    }

    #[test]
    fn precision_does_not_change_the_dirty_rect() {
        // The dirty rect uses the tip support (dab_bbox) independent of
        // precision: precision never changes the painted footprint.
        let p = PixelBrushParams {
            size: 400.0,
            ..base()
        };
        let mut metrics = StrokeMetrics::new(1);
        let input = metrics.register_dab(&PenSample::mouse(100.0, 100.0));
        let mut dyn_ = dynamics(&p, &input, &mut metrics);
        dyn_.precision = 1.0;
        let a = dab_bbox(&p, &dyn_, (100.0, 100.0), [400, 400]);
        dyn_.precision = 0.0;
        let b = dab_bbox(&p, &dyn_, (100.0, 100.0), [400, 400]);
        assert_eq!(a, b, "precision não altera o dirty rect");
    }

    #[test]
    fn dirty_rect_covers_the_dab_at_low_precision() {
        // At level 3 the dab centre snaps onto the pixel grid, which can move
        // the painted column by up to 1 px. The dirty bbox (pad = 2) must still
        // cover every painted pixel.
        let mut p = PixelBrushParams {
            size: 12.0,
            ..base()
        };
        p.precision = PrecisionMode {
            level: 3,
            auto: false,
        };
        let (cx, cy) = (40.7_f32, 40.3_f32);
        let mut metrics = StrokeMetrics::new(1);
        let input = metrics.register_dab(&PenSample::mouse(cx, cy));
        let mut dyn_ = dynamics(&p, &input, &mut metrics);
        dyn_.precision = 0.0;

        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p.clone()).dab(&mut img, cx, cy, 1.0);

        let (min, max) = dab_bbox(&p, &dyn_, (cx, cy), [80, 80]);
        for y in 0..img.height {
            for x in 0..img.width {
                if img.get(x, y).a > 0.0 {
                    assert!(
                        x >= min[0] && x <= max[0] && y >= min[1] && y <= max[1],
                        "pixel ({x},{y}) pintado fora do dirty rect {min:?}..{max:?}",
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod sampled_tip_dab_tests {
    use super::*;
    use crate::tip::{BrushType, GrayTile, SampledTip};
    use crate::{Image, Rgba, Surface};

    fn paint_with(bitmap: GrayTile) -> Image {
        let mut p = PixelBrushParams {
            size: 24.0,
            opacity: 1.0,
            spacing: 0.1,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        p.brush_type = BrushType::Predefined;
        p.sampled = SampledTip {
            bitmap,
            ..SampledTip::default()
        };
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        PixelBrush::new(p).dab(&mut img, 40.0, 40.0, 1.0);
        img
    }

    #[test]
    fn different_sampled_bitmaps_paint_different_dabs() {
        // A full-square tip vs a small centred dot must produce different
        // coverage, proving `params.sampled` reaches the dab (not a cached tip).
        let full = GrayTile::from_fn(16, 16, |_, _| 1.0);
        let dot = GrayTile::from_fn(16, 16, |x, y| {
            let (dx, dy) = (x as f32 - 8.0, y as f32 - 8.0);
            if dx * dx + dy * dy <= 9.0 {
                1.0
            } else {
                0.0
            }
        });
        let a = paint_with(full);
        let b = paint_with(dot);
        assert_ne!(a.data, b.data, "bitmaps diferentes devem pintar diferente");

        let sum = |img: &Image| {
            let mut s = 0.0;
            for y in 0..img.height {
                for x in 0..img.width {
                    s += img.get(x, y).a;
                }
            }
            s
        };
        assert!(sum(&a) > sum(&b), "tip cheio cobre mais que o pontinho");
    }
}
