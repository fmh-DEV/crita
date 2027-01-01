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
        -0.2, 0.0, 0.001, 0.01, 0.03, 0.05, 0.079, 0.08, 0.15, 0.25, 0.33, 0.5, 0.67, 0.8, 0.92,
        0.95, 0.98, 0.99, 0.999, 1.0, 1.3,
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
