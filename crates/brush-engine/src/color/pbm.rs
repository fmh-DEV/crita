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

#[inline]
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

#[inline]
fn c01(x: f64) -> f64 {
    clamp(x, 0.0, 1.0)
}

#[inline]
fn ck(x: f64) -> f64 {
    clamp(x * 11.01639450, 0.0, 1.0)
}

#[inline]
fn c8(x: f64) -> f64 {
    clamp(x * 8.0, 0.0, 1.0)
}

#[inline]
fn ss_t(x: f64, lo: f64, hi: f64) -> f64 {
    let t = c01((x - lo) / (hi - lo));
    t * t * (3.0 - 2.0 * t)
}

/// Endpoint-compression: comprime as pontas `α→0/1` (C¹).
#[inline]
fn phi_low(x: f64) -> f64 {
    if x >= PBM_PHI_W {
        return x;
    }
    let u = clamp(x / PBM_PHI_W, 0.0, 1.0);
    let ss0 = u * u * (3.0 - 2.0 * u);
    (1.0 - ss0) * x.powf(PBM_PHI_P) + ss0 * x
}

/// K/S do примес (Kubelka–Munk, Duncan superposition), clampado.
#[inline]
fn kc(x1: f64, x2: f64, ia: f64, aa: f64) -> f64 {
    let v1 = clamp(x1, 0.0, 1.0);
    let v2 = clamp(x2, 0.0, 1.0);
    let k1 = 0.5 * (1.0 - v1) * (1.0 - v1);
    let k2 = 0.5 * (1.0 - v2) * (1.0 - v2);
    let s1 = if v1 > PBM_EPS { v1 } else { PBM_EPS };
    let s2 = if v2 > PBM_EPS { v2 } else { PBM_EPS };
    let kk = (k1 * ia + k2 * aa) / (s1 * ia + s2 * aa);
    clamp(kk, 1e-6, 1e4)
}

#[inline]
fn res_e(v: f64) -> f64 {
    let u = 1.0 - v / 0.14196781;
    if u > 0.0 {
        0.83421324 * u * u
    } else {
        0.0
    }
}

/// Núcleo K–M analítico (C++: `mix_pbm_core`). In/out sRGB [0,1].
fn mix_core(base: &Vec3, tint: &Vec3, a_in: f64) -> Vec3 {
    if a_in <= 0.0 {
        return *base;
    }
    if a_in >= 1.0 {
        return *tint;
    }
    let a = if a_in < 0.08 {
        phi_low(a_in)
    } else if a_in > 0.92 {
        1.0 - phi_low(1.0 - a_in)
    } else {
        a_in
    };
    let (b0, b1, b2) = (base[0], base[1], base[2]);
    let (t0, t1, t2) = (tint[0], tint[1], tint[2]);
    let vb0 = 0.74523981 * b0 + 0.30403013 * b1 - 0.04926994 * b2;
    let vb1 = 0.74093256 * b1 + 0.25906744 * b2;
    let vb2 = b2;
    let vt0 = 0.74523981 * t0 + 0.30403013 * t1 - 0.04926994 * t2;
    let vt1 = 0.74093256 * t1 + 0.25906744 * t2;
    let vt2 = t2;
    let ia = 1.0 - a;
    let (k0, k1, k2) = (
        kc(vb0, vt0, ia, a),
        kc(vb1, vt1, ia, a),
        kc(vb2, vt2, ia, a),
    );
    let (r0, r1, r2) = (k0.sqrt(), k1.sqrt(), k2.sqrt());
    let (s0, s1, s2) = (r0 / (1.0 + r0), r1 / (1.0 + r1), r2 / (1.0 + r2));
    let w0 = clamp(k0 * (1.0 + PBM_BETA[0] * s1 * s2), 1e-6, 1e4).sqrt();
    let w1 = clamp(k1 * (1.0 + PBM_BETA[1] * s0 * s2), 1e-6, 1e4).sqrt();
    let w2 = clamp(k2 * (1.0 + PBM_BETA[2] * s0 * s1), 1e-6, 1e4).sqrt();
    let o0 = 1.0 / (1.0 + w0 * (PBM_A[0] + w0 * (PBM_A[1] + w0 * PBM_A[2])));
    let o1 = 1.0 / (1.0 + w1 * (PBM_A[0] + w1 * (PBM_A[1] + w1 * PBM_A[2])));
    let o2 = 1.0 / (1.0 + w2 * (PBM_A[0] + w2 * (PBM_A[1] + w2 * PBM_A[2])));
    [
        clamp(PBM_MI[0] * o0 + PBM_MI[1] * o1 + PBM_MI[2] * o2, 0.0, 1.0),
        clamp(PBM_MI[3] * o0 + PBM_MI[4] * o1 + PBM_MI[5] * o2, 0.0, 1.0),
        clamp(PBM_MI[6] * o0 + PBM_MI[7] * o1 + PBM_MI[8] * o2, 0.0, 1.0),
    ]
}

/// Alvo por canal (C++: `pbm_pw_target`).
fn pw_target(pig: &Vec3, u: &Vec3, a_in: f64) -> Vec3 {
    let a = if a_in < PBM_PHI_W {
        let uu = a_in / PBM_PHI_W;
        let ss0 = uu * uu * (3.0 - 2.0 * uu);
        (1.0 - ss0) * a_in.powf(PBM_PHI_P) + ss0 * a_in
    } else {
        a_in
    };
    let (r, g, b) = (pig[0], pig[1], pig[2]);
    let (u0, u1, u2) = (u[0], u[1], u[2]);
    let g_r = 0.5 * c8(r - g) + 0.5 * c8(r - b);
    let g_g = 0.5 * c8(g - r) + 0.5 * c8(g - b);
    let g_b = 0.5 * c8(b - r) + 0.5 * c8(b - g);
    let g_red = g_r * c8(r - PBM_PW_RTH);
    let g_sum = g_r + g_g + g_b;
    let g_inv = if g_sum > 1e-6 { 1.0 / g_sum } else { 0.0 };
    let res_e0 = res_e(g);
    let res_e2 = res_e(b);

    // q0 (R) — pBvR/pGvR são rampas lineares (Hermite-style) de r.
    let s1r = ck(r - 0.04350222);
    let s2r = ck(r - 0.26436295);
    let pbv_r = 0.91483121 + (0.32538955 - 0.91483121) * s1r + (0.18785981 - 0.32538955) * s2r;
    let pgv_r = 0.57387051 + (0.596528 - 0.57387051) * s1r + (0.18785981 - 0.596528) * s2r;
    let mut q0 = if g_sum <= 1e-6 {
        (1.0 + pbv_r + pgv_r) / 3.0
    } else {
        (g_b * pbv_r + g_g * pgv_r + g_r) * g_inv
    };
    q0 += PBM_PW_CPL * c01(g.max(b) * PBM_PW_KC);
    q0 += g_red * (PBM_PW_RD[0] + PBM_PW_RD[1] * r)
        + g_b * PBM_PW_BD_R
        + g_g * (PBM_PW_GD_R[0] + PBM_PW_GD_R[1] * r);

    let s1g = ck(g - 0.04350222);
    let s2g = ck(g - 0.26436295);
    let pbv_g = 0.91483121 + (0.32538955 - 0.91483121) * s1g + (0.18785981 - 0.32538955) * s2g;
    let pgv_g = 0.57387051 + (0.596528 - 0.57387051) * s1g + (0.18785981 - 0.596528) * s2g;
    let mut q1 = if g_sum <= 1e-6 {
        (1.0 + pbv_g + pgv_g) / 3.0
    } else {
        (g_b * pbv_g + g_g * pgv_g + g_r) * g_inv
    };
    q1 += PBM_PW_RES[1] * res_e0;
    q1 += PBM_PW_CPL * c01(r.max(b) * PBM_PW_KC);
    q1 += g_red * (PBM_PW_RD[2] + PBM_PW_RD[3] * g) + g_b * (PBM_PW_BD_G[0] + PBM_PW_BD_G[1] * g);

    let s1b = ck(b - 0.04350222);
    let s2b = ck(b - 0.26436295);
    let pbv_b = 0.91483121 + (0.32538955 - 0.91483121) * s1b + (0.18785981 - 0.32538955) * s2b;
    let pgv_b = 0.57387051 + (0.596528 - 0.57387051) * s1b + (0.18785981 - 0.596528) * s2b;
    let mut q2 = if g_sum <= 1e-6 {
        (1.0 + pbv_b + pgv_b) / 3.0
    } else {
        (g_b * pbv_b + g_g * pgv_b + g_r) * g_inv
    };
    q2 += PBM_PW_RES[2] * res_e2;
    q2 += PBM_PW_CPL * c01(r.max(g) * PBM_PW_KC);
    q2 += g_red * (PBM_PW_RD[4] + PBM_PW_RD[5] * g) + g_g * (PBM_PW_GD_B[0] + PBM_PW_GD_B[1] * g);

    [
        r + (u0 - r) * a.powf(q0),
        g + (u1 - g) * a.powf(q1),
        b + (u2 - b) * a.powf(q2),
    ]
}

/// Correção harmônica aditiva (C++: `pbm_repair_delta`).
fn repair_delta(pig: &Vec3, u: &Vec3, a_eff: f64, c: &Vec3) -> Vec3 {
    let (r, g, b) = (pig[0], pig[1], pig[2]);
    let (u0, u1, u2) = (u[0], u[1], u[2]);
    let big_m = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let maxd = big_m - mn;
    let wu = u0.min(u1).min(u2);
    let w = mn.max(wu);
    let gate = ck(w - 0.37375181) * ck(big_m) * ck(maxd - 0.06479933);
    let mut d = [0.0f64; 3];
    if gate > 1e-6 {
        let t = pw_target(pig, u, a_eff);
        d[0] = gate * (t[0] - c[0]);
        d[1] = gate * (t[1] - c[1]);
        d[2] = gate * (t[2] - c[2]);
    }
    let g_sup = 1.0 - gate;
    let h_a = c01(14.0 * (0.845 - a_eff));
    let um = u0.max(u1).max(u2);
    let c_sat = ss_t(big_m - mn, 0.02, 0.15) * ss_t(um - wu, 0.08, 0.30);
    if g_sup > 1e-9 && h_a > 1e-9 && c_sat > 1e-9 {
        let gm = 4.0 * a_eff * (1.0 - a_eff) * c_sat * g_sup * h_a;
        let g_ru = 0.5 * c8(u0 - u1) + 0.5 * c8(u0 - u2);
        let pc = (big_m - mn).max(1e-6);
        let uc = (um - wu).max(1e-6);
        let dr = (r - b) / pc;
        let dg = (g - b) / pc;
        let dcm = (r - g) / pc;
        let ur = (u0 - u2) / uc;
        let ug = (u1 - u2) / uc;
        let ucm = (u0 - u1) / uc;
        let w_uc_p = (u0 - u2) * (b - r);
        let dc_abs = (u0 - r).abs();
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let lum_u = 0.2126 * u0 + 0.7152 * u1 + 0.0722 * u2;
        let span = (big_m - mn) * (um - wu);
        let op = 1.0 - ((big_m - mn) + (um - wu)) / 2.0;
        d[0] += (-0.2494596500291495 - 0.004588990686863171 * lum
            + 0.004151355199426614 * (dg * ug)
            - 0.037580595706759645 * (dcm * ucm)
            + 0.05450569803891276 * w_uc_p
            + 0.0998934458373783 * u2
            + 0.2522619462725628 * big_m
            + 0.0232109439378346 * dg
            + 0.1502939377577792 * op
            + 0.032309012528158876 * span
            + 0.030058192159529883 * (dr * ur)
            + 0.3462180677345442 * mn
            - 0.5704621567396213 * (big_m * mn)
            - 0.002745656514178402 * lum_u
            + 0.032089971951832885 * ur
            - 0.05313628649009402 * dc_abs
            - 0.029410711164283156 * g_ru)
            * gm;
        d[1] += (-0.15650536547935953 + 0.1406115017976609 * lum
            - 0.036203528266390395 * (dg * ug)
            + 0.03735063614476573 * (dcm * ucm)
            + 0.021745829109720165 * w_uc_p
            + 0.023816133495222817 * u2
            - 0.06481304391052582 * big_m
            - 0.020272883681938206 * dg
            + 0.1385172056042358 * op
            + 0.1332749171188518 * span
            + 0.012698288999900342 * (dr * ur)
            + 0.03768177612184003 * mn
            - 0.05558582279357961 * (big_m * mn)
            + 0.037689443255939 * lum_u
            + 0.015054100789579432 * ur
            + 0.02180116324095783 * dc_abs
            - 0.017675820505782546 * g_ru)
            * gm;
        d[2] += (0.16757082268978754 - 0.043737477412635554 * lum
            + 0.02221282183541292 * (dg * ug)
            - 0.02131140334204034 * (dcm * ucm)
            - 0.08893948281169052 * w_uc_p
            + 0.059736090003303446 * u2
            - 0.0932446256668604 * big_m
            - 0.0024207237712253484 * dg
            - 0.118897820628014 * op
            - 0.0806668864815685 * span
            - 0.018813447483138224 * (dr * ur)
            - 0.4045756673839203 * mn
            + 0.5158685487025492 * (big_m * mn)
            - 0.018553588391455163 * lum_u
            + 0.033909706606359974 * ur
            - 0.01807146805422225 * dc_abs
            - 0.04148749944217706 * g_ru)
            * gm;
    }
    d
}

/// Assinatura de papéis com `λ` (C++: `pbm_repair_layer`).
fn repair_layer(base: &Vec3, tint: &Vec3, a: f64, c: &Vec3) -> Vec3 {
    let m_b = base[0].max(base[1]).max(base[2]);
    let m_t = tint[0].max(tint[1]).max(tint[2]);
    let te = clamp((m_t - m_b + PBM_EW) / (2.0 * PBM_EW), 0.0, 1.0);
    if te <= 0.0 {
        return repair_delta(tint, base, 1.0 - a, c);
    }
    if te >= 1.0 {
        return repair_delta(base, tint, a, c);
    }
    let lam = te * te * (3.0 - 2.0 * te);
    let da = repair_delta(base, tint, a, c);
    let db = repair_delta(tint, base, 1.0 - a, c);
    [
        lam * da[0] + (1.0 - lam) * db[0],
        lam * da[1] + (1.0 - lam) * db[1],
        lam * da[2] + (1.0 - lam) * db[2],
    ]
}

/// PBM: mistura `base` e `tint` (sRGB 0..1) com fração `a` de `tint`
/// (0 → base, 1 → tint). Entrada/`a` são `f32`; o cálculo é `f64`.
///
/// **Idempotência:** misturar uma cor com ela mesma devolve a própria cor. Isto
/// não é só uma otimização: o núcleo tem uma **singularidade** para cores com
/// `B` alto e `R≈G≈0` (azul puro `(0,0,1)` tem o canal transformado
/// `vb0 = 0.745·r + 0.304·g − 0.0493·b = −0.049 < 0`; o `kc()` então clampa
/// `v→0`, cai em `s=EPS`, gera K/S enorme e assimétrico, e a inversa `PBM_MI`
/// injeta vermelho). Ciano `(0,1,1)` tem `vb0=+0.255` e por isso não dispara.
/// No "pincel sujo" (`mix_dab_color`) a saída do PBM é realimentada dab a dab;
/// sem o curtocircuito, esse viés acumula (`pbm(azul,azul) → R≈0.15` após
/// algumas iterações) e o traço vira magenta/vermelho. Aqui, quando `base ≈
/// tint` (|Δ| ≤ 1/128 por canal), devolvemos `base` — eliminando a
/// singularidade no caso patológico **sem** mexer no resultado para pigmentos
/// distintos (os vetores de referência continuam idênticos). Determinístico,
/// `f32`, sem alocação.
pub fn pbm_mix(base: [f32; 3], tint: [f32; 3], a: f32) -> [f32; 3] {
    let a = f64::from(a.clamp(0.0, 1.0));
    let base = [f64::from(base[0]), f64::from(base[1]), f64::from(base[2])];
    let tint = [f64::from(tint[0]), f64::from(tint[1]), f64::from(tint[2])];
    if a <= 0.0 {
        return [base[0] as f32, base[1] as f32, base[2] as f32];
    }
    if a >= 1.0 {
        return [tint[0] as f32, tint[1] as f32, tint[2] as f32];
    }
    // Idempotência (base ≈ tint): a mistura de um pigmento consigo mesmo é ele
    // mesmo. Evita a singularidade de vb0<0 (azul/preto) que injeta vermelho.
    const SELF_EPS: f64 = 1.0 / 128.0;
    if (base[0] - tint[0]).abs() <= SELF_EPS
        && (base[1] - tint[1]).abs() <= SELF_EPS
        && (base[2] - tint[2]).abs() <= SELF_EPS
    {
        return [base[0] as f32, base[1] as f32, base[2] as f32];
    }
    let c = mix_core(&base, &tint, a);
    let d = repair_layer(&base, &tint, a, &c);
    [
        clamp(c[0] + d[0], 0.0, 1.0) as f32,
        clamp(c[1] + d[1], 0.0, 1.0) as f32,
        clamp(c[2] + d[2], 0.0, 1.0) as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vetores de referência gerados pela implementação oficial do PBM
    /// (C++/Python bit-idênticos: `tools/check-cross-language.js` garante
    /// ΔE00 < 1e-6 entre as linguagens). Valores esperados em f64 (oráculo é
    /// IEEE-754 double). Formato: `(nome, base, tint, α, saída esperada)`.
    type Case = (&'static str, [f64; 3], [f64; 3], f64, [f64; 3]);
    const CASES: &[Case] = &[
        (
            "yellow+blue_50",
            [0.988, 0.827, 0.0],
            [0.0, 0.129, 0.522],
            0.5,
            [0.235468726, 0.498036488, 0.210884181],
        ),
        (
            "blue+yellow_50",
            [0.0, 0.129, 0.522],
            [0.988, 0.827, 0.0],
            0.5,
            [0.235468726, 0.498036488, 0.210884181],
        ),
        (
            "yellow+blue_25",
            [0.988, 0.827, 0.0],
            [0.0, 0.129, 0.522],
            0.25,
            [0.435099683, 0.662543961, 0.093834758],
        ),
        (
            "yellow+blue_75",
            [0.988, 0.827, 0.0],
            [0.0, 0.129, 0.522],
            0.75,
            [0.105790141, 0.330116365, 0.352477192],
        ),
        (
            "deepblue+white_50",
            [0.051, 0.106, 0.267],
            [1.0, 1.0, 1.0],
            0.5,
            [0.362941573, 0.573372045, 0.780140938],
        ),
        (
            "deepblue+white_80",
            [0.051, 0.106, 0.267],
            [1.0, 1.0, 1.0],
            0.8,
            [0.714304319, 0.831535206, 0.920503377],
        ),
        (
            "red+green_50",
            [1.0, 0.0, 0.0],
            [0.0, 0.5, 0.0],
            0.5,
            [0.479856619, 0.204255897, 0.025011689],
        ),
        (
            "cyan+magenta_50",
            [0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
            0.5,
            [0.601372372, 0.369912644, 0.995711515],
        ),
        (
            "black+white_50",
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            0.5,
            [0.403896016, 0.398754879, 0.388770886],
        ),
        (
            "orange+teal_33",
            [0.9, 0.5, 0.1],
            [0.1, 0.6, 0.6],
            0.33,
            [0.520871230, 0.540159404, 0.228598243],
        ),
        (
            "low_alpha_0.05",
            [0.2, 0.3, 0.4],
            [0.8, 0.9, 0.1],
            0.05,
            [0.215760157, 0.343738113, 0.395122974],
        ),
        (
            "high_alpha_0.95",
            [0.2, 0.3, 0.4],
            [0.8, 0.9, 0.1],
            0.95,
            [0.742069774, 0.881086903, 0.103945541],
        ),
    ];

    fn max_err(got: [f32; 3], want: [f64; 3]) -> f64 {
        (0..3)
            .map(|i| (f64::from(got[i]) - want[i]).abs())
            .fold(0.0, f64::max)
    }

    /// Maior |a-b| por canal entre duas saídas f32 (para simetria).
    fn diff_f32(a: [f32; 3], b: [f32; 3]) -> f32 {
        (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn parity_with_reference_impl() {
        // Cálculo interno em f64 (mesma ordem do C++), entrada f32. O erro vs.
        // o oráculo f64 é só o rearredondamento de entrada (~1e-7); o gate do
        // próprio PBM entre linguagens é 1e-6.
        for &(name, base, tint, a, want) in CASES {
            let base = [base[0] as f32, base[1] as f32, base[2] as f32];
            let tint = [tint[0] as f32, tint[1] as f32, tint[2] as f32];
            let got = pbm_mix(base, tint, a as f32);
            let err = max_err(got, want);
            assert!(
                err < 1e-6,
                "{name}: {got:?} vs {want:?} (max err {err:.2e})"
            );
        }
    }

    #[test]
    fn identity_at_endpoints() {
        let base = [0.3, 0.4, 0.5];
        let tint = [0.9, 0.1, 0.2];
        assert_eq!(pbm_mix(base, tint, 0.0), base);
        assert_eq!(pbm_mix(base, tint, 1.0), tint);
        // α fora de [0,1] é clampado.
        assert_eq!(pbm_mix(base, tint, -0.5), base);
        assert_eq!(pbm_mix(base, tint, 1.5), tint);
    }

    #[test]
    fn yellow_plus_blue_is_green() {
        // O caso-assinatura do PBM: amarelo + azul → verde vibrante (G > R, B),
        // não o cinza/neutro da mistura RGB.
        let m = pbm_mix([0.988, 0.827, 0.0], [0.0, 0.129, 0.522], 0.5);
        assert!(m[1] > m[0] && m[1] > m[2], "esperava verde, veio {m:?}");
    }

    #[test]
    fn exchange_symmetric() {
        // F(b, t, α) == F(t, b, 1-α) (dentro do arredondamento f32).
        let b = [0.2, 0.5, 0.8];
        let t = [0.9, 0.3, 0.1];
        for &a in &[0.1f32, 0.25, 0.5, 0.75, 0.9] {
            let ab = pbm_mix(b, t, a);
            let ba = pbm_mix(t, b, 1.0 - a);
            assert!(diff_f32(ab, ba) < 1e-4, "a={a}: {ab:?} vs {ba:?}");
        }
    }

    #[test]
    fn always_finite_and_in_gamut() {
        // Robustez: cores nos extremos e α variados → saída finita em [0,1].
        let extremes = [
            ([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 0.0, 1.0], [1.0, 1.0, 0.0]),
            ([1.0, 1.0, 1.0], [1.0, 1.0, 1.0]),
        ];
        for (b, t) in extremes {
            for i in 0..=20 {
                let a = i as f32 / 20.0;
                let m = pbm_mix(b, t, a);
                for c in m {
                    assert!(c.is_finite() && (0.0..=1.0).contains(&c), "{m:?}");
                }
            }
        }
    }

    #[test]
    fn mix_colors_dispatches_pbm() {
        // `mix_colors(Pbm, ..)` deve ser exatamente o `pbm_mix`.
        let b = [0.988, 0.827, 0.0];
        let t = [0.0, 0.129, 0.522];
        assert_eq!(
            crate::color::mix_colors(crate::color::ColorMixMode::Pbm, b, t, 0.5),
            pbm_mix(b, t, 0.5)
        );
    }
    #[test]
    fn self_mix_is_idempotent_no_red_leak() {
        // Regression: PBM re-mixing a colour with itself used to leak red for
        // blue/black (singularity at vb0<0). Must now be exact identity.
        for c in [
            [0.0f32, 0.0, 0.0],   // pure black
            [0.0f32, 0.0, 1.0],   // pure blue
            [0.02f32, 0.05, 0.8], // dark blue
            [0.0f32, 1.0, 1.0],   // cyan (control)
        ] {
            for &a in &[0.05f32, 0.25, 0.5, 0.75, 0.95] {
                assert_eq!(
                    pbm_mix(c, c, a),
                    c,
                    "pbm({c:?},{c:?},{a}) deve ser idempotente"
                );
            }
        }
    }

    #[test]
    fn blue_stays_blue_and_black_stays_black_under_repeated_feedback() {
        // Simulate the dirty-brush loop: loaded = pbm(loaded, sample, 0.5) with
        // sample == the stroke's own colour. No red leak, R stays ~0.
        for (name, c) in [("black", [0.0f32, 0.0, 0.0]), ("blue", [0.0f32, 0.0, 1.0])] {
            let mut loaded = c;
            for _ in 0..64 {
                let m = pbm_mix(loaded, c, 0.5);
                loaded = m;
            }
            assert!(loaded[0] < 0.02, "{name}: R vazou ({loaded:?})");
            assert!(
                (loaded[2] - c[2]).abs() < 0.02,
                "{name}: B mudou ({loaded:?})"
            );
        }
    }

    #[test]
    fn dark_blue_and_pure_blue_keep_blue_dominant() {
        for c in [[0.0f32, 0.0, 1.0], [0.02f32, 0.05, 0.8]] {
            for &a in &[0.1f32, 0.5, 0.9] {
                let m = pbm_mix(c, c, a);
                assert!(m[0] <= c[0] + 0.01, "R não deve subir: {m:?} de {c:?}");
                assert!(m[2] >= c[2] - 0.01, "B deve dominar: {m:?}");
            }
        }
    }

    #[test]
    fn working_colours_stay_faithful() {
        // Colours that already worked must remain exact under self-mix.
        for c in [
            [1.0f32, 1.0, 0.0], // yellow
            [0.0f32, 1.0, 0.0], // green
            [0.0f32, 1.0, 1.0], // cyan
            [1.0f32, 0.5, 0.0], // orange
        ] {
            for &a in &[0.1f32, 0.5, 0.9] {
                assert_eq!(pbm_mix(c, c, a), c, "{c:?} deve ser idempotente");
            }
        }
        // Distinct yellow + blue still mixes to green (signature).
        let g = pbm_mix([1.0, 1.0, 0.0], [0.0, 0.1, 0.6], 0.5);
        assert!(
            g[1] > g[0] && g[1] > g[2],
            "amarelo+azul deve dar verde: {g:?}"
        );
    }
}
