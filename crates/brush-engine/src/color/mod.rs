//! Modelos de mistura de cor (ADR-0005).
//!
//! Famílias de mistura de tinta, escolhidas por **propriedade do brush**
//! (`ColorMixMode`, como o `tip`) na mistura da cor do pincel (auto-mix) e,
//! no futuro, no colorsmudge:
//! - **Espectral (Kubelka-Munk, 38 bandas)** — default; mídia realista com
//!   dados espectrais reais: azul + amarelo = verde (ver `spectral`);
//! - **Pigment-Based Mixing (PBM)** — K-M analítico + camada corretiva em
//!   sRGB, O(1) sem LUT nem dados espectrais; azul + amarelo = verde (ver
//!   `pbm`; porte do C++ `cpp/color_mixing.h`, MIT).
//!
//! Este modulo e matematica pura de cor: nao conhece dabs, canvas nem
//! GPU. A mistura por pixel do colorsmudge e a mistura da cor do pincel
//! consomem as mesmas funcoes — o resultado tem de ser identico nos dois
//! caminhos, e o mesmo codigo e o oraculo do futuro kernel WGSL.

pub mod pbm;
pub mod spectral;

pub use pbm::pbm_mix;
pub use spectral::spectral_mix;

/// Modo de mistura de tinta (ADR-0005), propriedade do brush (como `tip`).
/// O default é `None` (sem mistura); `Spectral`/`Pbm` ativam o "pincel sujo"
/// por dab (ver `PixelBrushParams::color_mix_mode` / `mix_per_dab`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorMixMode {
    /// Sem mistura de pigmento: o dab pinta a cor do pincel como está
    /// (fast path). Default — sem custo de amostragem/mistura.
    #[default]
    None,
    /// Espectral physical K-M (38 bandas): azul + amarelo = verde, com dados
    /// espectrais reais (mais caro). Ver `spectral`.
    Spectral,
    /// Pigment-Based Mixing: K-M analítico + camada corretiva em sRGB, O(1),
    /// sem LUT nem dados espectrais. Ver `pbm`.
    Pbm,
}

impl ColorMixMode {
    /// Modo ligado? `None` = nenhuma mistura (o dab pinta a cor do pincel).
    pub fn is_active(self) -> bool {
        !matches!(self, ColorMixMode::None)
    }
}

/// Mistura duas cores sRGB 0..1; `t` é a fração de `b`. `None` devolve `a`.
pub fn mix_colors(mode: ColorMixMode, a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    match mode {
        ColorMixMode::None => a,
        ColorMixMode::Spectral => spectral_mix(a, b, t),
        ColorMixMode::Pbm => pbm_mix(a, b, t),
    }
}
