//! Pigment-Based Mixing (PBM) — mistura de tinta em sRGB, O(1), sem LUT.
//!
//! Port 1:1 do C++ de referência `cpp/color_mixing.h` do repositório
//! GameGeek-Saikel/pigment-based-mixing (MIT). Fórmula em duas etapas:
//! um núcleo Kubelka–Munk analítico ([`mix_core`]) mais uma camada
//! corretiva ([`repair_layer`]) — amarelo + azul = verde, complementares
//! ficam barrentos (não cinza), escuro + branco fica saturado.
//!
//! Cálculo interno em `f64` (igual ao `spectral.rs`, IEEE-754 double, mesma
//! ordem de operações do C++ → paridade ~1e-6). A API é `f32`, consistente
//! com o resto do motor (`mix_colors`).
//!
//! Constantes transcritas do C++ (fonte única de verdade é o
//! `javascript/color-mixing.js` do repo PBM; o C++ é bit-idêntico a ele).

mod fast;
#[cfg(target_arch = "aarch64")]
mod neon;
mod reference;
#[cfg(test)]
mod tests;

pub use fast::pbm_mix;
pub use reference::pbm_mix_ref;

type Vec3 = [f64; 3];

// ---- Parâmetros (constantes calibradas; ver cpp/color_mixing.h) ----
const PBM_A: [f64; 3] = [
    std::f64::consts::SQRT_2,
    1.0,
    1.0 / (2.0 * std::f64::consts::SQRT_2),
];
const PBM_M: [f64; 9] = [
    0.74523981,
    0.30403013,
    -0.04926994, //
    0.0,
    0.74093256,
    0.25906744, //
    0.0,
    0.0,
    1.0,
];
const PBM_BETA: [f64; 3] = [-0.69372345, -0.48397409, -0.24977842];
const PBM_EPS: f64 = 0.00157634;
const PBM_PW_RES: [f64; 3] = [0.0, -0.24164942, -0.24164942];
const PBM_PW_CPL: f64 = 0.42818849;
const PBM_PW_KC: f64 = 4.13539205;
const PBM_PW_RD: [f64; 6] = [
    -0.28030789,
    -0.31011215,
    0.33194666,
    -1.19791733,
    -0.45218018,
    1.71390058,
];
const PBM_PW_RTH: f64 = 0.21929798;
const PBM_PW_BD_R: f64 = 0.40713961;
const PBM_PW_BD_G: [f64; 2] = [-0.08390816, 0.76274462];
const PBM_PW_GD_R: [f64; 2] = [-0.2367074, 0.72220875];
const PBM_PW_GD_B: [f64; 2] = [-0.30067864, 1.03098891];
const PBM_EW: f64 = 0.08;
const PBM_PHI_P: f64 = 1.96522814;
const PBM_PHI_W: f64 = PBM_EW;

/// `PBM_MI = inverse(PBM_M)`, calculado uma vez em tempo de compilação
/// (const fn) para casar o `PBM_MI` do C++ (que faz `mat3_inv` no init).
const PBM_MI: [f64; 9] = mat3_inv(&PBM_M);

/// Inversa de uma matriz 3×3 (mesma fórmula/ordem do `mat3_inv` do C++).
const fn mat3_inv(m: &[f64; 9]) -> [f64; 9] {
    let (a, b, c) = (m[0], m[1], m[2]);
    let (d, e, f) = (m[3], m[4], m[5]);
    let (g, h, i) = (m[6], m[7], m[8]);
    let big_a = e * i - f * h;
    let big_b = -(d * i - f * g);
    let big_c = d * h - e * g;
    let det = a * big_a + b * big_b + c * big_c;
    [
        big_a / det,
        -(b * i - c * h) / det,
        (b * f - c * e) / det,
        big_b / det,
        (a * i - c * g) / det,
        -(a * f - c * d) / det,
        big_c / det,
        -(a * h - b * g) / det,
        (a * e - b * d) / det,
    ]
}
