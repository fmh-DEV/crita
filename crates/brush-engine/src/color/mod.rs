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

//! Nota SIMD: kernels AVX2/SSE4.1 para `x86_64` devem ser adicionados e verificados
//! em CI ou hardware `x86_64` real (nunca testar `unsafe` SIMD apenas via emulacao).

pub mod gradient;
pub mod lightness;
pub mod pbm;
pub mod spectral;

pub use gradient::{ColorGradient, GradientStop};
pub use lightness::{apply_lightness_map, get_lightness_hsl, set_lightness_hsl};
pub use pbm::pbm_mix;
pub use pbm::pbm_mix_ref;
pub use spectral::{spectral_mix, spectral_mix_ref};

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

/// Like [`mix_colors`] but **stable under near-equal inputs**, for the stateful
/// "dirty brush" loop (`mix_dab_color`): PBM/Spectral are physical models that
/// assume two *distinct* pigments and are **not idempotent** (e.g.
/// `pbm_mix(c, c)` shifts a bit). Feeding such a model its own output every dab
/// accumulates that bias into a runaway drift (a black stroke on empty canvas
/// drifting toward red). When `a` and `b` are equal within `EPS`, the mix is the
/// identity, so return `a` — breaking the feedback without changing distinct-
/// pigment mixing. `None` already returns `a`, so it is unaffected.
/// Stability dead-zone shared with precomputed mixers (1/128 ≈ 0.8%/channel).
pub(crate) const STABLE_MIX_EPS: f32 = 1.0 / 128.0;

pub fn mix_colors_stable(mode: ColorMixMode, a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    // 1/128 ≈ 0.8% per channel: below perception, above float noise.
    if t <= 0.0 {
        return a;
    }
    if (a[0] - b[0]).abs() <= STABLE_MIX_EPS
        && (a[1] - b[1]).abs() <= STABLE_MIX_EPS
        && (a[2] - b[2]).abs() <= STABLE_MIX_EPS
    {
        return a;
    }
    mix_colors(mode, a, b, t)
}

#[cfg(test)]
mod stable_tests {
    use super::*;

    #[test]
    fn stable_is_identity_for_near_equal_inputs() {
        // Mixing a colour with (almost) itself must not drift — the core bug.
        let c = [0.078f32, 0.078, 0.102];
        for mode in [ColorMixMode::Pbm, ColorMixMode::Spectral] {
            assert_eq!(mix_colors_stable(mode, c, c, 0.5), c);
            // Within EPS on every channel → still identity.
            let near = [c[0] + 1e-3, c[1] - 1e-3, c[2] + 1e-3];
            assert_eq!(mix_colors_stable(mode, c, near, 0.5), c);
        }
    }

    #[test]
    fn stable_matches_plain_mix_for_distinct_colours() {
        // Distinct pigments must mix exactly like `mix_colors` (no behaviour change).
        let a = [0.988f32, 0.827, 0.0];
        let b = [0.0f32, 0.129, 0.522];
        for mode in [ColorMixMode::Pbm, ColorMixMode::Spectral] {
            for &t in &[0.1f32, 0.5, 0.9] {
                let stable = mix_colors_stable(mode, a, b, t);
                let plain = mix_colors(mode, a, b, t);
                let d = (0..3)
                    .map(|i| (stable[i] - plain[i]).abs())
                    .fold(0.0f32, f32::max);
                assert!(d < 1e-9, "{mode:?} t={t}: {stable:?} vs {plain:?}");
            }
        }
        // And the signature result holds: yellow + blue → green.
        let g = mix_colors_stable(ColorMixMode::Pbm, a, b, 0.5);
        assert!(
            g[1] > g[0] && g[1] > g[2],
            "amarelo+azul deve dar verde: {g:?}"
        );
    }

    #[test]
    fn stable_zero_fraction_is_identity() {
        let a = [0.2f32, 0.4, 0.6];
        let b = [0.9f32, 0.1, 0.3];
        assert_eq!(mix_colors_stable(ColorMixMode::Pbm, a, b, 0.0), a);
    }
}
