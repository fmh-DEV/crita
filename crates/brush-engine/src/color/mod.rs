//! Modelos de mistura de cor (ADR-0005).
//!
//! Duas famílias, escolhidas por preset nas engines que misturam tinta
//! (colorsmudge) e na mistura da cor do pincel (auto-mix/dirty brush):
//! - **Oklab** — default, barato, interpolacao perceptualmente uniforme
//!   (a implementar junto do colorsmudge);
//! - **Espectral (Kubelka-Munk)** — modo "midia realista": azul + amarelo =
//!   verde, complementares escurecem (ver `spectral`).
//!
//! Este modulo e matematica pura de cor: nao conhece dabs, canvas nem
//! GPU. A mistura por pixel do colorsmudge e a mistura da cor do pincel
//! consomem as mesmas funcoes — o resultado tem de ser identico nos dois
//! caminhos, e o mesmo codigo e o oraculo do futuro kernel WGSL.

pub mod spectral;

pub use spectral::spectral_mix;

/// Modo de mistura de tinta (ADR-0005). Oklab entra junto do colorsmudge;
/// por enquanto só o espectral (pigmento) está implementado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorMixMode {
    /// Kubelka-Munk: azul + amarelo = verde (ver `spectral`).
    #[default]
    Spectral,
}

/// Mistura duas cores sRGB 0..1; `t` é a fração de `b`.
pub fn mix_colors(mode: ColorMixMode, a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    match mode {
        ColorMixMode::Spectral => spectral_mix(a, b, t),
    }
}
