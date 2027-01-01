use core::arch::aarch64::*;

use super::fast::{phi_low_f, Vec3f, PBM_EPS_F};
use super::{PBM_A, PBM_BETA, PBM_MI};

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
