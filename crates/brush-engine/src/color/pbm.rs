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
/// **Estabilidade em pigmentos quase-iguais:** o núcleo físico é feito para dois
/// pigmentos *distintos*. Para cores muito próximas ele (a) é instável — o
/// `repair_layer` empurra `+G/−B` e torce a matiz a cada chamada, o que o laço
/// "pincel sujo" (`mix_dab_color`) realimenta por dab: ciano sobre preto vira
/// verde-limão em vez do teal; e (b) tem uma **singularidade** para cores com
/// `B` alto e `R≈G≈0` (azul puro `(0,0,1)`: `vb0 = 0.745·r + 0.304·g −
/// 0.0493·b = −0.049 < 0`, o `kc()` clampa `v→0`, K/S enorme e assimétrico, e a
/// inversa `PBM_MI` injeta vermelho; `pbm(azul,azul) → R≈0.15`). Por isso, quando
/// as duas cores são **quase-iguais** (`|Δ| ≤ 0.05` por canal) **ou da mesma
/// matiz** (mesmo pigmento em brilhos diferentes; matiz a ≤ 43° e ambas com
/// croma), usamos um blend linear puro — estável, simétrico, O(1) e exatamente
/// idempotente. Pigmentos distintos (amarelo+azul `|Δ|=1.0`, escuro+branco, …)
/// ficam bem acima desse limiar e mantêm o caminho exato do PBM (os vetores de
/// referência continuam idênticos). Determinístico, `f32`, sem alocação.
/// Exact `f64` reference oracle of PBM (`cpp/color_mixing.h` C++ parity gate).
/// Preserved for golden parity tests; hot path uses the `f32` [`pbm_mix`].
#[doc(hidden)]
pub fn pbm_mix_ref(base: [f32; 3], tint: [f32; 3], a: f32) -> [f32; 3] {
    let a = f64::from(a.clamp(0.0, 1.0));
    let base = [f64::from(base[0]), f64::from(base[1]), f64::from(base[2])];
    let tint = [f64::from(tint[0]), f64::from(tint[1]), f64::from(tint[2])];
    if a <= 0.0 {
        return [base[0] as f32, base[1] as f32, base[2] as f32];
    }
    if a >= 1.0 {
        return [tint[0] as f32, tint[1] as f32, tint[2] as f32];
    }
    // Near-equal / same-hue pigments: `mix_core`+`repair_layer` are calibrated
    // for DISTINCT pigments and are neither idempotent nor stable in the
    // low-contrast neighbourhood. Two teals a few units apart — which the
    // stateful "dirty brush" loop produces every dab when it re-samples the
    // stroke's own paint — make the repair layer add +G/-B and tilt the hue
    // greener each call, running cyan over black into lime instead of the teal
    // the pure model gives. In that band PBM's physical model carries no useful
    // signal, so use a plain linear blend: stable, symmetric, O(1), and exactly
    // idempotent for a colour mixed with itself (also sidesteps the `vb0<0`
    // singularity that used to leak red for blue/black self-mix). Distinct
    // pigments (yellow+blue |Δ|=1.0, dark+white, etc.) sit far above `NEAR_EPS`
    // and keep the exact PBM path.
    const NEAR_EPS: f64 = 0.05;
    // 0.04 (≈14.4°): wide enough to cover the same-pigment feedback pairs of the
    // dirty-brush loop (they sit < 5° apart — same pigment, slightly different
    // lightness) but narrow enough that genuinely distinct neighbouring pigments
    // (red+orange ~30°, yellow+yellow-green ~35°, blue+violet ~35°) stay on the
    // exact PBM path instead of collapsing into the linear blend.
    const HUE_EPS: f64 = 0.04;
    let maxdiff = (base[0] - tint[0])
        .abs()
        .max((base[1] - tint[1]).abs())
        .max((base[2] - tint[2]).abs());
    // Hue angle (0..1) and chroma; two colours with the SAME hue (close in hue
    // and each colourful) are the same pigment at different lightness — the band
    // where the repair layer wrongly tilts G/B. A plain linear blend there is both
    // stable and perceptually right (they differ only in brightness).
    let hue_of = |c: &[f64; 3]| -> (f64, f64) {
        let (r, g, b) = (c[0], c[1], c[2]);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let d = mx - mn;
        let h = if d < 1e-6 {
            0.0
        } else if mx == r {
            ((g - b) / d + 6.0).rem_euclid(6.0) / 6.0
        } else if mx == g {
            ((b - r) / d + 2.0) / 6.0
        } else {
            ((r - g) / d + 4.0) / 6.0
        };
        (h, d)
    };
    let (hb, cb) = hue_of(&base);
    let (ht, ct) = hue_of(&tint);
    let mut dh = (hb - ht).abs();
    if dh > 0.5 {
        dh = 1.0 - dh;
    }
    let same_hue = cb > 0.12 && ct > 0.12 && dh <= HUE_EPS;
    if maxdiff <= NEAR_EPS || same_hue {
        return [
            (base[0] + (tint[0] - base[0]) * a) as f32,
            (base[1] + (tint[1] - base[1]) * a) as f32,
            (base[2] + (tint[2] - base[2]) * a) as f32,
        ];
    }
    let c = mix_core(&base, &tint, a);
    let d = repair_layer(&base, &tint, a, &c);
    [
        clamp(c[0] + d[0], 0.0, 1.0) as f32,
        clamp(c[1] + d[1], 0.0, 1.0) as f32,
        clamp(c[2] + d[2], 0.0, 1.0) as f32,
    ]
}

type Vec3f = [f32; 3];

#[cfg(not(target_arch = "aarch64"))]
const PBM_A_F: [f32; 3] = [PBM_A[0] as f32, PBM_A[1] as f32, PBM_A[2] as f32];
#[cfg(not(target_arch = "aarch64"))]
const PBM_BETA_F: [f32; 3] = [PBM_BETA[0] as f32, PBM_BETA[1] as f32, PBM_BETA[2] as f32];
#[cfg(not(target_arch = "aarch64"))]
const PBM_MI_F: [f32; 9] = [
    PBM_MI[0] as f32,
    PBM_MI[1] as f32,
    PBM_MI[2] as f32,
    PBM_MI[3] as f32,
    PBM_MI[4] as f32,
    PBM_MI[5] as f32,
    PBM_MI[6] as f32,
    PBM_MI[7] as f32,
    PBM_MI[8] as f32,
];

const PBM_EPS_F: f32 = PBM_EPS as f32;
const PBM_PHI_P_F: f32 = PBM_PHI_P as f32;
const PBM_PHI_W_F: f32 = PBM_PHI_W as f32;
const PBM_EW_F: f32 = PBM_EW as f32;
const PBM_PW_RES_F: [f32; 3] = [
    PBM_PW_RES[0] as f32,
    PBM_PW_RES[1] as f32,
    PBM_PW_RES[2] as f32,
];
const PBM_PW_CPL_F: f32 = PBM_PW_CPL as f32;
const PBM_PW_KC_F: f32 = PBM_PW_KC as f32;
const PBM_PW_RD_F: [f32; 6] = [
    PBM_PW_RD[0] as f32,
    PBM_PW_RD[1] as f32,
    PBM_PW_RD[2] as f32,
    PBM_PW_RD[3] as f32,
    PBM_PW_RD[4] as f32,
    PBM_PW_RD[5] as f32,
];
const PBM_PW_RTH_F: f32 = PBM_PW_RTH as f32;
const PBM_PW_BD_R_F: f32 = PBM_PW_BD_R as f32;
const PBM_PW_BD_G_F: [f32; 2] = [PBM_PW_BD_G[0] as f32, PBM_PW_BD_G[1] as f32];
const PBM_PW_GD_R_F: [f32; 2] = [PBM_PW_GD_R[0] as f32, PBM_PW_GD_R[1] as f32];
const PBM_PW_GD_B_F: [f32; 2] = [PBM_PW_GD_B[0] as f32, PBM_PW_GD_B[1] as f32];

#[inline]
fn clamp_f(v: f32, lo: f32, hi: f32) -> f32 {
    v.clamp(lo, hi)
}

#[inline]
fn c01_f(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

#[inline]
fn ck_f(x: f32) -> f32 {
    (x * 11.016_395).clamp(0.0, 1.0)
}

#[inline]
fn c8_f(x: f32) -> f32 {
    (x * 8.0).clamp(0.0, 1.0)
}

#[inline]
fn exp2_fast(x: f32) -> f32 {
    let x = x.clamp(-126.0, 127.0);
    let n = (x + 0.5).floor();
    let f = x - n;
    let p = 1.0
        + f * (core::f32::consts::LN_2
            + f * (0.240_226_5
                + f * (0.05550411
                    + f * (0.00961813 + f * (0.00133336 + f * (0.00015404 + f * 0.00001525))))));
    let e = (n as i32 + 127) << 23;
    p * f32::from_bits(e as u32)
}

#[inline]
fn log2_fast(x: f32) -> f32 {
    let x = x.max(1e-38);
    let bits = x.to_bits();
    let exp = ((bits >> 23) as i32) - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    let u = m - 1.0;
    let mut p = 1.477_872e-2_f32;
    p = p.mul_add(u, -7.740_339e-2);
    p = p.mul_add(u, 0.192_105_98);
    p = p.mul_add(u, -0.325_041_63);
    p = p.mul_add(u, 0.473_518_13);
    p = p.mul_add(u, -0.720_631_7);
    p = p.mul_add(u, 1.442_673_9);
    u * p + exp as f32
}

#[inline]
fn pow_f(x: f32, q: f32) -> f32 {
    exp2_fast(log2_fast(x) * q)
}

#[inline]
fn ss_t_f(x: f32, lo: f32, hi: f32) -> f32 {
    let t = c01_f((x - lo) * (1.0 / (hi - lo)));
    t * t * (3.0 - 2.0 * t)
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn kc_f(x1: f32, x2: f32, ia: f32, aa: f32) -> f32 {
    let v1 = clamp_f(x1, 0.0, 1.0);
    let v2 = clamp_f(x2, 0.0, 1.0);
    let k1 = 0.5 * (1.0 - v1) * (1.0 - v1);
    let k2 = 0.5 * (1.0 - v2) * (1.0 - v2);
    let s1 = if v1 > PBM_EPS_F { v1 } else { PBM_EPS_F };
    let s2 = if v2 > PBM_EPS_F { v2 } else { PBM_EPS_F };
    let kk = (k1 * ia + k2 * aa) / (s1 * ia + s2 * aa);
    clamp_f(kk, 1e-6, 1e4)
}

#[inline]
fn res_e_f(v: f32) -> f32 {
    let u = 1.0 - v * (1.0 / 0.141_967_8);
    if u > 0.0 {
        0.83421324 * u * u
    } else {
        0.0
    }
}

#[inline]
fn phi_low_f(x: f32) -> f32 {
    if x >= PBM_PHI_W_F {
        return x;
    }
    let u = clamp_f(x * (1.0 / PBM_PHI_W_F), 0.0, 1.0);
    let ss0 = u * u * (3.0 - 2.0 * u);
    (1.0 - ss0) * pow_f(x, PBM_PHI_P_F) + ss0 * x
}

#[cfg(target_arch = "aarch64")]
mod pbm_neon {
    use super::*;
    use core::arch::aarch64::*;

    #[inline(always)]
    unsafe fn m_mul(v: [f32; 3]) -> float32x4_t {
        let c0 = vld1q_f32([0.745_239_8, 0.0, 0.0, 0.0].as_ptr());
        let c1 = vld1q_f32([0.30403013, 0.740_932_6, 0.0, 0.0].as_ptr());
        let c2 = vld1q_f32([-0.04926994, 0.25906744, 1.0, 0.0].as_ptr());
        vfmaq_f32(
            vfmaq_f32(vmulq_f32(vdupq_n_f32(v[0]), c0), vdupq_n_f32(v[1]), c1),
            vdupq_n_f32(v[2]),
            c2,
        )
    }

    #[inline(always)]
    unsafe fn mi_mul(v: float32x4_t) -> float32x4_t {
        let c0 = vld1q_f32([PBM_MI[0] as f32, PBM_MI[3] as f32, PBM_MI[6] as f32, 0.0].as_ptr());
        let c1 = vld1q_f32([PBM_MI[1] as f32, PBM_MI[4] as f32, PBM_MI[7] as f32, 0.0].as_ptr());
        let c2 = vld1q_f32([PBM_MI[2] as f32, PBM_MI[5] as f32, PBM_MI[8] as f32, 0.0].as_ptr());
        vfmaq_f32(
            vfmaq_f32(
                vmulq_f32(vdupq_n_f32(vgetq_lane_f32::<0>(v)), c0),
                vdupq_n_f32(vgetq_lane_f32::<1>(v)),
                c1,
            ),
            vdupq_n_f32(vgetq_lane_f32::<2>(v)),
            c2,
        )
    }

    #[inline]
    pub fn mix_core(base: &Vec3f, tint: &Vec3f, a_in: f32) -> Vec3f {
        unsafe {
            if a_in <= 0.0 {
                return *base;
            }
            if a_in >= 1.0 {
                return *tint;
            }
            let a = if a_in < 0.08 {
                phi_low_f(a_in)
            } else if a_in > 0.92 {
                1.0 - phi_low_f(1.0 - a_in)
            } else {
                a_in
            };
            let vb = m_mul(*base);
            let vt = m_mul(*tint);
            let zero = vdupq_n_f32(0.0);
            let one = vdupq_n_f32(1.0);
            let eps = vdupq_n_f32(PBM_EPS_F);
            let v1 = vminq_f32(vmaxq_f32(vb, zero), one);
            let v2 = vminq_f32(vmaxq_f32(vt, zero), one);
            let o1 = vsubq_f32(one, v1);
            let o2 = vsubq_f32(one, v2);
            let k1 = vmulq_n_f32(vmulq_f32(o1, o1), 0.5);
            let k2 = vmulq_n_f32(vmulq_f32(o2, o2), 0.5);
            let s1 = vmaxq_f32(v1, eps);
            let s2 = vmaxq_f32(v2, eps);
            let va = vdupq_n_f32(a);
            let via = vsubq_f32(one, va);
            let kk = vdivq_f32(
                vfmaq_f32(vmulq_f32(k2, va), k1, via),
                vfmaq_f32(vmulq_f32(s2, va), s1, via),
            );
            let k = vminq_f32(vmaxq_f32(kk, vdupq_n_f32(1e-6)), vdupq_n_f32(1e4));
            let r = vsqrtq_f32(k);
            let s = vdivq_f32(r, vaddq_f32(one, r));
            let s0 = vgetq_lane_f32::<0>(s);
            let s1v = vgetq_lane_f32::<1>(s);
            let s2v = vgetq_lane_f32::<2>(s);
            let sc = vld1q_f32([s1v * s2v, s0 * s2v, s0 * s1v, 0.0].as_ptr());
            let beta = vld1q_f32(
                [
                    PBM_BETA[0] as f32,
                    PBM_BETA[1] as f32,
                    PBM_BETA[2] as f32,
                    0.0,
                ]
                .as_ptr(),
            );
            let w_arg = vminq_f32(
                vmaxq_f32(vmulq_f32(k, vfmaq_f32(one, beta, sc)), vdupq_n_f32(1e-6)),
                vdupq_n_f32(1e4),
            );
            let w = vsqrtq_f32(w_arg);
            let a0 = vdupq_n_f32(PBM_A[0] as f32);
            let a1 = vdupq_n_f32(PBM_A[1] as f32);
            let a2 = vdupq_n_f32(PBM_A[2] as f32);
            let inner = vfmaq_f32(a1, w, a2);
            let mid = vfmaq_f32(a0, w, inner);
            let den = vfmaq_f32(one, w, mid);
            let o = vdivq_f32(one, den);
            let res = mi_mul(o);
            [
                vgetq_lane_f32::<0>(res).clamp(0.0, 1.0),
                vgetq_lane_f32::<1>(res).clamp(0.0, 1.0),
                vgetq_lane_f32::<2>(res).clamp(0.0, 1.0),
            ]
        }
    }

    #[inline(always)]
    unsafe fn exp2_neon(x: float32x4_t) -> float32x4_t {
        let x = vminq_f32(vmaxq_f32(x, vdupq_n_f32(-126.0)), vdupq_n_f32(127.0));
        let n = vrndmq_f32(vaddq_f32(x, vdupq_n_f32(0.5)));
        let f = vsubq_f32(x, n);
        let one = vdupq_n_f32(1.0);
        let mut p = vdupq_n_f32(0.00001525);
        p = vfmaq_f32(vdupq_n_f32(0.00015404), p, f);
        p = vfmaq_f32(vdupq_n_f32(0.00133336), p, f);
        p = vfmaq_f32(vdupq_n_f32(0.00961813), p, f);
        p = vfmaq_f32(vdupq_n_f32(0.05550411), p, f);
        p = vfmaq_f32(vdupq_n_f32(0.240_226_5), p, f);
        p = vfmaq_f32(vdupq_n_f32(core::f32::consts::LN_2), p, f);
        p = vfmaq_f32(one, f, p);
        let ni = vaddq_s32(vcvtq_s32_f32(n), vdupq_n_s32(127));
        let scale = vreinterpretq_f32_s32(vshlq_n_s32::<23>(ni));
        vmulq_f32(p, scale)
    }

    #[inline(always)]
    pub fn exp3_ln(ln_a: f32, q: [f32; 3]) -> [f32; 3] {
        unsafe {
            let qv = vld1q_f32([q[0], q[1], q[2], 0.0].as_ptr());
            let e = exp2_neon(vmulq_n_f32(qv, ln_a));
            let mut out = [0.0f32; 4];
            vst1q_f32(out.as_mut_ptr(), e);
            [out[0], out[1], out[2]]
        }
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub fn repair_poly(
        lum: f32,
        t_dg_ug: f32,
        t_dcm_ucm: f32,
        w_uc_p: f32,
        u2: f32,
        big_m: f32,
        dg: f32,
        op: f32,
        span: f32,
        t_dr_ur: f32,
        mn: f32,
        t_bm_mn: f32,
        lum_u: f32,
        ur: f32,
        dc_abs: f32,
        g_ru: f32,
        gm: f32,
    ) -> [f32; 3] {
        static COEF: [[f32; 4]; 17] = [
            [
                -2.494_596_5e-1_f32,
                -1.565_053_6e-1_f32,
                1.675_708_3e-1_f32,
                0.0,
            ],
            [
                -4.588_990_5e-3_f32,
                1.406_115e-1_f32,
                -4.373_748e-2_f32,
                0.0,
            ],
            [4.151_355e-3_f32, -3.620_353e-2_f32, 2.221_282_2e-2_f32, 0.0],
            [
                -3.758_059_4e-2_f32,
                3.735_063_6e-2_f32,
                -2.131_140_4e-2_f32,
                0.0,
            ],
            [5.450_57e-2_f32, 2.174_582_9e-2_f32, -8.893_948e-2_f32, 0.0],
            [9.989_344e-2_f32, 2.381_613_3e-2_f32, 5.973_609e-2_f32, 0.0],
            [
                2.522_619_4e-1_f32,
                -6.481_304e-2_f32,
                -9.324_463e-2_f32,
                0.0,
            ],
            [
                2.321_094_5e-2_f32,
                -2.027_288_5e-2_f32,
                -2.420_723_7e-3_f32,
                0.0,
            ],
            [
                1.502_939_3e-1_f32,
                1.385_172e-1_f32,
                -1.188_978_2e-1_f32,
                0.0,
            ],
            [
                3.230_901_4e-2_f32,
                1.332_749_1e-1_f32,
                -8.066_688_5e-2_f32,
                0.0,
            ],
            [
                3.005_819_2e-2_f32,
                1.269_828_9e-2_f32,
                -1.881_344_8e-2_f32,
                0.0,
            ],
            [
                3.462_180_8e-1_f32,
                3.768_177_7e-2_f32,
                -4.045_756_8e-1_f32,
                0.0,
            ],
            [
                -5.704_621_7e-1_f32,
                -5.558_582_4e-2_f32,
                5.158_685_4e-1_f32,
                0.0,
            ],
            [
                -2.745_656_5e-3_f32,
                3.768_944_4e-2_f32,
                -1.855_358_9e-2_f32,
                0.0,
            ],
            [3.208_997e-2_f32, 1.505_410_1e-2_f32, 3.390_971e-2_f32, 0.0],
            [
                -5.313_628_5e-2_f32,
                2.180_116_3e-2_f32,
                -1.807_146_9e-2_f32,
                0.0,
            ],
            [-2.941_071e-2_f32, -1.767_582e-2_f32, -4.148_75e-2_f32, 0.0],
        ];
        unsafe {
            let base = COEF.as_ptr().cast::<f32>();
            let mut a0 = vld1q_f32(base);
            let mut a1 = vdupq_n_f32(0.0);
            let mut a2 = vdupq_n_f32(0.0);
            let mut a3 = vdupq_n_f32(0.0);
            a0 = vfmaq_f32(a0, vdupq_n_f32(lum), vld1q_f32(base.add(4)));
            a1 = vfmaq_f32(a1, vdupq_n_f32(t_dg_ug), vld1q_f32(base.add(8)));
            a2 = vfmaq_f32(a2, vdupq_n_f32(t_dcm_ucm), vld1q_f32(base.add(12)));
            a3 = vfmaq_f32(a3, vdupq_n_f32(w_uc_p), vld1q_f32(base.add(16)));
            a0 = vfmaq_f32(a0, vdupq_n_f32(u2), vld1q_f32(base.add(20)));
            a1 = vfmaq_f32(a1, vdupq_n_f32(big_m), vld1q_f32(base.add(24)));
            a2 = vfmaq_f32(a2, vdupq_n_f32(dg), vld1q_f32(base.add(28)));
            a3 = vfmaq_f32(a3, vdupq_n_f32(op), vld1q_f32(base.add(32)));
            a0 = vfmaq_f32(a0, vdupq_n_f32(span), vld1q_f32(base.add(36)));
            a1 = vfmaq_f32(a1, vdupq_n_f32(t_dr_ur), vld1q_f32(base.add(40)));
            a2 = vfmaq_f32(a2, vdupq_n_f32(mn), vld1q_f32(base.add(44)));
            a3 = vfmaq_f32(a3, vdupq_n_f32(t_bm_mn), vld1q_f32(base.add(48)));
            a0 = vfmaq_f32(a0, vdupq_n_f32(lum_u), vld1q_f32(base.add(52)));
            a1 = vfmaq_f32(a1, vdupq_n_f32(ur), vld1q_f32(base.add(56)));
            a2 = vfmaq_f32(a2, vdupq_n_f32(dc_abs), vld1q_f32(base.add(60)));
            a3 = vfmaq_f32(a3, vdupq_n_f32(g_ru), vld1q_f32(base.add(64)));
            let sum = vmulq_f32(
                vaddq_f32(vaddq_f32(a0, a1), vaddq_f32(a2, a3)),
                vdupq_n_f32(gm),
            );
            let mut out = [0.0f32; 4];
            vst1q_f32(out.as_mut_ptr(), sum);
            [out[0], out[1], out[2]]
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn mix_core_f(base: &Vec3f, tint: &Vec3f, a_in: f32) -> Vec3f {
    if a_in <= 0.0 {
        return *base;
    }
    if a_in >= 1.0 {
        return *tint;
    }
    let a = if a_in < 0.08 {
        phi_low_f(a_in)
    } else if a_in > 0.92 {
        1.0 - phi_low_f(1.0 - a_in)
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
        kc_f(vb0, vt0, ia, a),
        kc_f(vb1, vt1, ia, a),
        kc_f(vb2, vt2, ia, a),
    );
    let (r0, r1, r2) = (k0.sqrt(), k1.sqrt(), k2.sqrt());
    let (s0, s1, s2) = (r0 / (1.0 + r0), r1 / (1.0 + r1), r2 / (1.0 + r2));
    let w0 = clamp_f(k0 * (1.0 + PBM_BETA_F[0] * s1 * s2), 1e-6, 1e4).sqrt();
    let w1 = clamp_f(k1 * (1.0 + PBM_BETA_F[1] * s0 * s2), 1e-6, 1e4).sqrt();
    let w2 = clamp_f(k2 * (1.0 + PBM_BETA_F[2] * s0 * s1), 1e-6, 1e4).sqrt();
    let o0 = 1.0 / (1.0 + w0 * (PBM_A_F[0] + w0 * (PBM_A_F[1] + w0 * PBM_A_F[2])));
    let o1 = 1.0 / (1.0 + w1 * (PBM_A_F[0] + w1 * (PBM_A_F[1] + w1 * PBM_A_F[2])));
    let o2 = 1.0 / (1.0 + w2 * (PBM_A_F[0] + w2 * (PBM_A_F[1] + w2 * PBM_A_F[2])));
    [
        clamp_f(
            PBM_MI_F[0] * o0 + PBM_MI_F[1] * o1 + PBM_MI_F[2] * o2,
            0.0,
            1.0,
        ),
        clamp_f(
            PBM_MI_F[3] * o0 + PBM_MI_F[4] * o1 + PBM_MI_F[5] * o2,
            0.0,
            1.0,
        ),
        clamp_f(
            PBM_MI_F[6] * o0 + PBM_MI_F[7] * o1 + PBM_MI_F[8] * o2,
            0.0,
            1.0,
        ),
    ]
}

#[inline]
fn pw_target_f(pig: &Vec3f, u: &Vec3f, a_in: f32) -> Vec3f {
    let a = if a_in < PBM_PHI_W_F {
        let uu = a_in * (1.0 / PBM_PHI_W_F);
        let ss0 = uu * uu * (3.0 - 2.0 * uu);
        (1.0 - ss0) * pow_f(a_in, PBM_PHI_P_F) + ss0 * a_in
    } else {
        a_in
    };
    let (r, g, b) = (pig[0], pig[1], pig[2]);
    let (u0, u1, u2) = (u[0], u[1], u[2]);
    let g_r = (0.5_f32).mul_add(c8_f(r - g), 0.5 * c8_f(r - b));
    let g_g = (0.5_f32).mul_add(c8_f(g - r), 0.5 * c8_f(g - b));
    let g_b = (0.5_f32).mul_add(c8_f(b - r), 0.5 * c8_f(b - g));
    let g_red = g_r * c8_f(r - PBM_PW_RTH_F);
    let g_sum = g_r + g_g + g_b;
    let g_inv = if g_sum > 1e-6 { 1.0 / g_sum } else { 0.0 };
    let res_e0 = res_e_f(g);
    let res_e2 = res_e_f(b);

    let s1r = ck_f(r - 0.04350222);
    let s2r = ck_f(r - 0.26436295);
    let pbv_r = (-0.58944166_f32).mul_add(s1r, (-0.13752974_f32).mul_add(s2r, 0.914_831_2));
    let pgv_r = (0.02265749_f32).mul_add(s1r, (-0.408_668_2_f32).mul_add(s2r, 0.57387051));
    let mut q0 = if g_sum <= 1e-6 {
        (1.0 + pbv_r + pgv_r) * (1.0 / 3.0)
    } else {
        (g_b * pbv_r + g_g * pgv_r + g_r) * g_inv
    };
    q0 += PBM_PW_CPL_F * c01_f(g.max(b) * PBM_PW_KC_F);
    q0 += g_red * (PBM_PW_RD_F[1].mul_add(r, PBM_PW_RD_F[0]))
        + g_b * PBM_PW_BD_R_F
        + g_g * (PBM_PW_GD_R_F[1].mul_add(r, PBM_PW_GD_R_F[0]));

    let s1g = ck_f(g - 0.04350222);
    let s2g = ck_f(g - 0.26436295);
    let pbv_g = (-0.58944166_f32).mul_add(s1g, (-0.13752974_f32).mul_add(s2g, 0.914_831_2));
    let pgv_g = (0.02265749_f32).mul_add(s1g, (-0.408_668_2_f32).mul_add(s2g, 0.57387051));
    let mut q1 = if g_sum <= 1e-6 {
        (1.0 + pbv_g + pgv_g) * (1.0 / 3.0)
    } else {
        (g_b * pbv_g + g_g * pgv_g + g_r) * g_inv
    };
    q1 += PBM_PW_RES_F[1] * res_e0;
    q1 += PBM_PW_CPL_F * c01_f(r.max(b) * PBM_PW_KC_F);
    q1 += g_red * (PBM_PW_RD_F[3].mul_add(g, PBM_PW_RD_F[2]))
        + g_b * (PBM_PW_BD_G_F[1].mul_add(g, PBM_PW_BD_G_F[0]));

    let s1b = ck_f(b - 0.04350222);
    let s2b = ck_f(b - 0.26436295);
    let pbv_b = (-0.58944166_f32).mul_add(s1b, (-0.13752974_f32).mul_add(s2b, 0.914_831_2));
    let pgv_b = (0.02265749_f32).mul_add(s1b, (-0.408_668_2_f32).mul_add(s2b, 0.57387051));
    let mut q2 = if g_sum <= 1e-6 {
        (1.0 + pbv_b + pgv_b) * (1.0 / 3.0)
    } else {
        (g_b * pbv_b + g_g * pgv_b + g_r) * g_inv
    };
    q2 += PBM_PW_RES_F[2] * res_e2;
    q2 += PBM_PW_CPL_F * c01_f(r.max(g) * PBM_PW_KC_F);
    q2 += g_red * (PBM_PW_RD_F[5].mul_add(g, PBM_PW_RD_F[4]))
        + g_g * (PBM_PW_GD_B_F[1].mul_add(g, PBM_PW_GD_B_F[0]));

    let ln_a = log2_fast(a);
    #[cfg(target_arch = "aarch64")]
    {
        let e = pbm_neon::exp3_ln(ln_a, [q0, q1, q2]);
        [
            (u0 - r).mul_add(e[0], r),
            (u1 - g).mul_add(e[1], g),
            (u2 - b).mul_add(e[2], b),
        ]
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        [
            r + (u0 - r) * exp2_fast(ln_a * q0),
            g + (u1 - g) * exp2_fast(ln_a * q1),
            b + (u2 - b) * exp2_fast(ln_a * q2),
        ]
    }
}

#[inline]
fn repair_delta_f(pig: &Vec3f, u: &Vec3f, a_eff: f32, c: &Vec3f) -> Vec3f {
    let (r, g, b) = (pig[0], pig[1], pig[2]);
    let (u0, u1, u2) = (u[0], u[1], u[2]);
    let big_m = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let maxd = big_m - mn;
    let wu = u0.min(u1).min(u2);
    let w = mn.max(wu);
    let gate = ck_f(w - 0.37375181) * ck_f(big_m) * ck_f(maxd - 0.06479933);
    let mut d = [0.0f32; 3];
    if gate > 1e-6 {
        let t = pw_target_f(pig, u, a_eff);
        d[0] = gate * (t[0] - c[0]);
        d[1] = gate * (t[1] - c[1]);
        d[2] = gate * (t[2] - c[2]);
    }
    let g_sup = 1.0 - gate;
    let h_a = c01_f(14.0 * (0.845 - a_eff));
    let um = u0.max(u1).max(u2);
    let c_sat = ss_t_f(big_m - mn, 0.02, 0.15) * ss_t_f(um - wu, 0.08, 0.30);
    if g_sup > 1e-9 && h_a > 1e-9 && c_sat > 1e-9 {
        let gm = 4.0 * a_eff * (1.0 - a_eff) * c_sat * g_sup * h_a;
        let g_ru = (0.5_f32).mul_add(c8_f(u0 - u1), 0.5 * c8_f(u0 - u2));
        let pc = (big_m - mn).max(1e-6);
        let uc = (um - wu).max(1e-6);
        let inv_pc = 1.0 / pc;
        let inv_uc = 1.0 / uc;
        let dr = (r - b) * inv_pc;
        let dg = (g - b) * inv_pc;
        let dcm = (r - g) * inv_pc;
        let ur = (u0 - u2) * inv_uc;
        let ug = (u1 - u2) * inv_uc;
        let ucm = (u0 - u1) * inv_uc;
        let w_uc_p = (u0 - u2) * (b - r);
        let dc_abs = (u0 - r).abs();
        let lum = (0.2126_f32).mul_add(r, (0.7152_f32).mul_add(g, 0.0722 * b));
        let lum_u = (0.2126_f32).mul_add(u0, (0.7152_f32).mul_add(u1, 0.0722 * u2));
        let span = (big_m - mn) * (um - wu);
        let op = 1.0 - ((big_m - mn) + (um - wu)) * 0.5;
        let t_dg_ug = dg * ug;
        let t_dcm_ucm = dcm * ucm;
        let t_bm_mn = big_m * mn;
        let t_dr_ur = dr * ur;
        #[cfg(target_arch = "aarch64")]
        {
            let p = pbm_neon::repair_poly(
                lum, t_dg_ug, t_dcm_ucm, w_uc_p, u2, big_m, dg, op, span, t_dr_ur, mn, t_bm_mn,
                lum_u, ur, dc_abs, g_ru, gm,
            );
            d[0] += p[0];
            d[1] += p[1];
            d[2] += p[2];
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let mut a0 = 0.0_f32;
            let mut a1 = 0.0_f32;
            let mut a2 = 0.0_f32;
            a0 = (-4.58899068686317076e-03_f32).mul_add(lum, -2.49459650029149493e-01_f32);
            a0 = (4.15135519942661391e-03_f32).mul_add(t_dg_ug, a0);
            a0 = (-3.75805957067596452e-02_f32).mul_add(t_dcm_ucm, a0);
            a0 = (5.45056980389127602e-02_f32).mul_add(w_uc_p, a0);
            a0 = (9.98934458373783030e-02_f32).mul_add(u2, a0);
            a0 = (2.52261946272562820e-01_f32).mul_add(big_m, a0);
            a0 = (2.32109439378345994e-02_f32).mul_add(dg, a0);
            a0 = (1.50293937757779189e-01_f32).mul_add(op, a0);
            a0 = (3.23090125281588758e-02_f32).mul_add(span, a0);
            a0 = (3.00581921595298833e-02_f32).mul_add(t_dr_ur, a0);
            a0 = (3.46218067734544221e-01_f32).mul_add(mn, a0);
            a0 = (-5.70462156739621307e-01_f32).mul_add(t_bm_mn, a0);
            a0 = (-2.74565651417840208e-03_f32).mul_add(lum_u, a0);
            a0 = (3.20899719518328852e-02_f32).mul_add(ur, a0);
            a0 = (-5.31362864900940188e-02_f32).mul_add(dc_abs, a0);
            a0 = (-2.94107111642831556e-02_f32).mul_add(g_ru, a0);
            d[0] += a0 * gm;
            a1 = (1.40611501797660909e-01_f32).mul_add(lum, -1.56505365479359532e-01_f32);
            a1 = (-3.62035282663903946e-02_f32).mul_add(t_dg_ug, a1);
            a1 = (3.73506361447657267e-02_f32).mul_add(t_dcm_ucm, a1);
            a1 = (2.17458291097201648e-02_f32).mul_add(w_uc_p, a1);
            a1 = (2.38161334952228174e-02_f32).mul_add(u2, a1);
            a1 = (-6.48130439105258221e-02_f32).mul_add(big_m, a1);
            a1 = (-2.02728836819382058e-02_f32).mul_add(dg, a1);
            a1 = (1.38517205604235805e-01_f32).mul_add(op, a1);
            a1 = (1.33274917118851810e-01_f32).mul_add(span, a1);
            a1 = (1.26982889999003416e-02_f32).mul_add(t_dr_ur, a1);
            a1 = (3.76817761218400313e-02_f32).mul_add(mn, a1);
            a1 = (-5.55858227935796118e-02_f32).mul_add(t_bm_mn, a1);
            a1 = (3.76894432559390022e-02_f32).mul_add(lum_u, a1);
            a1 = (1.50541007895794322e-02_f32).mul_add(ur, a1);
            a1 = (2.18011632409578285e-02_f32).mul_add(dc_abs, a1);
            a1 = (-1.76758205057825461e-02_f32).mul_add(g_ru, a1);
            d[1] += a1 * gm;
            a2 = (-4.37374774126355545e-02_f32).mul_add(lum, 1.67570822689787541e-01_f32);
            a2 = (2.22128218354129200e-02_f32).mul_add(t_dg_ug, a2);
            a2 = (-2.13114033420403401e-02_f32).mul_add(t_dcm_ucm, a2);
            a2 = (-8.89394828116905206e-02_f32).mul_add(w_uc_p, a2);
            a2 = (5.97360900033034464e-02_f32).mul_add(u2, a2);
            a2 = (-9.32446256668603979e-02_f32).mul_add(big_m, a2);
            a2 = (-2.42072377122534840e-03_f32).mul_add(dg, a2);
            a2 = (-1.18897820628014003e-01_f32).mul_add(op, a2);
            a2 = (-8.06668864815685005e-02_f32).mul_add(span, a2);
            a2 = (-1.88134474831382244e-02_f32).mul_add(t_dr_ur, a2);
            a2 = (-4.04575667383920312e-01_f32).mul_add(mn, a2);
            a2 = (5.15868548702549168e-01_f32).mul_add(t_bm_mn, a2);
            a2 = (-1.85535883914551628e-02_f32).mul_add(lum_u, a2);
            a2 = (3.39097066063599739e-02_f32).mul_add(ur, a2);
            a2 = (-1.80714680542222485e-02_f32).mul_add(dc_abs, a2);
            a2 = (-4.14874994421770629e-02_f32).mul_add(g_ru, a2);
            d[2] += a2 * gm;
        }
    }
    d
}

#[inline]
fn repair_layer_f(base: &Vec3f, tint: &Vec3f, a: f32, c: &Vec3f) -> Vec3f {
    let m_b = base[0].max(base[1]).max(base[2]);
    let m_t = tint[0].max(tint[1]).max(tint[2]);
    let te = clamp_f((m_t - m_b + PBM_EW_F) / (2.0 * PBM_EW_F), 0.0, 1.0);
    if te <= 0.0 {
        return repair_delta_f(tint, base, 1.0 - a, c);
    }
    if te >= 1.0 {
        return repair_delta_f(base, tint, a, c);
    }
    let lam = te * te * (3.0 - 2.0 * te);
    let da = repair_delta_f(base, tint, a, c);
    let db = repair_delta_f(tint, base, 1.0 - a, c);
    [
        lam * da[0] + (1.0 - lam) * db[0],
        lam * da[1] + (1.0 - lam) * db[1],
        lam * da[2] + (1.0 - lam) * db[2],
    ]
}

/// Fast `f32` PBM mix for the paint hot path. Keeps the exact `f64` guard band
/// (`NEAR_EPS`, same-hue `HUE_EPS`, exact `a <= 0` / `a >= 1` endpoints and exact
/// self-mix identity); core + repair run in `f32` (NEON on aarch64).
/// Within `1e-3` per channel of [`pbm_mix_ref`].
#[inline]
pub fn pbm_mix(base: [f32; 3], tint: [f32; 3], a: f32) -> [f32; 3] {
    let a_f = a.clamp(0.0, 1.0);
    if a_f <= 0.0 {
        return base;
    }
    if a_f >= 1.0 {
        return tint;
    }
    let base64 = [f64::from(base[0]), f64::from(base[1]), f64::from(base[2])];
    let tint64 = [f64::from(tint[0]), f64::from(tint[1]), f64::from(tint[2])];
    if let Some(lin) = pbm_f32_guard(&base64, &tint64, f64::from(a_f)) {
        return lin;
    }
    let c = {
        #[cfg(target_arch = "aarch64")]
        {
            pbm_neon::mix_core(&base, &tint, a_f)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            mix_core_f(&base, &tint, a_f)
        }
    };
    let d = repair_layer_f(&base, &tint, a_f, &c);
    [
        clamp_f(c[0] + d[0], 0.0, 1.0),
        clamp_f(c[1] + d[1], 0.0, 1.0),
        clamp_f(c[2] + d[2], 0.0, 1.0),
    ]
}

#[inline]
fn pbm_f32_guard(base: &[f64; 3], tint: &[f64; 3], a: f64) -> Option<[f32; 3]> {
    let (base, tint, a) = (*base, *tint, a);
    const NEAR_EPS: f64 = 0.05;
    // 0.04 (≈14.4°): wide enough to cover the same-pigment feedback pairs of the
    // dirty-brush loop (they sit < 5° apart — same pigment, slightly different
    // lightness) but narrow enough that genuinely distinct neighbouring pigments
    // (red+orange ~30°, yellow+yellow-green ~35°, blue+violet ~35°) stay on the
    // exact PBM path instead of collapsing into the linear blend.
    const HUE_EPS: f64 = 0.04;
    let maxdiff = (base[0] - tint[0])
        .abs()
        .max((base[1] - tint[1]).abs())
        .max((base[2] - tint[2]).abs());
    // Hue angle (0..1) and chroma; two colours with the SAME hue (close in hue
    // and each colourful) are the same pigment at different lightness — the band
    // where the repair layer wrongly tilts G/B. A plain linear blend there is both
    // stable and perceptually right (they differ only in brightness).
    let hue_of = |c: &[f64; 3]| -> (f64, f64) {
        let (r, g, b) = (c[0], c[1], c[2]);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let d = mx - mn;
        // Exact `x - floor(x/6)*6` (x % 6 for positive x in [5,7]): hardware
        // `floor` instruction, no `fmod` libcall, identical to `rem_euclid(6.0)`.
        let h = if d < 1e-6 {
            0.0
        } else if mx == r {
            let x = (g - b) / d + 6.0;
            (x - (x / 6.0).floor() * 6.0) / 6.0
        } else if mx == g {
            ((b - r) / d + 2.0) / 6.0
        } else {
            ((r - g) / d + 4.0) / 6.0
        };
        (h, d)
    };
    let (hb, cb) = hue_of(&base);
    let (ht, ct) = hue_of(&tint);
    let mut dh = (hb - ht).abs();
    if dh > 0.5 {
        dh = 1.0 - dh;
    }
    let same_hue = cb > 0.12 && ct > 0.12 && dh <= HUE_EPS;
    if maxdiff <= NEAR_EPS || same_hue {
        return Some([
            (base[0] + (tint[0] - base[0]) * a) as f32,
            (base[1] + (tint[1] - base[1]) * a) as f32,
            (base[2] + (tint[2] - base[2]) * a) as f32,
        ]);
    }
    None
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
            let got = pbm_mix_ref(base, tint, a as f32);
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

    /// Hue in degrees (0..360) for a channel-tuple, for readable assertions.
    fn hue_deg(c: [f32; 3]) -> f32 {
        let (r, g, b) = (c[0], c[1], c[2]);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let d = mx - mn;
        if d < 1e-6 {
            return 0.0;
        }
        let h = if mx == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if mx == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h * 60.0
    }

    #[test]
    fn black_plus_cyan_darkens_to_teal_not_green() {
        // Report: PBM turned cyan-on-black into a bright lime (G kept/raised, B
        // crushed). Darkening black into cyan must keep the teal relationship:
        // G≈B, both darken, R stays ~0, hue stays in the teal band (never green).
        let black = [0.0f32, 0.0, 0.0];
        let cyan = [0.0f32, 1.0, 1.0];
        for &a in &[0.25f32, 0.5, 0.75] {
            let m = pbm_mix(black, cyan, a);
            let h = hue_deg(m);
            assert!(
                (165.0..=195.0).contains(&h),
                "preto+ciano a={a}: matiz {h:.0}° fora do teal (verde?), {m:?}"
            );
            assert!(m[0] < 0.1, "preto+ciano a={a} R fica ~0: {m:?}");
            assert!(
                m[1] <= cyan[1] + 1e-6 && m[2] <= cyan[2] + 1e-6,
                "preto+ciano a={a} só escurece: {m:?}"
            );
            assert!(
                (m[1] - m[2]).abs() < 0.05,
                "preto+ciano a={a} mantém G≈B (sem virar verde): {m:?}"
            );
        }
    }

    #[test]
    fn black_plus_primaries_keep_their_hue_relationship() {
        // Black only darkens; it must never flip which channels dominate.
        for &a in &[0.25f32, 0.5, 0.75] {
            // Magenta: R and B dominate G (reddish-purple, not green).
            let m = pbm_mix([0.0, 0.0, 0.0], [1.0, 0.0, 1.0], a);
            assert!(m[0] > m[1] && m[2] > m[1], "magenta a={a}: {m:?}");
            // Yellow: R and G dominate B (yellow, not blue).
            let y = pbm_mix([0.0, 0.0, 0.0], [1.0, 1.0, 0.0], a);
            assert!(y[0] > y[2] && y[1] > y[2], "amarelo a={a}: {y:?}");
            // Cyan: G and B dominate R.
            let c = pbm_mix([0.0, 0.0, 0.0], [0.0, 1.0, 1.0], a);
            assert!(c[1] > c[0] && c[2] > c[0], "ciano a={a}: {c:?}");
        }
    }

    #[test]
    fn near_equal_teals_are_stable_under_feedback() {
        // The dirty-brush loop re-feeds PBM its own output: with a near-equal
        // pair the repair layer used to tilt +G/-B every call and run cyan over
        // black into lime. Near-equal inputs must be (numerically) a no-op mix
        // and never brighten G past B.
        let mut loaded = [0.0f32, 0.409, 0.393]; // first teal dab over black+cyan
        let cyan = [0.0f32, 1.0, 1.0];
        for i in 0..200 {
            // sample ≈ loaded (self-paint), refill slowly toward pure cyan.
            let m = pbm_mix(
                loaded,
                [loaded[0], loaded[1] + 0.002, loaded[2] - 0.002],
                0.5,
            );
            loaded = pbm_mix(m, cyan, 0.1);
            assert!(
                hue_deg(loaded) > 170.0,
                "iter {i}: deriva para verde ({loaded:?} h={:.0})",
                hue_deg(loaded)
            );
        }
    }

    #[test]
    fn symmetry_holds_in_near_equal_band() {
        // The linear fallback must be exactly exchange-symmetric.
        let a = [0.0f32, 0.46, 0.44];
        let b = [0.0f32, 0.50, 0.48];
        for &t in &[0.1f32, 0.3, 0.5, 0.7] {
            let ab = pbm_mix(a, b, t);
            let ba = pbm_mix(b, a, 1.0 - t);
            assert!(diff_f32(ab, ba) < 1e-6, "t={t}: {ab:?} vs {ba:?}");
        }
    }

    /// The narrow `HUE_EPS` (0.04) must NOT swallow distinct neighbouring
    /// pigments into the linear blend: red+orange and blue+violet go through the
    /// real PBM path, which differs from a plain linear mix.
    #[test]
    fn distinct_neighbouring_hues_use_the_real_pbm_path() {
        let pairs = [
            ([1.0f32, 0.0, 0.0], [1.0f32, 0.5, 0.0]), // red + orange (~30°)
            ([0.0f32, 0.0, 1.0], [0.45f32, 0.0, 0.85]), // blue + violet (~35°)
        ];
        for (base, tint) in pairs {
            let pbm = pbm_mix(base, tint, 0.5);
            let linear = [
                (base[0] + tint[0]) * 0.5,
                (base[1] + tint[1]) * 0.5,
                (base[2] + tint[2]) * 0.5,
            ];
            let d = diff_f32(pbm, linear);
            assert!(
                d > 1e-3,
                "{base:?}+{tint:?}: caiu no blend linear (d={d:.4}), esperava PBM real: {pbm:?}"
            );
        }
    }

    /// The narrow band still covers the feedback pairs: cyan-over-black self-mix
    /// stays teal (never green) across alphas.
    #[test]
    fn cyan_over_black_stays_teal_with_narrow_hue_band() {
        let black = [0.0f32, 0.0, 0.0];
        let cyan = [0.0f32, 1.0, 1.0];
        for &a in &[0.25f32, 0.5, 0.75] {
            let m = pbm_mix(black, cyan, a);
            let h = hue_deg(m);
            assert!((165.0..=195.0).contains(&h), "a={a}: h={h:.0} {m:?}");
            assert!((m[1] - m[2]).abs() < 0.05, "a={a}: G≈B {m:?}");
        }
    }

    #[test]
    fn white_plus_dark_keeps_direction_and_hue() {
        // White is a near-neutral high-contrast partner. Mixing it toward a dark
        // pigment must preserve that pigment's dominant channel (never invert
        // which channel wins) and vary monotonically in lightness with `a`,
        // staying finite/in-gamut and exchange-symmetric. This is the only case
        // of the reported list without a dedicated test.
        let whitev = [1.0f32, 1.0, 1.0];
        let darks = [
            ([0.0f32, 0.0, 0.0], "preto"),
            ([0.05f32, 0.05, 0.45], "azul-escuro"),
            ([0.05f32, 0.35, 0.05], "verde-escuro"),
        ];
        let lum = |c: [f32; 3]| 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
        for (dark, name) in darks {
            let mut prev = pbm_mix(whitev, dark, 0.0); // == white
            for &a in &[0.25f32, 0.5, 0.75, 1.0] {
                let m = pbm_mix(whitev, dark, a);
                for c in m {
                    assert!(
                        c.is_finite() && (0.0..=1.0).contains(&c),
                        "{name} a={a}: {m:?}"
                    );
                }
                // Lightness moves monotonically from white toward the dark end.
                assert!(
                    lum(m) <= lum(prev) + 1e-4,
                    "{name} a={a}: lightness subiu ({m:?})"
                );
                prev = m;
            }
            // At a=1 the mix IS the dark pigment: its dominant channel survives
            // (never inverted toward the neutral white).
            let end = pbm_mix(whitev, dark, 1.0);
            assert!(
                diff_f32(end, [dark[0], dark[1], dark[2]]) < 1e-3,
                "{name}: a=1 deve ser o pigmento escuro, veio {end:?}"
            );
            if dark != [0.0f32, 0.0, 0.0] {
                // The channel that dominates in the pigment must dominate in the
                // mid mix too (white only lightens; it never flips the hue).
                let dom = |c: [f32; 3]| {
                    let mut idx = 0;
                    for i in 1..3 {
                        if c[i] > c[idx] {
                            idx = i;
                        }
                    }
                    idx
                };
                let d = dom([dark[0], dark[1], dark[2]]);
                let m = pbm_mix(whitev, dark, 0.5);
                assert_eq!(dom(m), d, "{name}: matiz invertida no meio {m:?}");
            }
            // Symmetry: mix(white, dark, a) == mix(dark, white, 1-a).
            for &a in &[0.25f32, 0.5, 0.75] {
                let ab = pbm_mix(whitev, dark, a);
                let ba = pbm_mix(dark, whitev, 1.0 - a);
                assert!(
                    diff_f32(ab, ba) < 1e-4,
                    "{name} a={a}: assimétrico {ab:?} vs {ba:?}"
                );
            }
        }
    }

    #[test]
    fn fast_pbm_matches_f64_oracle_within_1e_3_and_stable() {
        let palette = [
            [0.0, 0.0, 0.0],
            [0.01, 0.02, 0.04],
            [0.05, 0.106, 0.267],
            [1.0, 1.0, 1.0],
            [0.97, 0.96, 0.94],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
            [0.988, 0.827, 0.0],
            [0.0, 0.129, 0.522],
            [0.2, 0.3, 0.4],
            [0.8, 0.9, 0.1],
            [0.9, 0.5, 0.1],
            [0.1, 0.6, 0.6],
            [0.45, 0.0, 0.85],
            [0.0, 0.5, 0.0],
            [0.7, 0.2, 0.3],
            [0.15, 0.75, 0.35],
            [0.6, 0.55, 0.1],
        ];
        let ts = [
            -0.2, 0.0, 0.001, 0.01, 0.03, 0.05, 0.079, 0.08, 0.15, 0.25, 0.33, 0.5, 0.67, 0.8,
            0.92, 0.95, 0.98, 0.99, 0.999, 1.0, 1.3,
        ];
        let mut max_e = 0.0f32;
        for b in palette {
            for t in palette {
                for a in ts {
                    let got = pbm_mix(b, t, a);
                    let want = pbm_mix_ref(b, t, a);
                    for c in 0..3 {
                        assert!(got[c].is_finite(), "non-finite output {got:?}");
                        let e = (got[c] - want[c]).abs();
                        if e > max_e {
                            max_e = e;
                        }
                        assert!(
                            e <= 1e-3,
                            "pbm err {e} > 1e-3 at base={b:?} tint={t:?} a={a} ch={c}: got {} want {}",
                            got[c],
                            want[c]
                        );
                    }
                }
            }
        }
        // Exact endpoints and exact self-mix identity on the hot path.
        for c in palette {
            assert_eq!(pbm_mix(c, [1.0, 0.0, 0.2], 0.0), c);
            assert_eq!(pbm_mix(c, [1.0, 0.0, 0.2], 1.0), [1.0, 0.0, 0.2]);
            for a in [0.05, 0.25, 0.5, 0.75, 0.95] {
                assert_eq!(pbm_mix(c, c, a), c, "exact self-mix identity {c:?}");
            }
        }
        // Near-equal band within NEAR_EPS is exact linear fallback, matching oracle.
        let base = [0.30, 0.45, 0.62];
        for eps in [0.0, 0.01, 0.049, 0.05] {
            let near = [base[0] + eps, base[1] - eps * 0.5, base[2] + eps * 0.25];
            for a in [0.2, 0.5, 0.8] {
                let g = pbm_mix(base, near, a);
                let r = pbm_mix_ref(base, near, a);
                for c in 0..3 {
                    assert!((g[c] - r[c]).abs() < 1e-6);
                }
            }
        }
        // CASES from C++ oracle also within 1e-3 on fast path.
        for &(name, base, tint, a, want) in CASES {
            let b = [base[0] as f32, base[1] as f32, base[2] as f32];
            let t = [tint[0] as f32, tint[1] as f32, tint[2] as f32];
            let got = pbm_mix(b, t, a as f32);
            let err = max_err(got, want);
            assert!(err <= 1e-3, "CASE {name}: err {err:.5}");
        }
        eprintln!("pbm max abs channel error vs f64 oracle = {max_e:.6}");
    }
}
