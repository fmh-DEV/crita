//! Brush-parameter and configuration types for the Pixel engine (Krita paint
//! op settings): the dab `Texture`, source/painting modes, `ColorDynamics`,
//! `Airbrush`, `MaskedBrush`, `AutoMix`, `PixelBrushParams` itself, and the
//! `PrecisionMode` (subpixel placement). Pure data + `Default`/impls; no
//! per-dab work, no allocation.

use crate::color::ColorMixMode;
use crate::mask::BrushTip;
use crate::sensors::{CurveOption, MirrorOption, SensorInput, StrokeMetrics};
use crate::stabilization::Stabilization;
use crate::surface::{Rgba, SampleMode};
use crate::tip::{BrushType, GrayTile, SampledTip};

/// Textura do dab (Krita: `KisTextureOptionData` / `KisTexturingProperties`).
/// Modula a cobertura do dab por um padrão ou bitmap em *tile*, casado às
/// coordenadas do canvas (não ao dab). Desativada (default) = caminho rápido,
/// sem amostragem.
#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    /// Krita: `isEnabled` (`Texture/Pattern/Enabled`).
    pub enabled: bool,
    /// Padrão procedural (Krita usa uma imagem `textureData`; aqui um padrão
    /// determinístico, portável e sem recursos externos).
    pub pattern: TexturePattern,
    /// Imagem de textura importada (`.pat`/`.png`), se houver — tem precedência
    /// sobre o padrão procedural quando presente (Krita: `textureData`). O
    /// `GrayTile` é compartilhado por `Arc`, então nenhuma alocação por dab.
    /// `None` = usar `pattern`.
    pub bitmap: Option<GrayTile>,
    /// Krita: `strength` — quanto o padrão modula a máscara, 0..1. 0 = noop.
    pub strength: f32,
    /// Multiplicador do tamanho **nativo** da textura: `1.0` = 1 texel da
    /// textura por 1 px do canvas (Krita: `Texture/Pattern/Scale`). `0.01..=10.0`.
    pub scale: f32,
    /// Multiplicador de escala aplicado junto a [`scale`](Self::scale)
    /// (Krita: o combo `x0.1 / x1 / x10` da UI). Efetivo =
    /// `scale × scale_multiplier.factor()`.
    pub scale_multiplier: TextureScaleMult,
    /// Modo de aplicação da amostra sobre a cobertura (Krita: `TexturingMode`).
    pub mode: TexturingMode,
    /// Krita: `SoftTexturing` — suaviza a transição do modo sobre a borda do dab
    /// em vez de um corte duro.
    pub soft_texturing: bool,
    /// Ajuste de brilho da amostra, `-1.0..=1.0` (Krita: `Brightness`).
    pub brightness: f32,
    /// Ajuste de contraste, `0.0..=2.0` (Krita: `Contrast`).
    pub contrast: f32,
    /// Ponto neutro em torno do qual brilho/contraste operam, `0.0..=1.0`
    /// (Krita: `NeutralPoint`).
    pub neutral_point: f32,
    /// Corte dos extremos da amostra (Krita: `CutoffPolicy`).
    pub cutoff_policy: CutoffPolicy,
    /// Início do corte, `0..=255` (Krita: `CutoffLeft`).
    pub cutoff_left: u8,
    /// Fim do corte, `0..=255` (Krita: `CutoffRight`).
    pub cutoff_right: u8,
    /// Deslocamento fixo do padrão em px (Krita: `Texture/Pattern/OffsetX/Y`) —
    /// o valor mostrado pelos sliders `Horizontal/Vertical Offset`, usado como
    /// offset direto quando o eixo **não** é aleatório.
    pub offset: (f32, f32),
    /// Limite máximo do sorteio por traço em px (Krita:
    /// `Texture/Pattern/MaximumOffsetX/Y`), usado **só** quando `random_offset_*`
    /// está ligado (`0` = usa a largura/altura do bitmap, ou 256 p/ procedural).
    /// Separado de `offset` — Krita guarda os dois em campos distintos.
    pub max_offset: (f32, f32),
    /// Sorteia um deslocamento X por traço em `0..=max_offset.0` (Krita:
    /// `isRandomOffsetX`). O slider mostra `offset.0` enquanto o sorteio usa
    /// `max_offset.0`, como no Krita.
    pub random_offset_x: bool,
    /// Sorteia um deslocamento Y por traço em `0..=max_offset.1` (Krita:
    /// `isRandomOffsetY`).
    pub random_offset_y: bool,
    /// Inverte a amostra (`t = 1 - t`) (Krita: `Invert`).
    pub invert: bool,
    /// Inverte a amostra só em traços de apagar (Krita: `AutoInvertForEraser`).
    pub auto_invert_for_eraser: bool,
}

impl Default for Texture {
    /// Krita "Texture/Options" defaults (a texture switched on): Scale `1.00`
    /// `x1`, Multiply, Brightness `0.00`, Contrast `1.00`, Neutral point `0.50`,
    /// cutoff disabled (`0..255`), no offset, not inverted.
    fn default() -> Self {
        Texture {
            enabled: false,
            pattern: TexturePattern::Checker,
            bitmap: None,
            strength: 0.0,
            scale: 1.0,
            scale_multiplier: TextureScaleMult::X1,
            mode: TexturingMode::Multiply,
            soft_texturing: false,
            brightness: 0.0,
            contrast: 1.0,
            neutral_point: 0.5,
            cutoff_policy: CutoffPolicy::Disabled,
            cutoff_left: 0,
            cutoff_right: 255,
            offset: (0.0, 0.0),
            max_offset: (0.0, 0.0),
            random_offset_x: false,
            random_offset_y: false,
            invert: false,
            auto_invert_for_eraser: false,
        }
    }
}

impl Texture {
    /// Ativa só quando ligada E com força > 0 (senão o fast path roda intacto).
    pub fn is_active(&self) -> bool {
        self.enabled && self.strength > 0.0
    }

    /// Multiplicador de escala efetivo (`scale × combo`), nunca abaixo de
    /// `0.01` para evitar divisão por zero no sampling.
    pub fn effective_scale(&self) -> f32 {
        let s = if self.scale.is_finite() {
            self.scale
        } else {
            1.0
        };
        (s * self.scale_multiplier.factor()).max(0.01)
    }

    /// Adjusts a raw sample `t` (0..1) in Krita's exact order
    /// (`KisTextureMaskInfo::mask()`, KisTextureMaskInfo.cpp:185-233):
    ///   1. subtract `brightness` (Krita SUBTRACTS it — a positive brightness
    ///      DARKENS the mask),
    ///   2. apply `contrast` pivoted at a FIXED 0.5 (`(t-0.5)*contrast+0.5`),
    ///   3. invert (and auto-invert when erasing),
    ///   4. piecewise `neutral_point` remap (`v/(2n)` below n, `0.5+(v-n)/(2-2n)`
    ///      above — preserves detail without clipping),
    ///   5. Cutoff (`CutoffPattern`).
    pub fn adjust(&self, t: f32, erasing: bool) -> f32 {
        let mut t = t.clamp(0.0, 1.0);
        let brightness = if self.brightness.is_finite() {
            self.brightness.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let contrast = if self.contrast.is_finite() {
            self.contrast
        } else {
            1.0
        };
        // 1. Brightness SUBTRACTS (Krita: `maskValue = maskValue - m_brightness`).
        t -= brightness;
        // 2. Contrast pivots at 0.5 (Krita: `((maskValue - 0.5)*contrast)+0.5`).
        t = (t - 0.5) * contrast + 0.5;
        t = t.clamp(0.0, 1.0);
        // 3. Invert after brightness/contrast.
        if self.invert ^ (erasing && self.auto_invert_for_eraser) {
            t = 1.0 - t;
        }
        // 4. Piecewise neutral-point remap (n==0.5 → identity; n==1 → t/(2);
        //    n==0 → else-branch → 0.5 + (t-0)/(2) = 0.5 + t/2).
        let n = self.neutral_point.clamp(0.0, 1.0);
        t = if n >= 1.0 || (n > 0.0 && t <= n) {
            t / (2.0 * n)
        } else {
            0.5 + (t - n) / (2.0 - 2.0 * n)
        };
        t = t.clamp(0.0, 1.0);
        // 5. Cutoff (`KisTextureMaskInfo.cpp:221-226`, m_cutoffPolicy == 2 /
        // CutoffPattern): values outside [cutoff_lo, cutoff_hi] become
        // OPACITY_OPAQUE_F (1.0); values inside stay untouched.
        if self.cutoff_policy == CutoffPolicy::CutoffPattern
            && (t < self.cutoff_lo() || t > self.cutoff_hi())
        {
            t = 1.0;
        }
        t
    }

    pub fn cutoff_lo(&self) -> f32 {
        f32::from(self.cutoff_left) / 255.0
    }

    pub fn cutoff_hi(&self) -> f32 {
        f32::from(self.cutoff_right) / 255.0
    }
}

/// Rampa linear do corte: `lo`..`hi` mapeado para `0`..`1` (Krita's
/// `KisTextureOption::cutoffToTransparent` mix), monotônica e limitada em
/// 0..1. Amostras acima de `hi` viram 1 (cobertura preservada), abaixo de `lo`
/// viram 0 (cobertura removida).
#[inline]
pub fn cut(t: f32, lo: f32, hi: f32) -> f32 {
    let (lo, hi) = (lo.clamp(0.0, 1.0), hi.clamp(0.0, 1.0));
    if hi <= lo {
        return if t >= hi { 1.0 } else { 0.0 };
    }
    ((t - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// Multiplicador de escala da textura (Krita's `x0.1 / x1 / x10` combo).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextureScaleMult {
    X0_1,
    #[default]
    X1,
    X10,
}

impl TextureScaleMult {
    pub fn factor(self) -> f32 {
        match self {
            TextureScaleMult::X0_1 => 0.1,
            TextureScaleMult::X1 => 1.0,
            TextureScaleMult::X10 => 10.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextureScaleMult::X0_1 => "x0.1",
            TextureScaleMult::X1 => "x1",
            TextureScaleMult::X10 => "x10",
        }
    }

    /// Krita's combo order.
    pub const ALL: [TextureScaleMult; 3] = [
        TextureScaleMult::X0_1,
        TextureScaleMult::X1,
        TextureScaleMult::X10,
    ];
}

/// Como a amostra da textura modifica a cobertura do dab (Krita:
/// `KisTextureOptionData::TexturingMode`). The integer indices match the `.kpp`
/// `Texture/Pattern/TexturingMode` value EXACTLY as Krita 5 numbers them (see
/// `KisTextureOptionData.h`): MULTIPLY=0, SUBTRACT=1, LIGHTNESS=2, GRADIENT=3,
/// DARKEN=4, OVERLAY=5, COLOR_DODGE=6, COLOR_BURN=7, LINEAR_DODGE=8,
/// LINEAR_BURN=9, HARD_MIX_PHOTOSHOP=10, HARD_MIX_SOFTER_PHOTOSHOP=11, HEIGHT=12,
/// LINEAR_HEIGHT=13, HEIGHT_PHOTOSHOP=14, LINEAR_HEIGHT_PHOTOSHOP=15.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum TexturingMode {
    /// `MULTIPLY` (0, default): `msk *= 1 - strength·(1 - t)`.
    #[default]
    Multiply = 0,
    /// `SUBTRACT` (1): `msk = (msk - strength·(1 - t)).max(0)`.
    Subtract = 1,
    /// `LIGHTNESS` / Lightness Map (2): Krita applies *lightness only* (no
    /// alpha change). Not modeled yet — the importer reports it.
    Lightness = 2,
    /// `GRADIENT` / Gradient Map (3): recolours, no alpha change. Not modeled.
    Gradient = 3,
    /// `DARKEN` (4): tonal minimum, `msk = min(msk, 1 - strength·(1 - t))`.
    Darken = 4,
    /// `OVERLAY` (5): overlay blend of the sample over the mask.
    Overlay = 5,
    /// `COLOR_DODGE` (6).
    ColorDodge = 6,
    /// `COLOR_BURN` (7).
    ColorBurn = 7,
    /// `LINEAR_DODGE` (8).
    LinearDodge = 8,
    /// `LINEAR_BURN` (9).
    LinearBurn = 9,
    /// `HARD_MIX_PHOTOSHOP` (10): binary around the neutral point.
    HardMixPhotoshop = 10,
    /// `HARD_MIX_SOFTER_PHOTOSHOP` (11): softer hard mix (reported, not modeled).
    HardMixSofterPhotoshop = 11,
    /// `HEIGHT` (12): the sample caps the mask.
    Height = 12,
    /// `LINEAR_HEIGHT` (13): linear height (`msk - (1 - t)`).
    LinearHeight = 13,
    /// `HEIGHT_PHOTOSHOP` (14): height with AA-friendly combination.
    HeightPhotoshop = 14,
    /// `LINEAR_HEIGHT_PHOTOSHOP` (15): reported, not modeled.
    LinearHeightPhotoshop = 15,
}

impl TexturingMode {
    pub fn label(self) -> &'static str {
        match self {
            TexturingMode::Multiply => "Multiply",
            TexturingMode::Subtract => "Subtract",
            TexturingMode::Lightness => "Lightness Map",
            TexturingMode::Gradient => "Gradient Map",
            TexturingMode::Darken => "Darker Color",
            TexturingMode::Overlay => "Overlay",
            TexturingMode::ColorDodge => "Color Dodge",
            TexturingMode::ColorBurn => "Color Burn",
            TexturingMode::LinearDodge => "Linear Dodge",
            TexturingMode::LinearBurn => "Linear Burn",
            TexturingMode::HardMixPhotoshop => "Hard Mix (Photoshop)",
            TexturingMode::HardMixSofterPhotoshop => "Hard Mix Softer (Photoshop)",
            TexturingMode::Height => "Height",
            TexturingMode::LinearHeight => "Linear Height",
            TexturingMode::HeightPhotoshop => "Height (Photoshop)",
            TexturingMode::LinearHeightPhotoshop => "Linear Height (Photoshop)",
        }
    }

    /// Krita's dropdown order (indices == `.kpp` values).
    pub const ALL: [TexturingMode; 16] = [
        TexturingMode::Multiply,
        TexturingMode::Subtract,
        TexturingMode::Lightness,
        TexturingMode::Gradient,
        TexturingMode::Darken,
        TexturingMode::Overlay,
        TexturingMode::ColorDodge,
        TexturingMode::ColorBurn,
        TexturingMode::LinearDodge,
        TexturingMode::LinearBurn,
        TexturingMode::HardMixPhotoshop,
        TexturingMode::HardMixSofterPhotoshop,
        TexturingMode::Height,
        TexturingMode::LinearHeight,
        TexturingMode::HeightPhotoshop,
        TexturingMode::LinearHeightPhotoshop,
    ];

    /// Whether the engine models this mode's alpha effect. `LIGHTNESS`,
    /// `GRADIENT` (colour only), `COLOR_DODGE` and the unported hard-mix modes
    /// are not modeled; the importer reports them instead of silently mapping
    /// them to a wrong mode.
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            TexturingMode::Multiply
                | TexturingMode::Subtract
                | TexturingMode::Darken
                | TexturingMode::Overlay
                | TexturingMode::ColorBurn
                | TexturingMode::Height
                | TexturingMode::LinearHeight
                | TexturingMode::HeightPhotoshop
                | TexturingMode::LinearHeightPhotoshop
        )
    }

    /// From the Krita `.kpp` integer (unknown values fall back to MULTIPLY).
    pub fn from_index(v: i64) -> TexturingMode {
        match v {
            1 => TexturingMode::Subtract,
            2 => TexturingMode::Lightness,
            3 => TexturingMode::Gradient,
            4 => TexturingMode::Darken,
            5 => TexturingMode::Overlay,
            6 => TexturingMode::ColorDodge,
            7 => TexturingMode::ColorBurn,
            8 => TexturingMode::LinearDodge,
            9 => TexturingMode::LinearBurn,
            10 => TexturingMode::HardMixPhotoshop,
            11 => TexturingMode::HardMixSofterPhotoshop,
            12 => TexturingMode::Height,
            13 => TexturingMode::LinearHeight,
            14 => TexturingMode::HeightPhotoshop,
            15 => TexturingMode::LinearHeightPhotoshop,
            _ => TexturingMode::Multiply,
        }
    }

    /// Parses a `.kpp` value as either an integer or the Krita enum name.
    pub fn from_str_or_index(s: &str) -> TexturingMode {
        let t = s.trim();
        if let Ok(v) = t.parse::<i64>() {
            return TexturingMode::from_index(v);
        }
        match t.to_ascii_uppercase().replace(' ', "_").as_str() {
            "SUBTRACT" => TexturingMode::Subtract,
            "LIGHTNESS" | "LIGHTNESS_MAP" | "LIGHTNESSMAP" => TexturingMode::Lightness,
            "GRADIENT" | "GRADIENT_MAP" | "GRADIENTMAP" => TexturingMode::Gradient,
            "DARKEN" | "DARKERCOLOR" | "DARKER_COLOR" => TexturingMode::Darken,
            "OVERLAY" => TexturingMode::Overlay,
            "COLOR_DODGE" | "COLORDODGE" | "DODGE" => TexturingMode::ColorDodge,
            "COLOR_BURN" | "COLORBURN" | "BURN" => TexturingMode::ColorBurn,
            "LINEAR_DODGE" | "LINEARDODGE" => TexturingMode::LinearDodge,
            "LINEAR_BURN" | "LINEARBURN" => TexturingMode::LinearBurn,
            "HARD_MIX_PHOTOSHOP" | "HARDMIXPHOTOSHOP" | "HARD_MIX" | "HARDMIX" => {
                TexturingMode::HardMixPhotoshop
            }
            "HARD_MIX_SOFTER_PHOTOSHOP" | "HARDMIXSOFTERPHOTOSHOP" => {
                TexturingMode::HardMixSofterPhotoshop
            }
            "HEIGHT" => TexturingMode::Height,
            "LINEAR_HEIGHT" | "LINEARHEIGHT" => TexturingMode::LinearHeight,
            "HEIGHT_PHOTOSHOP" | "HEIGHTPHOTOSHOP" => TexturingMode::HeightPhotoshop,
            "LINEAR_HEIGHT_PHOTOSHOP" | "LINEARHEIGHTPHOTOSHOP" => {
                TexturingMode::LinearHeightPhotoshop
            }
            _ => TexturingMode::Multiply,
        }
    }
}

/// Corte dos extremos da amostra (Krita: `CutoffPolicy`). The integer indices
/// match the `.kpp` `Texture/Pattern/CutoffPolicy` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum CutoffPolicy {
    /// `CUTOFF_DISABLED` (0, default).
    #[default]
    Disabled = 0,
    /// `CUTOFF_BRUSH` (1): the cut applies to the resulting brush mask.
    CutoffBrush = 1,
    /// `CUTOFF_PATTERN` (2): the cut remaps the sampled pattern.
    CutoffPattern = 2,
}

impl CutoffPolicy {
    pub fn label(self) -> &'static str {
        match self {
            CutoffPolicy::Disabled => "Cut Off Disabled",
            CutoffPolicy::CutoffBrush => "Cut Off Brush",
            CutoffPolicy::CutoffPattern => "Cut Off Pattern",
        }
    }

    pub const ALL: [CutoffPolicy; 3] = [
        CutoffPolicy::Disabled,
        CutoffPolicy::CutoffBrush,
        CutoffPolicy::CutoffPattern,
    ];

    pub fn from_index(v: i64) -> CutoffPolicy {
        match v {
            1 => CutoffPolicy::CutoffBrush,
            2 => CutoffPolicy::CutoffPattern,
            _ => CutoffPolicy::Disabled,
        }
    }

    pub fn from_str_or_index(s: &str) -> CutoffPolicy {
        let t = s.trim();
        if let Ok(v) = t.parse::<i64>() {
            return CutoffPolicy::from_index(v);
        }
        match t.to_ascii_uppercase().as_str() {
            "CUTOFF_BRUSH" => CutoffPolicy::CutoffBrush,
            "CUTOFF_PATTERN" => CutoffPolicy::CutoffPattern,
            _ => CutoffPolicy::Disabled,
        }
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
pub(crate) const AIRBRUSH_MAX_DABS_PER_EMIT: u32 = 1024;
/// Clamp do `dt` aceito por frame (s). Um stall longo (janela minimizada,
/// breakpoint, thread travada) não pode virar um *burst* de milhares de dabs:
/// cada frame contribui no máximo `AIRBRUSH_DT_CLAMP_S` s e o resto é
/// descartado (shedding), como o Krita corta o `effectiveRateMs` do frame.
pub(crate) const AIRBRUSH_DT_CLAMP_S: f32 = 1.0;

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
        // no máximo do range (1.0). Rate fixo default = 60 dab/s. "Override
        // spacing" (`ignoreSpacing`) nasce **desmarcado** no Krita
        // (KisAirbrushOptionData: getBool(..., false)).
        let mut option = CurveOption::new("Rate");
        option.is_checked = false;
        Airbrush {
            enabled: false,
            rate: 60.0,
            override_spacing: false,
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

/// How the secondary tip is combined with the primary (Krita by default;
/// the CSP/Photoshop "dual brush" behavior is an optional, mutually exclusive
/// alternative).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaskingBehavior {
    /// 100% Krita (`KisMaskingBrushRenderer` + `KisMaskingBrushCompositeOp`):
    /// `opacity`/`flow` paint the `MaskingBuffer` via AlphaDarken
    /// (`alpha_darken_alpha`); the Blending Mode combines `dst` and `src`
    /// directly. E.g. Multiply with `opacity = 0.32` gives `0.0` outside the
    /// mask and at most `0.32` inside it.
    #[default]
    Krita,
    /// CSP / Photoshop "dual brush": `flow` accumulates secondary coverage to
    /// 1.0 in the buffer; `opacity` controls how strongly the blended result
    /// replaces the primary: `dst + opacity * (blended(dst, src) - dst)`.
    CspPhotoshop,
}

/// Composição entre a cobertura primária (`dst`) e a secundária acumulada
/// (`src`) da Masked Brush (Krita: `KisMaskingBrushCompositeOpFactory`). Os
/// nomes/ordem seguem o dropdown do Krita; operam em `0.0..=1.0` e são
/// protegidos contra 0/0 e NaN (fórmulas de `KoCompositeOpFunctions.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MaskingCompositeOp {
    /// `COMPOSITE_MULT` (default): `dst * src`.
    #[default]
    Multiply,
    /// `COMPOSITE_DARKEN`: `min(dst, src)`.
    Darken,
    /// `COMPOSITE_OVERLAY` (`cfOverlay`).
    Overlay,
    /// `COMPOSITE_COLOR_DODGE` (`cfColorDodge`).
    ColorDodge,
    /// `COMPOSITE_BURN` (`cfColorBurn`).
    Burn,
    /// `COMPOSITE_LINEAR_BURN`: `(dst + src - 1).max(0)`.
    LinearBurn,
    /// `COMPOSITE_LINEAR_DODGE`: `(dst + src).min(1)`.
    LinearDodge,
    /// `COMPOSITE_HARD_MIX` (`CFHardMixPhotoshop`): `1` if `dst+src >= 1` else `0`.
    HardMix,
    /// `COMPOSITE_HARD_MIX_SOFTER` (`CFHardMixSofterPhotoshop`):
    /// `clamp(3*dst - 2*(1 - src))` — the antialiased Photoshop hard mix.
    HardMixSofter,
    /// `COMPOSITE_SUBTRACT` (`cfSubtract`): `(dst - src).max(0)`.
    Subtract,
}

impl MaskingCompositeOp {
    /// Parses a Krita `MaskingCompositeOp` id (case-insensitive; accepts the
    /// `.kpp` strings like `"dodge"`, `"multiply"`, `"linear_dodge"`, …).
    /// Returns `None` for an unknown mode (caller reports it unsupported).
    pub fn from_krita_id(id: &str) -> Option<MaskingCompositeOp> {
        Some(match id.trim().to_ascii_lowercase().as_str() {
            "mul" | "mult" | "multiply" => MaskingCompositeOp::Multiply,
            "darken" => MaskingCompositeOp::Darken,
            "overlay" => MaskingCompositeOp::Overlay,
            "dodge" | "color_dodge" | "colordodge" => MaskingCompositeOp::ColorDodge,
            "burn" | "color_burn" | "colorburn" => MaskingCompositeOp::Burn,
            "linear_burn" => MaskingCompositeOp::LinearBurn,
            "linear_dodge" | "lighter" => MaskingCompositeOp::LinearDodge,
            "hard_mix" | "hard_mix_photoshop" => MaskingCompositeOp::HardMix,
            "hard_mix_softer" | "hard_mix_softer_photoshop" => MaskingCompositeOp::HardMixSofter,
            "subtract" => MaskingCompositeOp::Subtract,
            _ => return None,
        })
    }

    /// `blended(dst, src)` — the pure operator (both `0..=1`, clamped).
    #[inline]
    pub fn blended(self, dst: f32, src: f32) -> f32 {
        let d = dst.clamp(0.0, 1.0);
        let s = src.clamp(0.0, 1.0);
        match self {
            MaskingCompositeOp::Multiply => d * s,
            MaskingCompositeOp::Darken => d.min(s),
            MaskingCompositeOp::Overlay => {
                if d < 0.5 {
                    2.0 * d * s
                } else {
                    1.0 - 2.0 * (1.0 - d) * (1.0 - s)
                }
            }
            MaskingCompositeOp::ColorDodge => {
                if d <= 0.0 {
                    0.0
                } else if s >= 1.0 {
                    1.0
                } else {
                    (d / (1.0 - s)).min(1.0)
                }
            }
            MaskingCompositeOp::Burn => {
                if d >= 1.0 {
                    1.0
                } else if s <= 0.0 {
                    0.0
                } else {
                    (1.0 - (1.0 - d) / s).max(0.0)
                }
            }
            MaskingCompositeOp::LinearBurn => (d + s - 1.0).max(0.0),
            MaskingCompositeOp::LinearDodge => (d + s).min(1.0),
            MaskingCompositeOp::HardMix => {
                // Krita `CFHardMixPhotoshop::composeChannel` (STRICT `>`).
                if d + s > 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
            MaskingCompositeOp::HardMixSofter => (3.0 * d - 2.0 * (1.0 - s)).clamp(0.0, 1.0),
            MaskingCompositeOp::Subtract => (d - s).max(0.0),
        }
    }

    /// CSP/Photoshop composition: `dst + opacity * (blended - dst)` (opacity 0 ⇒
    /// the primary is untouched). Used only in `MaskingBehavior::CspPhotoshop`.
    #[inline]
    pub fn combine(self, dst: f32, src: f32, opacity: f32) -> f32 {
        let blended = self.blended(dst, src);
        let o = opacity.clamp(0.0, 1.0);
        (dst + o * (blended - dst)).clamp(0.0, 1.0)
    }

    pub fn label(self) -> &'static str {
        match self {
            MaskingCompositeOp::Multiply => "Multiply",
            MaskingCompositeOp::Darken => "Darken",
            MaskingCompositeOp::Overlay => "Overlay",
            MaskingCompositeOp::ColorDodge => "Color Dodge",
            MaskingCompositeOp::Burn => "Burn",
            MaskingCompositeOp::LinearBurn => "Linear Burn",
            MaskingCompositeOp::LinearDodge => "Linear Dodge",
            MaskingCompositeOp::HardMix => "Hard Mix (Photoshop)",
            MaskingCompositeOp::HardMixSofter => "Hard Mix Softer (Photoshop)",
            MaskingCompositeOp::Subtract => "Subtract",
        }
    }

    /// Krita's dropdown order.
    pub const ALL: [MaskingCompositeOp; 10] = [
        MaskingCompositeOp::Multiply,
        MaskingCompositeOp::Darken,
        MaskingCompositeOp::Overlay,
        MaskingCompositeOp::ColorDodge,
        MaskingCompositeOp::Burn,
        MaskingCompositeOp::LinearBurn,
        MaskingCompositeOp::LinearDodge,
        MaskingCompositeOp::HardMix,
        MaskingCompositeOp::HardMixSofter,
        MaskingCompositeOp::Subtract,
    ];
}

/// Segunda ponta completa da Masked Brush (Krita: `MaskingBrushData` +
/// `KisMaskingBrushRenderer`): tem a própria tip (Auto/Predefined/Text), o
/// próprio diâmetro, spacing e dinâmicas (opacity/flow/size/ratio/rotation/
/// mirror/scatter). A cobertura acumulada (`src`) é combinada com a primária
/// por um `MaskingCompositeOp`. Desligada = fast path (nenhum custo).
#[derive(Clone, Debug, PartialEq)]
pub struct MaskedBrush {
    pub enabled: bool,
    /// Krita (default) vs CSP/Photoshop dual-brush behavior (mutually exclusive).
    pub behavior: MaskingBehavior,
    /// Composição contra a cobertura primária (default `Multiply`).
    pub composite_op: MaskingCompositeOp,
    /// Tipo da ponta secundária (Auto/Predefined/Text), como a primária.
    pub brush_type: BrushType,
    /// Ponta procedural da secundária (espelha `PixelBrushParams.tip`).
    pub tip: BrushTip,
    /// Ponta amostrada da secundária (Predefined/Text).
    pub sampled: SampledTip,
    /// Diâmetro próprio da ponta secundária, em px.
    pub size: f32,
    /// Quando true, o diâmetro segue o do pincel principal por `master_size_ratio`
    /// (Krita: `useMasterSize` + `masterSizeCoeff`).
    pub use_master_size: bool,
    /// Razão `mask.size / primary.size` quando `use_master_size` (Krita: coeff).
    pub master_size_ratio: f32,
    /// Spacing próprio da segunda ponta (fração do diâmetro). O `tip.auto_spacing`
    /// continua valendo.
    pub spacing: f32,
    /// Opacidade da mistura na composição final (`combine`, 0..1; 0 = primária
    /// intacta). Krita: slider "Opacity" do Masked Brush.
    pub opacity: f32,
    pub opacity_option: CurveOption,
    /// Flow interno do acúmulo no buffer de máscara (AlphaDarken do renderer).
    pub flow: f32,
    pub flow_option: CurveOption,
    pub size_option: CurveOption,
    pub ratio_option: CurveOption,
    pub rotation_option: CurveOption,
    pub mirror_option: MirrorOption,
    pub scatter_option: CurveOption,
    pub scatter_x: bool,
    pub scatter_y: bool,
    /// Krita: `MaskingBrush/Preset/Spacing/Isotropic` — same step on both axes
    /// (based on the larger) instead of the anisotropic ellipse. Default `false`
    /// (Krita's default is anisotropic), matching current behavior.
    pub isotropic_spacing: bool,
}

impl Default for MaskedBrush {
    fn default() -> Self {
        // Defaults coerentes com o Krita: desligada, Multiply, diâmetro 24 px,
        // spacing 0.10, opacity/flow 1.0, size-opção com Pressure (como o Krita).
        MaskedBrush {
            enabled: false,
            behavior: MaskingBehavior::Krita,
            composite_op: MaskingCompositeOp::Multiply,
            brush_type: BrushType::Auto,
            tip: BrushTip::default(),
            sampled: SampledTip::default(),
            size: 24.0,
            use_master_size: false,
            master_size_ratio: 1.0,
            spacing: 0.10,
            opacity: 1.0,
            opacity_option: mask_not_checkable("maskopacity"),
            flow: 1.0,
            flow_option: mask_not_checkable("maskflow"),
            // Krita: the secondary tip's dynamics options are only ON when the
            // .kpp marks them (e.g. `MaskingBrush/Preset/PressureSize`). The
            // engine default has them all OFF — `CurveOption::new` starts
            // `is_checked = true` (a sensible NEW-option default), so uncheck
            // explicitly. `size_option` keeps a Pressure sensor as its initial
            // seed for when the preset enables it, but stays `is_checked=false`
            // until a preset turns it on.
            size_option: {
                let mut o = CurveOption::new("masksize").with_pressure_default();
                o.is_checked = false;
                o
            },
            ratio_option: {
                let mut o = CurveOption::new("maskratio");
                o.is_checked = false;
                o
            },
            rotation_option: {
                let mut o = CurveOption::new("maskrotation");
                o.is_checked = false;
                o
            },
            mirror_option: MirrorOption::new(),
            scatter_option: {
                let mut o = CurveOption::new("maskscatter");
                o.is_checked = false;
                // Krita: KisScatterOptionData — range 0..5, strength default = max
                // (the slider reads 0..=500 %, so 33 % sits near the left like
                // Krita, and `size_like_value` must not clamp at 1.0).
                o.strength = 5.0;
                o.strength_max = 5.0;
                o
            },
            scatter_x: false,
            scatter_y: false,
            isotropic_spacing: false,
        }
    }
}

/// A Masked Brush Opacity/Flow option: Krita "not checkable" — always applied,
/// `strength` fixed at 1.0 (the value is modulated by the curve only, never by a
/// second strength multiply).
fn mask_not_checkable(id: &str) -> CurveOption {
    let mut o = CurveOption::new(id);
    // "Not checkable": always active. `strength = 1.0` so there is no second
    // multiply (the base `mb.opacity`/`mb.flow` IS the strength). The MIN/MAX
    // stay 0..1 so the curve CAN reduce the factor — pinning min=max=1.0 (the
    // old code) clamped every curve to 1.0 and made Opacity/Flow dynamics inert.
    o.is_checked = true;
    o.strength = 1.0;
    o.strength_min = 0.0;
    o.strength_max = 1.0;
    o
}

impl MaskedBrush {
    pub fn is_active(&self) -> bool {
        self.enabled
    }

    /// Effective secondary diameter for a primary diameter `master_size`
    /// (Krita: `useMasterSize ? coeff * masterBrushSize : own size`).
    pub fn effective_size(&self, _master_size: f32) -> f32 {
        if self.use_master_size {
            (self.master_size_ratio * _master_size).max(0.5)
        } else {
            self.size.max(0.5)
        }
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
    /// Krita: `Spacing/Isotropic` — when true the spacing step is the same on
    /// both axes (based on the larger axis) instead of an anisotropic ellipse.
    /// Default `false` (Krita's default is anisotropic).
    pub isotropic_spacing: bool,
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
    /// Força da remapeação de luminosidade (`LightnessMap`/`GradientMap`),
    /// Krita `LightnessStrength*` / `PressureLightnessStrength`. Desmarcada =
    /// usa `strength` fixo (default 1.0); marcada = dinâmica por sensores/curva.
    pub lightness_strength_option: CurveOption,
    /// Gradiente opcional para `BrushApplication::GradientMap` e
    /// `TexturingMode::Gradient` (Krita `CurrentGradient`). `None` = sem efeito.
    pub gradient: Option<crate::color::ColorGradient>,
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
    /// Per-brush blending mode (Krita: `CompositeOp`), distinct from
    /// `color_dynamics.painting_mode` (BuildUp/Wash/Erase). `Normal` keeps the
    /// bit-identical fast path; `Erase` erases (destination-out) like the erase
    /// painting mode; others blend the dab colour with the canvas.
    pub composite_op: crate::composite::BrushCompositeOp,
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
        // Opacity: the slider is params.opacity; strength stays 1.0 (no double).
        opacity_option.strength = 1.0;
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
            // Flow: the slider is flow_option.strength; unchecked by default
            // (base Flow %, no curve); strength = 100 %.
            flow_option: {
                let mut f = CurveOption::new("Flow");
                f.is_checked = false;
                f.strength = 1.0;
                f
            },
            spacing_option,
            ratio_option,
            softness_option,
            rotation_option,
            mirror_option: MirrorOption::new(),
            scatter_option,
            scatter_x: true,
            scatter_y: true,
            isotropic_spacing: false,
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
            // Texture Strength dynamics are opt-in (a preset with only
            // `Texture/Strength/Value` must not leave a phantom curve enabled).
            texture_option: {
                let mut o = CurveOption::new("Texture");
                o.is_checked = false;
                o
            },
            lightness_strength_option: {
                let mut o = CurveOption::new("LightnessStrength");
                o.is_checked = false;
                o.strength = 1.0;
                o.strength_min = 0.0;
                o.strength_max = 1.0;
                o
            },
            gradient: None,
            color_dynamics: ColorDynamics::default(),
            airbrush: Airbrush::default(),
            masked_brush: MaskedBrush::default(),
            precision: PrecisionMode::default(),
            brush_type: crate::tip::BrushType::Auto,
            sampled: crate::tip::SampledTip::default(),
            composite_op: crate::composite::BrushCompositeOp::Normal,
        }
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
pub(crate) fn apply_precision(subpixel: [f32; 2], precision: f32) -> [f32; 2] {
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
