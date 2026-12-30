//! Mistura espectral de pigmento (Kubelka-Munk, single-constant).
//!
//! Port fiel do spectral.js 3.0 (Ronald van Wijnen, MIT) a partir da
//! traducao Python de referencia do plugin Krita ColorPlus (`spectral.py`,
//! seguso/KritaColorPlus, GPL-3.0): as 7 curvas SPD de 38 bandas
//! (380–750 nm), as CMFs CIE 1931 ponderadas por D65, a matriz XYZ→sRGB e
//! o par K/S ↔ R. O arquivo original e MIT; esta traducao mantem a
//! atribuicao e o projeto segue GPL-3.0-or-later.
//!
//! Entrada/saida em RGB sRGB *encodado* 0..1 (o mesmo dominio do `Rgba` e
//! do seletor de cor). Hot path: 40 lanes `f32` (NEON no aarch64), erro <= 1e-3 contra `spectral_mix_ref` (f64).
//! Alpha fica fora: ADR-0005 item 5 — K-M opera sobre straight color.
//!
//! Uso previsto: modo espectral do colorsmudge (por pixel, via LUT 3D) e
//! auto-mix/dirty brush (por traco, na cor do pincel). Nenhuma engine usa
//! isto ainda — e o spike/oraculo do ADR-0005, testado contra a saida do
//! `spectral.py`.

/// Numero de bandas de 380 a 750 nm (10 nm por banda).
pub const SIZE: usize = 38;

const GAMMA: f64 = 2.4;
const EPSILON: f64 = 0.00000001;

// Curvas de refletancia das 7 primarias (W, C, M, Y, R, G, B).
const SPD_C: [f64; SIZE] = [
    0.96853629, 0.96855103, 0.96859338, 0.96877345, 0.96942204, 0.97143709, 0.97541862, 0.98074186,
    0.98580992, 0.98971194, 0.99238027, 0.99409844, 0.995172, 0.99576545, 0.99593552, 0.99564041,
    0.99464769, 0.99229579, 0.98638762, 0.96829712, 0.89228016, 0.53740239, 0.15360445, 0.05705719,
    0.03126539, 0.02205445, 0.01802271, 0.0161346, 0.01520947, 0.01475977, 0.01454263, 0.01444459,
    0.01439897, 0.0143762, 0.01436343, 0.01435687, 0.0143537, 0.01435408,
];
const SPD_M: [f64; SIZE] = [
    0.51567122, 0.5401552, 0.62645502, 0.75595012, 0.92826996, 0.97223624, 0.98616174, 0.98955255,
    0.98676237, 0.97312575, 0.91944277, 0.32564851, 0.13820628, 0.05015143, 0.02912336, 0.02421691,
    0.02660696, 0.03407586, 0.04835936, 0.0001172, 8.554e-05, 0.85267882, 0.93188793, 0.94810268,
    0.94200977, 0.91478045, 0.87065445, 0.78827548, 0.65738359, 0.59909403, 0.56817268, 0.54031997,
    0.52110241, 0.51041094, 0.50526577, 0.5025508, 0.50126452, 0.50083021,
];
const SPD_Y: [f64; SIZE] = [
    0.02055257, 0.02059936, 0.02062723, 0.02073387, 0.02114202, 0.02233154, 0.02556857, 0.03330189,
    0.05185294, 0.10087639, 0.24000413, 0.53589066, 0.79874659, 0.91186529, 0.95399623, 0.97137099,
    0.97939505, 0.98345207, 0.98553736, 0.98648905, 0.98674535, 0.98657555, 0.98611877, 0.98559942,
    0.98507063, 0.98460039, 0.98425301, 0.98403909, 0.98388535, 0.98376116, 0.98368246, 0.98365023,
    0.98361309, 0.98357259, 0.98353856, 0.98351247, 0.98350101, 0.98350852,
];
const SPD_R: [f64; SIZE] = [
    0.03147571, 0.03146636, 0.03140624, 0.03119611, 0.03053888, 0.02856855, 0.02459485, 0.0192952,
    0.01423112, 0.01033111, 0.00765876, 0.00593693, 0.00485616, 0.00426186, 0.00409039, 0.00438375,
    0.00537525, 0.00772962, 0.0136612, 0.03181352, 0.10791525, 0.46249516, 0.84604333, 0.94275572,
    0.96860996, 0.97783966, 0.98187757, 0.98377315, 0.98470202, 0.98515481, 0.98537114, 0.98546685,
    0.98550011, 0.98551031, 0.98550741, 0.98551323, 0.98551563, 0.98551547,
];
const SPD_G: [f64; SIZE] = [
    0.49108579, 0.46944057, 0.4016578, 0.2449042, 0.0682688, 0.02732883, 0.013606, 0.01000187,
    0.01284127, 0.02636635, 0.07058713, 0.70421692, 0.85473994, 0.95081565, 0.9717037, 0.97651888,
    0.97429245, 0.97012917, 0.9425863, 0.99989207, 0.99989891, 0.13823139, 0.06968113, 0.05628787,
    0.06111561, 0.08987709, 0.13656016, 0.22169624, 0.32176956, 0.36157329, 0.4836192, 0.46488579,
    0.47440306, 0.4857699, 0.49267971, 0.49625685, 0.49807754, 0.49889859,
];
const SPD_B: [f64; SIZE] = [
    0.97901834, 0.97901649, 0.97901118, 0.97892146, 0.97858555, 0.97743705, 0.97428075, 0.96663223,
    0.94822893, 0.89937713, 0.76070164, 0.4642044, 0.20123039, 0.08808402, 0.04592894, 0.02860373,
    0.02060067, 0.01656701, 0.01451549, 0.01357964, 0.01331243, 0.01347661, 0.01387181, 0.01435472,
    0.01479836, 0.0151525, 0.01540513, 0.01557233, 0.0156571, 0.01571025, 0.01571916, 0.01572133,
    0.01572502, 0.01571717, 0.01571905, 0.01571059, 0.01569728, 0.0157002,
];

// CMFs CIE 1931 (observador padrao) ponderadas por D65.
const CIE_CMF_X: [f64; SIZE] = [
    6.469e-05, 0.00021941, 0.00112057, 0.00376661, 0.01188055, 0.02328644, 0.03455942, 0.03722379,
    0.03241838, 0.02123321, 0.01049099, 0.00329584, 0.00050704, 0.00094867, 0.00627372, 0.01686462,
    0.02868965, 0.04267481, 0.05625475, 0.0694704, 0.08305315, 0.0861261, 0.09046614, 0.08500387,
    0.07090667, 0.05062889, 0.03547396, 0.02146821, 0.01251646, 0.00680458, 0.00346457, 0.00149761,
    0.0007697, 0.00040737, 0.00016901, 9.522e-05, 4.903e-05, 2e-05,
];
const CIE_CMF_Y: [f64; SIZE] = [
    1.84e-06, 6.21e-06, 3.101e-05, 0.00010475, 0.00035364, 0.00095147, 0.00228226, 0.00420733,
    0.0066888, 0.0098884, 0.01524945, 0.02141831, 0.03342293, 0.05131001, 0.07040208, 0.08783871,
    0.09424905, 0.09795667, 0.09415219, 0.08678102, 0.07885653, 0.0635267, 0.05374142, 0.04264606,
    0.03161735, 0.02088521, 0.01386011, 0.00810264, 0.0046301, 0.00249138, 0.0012593, 0.00054165,
    0.00027795, 0.00014711, 6.103e-05, 3.439e-05, 1.771e-05, 7.22e-06,
];
const CIE_CMF_Z: [f64; SIZE] = [
    0.00030502, 0.00103681, 0.00531314, 0.01795439, 0.05707758, 0.11365162, 0.17335873, 0.19620658,
    0.18608237, 0.13995048, 0.08917453, 0.04789621, 0.02814563, 0.01613766, 0.0077591, 0.00429615,
    0.00200551, 0.00086147, 0.00036904, 0.00019143, 0.00014956, 9.231e-05, 6.813e-05, 2.883e-05,
    1.577e-05, 3.94e-06, 1.58e-06, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
];

const XYZ_RGB: [[f64; 3]; 3] = [
    [3.24306333, -1.53837619, -0.49893282],
    [-0.96896309, 1.87542451, 0.04154303],
    [0.05568392, -0.20417438, 1.05799454],
];

const LANES: usize = 40;

const fn pad38(src: &[f64; SIZE]) -> [f32; LANES] {
    let mut out = [0.0f32; LANES];
    let mut i = 0;
    while i < SIZE {
        out[i] = src[i] as f32;
        i += 1;
    }
    out
}

static SPD_C_F: [f32; LANES] = pad38(&SPD_C);
static SPD_M_F: [f32; LANES] = pad38(&SPD_M);
static SPD_Y_F: [f32; LANES] = pad38(&SPD_Y);
static SPD_R_F: [f32; LANES] = pad38(&SPD_R);
static SPD_G_F: [f32; LANES] = pad38(&SPD_G);
static SPD_B_F: [f32; LANES] = pad38(&SPD_B);
static CIE_CMF_X_F: [f32; LANES] = pad38(&CIE_CMF_X);
static CIE_CMF_Y_F: [f32; LANES] = pad38(&CIE_CMF_Y);
static CIE_CMF_Z_F: [f32; LANES] = pad38(&CIE_CMF_Z);

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn uncompand_poly(x: f32) -> f32 {
    if x <= 0.04045 {
        x * (1.0 / 12.92)
    } else {
        let u = ((x.clamp(0.0, 1.0) - 0.04045) * (1.0 / 0.95955)).max(0.0);
        let c = [
            3.130_805e-3,
            7.534_195e-2,
            0.538_682,
            0.624_328_35,
            -0.470_645_46,
            0.377_148_45,
            -0.189_962_98,
            4.197_689_4e-2,
        ];
        let mut acc = c[7];
        for k in (0..7).rev() {
            acc = acc * u + c[k];
        }
        acc
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn compand_poly(x: f32) -> f32 {
    if x < 0.003_130_8 {
        x * 12.92
    } else {
        let u0 = 0.003_130_8_f32.sqrt();
        let u = ((x.clamp(0.0, 1.0).sqrt() - u0) / (1.0 - u0)).max(0.0);
        let c = [
            4.044_990_7e-2,
            1.337_837_2,
            -1.617_069_4,
            5.944_035_4,
            -17.751_562,
            36.206_68,
            -47.832_76,
            38.970_04,
            -17.752_577,
            3.454_925_6,
        ];
        let mut acc = c[9];
        for k in (0..9).rev() {
            acc = acc * u + c[k];
        }
        acc.clamp(0.0, 1.0)
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn weights_f32(lrgb: [f32; 3]) -> [f32; 7] {
    let w = lrgb[0].min(lrgb[1]).min(lrgb[2]);
    let l0 = lrgb[0] - w;
    let l1 = lrgb[1] - w;
    let l2 = lrgb[2] - w;
    let c = l1.min(l2);
    let m = l0.min(l2);
    let y = l0.min(l1);
    let r = 0.0f32.max((l0 - l2).min(l0 - l1));
    let g = 0.0f32.max((l1 - l2).min(l1 - l0));
    let b = 0.0f32.max((l2 - l1).min(l2 - l0));
    [w, c, m, y, r, g, b]
}

/// Precomputed 40-lane (`f32`) K/S ratios, sRGB and CIE Y luminance for one
/// constant sRGB color (bit-exact with calling `spectral_mix` repeatedly and
/// within `1e-3` per channel of [`spectral_mix_ref`]).
#[derive(Clone, Copy, Debug)]
pub struct SpectralColor {
    srgb: [f32; 3],
    ks: [f32; LANES],
    lum_y: f32,
}

struct SpectralRef {
    srgb: [f32; 3],
    ks: [f64; SIZE],
    lum_y: f64,
}

impl SpectralRef {
    #[inline]
    pub fn from_srgb(srgb: [f32; 3]) -> Self {
        let r = linear_to_reflectance(srgb_to_linear(srgb));
        let lum_y = dot(&r, &CIE_CMF_Y);
        let mut ks = [0.0f64; SIZE];
        for i in 0..SIZE {
            ks[i] = (1.0 - r[i]) * (1.0 - r[i]) / (2.0 * r[i]);
        }
        Self { srgb, ks, lum_y }
    }

    /// Mix `a` (variable dst) with `self` (precomputed src); `t` is fraction of `self`.
    #[inline]
    pub fn mix_dst(&self, a: [f32; 3], t: f32) -> [f32; 3] {
        let t = f64::from(t.clamp(0.0, 1.0));
        if t <= 0.0 {
            return a;
        }
        if t >= 1.0 {
            return self.srgb;
        }

        let r1 = linear_to_reflectance(srgb_to_linear(a));
        let l1 = dot(&r1, &CIE_CMF_Y);
        let t = linear_to_concentration(l1, self.lum_y, t);

        let mut r = [0.0f64; SIZE];
        for i in 0..SIZE {
            let ks1 = (1.0 - r1[i]) * (1.0 - r1[i]) / (2.0 * r1[i]);
            let ks = (1.0 - t) * ks1 + t * self.ks[i];
            // inversa de K-M: R = 1 + K/S − sqrt(K/S² + 2·K/S)
            r[i] = 1.0 + ks - (ks * ks + 2.0 * ks).sqrt();
        }

        let xyz = [
            dot(&r, &CIE_CMF_X),
            dot(&r, &CIE_CMF_Y),
            dot(&r, &CIE_CMF_Z),
        ];
        let lin = [
            dot(&XYZ_RGB[0], &xyz),
            dot(&XYZ_RGB[1], &xyz),
            dot(&XYZ_RGB[2], &xyz),
        ];
        [
            compand(lin[0]).clamp(0.0, 1.0) as f32,
            compand(lin[1]).clamp(0.0, 1.0) as f32,
            compand(lin[2]).clamp(0.0, 1.0) as f32,
        ]
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use super::*;
    use core::arch::aarch64::*;

    #[repr(C)]
    struct BasisTables {
        spd: [[f32; 4]; 60],
        cmf: [[f32; 4]; 30],
    }

    static TABS: BasisTables = {
        let mut t = BasisTables {
            spd: [[0.0; 4]; 60],
            cmf: [[0.0; 4]; 30],
        };
        let mut i = 0;
        while i < 10 {
            let mut j = 0;
            while j < 4 {
                t.spd[i][j] = SPD_C_F[i * 4 + j];
                t.spd[10 + i][j] = SPD_M_F[i * 4 + j];
                t.spd[20 + i][j] = SPD_Y_F[i * 4 + j];
                t.spd[30 + i][j] = SPD_R_F[i * 4 + j];
                t.spd[40 + i][j] = SPD_G_F[i * 4 + j];
                t.spd[50 + i][j] = SPD_B_F[i * 4 + j];
                t.cmf[i][j] = CIE_CMF_X_F[i * 4 + j];
                t.cmf[10 + i][j] = CIE_CMF_Y_F[i * 4 + j];
                t.cmf[20 + i][j] = CIE_CMF_Z_F[i * 4 + j];
                j += 1;
            }
            i += 1;
        }
        t
    };

    static XYZ_COLS: [f32; 12] = [
        3.243_063_4,
        -0.968_963_1,
        0.055_683_92,
        0.0,
        -1.538_376_2,
        1.875_424_5,
        -0.204_174_38,
        0.0,
        -0.498_932_84,
        0.041_543_03,
        1.057_994_5,
        0.0,
    ];

    #[inline(always)]
    unsafe fn vrecip(v: float32x4_t) -> float32x4_t {
        let r = vrecpeq_f32(v);
        vmulq_f32(r, vfmsq_f32(vdupq_n_f32(2.0), v, r))
    }

    #[inline(always)]
    unsafe fn uncompand4(x: float32x4_t) -> float32x4_t {
        let zero = vdupq_n_f32(0.0);
        let one = vdupq_n_f32(1.0);
        let xc = vminq_f32(vmaxq_f32(x, zero), one);
        let u = vmaxq_f32(
            vmulq_n_f32(vsubq_f32(xc, vdupq_n_f32(0.04045)), 1.0 / 0.95955),
            zero,
        );
        let mut p = vdupq_n_f32(4.197_689_4e-2);
        p = vfmaq_f32(vdupq_n_f32(-1.899_629_9e-1), p, u);
        p = vfmaq_f32(vdupq_n_f32(0.377_148_45), p, u);
        p = vfmaq_f32(vdupq_n_f32(-0.470_645_46), p, u);
        p = vfmaq_f32(vdupq_n_f32(0.624_328_4), p, u);
        p = vfmaq_f32(vdupq_n_f32(0.538_682), p, u);
        p = vfmaq_f32(vdupq_n_f32(7.534_195e-2), p, u);
        p = vfmaq_f32(vdupq_n_f32(3.130_805e-3), p, u);
        let lin = vmulq_n_f32(xc, 1.0 / 12.92);
        vbslq_f32(vcleq_f32(xc, vdupq_n_f32(0.04045)), lin, p)
    }

    #[inline(always)]
    unsafe fn compand4(x: float32x4_t) -> float32x4_t {
        let zero = vdupq_n_f32(0.0);
        let one = vdupq_n_f32(1.0);
        let xc = vminq_f32(vmaxq_f32(x, zero), one);
        let u0 = 0.003_130_8_f32.sqrt();
        let root = vsqrtq_f32(xc);
        let u = vmulq_n_f32(
            vmaxq_f32(vsubq_f32(root, vdupq_n_f32(u0)), zero),
            1.0 / (1.0 - u0),
        );
        let mut p = vdupq_n_f32(3.454_925_6);
        p = vfmaq_f32(vdupq_n_f32(-17.752_577), p, u);
        p = vfmaq_f32(vdupq_n_f32(38.970_04), p, u);
        p = vfmaq_f32(vdupq_n_f32(-47.832_76), p, u);
        p = vfmaq_f32(vdupq_n_f32(36.206_68), p, u);
        p = vfmaq_f32(vdupq_n_f32(-17.751_562), p, u);
        p = vfmaq_f32(vdupq_n_f32(5.944_035_4), p, u);
        p = vfmaq_f32(vdupq_n_f32(-1.617_069_4), p, u);
        p = vfmaq_f32(vdupq_n_f32(1.337_837_2), p, u);
        p = vfmaq_f32(vdupq_n_f32(4.044_990_7e-2), p, u);
        let lin = vmulq_n_f32(xc, 12.92);
        let is_lin = vcgeq_f32(vdupq_n_f32(0.003_130_8), xc);
        vminq_f32(vmaxq_f32(vbslq_f32(is_lin, lin, p), zero), one)
    }

    #[inline(always)]
    fn weights4(srgb: [f32; 3]) -> [float32x4_t; 7] {
        let srgb4 = [srgb[0], srgb[1], srgb[2], 0.0];
        unsafe {
            let u = uncompand4(vld1q_f32(srgb4.as_ptr()));
            let r = vgetq_lane_f32::<0>(u);
            let g = vgetq_lane_f32::<1>(u);
            let b = vgetq_lane_f32::<2>(u);
            let w = r.min(g).min(b);
            let l0 = r - w;
            let l1 = g - w;
            let l2 = b - w;
            let c = l1.min(l2);
            let m = l0.min(l2);
            let y = l0.min(l1);
            let rr = 0.0f32.max((l0 - l2).min(l0 - l1));
            let gg = 0.0f32.max((l1 - l2).min(l1 - l0));
            let bb = 0.0f32.max((l2 - l1).min(l2 - l0));
            [
                vdupq_n_f32(w),
                vdupq_n_f32(c),
                vdupq_n_f32(m),
                vdupq_n_f32(y),
                vdupq_n_f32(rr),
                vdupq_n_f32(gg),
                vdupq_n_f32(bb),
            ]
        }
    }

    macro_rules! lum_and_ks_chunk {
        ($off:literal, $lum:ident, $w:ident, $base_spd:expr, $base_y:expr, $out_ptr:expr) => {{
            let off = $off;
            let r = {
                let base = $base_spd;
                let mut r = vfmaq_f32($w[0], $w[1], vld1q_f32(base.add(off)));
                r = vfmaq_f32(r, $w[2], vld1q_f32(base.add(40 + off)));
                r = vfmaq_f32(r, $w[3], vld1q_f32(base.add(80 + off)));
                r = vfmaq_f32(r, $w[4], vld1q_f32(base.add(120 + off)));
                r = vfmaq_f32(r, $w[5], vld1q_f32(base.add(160 + off)));
                r = vfmaq_f32(r, $w[6], vld1q_f32(base.add(200 + off)));
                vmaxq_f32(r, vdupq_n_f32(1e-8))
            };
            $lum = vfmaq_f32($lum, r, vld1q_f32($base_y.add(off)));
            let o = vsubq_f32(vdupq_n_f32(1.0), r);
            vst1q_f32(
                $out_ptr.add(off),
                vmulq_f32(vmulq_f32(o, o), vmulq_n_f32(vrecip(r), 0.5)),
            );
        }};
    }

    impl SpectralColor {
        #[inline(never)]
        pub fn from_srgb(srgb: [f32; 3]) -> Self {
            let w = weights4(srgb);
            unsafe {
                let mut ks = [0.0f32; LANES];
                let (mut l0, mut l1, mut l2, mut l3) = (
                    vdupq_n_f32(0.0),
                    vdupq_n_f32(0.0),
                    vdupq_n_f32(0.0),
                    vdupq_n_f32(0.0),
                );
                let spd_base = TABS.spd.as_ptr().cast::<f32>();
                let y_base = TABS.cmf.as_ptr().add(10).cast::<f32>();
                let dst = ks.as_mut_ptr();
                lum_and_ks_chunk!(0, l0, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(4, l1, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(8, l2, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(12, l3, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(16, l0, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(20, l1, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(24, l2, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(28, l3, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(32, l0, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(36, l1, w, spd_base, y_base, dst);
                ks[38] = 0.0;
                ks[39] = 0.0;
                let lv = vaddq_f32(vaddq_f32(l0, l1), vaddq_f32(l2, l3));
                Self {
                    srgb,
                    ks,
                    lum_y: vaddvq_f32(lv),
                }
            }
        }

        /// Mix `a` (variable dst) with `self` (precomputed src); `t` is fraction of `self`.
        #[inline(never)]
        pub fn mix_dst(&self, a: [f32; 3], t: f32) -> [f32; 3] {
            let t = t.clamp(0.0, 1.0);
            if t <= 0.0 {
                return a;
            }
            if t >= 1.0 {
                return self.srgb;
            }
            let w = weights4(a);
            unsafe {
                let mut ks1 = [0.0f32; LANES];
                let (mut l0, mut l1, mut l2, mut l3) = (
                    vdupq_n_f32(0.0),
                    vdupq_n_f32(0.0),
                    vdupq_n_f32(0.0),
                    vdupq_n_f32(0.0),
                );
                let spd_base = TABS.spd.as_ptr().cast::<f32>();
                let cmf_base = TABS.cmf.as_ptr().cast::<f32>();
                let y_base = cmf_base.add(40);
                let dst = ks1.as_mut_ptr();
                lum_and_ks_chunk!(0, l0, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(4, l1, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(8, l2, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(12, l3, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(16, l0, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(20, l1, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(24, l2, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(28, l3, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(32, l0, w, spd_base, y_base, dst);
                lum_and_ks_chunk!(36, l1, w, spd_base, y_base, dst);
                let l1 = vaddvq_f32(vaddq_f32(vaddq_f32(l0, l1), vaddq_f32(l2, l3)));

                let omt_t = 1.0 - t;
                let t1 = l1 * omt_t * omt_t;
                let t2 = self.lum_y * t * t;
                let inv_d = 1.0 / (t1 + t2).max(1e-30);
                let vomt = vdupq_n_f32(t1 * inv_d);
                let vtc = vdupq_n_f32(t2 * inv_d);
                let one = vdupq_n_f32(1.0);
                let two = vdupq_n_f32(2.0);
                let mut vx0 = vdupq_n_f32(0.0);
                let mut vx1 = vdupq_n_f32(0.0);
                let mut vx2 = vdupq_n_f32(0.0);
                let mut vx3 = vdupq_n_f32(0.0);
                let mut vy0 = vdupq_n_f32(0.0);
                let mut vy1 = vdupq_n_f32(0.0);
                let mut vy2 = vdupq_n_f32(0.0);
                let mut vy3 = vdupq_n_f32(0.0);
                let mut vz0 = vdupq_n_f32(0.0);
                let mut vz1 = vdupq_n_f32(0.0);
                let mut vz2 = vdupq_n_f32(0.0);
                let mut vz3 = vdupq_n_f32(0.0);

                macro_rules! mchunk {
                    ($off:literal, $vx:ident, $vy:ident, $vz:ident) => {{
                        let off = $off;
                        let ks = vfmaq_f32(
                            vmulq_f32(vomt, vld1q_f32(ks1.as_ptr().add(off))),
                            vtc,
                            vld1q_f32(self.ks.as_ptr().add(off)),
                        );
                        let root = vsqrtq_f32(vmulq_f32(ks, vaddq_f32(ks, two)));
                        let rm = vrecip(vaddq_f32(one, vaddq_f32(ks, root)));
                        $vx = vfmaq_f32($vx, rm, vld1q_f32(cmf_base.add(off)));
                        $vy = vfmaq_f32($vy, rm, vld1q_f32(cmf_base.add(40 + off)));
                        $vz = vfmaq_f32($vz, rm, vld1q_f32(cmf_base.add(80 + off)));
                    }};
                }
                mchunk!(0, vx0, vy0, vz0);
                mchunk!(4, vx1, vy1, vz1);
                mchunk!(8, vx2, vy2, vz2);
                mchunk!(12, vx3, vy3, vz3);
                mchunk!(16, vx0, vy0, vz0);
                mchunk!(20, vx1, vy1, vz1);
                mchunk!(24, vx2, vy2, vz2);
                mchunk!(28, vx3, vy3, vz3);
                mchunk!(32, vx0, vy0, vz0);
                mchunk!(36, vx1, vy1, vz1);

                let x = vaddvq_f32(vaddq_f32(vaddq_f32(vx0, vx1), vaddq_f32(vx2, vx3)));
                let y = vaddvq_f32(vaddq_f32(vaddq_f32(vy0, vy1), vaddq_f32(vy2, vy3)));
                let z = vaddvq_f32(vaddq_f32(vaddq_f32(vz0, vz1), vaddq_f32(vz2, vz3)));
                let rgb_lin = vfmaq_f32(
                    vfmaq_f32(
                        vmulq_f32(vdupq_n_f32(x), vld1q_f32(XYZ_COLS.as_ptr())),
                        vdupq_n_f32(y),
                        vld1q_f32(XYZ_COLS.as_ptr().add(4)),
                    ),
                    vdupq_n_f32(z),
                    vld1q_f32(XYZ_COLS.as_ptr().add(8)),
                );
                let mut out = [0.0f32; 4];
                vst1q_f32(out.as_mut_ptr(), compand4(rgb_lin));
                [out[0], out[1], out[2]]
            }
        }
    }

    #[cfg(test)]
    pub fn uncompand4_test(x: f32) -> core::arch::aarch64::float32x4_t {
        unsafe { uncompand4(core::arch::aarch64::vdupq_n_f32(x)) }
    }
    #[cfg(test)]
    pub fn compand4_test(x: f32) -> core::arch::aarch64::float32x4_t {
        unsafe { compand4(core::arch::aarch64::vdupq_n_f32(x)) }
    }
}

#[cfg(not(target_arch = "aarch64"))]
impl SpectralColor {
    #[inline]
    pub fn from_srgb(srgb: [f32; 3]) -> Self {
        let lrgb = [
            uncompand_poly(srgb[0]),
            uncompand_poly(srgb[1]),
            uncompand_poly(srgb[2]),
        ];
        let w = weights_f32(lrgb);
        let mut lum_y = 0.0f32;
        let mut ks = [0.0f32; LANES];
        for i in 0..SIZE {
            let r = (w[0]
                + w[1] * SPD_C_F[i]
                + w[2] * SPD_M_F[i]
                + w[3] * SPD_Y_F[i]
                + w[4] * SPD_R_F[i]
                + w[5] * SPD_G_F[i]
                + w[6] * SPD_B_F[i])
                .max(1e-8);
            lum_y += r * CIE_CMF_Y_F[i];
            ks[i] = (1.0 - r) * (1.0 - r) * (0.5 / r);
        }
        Self { srgb, ks, lum_y }
    }

    /// Mix `a` (variable dst) with `self` (precomputed src); `t` is fraction of `self`.
    #[inline]
    pub fn mix_dst(&self, a: [f32; 3], t: f32) -> [f32; 3] {
        let t = t.clamp(0.0, 1.0);
        if t <= 0.0 {
            return a;
        }
        if t >= 1.0 {
            return self.srgb;
        }
        let lrgb = [
            uncompand_poly(a[0]),
            uncompand_poly(a[1]),
            uncompand_poly(a[2]),
        ];
        let w = weights_f32(lrgb);
        let mut ks1 = [0.0f32; SIZE];
        let mut l1 = 0.0f32;
        for i in 0..SIZE {
            let r = (w[0]
                + w[1] * SPD_C_F[i]
                + w[2] * SPD_M_F[i]
                + w[3] * SPD_Y_F[i]
                + w[4] * SPD_R_F[i]
                + w[5] * SPD_G_F[i]
                + w[6] * SPD_B_F[i])
                .max(1e-8);
            l1 += r * CIE_CMF_Y_F[i];
            ks1[i] = (1.0 - r) * (1.0 - r) * (0.5 / r);
        }
        let omt_t = 1.0 - t;
        let t1 = l1 * omt_t * omt_t;
        let t2 = self.lum_y * t * t;
        let inv_d = 1.0 / (t1 + t2).max(1e-30);
        let tc = t2 * inv_d;
        let omt = t1 * inv_d;
        let mut xyz = [0.0f32; 3];
        for i in 0..SIZE {
            let ks = omt * ks1[i] + tc * self.ks[i];
            let r = 1.0 / ((1.0 + ks) + (ks * ks + 2.0 * ks).sqrt());
            xyz[0] += r * CIE_CMF_X_F[i];
            xyz[1] += r * CIE_CMF_Y_F[i];
            xyz[2] += r * CIE_CMF_Z_F[i];
        }
        [
            compand_poly(3.243_063_4 * xyz[0] - 1.538_376_2 * xyz[1] - 0.498_932_84 * xyz[2]),
            compand_poly(-0.968_963_1 * xyz[0] + 1.875_424_5 * xyz[1] + 0.041_543_03 * xyz[2]),
            compand_poly(0.055_683_92 * xyz[0] - 0.204_174_38 * xyz[1] + 1.057_994_5 * xyz[2]),
        ]
    }
}

/// Exact `f64` reference oracle (`spectral.py` port, original `SpectralColor`
/// operation order) — kept for golden parity and accuracy checks of the `f32`
/// fast path. Do not use in the dab hot loop.
#[doc(hidden)]
#[inline]
pub fn spectral_mix_ref(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    SpectralRef::from_srgb(b).mix_dst(a, t)
}

/// Fast `f32` spectral K-M mix (within `1e-3` per channel of `spectral_mix_ref`;
/// exact endpoints `t <= 0` / `t >= 1`).
#[inline]
pub fn spectral_mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t_clamped = t.clamp(0.0, 1.0);
    if t_clamped <= 0.0 {
        return a;
    }
    if t_clamped >= 1.0 {
        return b;
    }
    SpectralColor::from_srgb(b).mix_dst(a, t_clamped)
}

fn srgb_to_linear(srgb: [f32; 3]) -> [f64; 3] {
    [
        uncompand(f64::from(srgb[0])),
        uncompand(f64::from(srgb[1])),
        uncompand(f64::from(srgb[2])),
    ]
}

fn uncompand(x: f64) -> f64 {
    if x < 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(GAMMA)
    }
}

fn compand(x: f64) -> f64 {
    if x < 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / GAMMA) - 0.055
    }
}

/// Decompoe o RGB linear nos 7 pesos (W, C, M, Y, R, G, B) do metodo de
/// Scott Allen Burns (spectral.js: spectralUpsampling).
fn spectral_upsampling(lrgb: [f64; 3]) -> [f64; 7] {
    let w = lrgb[0].min(lrgb[1]).min(lrgb[2]);
    let lrgb = [lrgb[0] - w, lrgb[1] - w, lrgb[2] - w];
    let c = lrgb[1].min(lrgb[2]);
    let m = lrgb[0].min(lrgb[2]);
    let y = lrgb[0].min(lrgb[1]);
    let r = 0.0f64.max((lrgb[0] - lrgb[2]).min(lrgb[0] - lrgb[1]));
    let g = 0.0f64.max((lrgb[1] - lrgb[2]).min(lrgb[1] - lrgb[0]));
    let b = 0.0f64.max((lrgb[2] - lrgb[1]).min(lrgb[2] - lrgb[0]));
    [w, c, m, y, r, g, b]
}

/// Refletancia de 38 bandas de um RGB linear (spectral.js:
/// linearToReflectance).
fn linear_to_reflectance(lrgb: [f64; 3]) -> [f64; SIZE] {
    let w = spectral_upsampling(lrgb);
    let mut r = [0.0f64; SIZE];
    for i in 0..SIZE {
        r[i] = EPSILON.max(
            w[0] + w[1] * SPD_C[i]
                + w[2] * SPD_M[i]
                + w[3] * SPD_Y[i]
                + w[4] * SPD_R[i]
                + w[5] * SPD_G[i]
                + w[6] * SPD_B[i],
        );
    }
    r
}

/// Peso da concentracao do spectral.js 3.0: a luminancia (CIE Y) de cada
/// cor corrige a proporcao — o mesmo `t` nao e um lerp de pigmento.
fn linear_to_concentration(l1: f64, l2: f64, t: f64) -> f64 {
    let t1 = l1 * (1.0 - t) * (1.0 - t);
    let t2 = l2 * t * t;
    let denom = t1 + t2;
    if denom > 0.0 {
        t2 / denom
    } else {
        t
    }
}

fn dot<const N: usize>(a: &[f64; N], b: &[f64; N]) -> f64 {
    let mut sum = 0.0;
    for i in 0..N {
        sum += a[i] * b[i];
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::{compand, spectral_mix, spectral_mix_ref, uncompand, SpectralColor};

    const EPS: f32 = 1e-3;

    fn close(got: [f32; 3], want: [f32; 3]) {
        for i in 0..3 {
            assert!(
                (got[i] - want[i]).abs() <= EPS,
                "canal {i}: esperado {want:?}, obteve {got:?}"
            );
        }
    }

    #[test]
    fn azul_mais_amarelo_da_verde() {
        // spectral.py: spectral_mix_ref([0,0,255], [255,255,0], 0.5)
        let got = spectral_mix_ref([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.5);
        close(got, [0.21966, 0.561099, 0.329002]);
        assert!(
            got[1] > got[0] && got[1] > got[2],
            "verde deveria dominar: {got:?}"
        );
        assert!(got[2] - got[0] > 0.05, "nao pode virar cinza: {got:?}");
    }

    #[test]
    fn concentracao_por_luminancia_bate_com_a_referencia() {
        // proporcoes assimetricas nao sao lerp: t=0.25 puxa para o azul,
        // t=0.75 para o amarelo (valores do spectral.py, ja clampados)
        close(
            spectral_mix_ref([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.25),
            [0.0, 0.357784, 0.384075],
        );
        close(
            spectral_mix_ref([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.75),
            [0.652071, 0.798817, 0.254937],
        );
    }

    #[test]
    fn extremos_devolvem_as_cores_originais() {
        for f in [spectral_mix, spectral_mix_ref] {
            let azul = [0.0, 0.0, 1.0];
            let amarelo = [1.0, 1.0, 0.0];
            assert_eq!(f(azul, amarelo, 0.0), azul);
            assert_eq!(f(azul, amarelo, 1.0), amarelo);
            assert_eq!(f(azul, amarelo, -0.5), azul);
            assert_eq!(f(azul, amarelo, 1.5), amarelo);
        }
    }

    #[test]
    fn vermelho_mais_branco_clareia_sem_dessaturar() {
        // spectral.py: red + white a 0.5 → r estoura o gamut e clampa em 1
        let got = spectral_mix_ref([1.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.5);
        close(got, [1.0, 0.258216, 0.288758]);
    }

    #[test]
    fn cinza_mais_cinza_continua_cinza() {
        let got = spectral_mix_ref([0.5, 0.5, 0.5], [0.25, 0.25, 0.25], 0.5);
        close(got, [0.398169, 0.39813, 0.398134]);
        assert!((got[0] - got[1]).abs() < 1e-4 && (got[1] - got[2]).abs() < 1e-4);
    }

    #[test]
    fn spectral_color_mix_dst_is_bit_exact_with_spectral_mix() {
        let cols = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0],
            [0.2, 0.45, 0.77],
            [0.87, 0.13, 0.52],
            [0.5, 0.5, 0.5],
            [0.05, 0.9, 0.33],
        ];
        let ts = [0.0, 0.001, 0.125, 0.25, 0.5, 0.73, 0.999, 1.0];
        for a in cols {
            for b in cols {
                let sp = super::SpectralColor::from_srgb(b);
                for t in ts {
                    let got = sp.mix_dst(a, t);
                    let want = spectral_mix(a, b, t);
                    for c in 0..3 {
                        assert_eq!(
                            got[c].to_bits(),
                            want[c].to_bits(),
                            "bit mismatch for a={a:?} b={b:?} t={t} channel {c}: got {} want {}",
                            got[c],
                            want[c]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn spectral_fast_matches_f64_oracle_within_1e_3() {
        let palette = [
            [0.0, 0.0, 0.0],
            [0.005, 0.01, 0.015],
            [0.03, 0.04, 0.08],
            [1.0, 1.0, 1.0],
            [0.98, 0.97, 0.95],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
            [0.988, 0.827, 0.0],
            [0.0, 0.129, 0.522],
            [0.2, 0.45, 0.77],
            [0.87, 0.13, 0.52],
            [0.5, 0.5, 0.5],
            [0.08, 0.75, 0.2],
            [0.92, 0.3, 0.12],
            [0.33, 0.11, 0.68],
            [0.61, 0.47, 0.15],
        ];
        let ts = [
            0.0, 0.0005, 0.002, 0.01, 0.03, 0.08, 0.125, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.875,
            0.95, 0.99, 0.998, 0.9995, 1.0,
        ];
        let mut max_err = 0.0f32;
        for a in palette {
            for b in palette {
                let sp = SpectralColor::from_srgb(b);
                for t in ts {
                    let want = spectral_mix_ref(a, b, t);
                    let got_fn = spectral_mix(a, b, t);
                    let got_sp = sp.mix_dst(a, t);
                    for c in 0..3 {
                        assert_eq!(
                            got_fn[c].to_bits(),
                            got_sp[c].to_bits(),
                            "SpectralColor must be bit-identical to spectral_mix"
                        );
                        let e = (got_fn[c] - want[c]).abs();
                        max_err = max_err.max(e);
                        assert!(
                            e <= 1e-3,
                            "spectral err {e} > 1e-3 at a={a:?} b={b:?} t={t} ch={c}: got {} want {}",
                            got_fn[c],
                            want[c]
                        );
                    }
                }
            }
        }
        for i in 0..50_000 {
            let x = i as f32 / 49_999.0;
            let u_ref = uncompand(f64::from(x)) as f32;
            let c_ref = compand(f64::from(x)) as f32;
            #[cfg(target_arch = "aarch64")]
            {
                let mut u4 = [0.0f32; 4];
                let mut c4 = [0.0f32; 4];
                unsafe {
                    core::arch::aarch64::vst1q_f32(
                        u4.as_mut_ptr(),
                        super::neon::uncompand4_test(x),
                    );
                    core::arch::aarch64::vst1q_f32(c4.as_mut_ptr(), super::neon::compand4_test(x));
                }
                assert!((u4[0] - u_ref).abs() < 5e-4, "uncompand4 at {x}");
                assert!((c4[0] - c_ref).abs() < 5e-4, "compand4 at {x}");
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                assert!(
                    (super::uncompand_poly(x) - u_ref).abs() < 5e-4,
                    "uncompand poly at {x}"
                );
                assert!(
                    (super::compand_poly(x) - c_ref).abs() < 5e-4,
                    "compand poly at {x}"
                );
            }
        }
        eprintln!("spectral max abs channel error vs f64 oracle = {max_err:.6}");
    }
}
