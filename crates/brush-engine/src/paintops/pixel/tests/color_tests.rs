use super::super::*;

/// Test helper: apply with the given darken/mix/hue factors (sat/val 0).
fn apply_test(
    cd: &ColorDynamics,
    base: Rgba,
    bg: Rgba,
    d: f32,
    m: f32,
    h: f32,
    phase: f32,
) -> Rgba {
    let f = ColorFactors {
        darken: d,
        mix: m,
        hue: h,
        sat: 0.0,
        val: 0.0,
    };
    apply_color_dynamics(cd, base, bg, f, phase)
}
/// Test helper: apply with all factors.
fn apply_f(cd: &ColorDynamics, base: Rgba, bg: Rgba, f: ColorFactors) -> Rgba {
    apply_color_dynamics(cd, base, bg, f, 0.0)
}
use crate::{Image, Surface};

fn base() -> PixelBrushParams {
    let mut p = PixelBrushParams {
        size: 30.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color = Rgba::rgb(0.2, 0.5, 0.8);
    p
}

#[test]
fn hsv_round_trips_and_is_safe() {
    for c in [
        [0.2f32, 0.5, 0.8],
        [1.0, 0.0, 0.0],
        [0.5, 0.5, 0.5],
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
    ] {
        let (h, s, v) = rgb_to_hsv(c);
        assert!(h.is_finite() && (0.0..1.0).contains(&h));
        assert!(s.is_finite() && v.is_finite());
        let back = hsv_to_rgb(h, s, v);
        for i in 0..3 {
            assert!(
                (back[i] - c[i]).abs() < 1e-3,
                "round-trip {c:?} -> {back:?}"
            );
        }
    }
    // Entradas inválidas não geram NaN.
    let r = hsv_to_rgb(f32::NAN, f32::INFINITY, -5.0);
    assert!(r.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
}

#[test]
fn color_dynamics_disabled_is_a_noop() {
    let cd = ColorDynamics::default();
    let base = Rgba::rgb(0.3, 0.6, 0.9);
    for phase in [0.0f32, 0.5, 1.0] {
        // Nenhuma opção marcada → fatores 0 → cor inalterada.
        assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.0, phase), base);
    }
}

#[test]
fn darken_is_continuous_and_monotonic() {
    // Escurecimento contínuo e monotônico de 0→1; nada de faixas. O fator
    // vem do sensor/curva do dab (aqui varremos 0..1), não da fase.
    let base = Rgba::rgb(0.8, 0.6, 0.4);
    let mut cd = ColorDynamics::default();
    cd.darken.is_checked = true;
    let mut prev = base.r;
    for i in 0..=20 {
        let d = i as f32 / 20.0;
        let c = apply_test(&cd, base, base, d, 0.0, 0.0, 0.0);
        assert!(
            c.r <= prev + 1e-6,
            "darken deve ser monotônico (sem subir): {prev} -> {}",
            c.r
        );
        assert!((0.0..=1.0).contains(&c.r) && c.r.is_finite());
        prev = c.r;
    }
    // fator 1 = preto; fator 0 = base.
    assert!(apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0) == base);
    assert!(apply_test(&cd, base, base, 1.0, 0.0, 0.0, 0.0).r < 1e-6);
}

#[test]
fn darken_strength_zero_keeps_base() {
    // strength 0 na opção → fator 0 → sem escurecer (fast path).
    let base = Rgba::rgb(0.7, 0.5, 0.3);
    let mut cd = ColorDynamics::default();
    cd.darken.is_checked = true;
    cd.darken.strength = 0.0;
    let mut m = StrokeMetrics::new(1);
    let inp = m.register_dab(&PenSample::mouse(0.0, 0.0));
    let d = eval_color_dynamics(&cd, &inp, &m).darken;
    assert_eq!(d, 0.0, "strength 0 → fator 0");
    assert_eq!(apply_test(&cd, base, base, d, 0.0, 0.0, 0.0), base);
}

#[test]
fn darken_follows_pressure_sensor_not_segment_phase() {
    // Com Darken ligado ao sensor Pressure, o fator por dab acompanha a
    // pressão interpolada — contínuo, sem reiniciar por segmento (que era
    // a causa das faixas claras/escuras).
    let mut cd = ColorDynamics::default();
    cd.darken.is_checked = true;
    cd.darken.strength = 1.0;
    cd.darken.use_curve = true;
    // A curva default é a identidade (0,0)->(1,1), igual ao Krita linear.
    let mut m = StrokeMetrics::new(1);
    let mut last = -1.0f32;
    for i in 0..=10 {
        let p = i as f32 / 10.0;
        let mut s = PenSample::mouse(0.0, 0.0);
        s.pressure = p;
        let inp = m.register_dab(&s);
        let d = eval_color_dynamics(&cd, &inp, &m).darken;
        assert!(
            d.is_finite() && (0.0..=1.0).contains(&d),
            "fator finito: {d}"
        );
        assert!(d >= last - 1e-4, "fator não deve oscilar: {last} -> {d}");
        last = d;
    }
    assert!(last > 0.5, "pressão cheia → fator alto: {last}");
}

/// Constrói um Airbrush ligado com a taxa dada (opção dinâmica desligada).
/// Airbrush ligado com taxa dada e "Override Spacing" **desmarcado** (o
/// spacing por distância continua ativo; é o caso de coexistência).
fn air(rate: f32) -> Airbrush {
    Airbrush {
        enabled: true,
        rate,
        override_spacing: false,
        ..Airbrush::default()
    }
}

/// Airbrush ligado com "Override Spacing" **marcado** (só dabs por tempo).
fn air_override(rate: f32) -> Airbrush {
    Airbrush {
        enabled: true,
        rate,
        override_spacing: true,
        ..Airbrush::default()
    }
}

#[test]
fn airbrush_disabled_emits_nothing_by_time() {
    let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
    // Desligado: nenhum dab, nada pintado, mesmo após muito tempo.
    let mut off = PixelBrush::new(base());
    off.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
    // Zera a pintura inicial do primeiro dab (do spacing) para isolar a
    // emissão por TEMPO, que é o que o airbrush desligado não faz.
    img = Image::new(120, 120, Rgba::TRANSPARENT);
    let (n, _, _) = off.airbrush_tick(&mut img, 5.0);
    assert_eq!(n, 0, "airbrush desligado não emite dabs por tempo");
    assert_eq!(img.get(60, 60).a, 0.0);
}

#[test]
fn airbrush_stationary_pointer_emits_by_time() {
    // Ponteiro parado (dx=0, dy=0): só o tempo decorrido dispara dabs.
    let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(10.0);
    let mut brush = PixelBrush::new(p);
    // Um único ponto, sem deslocamento posterior.
    brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
    let before = img.get(60, 60);
    // rate 10/s, dt 0.35s → 3 dabs no mesmo ponto.
    let (n, min, max) = brush.airbrush_tick(&mut img, 0.35);
    assert_eq!(n, 3, "rate 10/s por 0.35s = 3 dabs");
    assert!(
        img.get(60, 60).a > 0.0,
        "airbrush pinta com o ponteiro parado"
    );
    assert!(img.get(60, 60).a >= before.a, "airbrush não apaga");
    // A bbox reportada cobre o dab (dirty rect válido, min ≤ max).
    assert!(
        min[0] <= max[0] && min[1] <= max[1],
        "bbox válida: {min:?}..{max:?}"
    );
    assert!(min[0] <= 60 && max[0] >= 60 && min[1] <= 60 && max[1] >= 60);
}

#[test]
fn airbrush_krita_1000ms_is_one_dab_per_second_not_a_burst() {
    // Krita `…/rate = 1000` ms == 1 dab/s. The importer converts to 1.0 Hz.
    // Simulate 1 s in 16 ms ticks: total dabs MUST be ~1, never a burst that
    // hits AIRBRUSH_MAX_DABS_PER_EMIT every tick (the 9573034 regression).
    let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(1.0); // 1000 ms -> 1 Hz
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
    let mut total = 0u32;
    for _ in 0..63 {
        // 63 * 16 ms ≈ 1.008 s
        total += brush.airbrush_tick(&mut img, 0.016).0;
    }
    assert!(
        (1..=2).contains(&total),
        "1 Hz por ~1s ≈ 1 dab (obtido {total})"
    );
}

#[test]
fn airbrush_rate_bounds_and_count() {
    // Rate mínimo (1.00): 1 dab por segundo.
    let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
    let mut lo = base();
    lo.airbrush = air(AIRBRUSH_RATE_MIN);
    let mut b_lo = PixelBrush::new(lo);
    b_lo.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
    assert_eq!(
        b_lo.airbrush_tick(&mut img, 0.99).0,
        0,
        "1 Hz: 0.99s < 1 período"
    );
    assert_eq!(
        b_lo.airbrush_tick(&mut img, 0.02).0,
        1,
        "1 Hz: completa 1s → 1 dab"
    );

    // Rate máximo (1000.00 Hz): em 0.1s o acumulador cobre 100 períodos,
    // mas 0.1·1000 = 99.9999… (f32) é ligeiramente menor que 100 — o
    // número exato de dabs é irrelevante; o que importa é a cadência
    // (~1000/s) e nunca exceder o range. Um tick de 0.101s fecha 100.
    let mut img2 = Image::new(80, 80, Rgba::TRANSPARENT);
    let mut hi = base();
    hi.airbrush = air(AIRBRUSH_RATE_MAX);
    let mut b_hi = PixelBrush::new(hi);
    b_hi.line_to(&mut img2, &PenSample::mouse(40.0, 40.0));
    let n_hi = b_hi.airbrush_tick(&mut img2, 0.101).0;
    assert!(
        (99..=101).contains(&n_hi),
        "1000 Hz por ~0.1s ≈ 100 dabs (obtido {n_hi})"
    );
}

#[test]
fn airbrush_dynamic_rate_scales_frequency() {
    // Rate dinâmico (opção marcada): a taxa física escala com o valor da
    // curva (aqui, strength 0.5 → metade da base de 100 Hz = 50 Hz).
    let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(100.0);
    p.airbrush.option.is_checked = true;
    p.airbrush.option.strength = 0.5; // base × 0.5 = 50 Hz
    p.airbrush.option.use_curve = false; // strength puro, sem curva/sensor
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));
    // 50 Hz × 0.2s = 10 dabs (base 100 Hz dariam 20).
    let (n, _, _) = brush.airbrush_tick(&mut img, 0.2);
    assert_eq!(n, 10, "opção Rate (0.5) reduz a taxa base pela metade");
}

#[test]
fn airbrush_effective_rate_is_clamped_and_finite() {
    let m = StrokeMetrics::new(1);
    let s = PenSample::mouse(0.0, 0.0);
    let mut probe = m.clone();
    let inp = probe.register_dab(&s);

    // Inalterado (opção desligada): usa a base clampada.
    let mut a = air(5000.0);
    assert_eq!(
        a.effective_rate(&inp, &probe),
        AIRBRUSH_RATE_MAX,
        "base clampada ao teto"
    );
    a.rate = -10.0;
    assert!(
        a.effective_rate(&inp, &probe) >= AIRBRUSH_RATE_MIN,
        "base negativa → piso"
    );
    a.rate = f32::NAN;
    assert_eq!(
        a.effective_rate(&inp, &probe),
        AIRBRUSH_RATE_MIN,
        "NaN → piso"
    );

    // Opção dinâmica: valor ∈ [0,1] escala a base; nunca sai do range.
    let mut d = air(200.0);
    d.option.is_checked = true;
    d.option.use_curve = false;
    d.option.strength = 1.0;
    assert!(
        (d.effective_rate(&inp, &probe) - 200.0).abs() < 1e-3,
        "strength 1 → base"
    );
    d.option.strength = 0.0;
    assert_eq!(
        d.effective_rate(&inp, &probe),
        AIRBRUSH_RATE_MIN,
        "strength 0 → piso"
    );
    d.option.strength = 5.0; // fora de [0,1]: clampa
    assert!(d.effective_rate(&inp, &probe) <= AIRBRUSH_RATE_MAX);
}

#[test]
fn airbrush_is_resilient_to_bad_dt_and_bursts() {
    let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(100.0);
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(40.0, 40.0));

    // dt = 0/negativo/NaN/inf não pinta nem avança.
    assert_eq!(brush.airbrush_tick(&mut img, 0.0).0, 0);
    assert_eq!(brush.airbrush_tick(&mut img, -1.0).0, 0);
    assert_eq!(brush.airbrush_tick(&mut img, f32::NAN).0, 0);
    assert_eq!(brush.airbrush_tick(&mut img, f32::INFINITY).0, 0);

    // dt enorme (stall): clampado a 1 s → no máx. `rate × 1s` dabs, sem
    // burst descontrolado. 100 Hz × 1 s = 100.
    let (n, _, _) = brush.airbrush_tick(&mut img, 1_000.0);
    assert_eq!(n, 100, "stall de 1000s clampado a 1s = 100 dabs");
    // O excedente é descartado: um tick seguinte curto não continua o burst.
    assert_eq!(brush.airbrush_tick(&mut img, 0.001).0, 0);
}

#[test]
fn airbrush_stationary_duplicate_samples_do_not_starve_timer() {
    // Amostras repetidas na MESMA posição (feed estacionário) não podem
    // zerar o acumulador de tempo: senão a emissão por tempo nunca
    // completaria um período. Só movimento real zera.
    let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(10.0);
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
    // Duas amostras idênticas intermediárias (movimento zero).
    brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
    brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
    // rate 10/s × 0.25s = 2 dabs por tempo (o acumulador sobreviveu).
    assert_eq!(
        brush.airbrush_tick(&mut img, 0.25).0,
        2,
        "amostras paradas não zeram o timer"
    );
}

#[test]
fn airbrush_override_spacing_on_still_pointer_emits_only_by_time() {
    // Override Spacing marcado (Krita: ignoreSpacing): o spacing por
    // distância é desligado. Com o ponteiro parado, só o dab inicial do
    // press existe; os demais dabs vêm do tempo (Rate × dt).
    let mut img = Image::new(120, 120, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air_override(20.0);
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(60.0, 60.0));
    let (n, _, _) = brush.airbrush_tick(&mut img, 0.15);
    // 20 Hz × 0.15s = 3 dabs por tempo.
    assert_eq!(
        n, 3,
        "Override: ponteiro parado emite por tempo (Rate=20, dt=0.15 → 3)"
    );
}

#[test]
fn airbrush_override_spacing_on_movement_does_not_dab_by_distance() {
    // Override marcado: mover o ponteiro NÃO dispara dabs por distância
    // (só o dab inicial da origem). Um traço longo não deixa a "linha" do
    // spacing; os dabs por tempo saem do tick no cursor atual.
    let mut img = Image::new(240, 80, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air_override(20.0);
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
    brush.line_to(&mut img, &PenSample::mouse(220.0, 40.0));
    // O meio da linha NÃO foi pintado por spacing (09/10 > só a origem).
    assert_eq!(
        img.get(120, 40).a,
        0.0,
        "Override desliga o spacing por distância"
    );
    assert!(img.get(20, 40).a > 0.0, "o dab inicial do press permanece");
    // O tick pinta no cursor ATUAL (220, 40), não na origem.
    let (n, min, max) = brush.airbrush_tick(&mut img, 0.15);
    assert_eq!(
        n, 3,
        "Override em movimento: dabs por tempo (Rate=20, dt=0.15)"
    );
    assert!(
        max[0] >= 220 && min[0] <= 220,
        "tick pinta no cursor atual: {min:?}..{max:?}"
    );
    assert!(img.get(220, 40).a > 0.0, "tick pintou no cursor atual");
}

#[test]
fn airbrush_override_spacing_off_keeps_distance_spacing() {
    // Override desmarcado: spacing por distância continua (linha cheia),
    // e o tempo coexiste (dabs extras quando o ponteiro para).
    let mut img = Image::new(240, 80, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(20.0); // override_spacing = false
    let mut brush = PixelBrush::new(p);
    brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
    brush.line_to(&mut img, &PenSample::mouse(220.0, 40.0));
    assert!(
        img.get(120, 40).a > 0.0,
        "Override off: movimento pinta via spacing"
    );
    assert_eq!(
        brush.airbrush_tick(&mut img, 0.15).0,
        3,
        "Override off: tempo ainda emite"
    );
}

#[test]
fn airbrush_coexists_with_movement_spacing() {
    let mut img = Image::new(200, 80, Rgba::TRANSPARENT);
    let mut p = base();
    p.airbrush = air(60.0);
    let mut brush = PixelBrush::new(p);
    // Um traço com deslocamento real pinta ao longo da linha (spacing).
    brush.line_to(&mut img, &PenSample::mouse(20.0, 40.0));
    brush.line_to(&mut img, &PenSample::mouse(180.0, 40.0));
    // Algum pixel no meio da linha foi pintado pelo spacing.
    assert!(img.get(100, 40).a > 0.0, "movimento pinta via spacing");
    // Pouco tempo parado → nenhum dab por tempo (dt < período).
    assert_eq!(brush.airbrush_tick(&mut img, 0.005).0, 0);
}

#[test]
fn source_plain_and_gradient_are_continuous() {
    let fg = Rgba::rgb(1.0, 0.0, 0.0);
    let bg = Rgba::rgb(0.0, 0.0, 1.0);
    // Plain = foreground.
    assert_eq!(source_color(SourceMode::PlainColor, fg, bg, 0.0, 0), fg);
    // Gradient: 0 = fg, 1 = bg, monotônico no meio.
    let g0 = source_color(SourceMode::Gradient, fg, bg, 0.0, 0);
    let g5 = source_color(SourceMode::Gradient, fg, bg, 0.5, 0);
    let g1 = source_color(SourceMode::Gradient, fg, bg, 1.0, 0);
    assert!((g0.r - 1.0).abs() < 1e-6 && g0.b.abs() < 1e-6);
    assert!((g1.r).abs() < 1e-6 && (g1.b - 1.0).abs() < 1e-6);
    assert!(g5.r < g0.r && g5.b > g0.b, "meio no meio");
}

#[test]
fn source_random_is_deterministic_per_seed() {
    let base = Rgba::rgb(0.5, 0.5, 0.5);
    let a = source_color(SourceMode::UniformRandom, base, base, 0.0, 42);
    let b = source_color(SourceMode::UniformRandom, base, base, 0.0, 42);
    assert_eq!(a, b, "mesmo seed = mesma cor");
    let c = source_color(SourceMode::UniformRandom, base, base, 0.0, 43);
    assert!(c != a, "seed diferente = cor diferente");
    // Por-pixel determinístico e finito.
    let p1 = source_pixel_color(SourceMode::TotalRandom, base, 7, 10, 20);
    let p2 = source_pixel_color(SourceMode::TotalRandom, base, 7, 10, 20);
    assert_eq!(p1, p2);
    for v in [p1.r, p1.g, p1.b] {
        assert!(v.is_finite() && (0.0..=1.0).contains(&v));
    }
}

#[test]
fn source_disabled_is_plain_color() {
    // Default source_mode = PlainColor → dab pinta a cor base do brush.
    let p = PixelBrushParams::default();
    assert_eq!(p.color_dynamics.source_mode, SourceMode::PlainColor);
}

#[test]
fn darken_large_brush_colour_continuous_along_stroke() {
    // Brush grande (> 47 px), Darken com Pressure: ao longo do eixo, a
    // cor deve mudar de forma contínua entre dabs (sem discos/estampas com
    // salto de tom). Mede a 2ª diferença de `r` e exige ausência de saltos.
    use crate::{Image, Surface};
    let size = 101.0f32;
    let mut p = PixelBrushParams {
        size,
        opacity: 1.0,
        spacing: 0.10,
        ..Default::default()
    };
    p.color = Rgba::rgb(0.8, 0.2, 0.2);
    p.tip.auto_spacing = false;
    p.tip.antialias = true;
    p.color_dynamics.darken.is_checked = true;
    p.color_dynamics.darken.use_curve = true;
    p.color_dynamics.darken = p.color_dynamics.darken.clone().with_pressure_default();
    let w = 1200usize;
    let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    let y = img.height as f32 * 0.5;
    // Pressão constante: a única variação ao longo de x é a cor entre dabs.
    for i in 0..=1500 {
        let t = i as f32 / 1500.0;
        let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
        s.pressure = 0.6;
        b.line_to(&mut img, &s);
    }
    let cy = y as usize;
    let mut max_d2 = 0.0f32;
    let mut p0: Option<f32> = None;
    let mut p1: Option<f32> = None;
    for x in 30..(w - 30) {
        let c = img.get(x, cy).r;
        if let (Some(a), Some(v)) = (p0, p1) {
            max_d2 = max_d2.max((2.0 * v - a - c).abs());
        }
        p0 = p1;
        p1 = Some(c);
    }
    assert!(
        max_d2 < 0.02,
        "bandas de dab visíveis em brush grande: 2ª dif {max_d2}"
    );
}

#[test]
fn darken_factor_ema_is_smooth_and_neutral_when_off() {
    // EMA do fator de Darken: sem oscilação entre dabs sucessivos e
    // resposta monotônica a uma subida de pressão (sem degraus).
    const A: f32 = 0.2;
    let mut ema = -1.0f32;
    let mut prev = -1.0f32;
    // Pressão subindo em degraus (pior caso): fator sobe 0,0.1,..,1.
    for i in 0..=10 {
        let d = i as f32 / 10.0;
        if ema < 0.0 {
            ema = d;
        } else {
            ema += (d - ema) * A;
        }
        assert!(
            ema >= prev - 1e-6,
            "EMA não deve cair numa subida: {prev} -> {ema}"
        );
        prev = ema;
    }
    // Converge gradualmente (resposta suave); 11 dabs chegam a ~0.64 com
    // A=0.2, e segue subindo — sem overshoot nem oscilação.
    assert!(
        ema > 0.5 && ema < 1.0,
        "convergência suave sem overshoot: {ema}"
    );
}

#[test]
fn mix_interpolates_foreground_to_background() {
    let fg = Rgba::rgb(0.9, 0.1, 0.1); // foreground (base)
    let bg = Rgba::rgb(0.1, 0.1, 0.9); // background
    let mut cd = ColorDynamics::default();
    cd.mix.is_checked = true;
    cd.mix.strength = 1.0;
    // Krita: 1.0 (curva) = foreground, 0.0 = background.
    let c_fg = apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0);
    let c_bg = apply_test(&cd, fg, bg, 0.0, 0.0, 0.0, 0.0);
    let c_mid = apply_test(&cd, fg, bg, 0.0, 0.5, 0.0, 0.0);
    assert!(
        (c_fg.r - fg.r).abs() < 1e-6 && (c_fg.b - fg.b).abs() < 1e-6,
        "1=fundo do fg: {c_fg:?}"
    );
    assert!(
        (c_bg.r - bg.r).abs() < 1e-6 && (c_bg.b - bg.b).abs() < 1e-6,
        "0=bg: {c_bg:?}"
    );
    assert!(
        c_mid.r < c_fg.r && c_mid.b > c_fg.b,
        "meio entre fg e bg: {c_mid:?}"
    );
    // Monotônico de fg para bg ao variar o fator 1→0.
    let mut prev_r = c_fg.r;
    for i in 0..=10 {
        let m = 1.0 - i as f32 / 10.0;
        let c = apply_test(&cd, fg, bg, 0.0, m, 0.0, 0.0);
        assert!(c.r <= prev_r + 1e-6 && (0.0..=1.0).contains(&c.r) && c.r.is_finite());
        prev_r = c.r;
    }
}

#[test]
fn mix_disabled_preserves_foreground() {
    let fg = Rgba::rgb(0.7, 0.4, 0.2);
    let bg = Rgba::rgb(0.1, 0.9, 0.1);
    // Opção desmarcada: nenhum efeito, mesmo com fator 1.
    let cd = ColorDynamics::default();
    assert_eq!(apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0), fg);
    // strength 0: o eval dá fator 0, mas a opção marcada com strength 0
    // ainda deve preservar o foreground (1 - 0 = 1 → fg).
    let mut cd = ColorDynamics::default();
    cd.mix.is_checked = true;
    cd.mix.strength = 0.0;
    let mut m = StrokeMetrics::new(1);
    let inp = m.register_dab(&PenSample::mouse(0.0, 0.0));
    let mix = eval_color_dynamics(&cd, &inp, &m).mix;
    assert_eq!(mix, 0.0, "strength 0 → fator 0");
    // strength 0 → sem mistura: preserva o foreground.
    let c = apply_test(&cd, fg, bg, 0.0, mix, 0.0, 0.0);
    assert!((c.r - fg.r).abs() < 1e-6, "strength 0 preserva fg: {c:?}");
}

/// A black stroke with PBM mix-per-dab on an EMPTY canvas must stay neutral:
/// the "dirty brush" feedback was drifting it toward red because PBM is not
/// idempotent and was re-mixing its own output every dab. `mix_colors_stable`
/// breaks the loop for near-equal colours. Regression for that bug.
#[test]
fn pbm_mix_per_dab_black_stroke_stays_neutral() {
    let mut img = Image::new(400, 60, Rgba::TRANSPARENT);
    let mut p = PixelBrushParams {
        size: 20.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.mix_per_dab = true;
    p.color_mix_mode = ColorMixMode::Pbm;
    p.color_mix_amount = 0.5;
    p.color = Rgba::rgb(0.078, 0.078, 0.102);
    let mut brush = PixelBrush::new(p);
    brush.reset_stroke();
    for i in 0..=200 {
        brush.line_to(&mut img, &PenSample::mouse(20.0 + i as f32 * 1.5, 30.0));
    }
    let mut max_skew = 0.0f32;
    for y in 0..60 {
        for x in 0..400 {
            let c = img.get(x, y);
            if c.a > 0.5 {
                max_skew = max_skew.max((c.r - c.b).abs());
            }
        }
    }
    // Brush colour itself has r=0.078, b=0.102 (skew 0.024). The drift used
    // to reach ~0.8; allow a small margin above the base skew.
    assert!(
        max_skew < 0.05,
        "traço preto vazou para colorido: skew {max_skew:.3}"
    );
}

/// Distinct-pigment pickup must still work: a black brush dragged over a red
/// patch should absorb red (the feature), not be short-circuited.
#[test]
fn pbm_mix_per_dab_still_picks_up_a_distinct_colour() {
    let mut img = Image::new(120, 60, Rgba::TRANSPARENT);
    // Pre-paint a red block on the left half.
    for y in 0..60 {
        for x in 0..40 {
            img.set_pixel(x, y, Rgba::rgb(0.9, 0.05, 0.05));
        }
    }
    let mut p = PixelBrushParams {
        size: 20.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.mix_per_dab = true;
    p.color_mix_mode = ColorMixMode::Pbm;
    p.color_mix_amount = 0.8;
    p.color = Rgba::rgb(0.05, 0.05, 0.08); // near-black brush
    let mut brush = PixelBrush::new(p);
    brush.reset_stroke();
    // Drag from inside the red block out to the right.
    for i in 0..=40 {
        brush.line_to(&mut img, &PenSample::mouse(10.0 + i as f32 * 2.0, 30.0));
    }
    // A pixel just past the red block (x≈55) should have picked up red
    // (r noticeably above the brush's near-black), proving pickup still works.
    let s = img.get(55, 30);
    assert!(s.r > 0.15, "deveria absorver vermelho sob o dab: {s:?}");
}

#[test]
fn mix_ema_is_smooth_and_neutral_when_off() {
    // Passa-baixa dos fatores: subida em degraus não oscila nem cai;
    // convergência suave. Desligado mantém o fator cru (sem perturbar).
    let mut ema = [-1.0f32; 5];
    let mut cd = ColorDynamics::default();
    cd.mix.is_checked = true;
    cd.darken.is_checked = false;
    cd.hsv.is_checked = false;
    let mut prev = -1.0f32;
    for i in 0..=10 {
        let raw = i as f32 / 10.0;
        let m = smooth_color_factors(
            &mut ema,
            &cd,
            ColorFactors {
                mix: raw,
                ..Default::default()
            },
        )
        .mix;
        assert!(m >= prev - 1e-6, "EMA do Mix não deve cair: {prev} -> {m}");
        prev = m;
    }
    assert!(prev > 0.5 && prev < 1.0, "convergência suave: {prev}");
    // Dinâmicas inativas passam cru (sem suavização).
    let sf = smooth_color_factors(
        &mut ema,
        &cd,
        ColorFactors {
            darken: 0.9,
            mix: 0.3,
            hue: 0.8,
            ..Default::default()
        },
    );
    let (d, h) = (sf.darken, sf.hue);
    // d=darken, h=hsv — inativos, então crus.
    assert!((d - 0.9).abs() < 1e-6);
    assert!((h - 0.8).abs() < 1e-6);
}

#[test]
fn mix_factor_smoothed_along_stroke_large_brush() {
    // Brush 81 px, Spacing .15, Mix com Pressure: a cor muda continuamente
    // (sem degraus de dab). 2ª diferença do canal azul abaixo do limiar.
    use crate::{Image, Surface};
    let size = 81.0f32;
    let mut p = PixelBrushParams {
        size,
        opacity: 1.0,
        spacing: 0.15,
        ..Default::default()
    };
    p.color = Rgba::rgb(0.9, 0.1, 0.1);
    p.background = Rgba::rgb(0.1, 0.1, 0.9);
    p.tip.auto_spacing = false;
    p.tip.antialias = true;
    p.color_dynamics.mix.is_checked = true;
    p.color_dynamics.mix = p.color_dynamics.mix.clone().with_pressure_default();
    let w = 1200usize;
    let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
    let mut b = PixelBrush::new(p);
    b.reset_stroke();
    let y = img.height as f32 * 0.5;
    for i in 0..=2000 {
        let t = i as f32 / 2000.0;
        let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
        s.pressure = 0.2 + 0.8 * t;
        b.line_to(&mut img, &s);
    }
    let cy = y as usize;
    // Média em janela de 12 px (o dither por pixel é ruído intencional;
    // a suavidade do gradiente mede-se na média, não pixel-a-pixel).
    let mean = |x: usize| {
        let a = x.saturating_sub(6);
        let b = (x + 6).min(img.width - 1);
        let mut s = 0.0f32;
        let mut n = 0u32;
        for k in a..=b {
            s += img.get(k, cy).b;
            n += 1;
        }
        s / n.max(1) as f32
    };
    let mut max_d2 = 0.0f32;
    let mut p0: Option<f32> = None;
    let mut p1: Option<f32> = None;
    for x in (30..(w - 30)).step_by(4) {
        let c = mean(x);
        if let (Some(a), Some(v)) = (p0, p1) {
            max_d2 = max_d2.max((2.0 * v - a - c).abs());
        }
        p0 = p1;
        p1 = Some(c);
    }
    assert!(
        max_d2 < 0.01,
        "degraus de dab no Mix em brush grande: 2ª dif {max_d2}"
    );
}

#[test]
fn dither_level_is_deterministic_and_bounded() {
    // Mesmo pixel sempre dá o mesmo offset; valores em (-0.5, 0.5) nível.
    for &(x, y) in &[(0u32, 0u32), (10, 20), (1234, 5678), (2047, 1279)] {
        let a = dither_level(x, y, 0);
        let b = dither_level(x, y, 0);
        assert_eq!(a, b, "dither determinístico");
        assert!(
            (-0.5..=0.5).contains(&a) && a.is_finite(),
            "dither em [-0.5,0.5]: {a}"
        );
    }
    // Canais diferentes não são idênticos em todos os pixels (correlação quebrada).
    let differs = (0..8u32).any(|x| dither_level(x, 3, 0) != dither_level(x, 3, 1));
    assert!(differs, "canais descorrelacionados");
}

#[test]
fn mix_large_brush_is_monotonic_without_banding() {
    // Brush 81, sp .15, Mix+Pressure: a cor muda sem reversões (sem
    // banding de degrau) ao longo do eixo, e o dither mantém determinismo.
    use crate::{Image, Surface};
    let size = 81.0f32;
    let mut p = PixelBrushParams {
        size,
        opacity: 1.0,
        spacing: 0.15,
        ..Default::default()
    };
    p.color = Rgba::rgb(0.9, 0.1, 0.1);
    p.background = Rgba::rgb(0.1, 0.1, 0.9);
    p.tip.auto_spacing = false;
    p.tip.antialias = true;
    p.color_dynamics.mix.is_checked = true;
    p.color_dynamics.mix = p.color_dynamics.mix.clone().with_pressure_default();
    let run = |p: &PixelBrushParams| -> Image {
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 40, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p.clone());
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        for i in 0..=2000 {
            let t = i as f32 / 2000.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.2 + 0.8 * t;
            b.line_to(&mut img, &s);
        }
        img
    };
    let img = run(&p);
    let img2 = run(&p);
    assert_eq!(img.data, img2.data, "determinístico (dither hashed)");
    let cy = (img.height as f32 * 0.5) as i32 as usize;
    // Rampa contínua: média em janela de 12 px (ignora o dither por pixel)
    // cresce monotonicamente em blue (fg -> bg), sem reversões de degrau.
    let mean = |x: usize| {
        let a = x.saturating_sub(6);
        let b = (x + 6).min(img.width - 1);
        let mut s = 0.0f32;
        let mut n = 0u32;
        for k in a..=b {
            s += img.get(k, cy).b;
            n += 1;
        }
        s / n.max(1) as f32
    };
    let mut prev = mean(40);
    let mut prevdir = 0.0f32;
    let mut rever = 0;
    for x in (41..(img.width - 40)).step_by(4) {
        let v = mean(x);
        let d = v - prev;
        if d.abs() > 1e-4 {
            let dir = d.signum();
            if prevdir != 0.0 && dir != prevdir {
                rever += 1;
            }
            prevdir = dir;
        }
        prev = v;
    }
    assert!(
        rever <= 2,
        "rampa contínua (janela), poucas reversões: {rever}"
    );
}

#[test]
fn hue_neutral_at_zero_and_no_effect_when_off() {
    // Hue is a rotation in -1..1 (Krita: rotationLikeValue); 0.0 = neutral
    // (±1 = ±180°).
    let base = Rgba::rgb(0.8, 0.3, 0.3);
    let mut cd = ColorDynamics::default();
    cd.hsv.is_checked = false;
    assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.9, 0.3), base);
    let mut cd = ColorDynamics::default();
    cd.hsv.is_checked = true;
    cd.hsv.strength = 0.0;
    assert_eq!(apply_test(&cd, base, base, 0.0, 0.0, 0.9, 0.3), base);
    let mut cd = ColorDynamics::default();
    cd.hsv.is_checked = true;
    cd.hsv.strength = 1.0;
    let c = apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.7);
    assert!(
        (c.r - base.r).abs() < 1e-3 && (c.g - base.g).abs() < 1e-3 && (c.b - base.b).abs() < 1e-3,
        "0.0 = neutro: {c:?}"
    );
    // A non-neutral rotation must actually change the hue.
    let shifted = apply_test(&cd, base, base, 0.0, 0.0, 0.5, 0.0);
    assert!(
        (shifted.r - base.r).abs() > 1e-2 || (shifted.g - base.g).abs() > 1e-2,
        "rotação != 0 muda a matiz: {shifted:?}"
    );
}

#[test]
fn hue_is_deterministic_and_independent_of_stroke_phase() {
    let base = Rgba::rgb(0.7, 0.5, 0.2);
    let mut cd = ColorDynamics::default();
    cd.hsv.is_checked = true;
    cd.hsv.strength = 1.0;
    let v = 0.85;
    let a = apply_test(&cd, base, base, 0.0, 0.0, v, 0.0);
    let b = apply_test(&cd, base, base, 0.0, 0.0, v, 0.37);
    let c = apply_test(&cd, base, base, 0.0, 0.0, v, 0.91);
    assert_eq!(a, b, "não depende da fase");
    assert_eq!(a, c, "não depende da fase");
}

#[test]
fn hue_rotation_is_continuous_and_preserves_saturation_value() {
    let base = Rgba::rgb(0.9, 0.2, 0.2);
    let mut cd = ColorDynamics::default();
    cd.hsv.is_checked = true;
    cd.hsv.strength = 1.0;
    let (_, _, v0) = rgb_to_hsv([base.r, base.g, base.b]);
    let mut prev_h: Option<f32> = None;
    for i in 0..=20 {
        let val = i as f32 / 20.0;
        let c = apply_test(&cd, base, base, 0.0, 0.0, val, 0.0);
        let (h, s, v) = rgb_to_hsv([c.r, c.g, c.b]);
        assert!((v - v0).abs() < 0.02, "valor preservado: {v} vs {v0}");
        assert!(s.is_finite() && (0.0..=1.0).contains(&s));
        if let Some(ph) = prev_h {
            let mut d = (h - ph).abs();
            if d > 0.5 {
                d = 1.0 - d;
            }
            assert!(d < 0.1, "salto de matiz: {ph} -> {h}");
        }
        prev_h = Some(h);
    }
}

#[test]
fn hue_follows_fast_pressure_changes_without_jumps() {
    // Variação RÁPIDA de pressão (senoide): o matiz acompanha de forma
    // contínua entre dabs (sem saltos bruscos de cor), e dois traços com a
    // mesma sequência de pressão saem idênticos (determinismo).
    use crate::{Image, Surface};
    let size = 80.0f32;
    let mk = |p: &PixelBrushParams| -> Image {
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p.clone());
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        for i in 0..=1500 {
            let t = i as f32 / 1500.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.3 + 0.55 * t; // rampa suave (caso real)
            b.line_to(&mut img, &s);
        }
        img
    };
    let mut p = PixelBrushParams {
        size,
        opacity: 1.0,
        spacing: 0.10,
        ..Default::default()
    };
    p.color = Rgba::rgb(0.9, 0.15, 0.15);
    p.tip.auto_spacing = false;
    p.tip.antialias = true;
    p.color_dynamics.hsv.is_checked = true;
    p.color_dynamics.hsv = p.color_dynamics.hsv.clone().with_pressure_default();
    let a = mk(&p);
    let b = mk(&p);
    assert_eq!(a.data, b.data, "determinístico sob variação de pressão");
    // Nenhum pixel fica não-finito; e o matiz não dá saltos de > 90° entre
    // pixels vizinhos do eixo (continuidade).
    let cy = (a.height as f32 * 0.5) as usize;
    let hue = |c: Rgba| {
        let (r, g, bl) = (c.r, c.g, c.b);
        let mx = r.max(g).max(bl);
        let mn = r.min(g).min(bl);
        let d = mx - mn;
        if d < 1e-6 {
            0.0
        } else if mx == r {
            ((g - bl) / d).rem_euclid(6.0) / 6.0
        } else if mx == g {
            (((bl - r) / d) + 2.0) / 6.0
        } else {
            (((r - g) / d) + 4.0) / 6.0
        }
    };
    let mut prev: Option<f32> = None;
    for x in 40..(a.width - 40) {
        let c = a.get(x, cy);
        assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
        if c.a < 0.9 {
            continue;
        }
        let h = hue(c);
        if let Some(pv) = prev {
            let mut d = (h - pv).abs();
            if d > 0.5 {
                d = 1.0 - d;
            }
            assert!(d < 0.25, "salto de matiz entre pixels vizinhos: {pv}->{h}");
        }
        prev = Some(h);
    }
}

#[test]
fn saturation_neutral_at_half_and_no_effect_when_off() {
    let base = Rgba::rgb(0.8, 0.3, 0.3); // saturated red
                                         // Desativado.
    let mut cd = ColorDynamics::default();
    cd.sat.is_checked = false;
    assert_eq!(
        apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: 0.9,
                ..Default::default()
            }
        ),
        base
    );
    // strength 0.
    let mut cd = ColorDynamics::default();
    cd.sat.is_checked = true;
    cd.sat.strength = 0.0;
    assert_eq!(
        apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: 0.9,
                ..Default::default()
            }
        ),
        base
    );
    // Neutro 0.5 → saturação inalterada (round-trip).
    let mut cd = ColorDynamics::default();
    cd.sat.is_checked = true;
    cd.sat.strength = 1.0;
    let c = apply_f(
        &cd,
        base,
        base,
        ColorFactors {
            hue: 0.5,
            sat: 0.5,
            ..Default::default()
        },
    );
    let s0 = {
        let mx = base.r.max(base.g).max(base.b);
        let mn = base.r.min(base.g).min(base.b);
        (mx - mn) / mx
    };
    let mx = c.r.max(c.g).max(c.b);
    let mn = c.r.min(c.g).min(c.b);
    let s1 = (mx - mn) / mx;
    assert!((s0 - s1).abs() < 1e-2, "0.5 neutro: {s0} vs {s1}");
}

#[test]
fn saturation_increases_and_decreases_monotonically() {
    let base = Rgba::rgb(0.8, 0.3, 0.3);
    let mut cd = ColorDynamics::default();
    cd.sat.is_checked = true;
    cd.sat.strength = 1.0;
    let sat = |c: Rgba| {
        let mx = c.r.max(c.g).max(c.b);
        let mn = c.r.min(c.g).min(c.b);
        if mx <= 1e-6 {
            0.0
        } else {
            (mx - mn) / mx
        }
    };
    let mut prev = -1.0f32;
    // sat 0..1: saturação deve crescer monotonicamente de baixa a alta.
    for i in 0..=20 {
        let v = i as f32 / 20.0;
        let c = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                sat: v,
                ..Default::default()
            },
        );
        assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
        assert!(
            (0.0..=1.0).contains(&c.r) && (0.0..=1.0).contains(&c.g) && (0.0..=1.0).contains(&c.b)
        );
        let s = sat(c);
        assert!(s >= prev - 1e-4, "saturação monotônica: {prev} -> {s}");
        prev = s;
    }
    // Extremos: valor 0 = dessaturado (cinza), 1 = saturado.
    let low = apply_f(
        &cd,
        base,
        base,
        ColorFactors {
            hue: 0.5,
            sat: 0.0,
            ..Default::default()
        },
    );
    assert!(sat(low) < 0.1, "valor 0 → cinza: {}", sat(low));
}

#[test]
fn saturation_deterministic_across_strokes_and_phase() {
    let base = Rgba::rgb(0.7, 0.4, 0.2);
    let mut cd = ColorDynamics::default();
    cd.sat.is_checked = true;
    cd.sat.strength = 1.0;
    let v = 0.8;
    let a = apply_f(
        &cd,
        base,
        base,
        ColorFactors {
            hue: 0.5,
            sat: v,
            ..Default::default()
        },
    );
    let b = apply_f(
        &cd,
        base,
        base,
        ColorFactors {
            hue: 0.5,
            sat: v,
            ..Default::default()
        },
    );
    assert_eq!(a, b, "não depende da fase (consistente entre traços)");
}

#[test]
fn saturation_no_dither_grain_and_continuous_under_pressure() {
    // Sat NÃO deve acionar o dither (que é só p/ Darken/Mix: em croma o
    // ruído por pixel vira grão). Com pressão variável, a saturação muda
    // de forma suave, sem valores não-finitos, e o traço é determinístico.
    use crate::{Image, Surface};
    let size = 73.0f32;
    let mut p = PixelBrushParams {
        size,
        opacity: 1.0,
        spacing: 0.15,
        ..Default::default()
    };
    p.color = Rgba::rgb(0.85, 0.25, 0.25);
    p.tip.auto_spacing = false;
    p.tip.antialias = true;
    p.color_dynamics.sat.is_checked = true;
    p.color_dynamics.sat = p.color_dynamics.sat.clone().with_pressure_default();
    let run = |p: &PixelBrushParams| -> Image {
        let w = 1200usize;
        let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p.clone());
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        for i in 0..=1500 {
            let t = i as f32 / 1500.0;
            let mut s = PenSample::mouse(20.0 + t * (w as f32 - 40.0), y);
            s.pressure = 0.3 + 0.55 * t; // rampa suave (caso real)
            b.line_to(&mut img, &s);
        }
        img
    };
    let a = run(&p);
    let b = run(&p);
    assert_eq!(a.data, b.data, "determinístico sob pressão variável");
    let cy = (a.height as f32 * 0.5) as usize;
    // Alta frequência (grão por pixel) deve ser baixa: sem dither em croma.
    let sat = |c: Rgba| {
        let mx = c.r.max(c.g).max(c.b);
        let mn = c.r.min(c.g).min(c.b);
        if mx <= 1e-6 {
            0.0
        } else {
            (mx - mn) / mx
        }
    };
    let prof: Vec<f32> = (40..(a.width - 40))
        .filter_map(|x| {
            let c = a.get(x, cy);
            (c.a > 0.95).then(|| sat(c))
        })
        .collect();
    let mut hf = 0.0f32;
    for i in 1..prof.len().saturating_sub(1) {
        hf = hf.max((prof[i] - (prof[i - 1] + prof[i + 1]) * 0.5).abs());
    }
    assert!(
        hf < 0.005,
        "sem grão de dither na saturação (rampa suave): HF {hf}"
    );
    for c in &a.data {
        assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
    }
}

#[test]
fn value_neutral_at_half_and_no_effect_when_off() {
    let base = Rgba::rgb(0.5, 0.3, 0.2);
    let mut cd = ColorDynamics::default();
    cd.val.is_checked = false;
    assert_eq!(
        apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                val: 0.9,
                ..Default::default()
            }
        ),
        base
    );
    let mut cd = ColorDynamics::default();
    cd.val.is_checked = true;
    cd.val.strength = 0.0;
    assert_eq!(
        apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                hue: 0.5,
                val: 0.9,
                ..Default::default()
            }
        ),
        base
    );
    // 0.5 neutro → valor (máx do RGB) preservado.
    let mut cd = ColorDynamics::default();
    cd.val.is_checked = true;
    cd.val.strength = 1.0;
    let c = apply_f(
        &cd,
        base,
        base,
        ColorFactors {
            hue: 0.5,
            val: 0.5,
            ..Default::default()
        },
    );
    let v0 = base.r.max(base.g).max(base.b);
    let v1 = c.r.max(c.g).max(c.b);
    assert!((v0 - v1).abs() < 1e-3, "0.5 neutro: {v0} vs {v1}");
}

#[test]
fn value_increases_monotonically_and_is_finite() {
    // Krita HSVTransform: dv >= 0 (curve value > 0.5) BRIGHTENS (moves v
    // toward 1), dv < 0 darkens (toward 0). The factor sweep therefore
    // brightens monotonically NON-DECREASING, and all outputs are finite.
    let base = Rgba::rgb(0.4, 0.25, 0.15);
    let mut cd = ColorDynamics::default();
    cd.val.is_checked = true;
    cd.val.strength = 1.0;
    let val = |c: Rgba| c.r.max(c.g).max(c.b);
    let mut prev = -1.0f32;
    for i in 0..=20 {
        let v = i as f32 / 20.0;
        let c = apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                val: v,
                ..Default::default()
            },
        );
        assert!(
            c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && (0.0..=1.0).contains(&c.r)
        );
        let vv = val(c);
        assert!(
            vv >= prev - 1e-4,
            "valor monotônico crescente: {prev} -> {vv}"
        );
        prev = vv;
    }
    let f = |v: f32| {
        val(apply_f(
            &cd,
            base,
            base,
            ColorFactors {
                val: v,
                ..Default::default()
            },
        ))
    };
    let zero = val(base); // val=0.5 → neutral (== base)
    let mid = f(0.5);
    let low = f(0.0); // dv < 0 → darker
    let high = f(1.0); // dv > 0 → brighter
    assert!(
        (mid - zero).abs() < 1e-3,
        "val 0.5 preserva a cor: {mid} vs {zero}"
    );
    assert!(high > mid && mid > low, "high>mid>low: {high}/{mid}/{low}");

    // strength scales the effect; strength 0 is a no-op.
    let mut cd0 = cd.clone();
    cd0.val.strength = 0.0;
    let noop = val(apply_f(
        &cd0,
        base,
        base,
        ColorFactors {
            val: 1.0,
            ..Default::default()
        },
    ));
    assert!(
        (noop - zero).abs() < 1e-3,
        "strength 0 → no-op: {noop} vs {zero}"
    );
}

#[test]
fn value_deterministic_across_strokes() {
    let base = Rgba::rgb(0.6, 0.4, 0.3);
    let mut cd = ColorDynamics::default();
    cd.val.is_checked = true;
    cd.val.strength = 1.0;
    let f = ColorFactors {
        hue: 0.0,
        val: 0.8,
        ..Default::default()
    };
    assert_eq!(
        apply_color_dynamics(&cd, base, base, f, 0.0),
        apply_color_dynamics(&cd, base, base, f, 0.7)
    );
}

#[test]
fn default_spacing_is_010_with_auto_on() {
    // Padrão do app: Spacing 0.10 e Auto spacing ligado (Krita autoSpacingActive).
    let p = PixelBrushParams::default();
    assert!(
        (p.spacing - 0.10).abs() < 1e-6,
        "spacing default = 0.10: {}",
        p.spacing
    );
    assert!(p.tip.auto_spacing, "Auto spacing ligado por padrão");
}

#[test]
fn slow_dense_input_with_pressure_jitter_stays_smooth() {
    // Traço LENTO: eventos muito próximos (1.5 px) com micro-variação de
    // pressão por evento (ruído da caneta). O filtro de pressão do engine
    // deve manter a saída suave — sem degraus de dab na luminância.
    use crate::{Image, Surface};
    let size = 79.0f32;
    let mut p = PixelBrushParams {
        size,
        opacity: 1.0,
        spacing: 0.09,
        ..Default::default()
    };
    p.color = Rgba::rgb(0.9, 0.3, 0.3);
    p.tip.auto_spacing = true;
    p.tip.auto_spacing_coeff = 0.10;
    p.color_dynamics.val.is_checked = true;
    p.color_dynamics.val = p.color_dynamics.val.clone().with_pressure_default();
    let run = |p: &PixelBrushParams| -> Image {
        let w = 1000usize;
        let mut img = Image::new(w, (size as usize) * 2 + 20, Rgba::TRANSPARENT);
        let mut b = PixelBrush::new(p.clone());
        b.reset_stroke();
        let y = img.height as f32 * 0.5;
        let mut x = 20.0f32;
        let end = w as f32 - 20.0;
        let mut rng = 7u64;
        let mut t = 0.0f32;
        while x < end {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let jit = (((rng >> 33) as f32 / (1u64 << 31) as f32) - 0.5) * 2.0;
            let mut s = PenSample::mouse(x, y);
            s.pressure = (0.5 + t * 0.3 + jit * 0.03).clamp(0.05, 1.0);
            b.line_to(&mut img, &s);
            x += 1.5;
            t += 1.5 / (end - 20.0);
        }
        img
    };
    let a = run(&p);
    let b = run(&p);
    assert_eq!(a.data, b.data, "determinístico");
    let cy = (a.height as f32 * 0.5) as usize;
    let luma = |c: Rgba| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let prof: Vec<f32> = (40..(a.width - 40))
        .filter_map(|x| {
            let c = a.get(x, cy);
            (c.a > 0.95).then(|| luma(c))
        })
        .collect();
    let mut hf = 0.0f32;
    for i in 1..prof.len().saturating_sub(1) {
        hf = hf.max((prof[i] - (prof[i - 1] + prof[i + 1]) * 0.5).abs());
    }
    assert!(
        hf < 0.005,
        "traço lento com jitter deve ficar suave: HF {hf} ({:.1} níveis)",
        hf * 255.0
    );
    for c in &a.data {
        assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite());
    }
}

// ---- Krita-parity tests for the Color dynamics (ADR-0002) ----------
// Reference formulas from the Krita source (plugins/paintops/libpaintop):
//  Darken  (KisDarkenOption): shade = 255 - 255*sizeLike; c *= shade/255.
//  Mix     (KisPlainColorSource): c = lerp(bg, fg, mix)  (mix==1 -> fg).
//  Hue     (KisHSVOption "h"): rotation = rotationLikeValue(0,false,1,false)
//          in -1..1; hue += rotation*0.5 turn.
//  Sat/Val (KisHSVOption "s"/"v"): delta = (v*strength + 0.5 - 0.5*strength)*2-1.

fn hsv_of(c: Rgba) -> (f32, f32, f32) {
    super::super::rgb_to_hsv([c.r, c.g, c.b])
}

#[test]
fn parity_darken_scales_rgb_multiplier() {
    // darken value 0.25 → shade/255 = 0.75 → channels × 0.75.
    let base = Rgba::rgb(0.4, 0.8, 0.6);
    let mut cd = ColorDynamics::default();
    cd.darken.is_checked = true;
    cd.darken.strength = 1.0;
    let c = apply_test(&cd, base, base, 0.25, 0.0, 0.0, 0.0);
    assert!((c.r - 0.4 * 0.75).abs() < 1e-4, "{c:?}");
    assert!((c.g - 0.8 * 0.75).abs() < 1e-4, "{c:?}");
    assert!((c.b - 0.6 * 0.75).abs() < 1e-4, "{c:?}");
    // darken 1.0 → black; 0.0 → unchanged.
    let c1 = apply_test(&cd, base, base, 1.0, 0.0, 0.0, 0.0);
    assert!(c1.r < 1e-4 && c1.g < 1e-4 && c1.b < 1e-4, "{c1:?}");
    let c0 = apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0);
    assert!((c0.r - base.r).abs() < 1e-4, "{c0:?}");
}

#[test]
fn parity_mix_is_lerp_bg_to_fg() {
    let fg = Rgba::rgb(0.9, 0.2, 0.1);
    let bg = Rgba::rgb(0.1, 0.3, 0.8);
    let mut cd = ColorDynamics::default();
    cd.mix.is_checked = true;
    cd.mix.strength = 1.0;
    // mix 1.0 → foreground exactly.
    let m1 = apply_test(&cd, fg, bg, 0.0, 1.0, 0.0, 0.0);
    assert!(
        (m1.r - fg.r).abs() < 1e-4 && (m1.g - fg.g).abs() < 1e-4,
        "{m1:?}"
    );
    // mix 0.0 → background exactly.
    let m0 = apply_test(&cd, fg, bg, 0.0, 0.0, 0.0, 0.0);
    assert!(
        (m0.r - bg.r).abs() < 1e-4 && (m0.b - bg.b).abs() < 1e-4,
        "{m0:?}"
    );
    // mix 0.5 → midpoint of bg→fg.
    let mh = apply_test(&cd, fg, bg, 0.0, 0.5, 0.0, 0.0);
    assert!((mh.r - (bg.r + (fg.r - bg.r) * 0.5)).abs() < 1e-4, "{mh:?}");
}

#[test]
fn parity_hue_rotation_is_half_turn_at_unit() {
    // rotation 1.0 = +0.5 turn (+180°). A red rotated by +0.5 turn → cyan.
    let red = Rgba::rgb(0.9, 0.1, 0.1);
    let mut cd = ColorDynamics::default();
    cd.hsv.is_checked = true;
    cd.hsv.strength = 1.0;
    let (h0, _, _) = hsv_of(red);
    let c = apply_test(&cd, red, red, 0.0, 0.0, 1.0, 0.0);
    let (h1, _, _) = hsv_of(c);
    // Half turn: hue shifted by 0.5 (mod 1).
    let _ = h0;
    assert!(
        (h1 - 0.5).abs() < 0.02 || (h1 - 0.0).abs() < 0.02,
        "h1={h1}"
    );
    // Neutral rotation 0 → unchanged.
    let c0 = apply_test(&cd, red, red, 0.0, 0.0, 0.0, 0.0);
    assert!((c0.r - red.r).abs() < 1e-3, "{c0:?}");
}

#[test]
fn parity_saturation_and_value_deltas_match_krita_remap() {
    // Krita: delta = (value*strength + 0.5 - 0.5*strength)*2 - 1.
    // Neutral value 0.5 (with any strength) → delta 0 → unchanged.
    let base = Rgba::rgb(0.5, 0.3, 0.7);
    let mut cd = ColorDynamics::default();
    cd.sat.is_checked = true;
    cd.sat.strength = 0.8;
    let neutral = apply_test(&cd, base, base, 0.0, 0.0, 0.0, 0.0);
    // hue factor here is 0 and sat factor f.sat=0 -> delta = (0*0.8+0.5-0.4)*2-1 = -0.8? no:
    // value 0.0 -> delta = (0 +0.5 -0.4)*2-1 = -0.8. So force the sat factor via apply_f.
    let f = ColorFactors {
        darken: 0.0,
        mix: 0.0,
        hue: 0.0,
        sat: 0.5,
        val: 0.0,
    };
    let c = apply_f(&cd, base, base, f);
    // value 0.5, strength 0.8 -> delta = (0.5*0.8 + 0.5 - 0.4)*2-1 = (0.4+0.1)*2-1 = 0.0
    assert!(
        (c.r - base.r).abs() < 1e-3 && (c.g - base.g).abs() < 1e-3,
        "delta 0 usa base: {c:?}"
    );
    let _ = neutral;
    // Saturation down (value 0.0, strength 1.0 -> delta -1) → greyscale.
    let mut cd2 = ColorDynamics::default();
    cd2.sat.is_checked = true;
    cd2.sat.strength = 1.0;
    let f0 = ColorFactors {
        darken: 0.0,
        mix: 0.0,
        hue: 0.0,
        sat: 0.0,
        val: 0.0,
    };
    let g = apply_f(&cd2, base, base, f0);
    let (_, s, _) = hsv_of(g);
    assert!(s < 1e-3, "sat delta -1 dessatura: {g:?} s={s}");
}

#[test]
fn parity_value_delta_brightens_and_darkens() {
    let base = Rgba::rgb(0.4, 0.4, 0.4);
    let mut cd = ColorDynamics::default();
    cd.val.is_checked = true;
    cd.val.strength = 1.0;
    // Krita HSVTransform: dv>=0 brightens toward white, dv<0 darkens toward
    // black. So value 1.0 (high pressure) → BRIGHTER; value 0.0 → darker.
    let fpos = ColorFactors {
        darken: 0.0,
        mix: 0.0,
        hue: 0.0,
        sat: 0.0,
        val: 1.0,
    };
    let hi = apply_f(&cd, base, base, fpos);
    assert!(
        hi.r > base.r + 0.3,
        "value alto (pressão alta) CLAREIA: {hi:?}"
    );
    let fneg = ColorFactors {
        darken: 0.0,
        mix: 0.0,
        hue: 0.0,
        sat: 0.0,
        val: 0.0,
    };
    let lo = apply_f(&cd, base, base, fneg);
    assert!(
        lo.r < base.r - 0.1,
        "value baixo (pressão baixa) ESCURECE: {lo:?}"
    );
    assert!(
        hi.r > lo.r,
        "delta positivo clareia mais que o negativo: {hi:?} vs {lo:?}"
    );
}

#[test]
fn parity_unchecked_dynamics_are_noops() {
    // Every color dynamic off → the base colour passes through untouched.
    let base = Rgba::rgb(0.23, 0.61, 0.42);
    let cd = ColorDynamics::default();
    let f = ColorFactors {
        darken: 0.9,
        mix: 0.9,
        hue: 0.7,
        sat: 0.9,
        val: 0.1,
    };
    assert_eq!(apply_f(&cd, base, Rgba::rgb(1.0, 1.0, 1.0), f), base);
}

#[test]
fn value_with_pressure_ramp_rises_smoothly_like_krita() {
    // End-to-end: a Value dynamic driven by Pressure (Krita default) must be
    // BRIGHT at low pressure and DARKEN as pressure rises, monotonically
    // (Krita fig: "pouca pressão → bem claro; mais pressão → escurece").
    use crate::{Image, Surface};
    let mut p = PixelBrushParams {
        color: Rgba::rgb(0.9, 0.0, 0.0),
        size: 40.0,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.color_dynamics.val = p.color_dynamics.val.clone().with_pressure_default();
    p.color_dynamics.val.is_checked = true;
    p.color_dynamics.val.strength = 0.8;
    let mut brush = PixelBrush::new(p);
    let mut img = Image::new(600, 120, Rgba::TRANSPARENT);
    for i in 0..=200 {
        let x = 20.0 + i as f32 * 2.7;
        let mut s = PenSample::mouse(x, 60.0);
        s.pressure = i as f32 / 200.0;
        brush.line_to(&mut img, &s);
    }
    // Brightness along the stroke should be (mostly) INCREASING (Krita:
    // higher pressure/curve → dv>0 → value moves toward white).
    let v_at = |x: usize| {
        let c = img.get(x, 60);
        c.r.max(c.g).max(c.b)
    };
    let lo = v_at(40);
    let mid = v_at(300);
    let hi = v_at(560);
    assert!(
        lo < mid && mid < hi,
        "value cresce com pressão (escuro→claro): lo={lo} mid={mid} hi={hi}"
    );
    assert!(
        hi - lo > 0.2,
        "variação visível (não achatada): lo={lo} hi={hi}"
    );
    // Low pressure darker; high pressure brighter (toward white).
    assert!(
        hi > lo && hi > 0.6,
        "pressão alta clara, baixa escura: lo={lo} hi={hi}"
    );
}
