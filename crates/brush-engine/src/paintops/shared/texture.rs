//! Dab texture parameters shared across paintops (Krita KisTextureOptionData).
//! Pure data + adjust math; moved verbatim from `pixel::params`.

use crate::tip::GrayTile;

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
    /// `LIGHTNESS` / Lightness Map (2): recolours RGB on Pixel Brush; ColorSmudge
    /// coerces it to `Subtract` in Krita (`kis_texture_option.cpp:70-76`), so
    /// ColorSmudge calls `apply_texture_with_mode` with `Subtract`. Plain
    /// `apply_texture` leaves alpha untouched.
    Lightness = 2,
    /// `GRADIENT` / Gradient Map (3): recolours RGB on Pixel Brush; ColorSmudge
    /// coerces it to `Subtract` in Krita (`kis_texture_option.cpp:70-76`), so
    /// ColorSmudge calls `apply_texture_with_mode` with `Subtract`. Plain
    /// `apply_texture` leaves alpha untouched.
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
    /// `HARD_MIX_SOFTER_PHOTOSHOP` (11): softer hard mix.
    HardMixSofterPhotoshop = 11,
    /// `HEIGHT` (12): the sample caps the mask.
    Height = 12,
    /// `LINEAR_HEIGHT` (13): linear height (`msk - (1 - t)`).
    LinearHeight = 13,
    /// `HEIGHT_PHOTOSHOP` (14): height with AA-friendly combination.
    HeightPhotoshop = 14,
    /// `LINEAR_HEIGHT_PHOTOSHOP` (15): Photoshop linear height.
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

    /// Whether the alpha effect of this mode is modeled by `apply_texture`
    /// (which every Crita engine's texture mask pass calls). `Lightness` and
    /// `Gradient` leave alpha untouched there; their colour recolouring is only
    /// modeled by Pixel Brush — importers check [`Self::is_color_recolor_only`]
    /// so engines without that recolour path report them as unsupported.
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            TexturingMode::Multiply
                | TexturingMode::Subtract
                | TexturingMode::Darken
                | TexturingMode::Overlay
                | TexturingMode::ColorDodge
                | TexturingMode::ColorBurn
                | TexturingMode::LinearDodge
                | TexturingMode::LinearBurn
                | TexturingMode::HardMixPhotoshop
                | TexturingMode::HardMixSofterPhotoshop
                | TexturingMode::Height
                | TexturingMode::LinearHeight
                | TexturingMode::HeightPhotoshop
                | TexturingMode::LinearHeightPhotoshop
                | TexturingMode::Lightness
                | TexturingMode::Gradient
        )
    }

    /// True for the texture modes that recolour rather than modulate alpha
    /// (`Lightness`, `Gradient`). Only Pixel Brush applies their colour remap;
    /// ColorSmudge coerces them to `Subtract` like Krita's flag-less `KisTextureOption`.
    pub fn is_color_recolor_only(self) -> bool {
        matches!(self, TexturingMode::Lightness | TexturingMode::Gradient)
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
