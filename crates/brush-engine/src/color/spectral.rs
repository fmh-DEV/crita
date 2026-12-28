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
//! do seletor de cor). O calculo interno e linear de 38 bandas em f64.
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

/// Mistura de pigmento entre duas cores sRGB encodadas 0..1; `t` e a
/// fracao de `b` (0 → `a`, 1 → `b`). Saida sRGB 0..1 (fora de gamut e
/// clampada, como no `spectral.py`). Alpha nao participa.
/// Precomputed 38-band reflectance, K/S ratios and CIE Y luminance for one
/// constant sRGB color (bit-exact with calling `spectral_mix` repeatedly).
#[derive(Clone, Copy, Debug)]
pub struct SpectralColor {
    srgb: [f32; 3],
    ks: [f64; SIZE],
    lum_y: f64,
}

impl SpectralColor {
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

/// Mistura de pigmento entre duas cores sRGB encodadas 0..1; `t` e a
/// fracao de `b` (0 → `a`, 1 → `b`). Saida sRGB 0..1 (fora de gamut e
/// clampada, como no `spectral.py`). Alpha nao participa.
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
    use super::spectral_mix;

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
        // spectral.py: spectral_mix([0,0,255], [255,255,0], 0.5)
        let got = spectral_mix([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.5);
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
            spectral_mix([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.25),
            [0.0, 0.357784, 0.384075],
        );
        close(
            spectral_mix([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.75),
            [0.652071, 0.798817, 0.254937],
        );
    }

    #[test]
    fn extremos_devolvem_as_cores_originais() {
        let azul = [0.0, 0.0, 1.0];
        let amarelo = [1.0, 1.0, 0.0];
        assert_eq!(spectral_mix(azul, amarelo, 0.0), azul);
        assert_eq!(spectral_mix(azul, amarelo, 1.0), amarelo);
    }

    #[test]
    fn vermelho_mais_branco_clareia_sem_dessaturar() {
        // spectral.py: red + white a 0.5 → r estoura o gamut e clampa em 1
        let got = spectral_mix([1.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.5);
        close(got, [1.0, 0.258216, 0.288758]);
    }

    #[test]
    fn cinza_mais_cinza_continua_cinza() {
        let got = spectral_mix([0.5, 0.5, 0.5], [0.25, 0.25, 0.25], 0.5);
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
}
