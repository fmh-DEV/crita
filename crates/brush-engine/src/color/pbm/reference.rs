use super::{
    Vec3, PBM_A, PBM_BETA, PBM_EPS, PBM_EW, PBM_MI, PBM_PHI_P, PBM_PHI_W, PBM_PW_BD_G, PBM_PW_BD_R,
    PBM_PW_CPL, PBM_PW_GD_B, PBM_PW_GD_R, PBM_PW_KC, PBM_PW_RD, PBM_PW_RES, PBM_PW_RTH,
};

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
