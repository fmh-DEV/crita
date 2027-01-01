#[cfg(target_arch = "aarch64")]
use super::neon as pbm_neon;
#[cfg(not(target_arch = "aarch64"))]
use super::{PBM_A, PBM_BETA, PBM_MI};
use super::{
    PBM_EPS, PBM_EW, PBM_PHI_P, PBM_PHI_W, PBM_PW_BD_G, PBM_PW_BD_R, PBM_PW_CPL, PBM_PW_GD_B,
    PBM_PW_GD_R, PBM_PW_KC, PBM_PW_RD, PBM_PW_RES, PBM_PW_RTH,
};

pub(super) type Vec3f = [f32; 3];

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

pub(super) const PBM_EPS_F: f32 = PBM_EPS as f32;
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
pub(super) fn phi_low_f(x: f32) -> f32 {
    if x >= PBM_PHI_W_F {
        return x;
    }
    let u = clamp_f(x * (1.0 / PBM_PHI_W_F), 0.0, 1.0);
    let ss0 = u * u * (3.0 - 2.0 * u);
    (1.0 - ss0) * pow_f(x, PBM_PHI_P_F) + ss0 * x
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
