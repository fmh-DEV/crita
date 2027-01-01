use super::*;
use crate::pen::TipType;

fn sample(x: f32, y: f32, pressure: f32) -> PenSample {
    PenSample {
        pos: (x, y),
        pressure,
        tilt: (0.0, 0.0),
        rotation: 0.0,
        tangential_pressure: 0.0,
        perspective: 1.0,
        time_ms: 0.0,
        tip_type: TipType::Pen,
    }
}

fn timed(x: f32, y: f32, t: f64) -> PenSample {
    PenSample {
        pos: (x, y),
        time_ms: t,
        ..sample(x, y, 1.0)
    }
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// Stroke de dois dabs em linha reta no eixo +x, pressão dada no 2º.
fn two_dab_stroke(pressure2: f32) -> (StrokeMetrics, SensorInput) {
    // Estes testes validam a CURVA/strength, não o filtro de pressão: pular
    // o smoothing (pressure_smoothed = Some) mantém a pressão exata.
    let mut m = StrokeMetrics::new(42);
    m.pressure_smoothed = Some(1.0);
    m.register_dab(&sample(0.0, 0.0, 1.0));
    m.pressure_smoothed = Some(pressure2);
    let input = m.register_dab(&sample(10.0, 0.0, pressure2));
    (m, input)
}

#[test]
fn drawing_angle_lock_uses_the_stroke_start_angle() {
    let mut m = StrokeMetrics::new(7);
    m.register_dab(&sample(0.0, 0.0, 1.0));
    m.register_dab(&sample(10.0, 0.0, 1.0)); // ângulo 0, trava
    let turned = m.register_dab(&sample(10.0, 10.0, 1.0)); // π/2
    let mut sensor = SensorData::new(SensorId::DrawingAngle);
    sensor.is_active = true;
    sensor.locked_angle_mode = true;
    let locked = sensor.raw_value(&turned, &m, "").unwrap();
    assert!(approx(locked, 0.5), "ângulo travado em 0: {locked}");
    sensor.locked_angle_mode = false;
    let free = sensor.raw_value(&turned, &m, "").unwrap();
    assert!(approx(free, 0.75), "ângulo livre π/2: {free}");
}

#[test]
fn fade_repeat_cycles_the_dab_count() {
    let mut m = StrokeMetrics::new(3);
    m.register_dab(&sample(0.0, 0.0, 1.0));
    let mut sensor = SensorData::new(SensorId::Fade);
    sensor.is_active = true;
    sensor.length = 2;
    sensor.is_periodic = true;
    let mut values = Vec::new();
    for i in 0..5 {
        let input = m.register_dab(&sample(i as f32 * 5.0, 0.0, 1.0));
        values.push(sensor.raw_value(&input, &m, "").unwrap());
    }
    // dab_seq_no 1,2,3,4,5 → 1/2, 0, 1/2, 0, 1/2
    assert!(approx(values[0], 0.5) && approx(values[1], 0.0) && approx(values[2], 0.5));
}

#[test]
fn pressure_passthrough_with_identity_curve() {
    let (m, input) = two_dab_stroke(0.7);
    let opt = CurveOption::new("Size").with_pressure_default();
    assert!(approx(opt.size_like_value(&input, &m, false), 0.7));
}

#[test]
fn strength_scales_the_result() {
    let (m, input) = two_dab_stroke(0.8);
    let mut opt = CurveOption::new("Size").with_pressure_default();
    opt.strength = 40.0;
    opt.strength_max = 1000.0;
    assert!(approx(opt.size_like_value(&input, &m, true), 32.0));
}

#[test]
fn curve_remaps_sensor_value() {
    // curva invertida: pressão 0.75 → 0.25
    let (m, input) = two_dab_stroke(0.75);
    let mut opt = CurveOption::new("Size").with_pressure_default();
    opt.common_curve = CubicCurve::from_string("0,1;1,0;");
    assert!(approx(opt.size_like_value(&input, &m, false), 0.25));
}

#[test]
fn use_curve_off_ignores_sensors() {
    let (m, input) = two_dab_stroke(0.3);
    let mut opt = CurveOption::new("Size").with_pressure_default();
    opt.use_curve = false;
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0));
}

#[test]
fn curve_modes_combine_two_sensors() {
    // pressure (0.5) ×/+/max/min/diff elevation — tilt (0.5, 0) = 30° em
    // x: elevation = acos(0.5)/(π/2) = 2/3 (fórmula do Krita, ver
    // tilt_elevation)
    let mut m = StrokeMetrics::new(42);
    m.pressure_smoothed = Some(1.0);
    m.register_dab(&sample(0.0, 0.0, 1.0));
    let mut s = sample(10.0, 0.0, 0.5);
    s.tilt = (0.5, 0.0);
    m.pressure_smoothed = Some(0.5);
    let input = m.register_dab(&s);

    let base = || {
        let mut opt = CurveOption::new("Size").with_pressure_default();
        let mut el = SensorData::new(SensorId::TiltElevation);
        el.is_active = true;
        opt.sensors.push(el);
        opt
    };

    let mut opt = base();
    opt.curve_mode = CurveMode::Multiply;
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0 / 3.0));
    opt.curve_mode = CurveMode::Add;
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0)); // 7/6, cortado no max
    opt.curve_mode = CurveMode::Max;
    assert!(approx(opt.size_like_value(&input, &m, false), 2.0 / 3.0));
    opt.curve_mode = CurveMode::Min;
    assert!(approx(opt.size_like_value(&input, &m, false), 0.5));
    opt.curve_mode = CurveMode::Difference;
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0 / 6.0));
}

#[test]
fn xtilt_and_elevation_values() {
    let (mut m, _) = two_dab_stroke(1.0);
    // caneta na vertical: xtilt = 1, elevation = 1
    let input = m.register_dab(&sample(20.0, 0.0, 1.0));
    let mut opt = CurveOption::new("Size");
    for id in [SensorId::XTilt, SensorId::TiltElevation] {
        let mut s = SensorData::new(id);
        s.is_active = true;
        opt.sensors.push(s);
    }
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0));

    // tilt total em x: xtilt = 0, elevation = 0
    let mut s = sample(30.0, 0.0, 1.0);
    s.tilt = (1.0, 0.0);
    let mut m2 = StrokeMetrics::new(42);
    let input2 = m2.register_dab(&s);
    assert!(approx(opt.size_like_value(&input2, &m2, false), 0.0));
}

#[test]
fn tilt_direction_neutral_when_vertical() {
    // caneta vertical: direção neutra -π/2 → 0.25 → aditivo -0.5
    let mut m = StrokeMetrics::new(42);
    let input = m.register_dab(&sample(0.0, 0.0, 1.0));
    let mut opt = CurveOption::new("Rotation");
    let mut s = SensorData::new(SensorId::TiltDirection);
    s.is_active = true;
    opt.sensors.push(s);
    let c = opt.compute_value_components(&input, &m, false);
    assert!(c.has_additive);
    assert!(approx(c.additive, -0.5));
}

#[test]
fn rotation_sensor_is_additive_degrees_over_180() {
    let mut m = StrokeMetrics::new(42);
    let mut s = sample(0.0, 0.0, 1.0);
    s.rotation = std::f32::consts::FRAC_PI_2; // 90° → 0.5
    let input = m.register_dab(&s);
    let mut opt = CurveOption::new("Rotation");
    let mut sd = SensorData::new(SensorId::Rotation);
    sd.is_active = true;
    opt.sensors.push(sd);
    let c = opt.compute_value_components(&input, &m, false);
    assert!(c.has_additive);
    assert!(approx(c.additive, 0.5));
}

#[test]
fn drawing_angle_is_absolute() {
    // traço no eixo +x: ângulo 0 → 0.5
    let (m, input) = two_dab_stroke(1.0);
    let mut opt = CurveOption::new("Rotation");
    let mut sd = SensorData::new(SensorId::DrawingAngle);
    sd.is_active = true;
    opt.sensors.push(sd);
    let c = opt.compute_value_components(&input, &m, false);
    assert!(c.has_absolute_offset);
    assert!(approx(c.absolute_offset, 0.5));
}

#[test]
fn fade_counts_dabs() {
    let mut m = StrokeMetrics::new(42);
    let mut opt = CurveOption::new("Opacity");
    let mut sd = SensorData::new(SensorId::Fade);
    sd.is_active = true;
    sd.length = 10;
    opt.sensors.push(sd);

    let input = m.register_dab(&sample(0.0, 0.0, 1.0));
    assert!(approx(opt.size_like_value(&input, &m, false), 0.0));
    for i in 1..=10 {
        let input = m.register_dab(&sample(i as f32, 0.0, 1.0));
        let expected = if i >= 10 { 1.0 } else { i as f64 / 10.0 };
        assert!(approx(opt.size_like_value(&input, &m, false), expected));
    }
}

#[test]
fn distance_uses_stroke_length() {
    // Krita: o DistanceInformationRegistrar faz snapshot do
    // totalStrokeLength ANTES do dab (registerPaintedDab acumula
    // depois de pintar) — cada dab vê o comprimento até o dab anterior
    let mut m = StrokeMetrics::new(42);
    let mut opt = CurveOption::new("Opacity");
    let mut sd = SensorData::new(SensorId::Distance);
    sd.is_active = true;
    sd.length = 100;
    opt.sensors.push(sd);

    m.register_dab(&sample(0.0, 0.0, 1.0));
    let input = m.register_dab(&sample(50.0, 0.0, 1.0));
    assert!(approx(opt.size_like_value(&input, &m, false), 0.0));
    let input = m.register_dab(&sample(200.0, 0.0, 1.0));
    assert!(approx(opt.size_like_value(&input, &m, false), 0.5));
    let input = m.register_dab(&sample(400.0, 0.0, 1.0));
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0)); // saturou
}

#[test]
fn fuzzy_per_stroke_is_stable_per_dab_varies() {
    let mut m = StrokeMetrics::new(7);
    let mut opt = CurveOption::new("Size");
    let mut sd = SensorData::new(SensorId::FuzzyPerStroke);
    sd.is_active = true;
    opt.sensors.push(sd);

    let i1 = m.register_dab(&sample(0.0, 0.0, 1.0));
    let i2 = m.register_dab(&sample(10.0, 0.0, 1.0));
    let v1 = opt.size_like_value(&i1, &m, false);
    let v2 = opt.size_like_value(&i2, &m, false);
    assert!(approx(v1, v2)); // mesmo valor no traço inteiro

    // domínio aditivo mapeado de volta para 0..1
    assert!((0.0..=1.0).contains(&v1));

    // fuzzy per dab muda a cada dab
    assert!(i1.fuzzy_dab != i2.fuzzy_dab);
}

#[test]
fn time_sensor_has_a_source_now() {
    // Time deixou de ser stub: com timestamps iguais (0) o tempo decorrido
    // é 0, então o valor do sensor é 0 e não altera a pressão combinada.
    let (m, input) = two_dab_stroke(0.6);
    let mut opt = CurveOption::new("Size").with_pressure_default();
    let mut time = SensorData::new(SensorId::Time);
    time.is_active = true;
    opt.sensors.push(time);
    let combined = opt.size_like_value(&input, &m, false);
    assert!(combined.is_finite(), "combinado finito: {combined}");
    // O sensor Time existe e devolve valor (não None).
    let t = SensorData::new(SensorId::Time);
    assert!(
        t.raw_value(&input, &m, "x").is_some(),
        "Time tem fonte agora"
    );
}

#[test]
fn pressure_in_uses_stroke_max() {
    // primeiro dab com pressão máxima, segundo mais fraco: PressureIn
    // continua vendo o máximo do traço
    let (m, input) = two_dab_stroke(0.4);
    let mut opt = CurveOption::new("Size");
    let mut sd = SensorData::new(SensorId::PressureIn);
    sd.is_active = true;
    opt.sensors.push(sd);
    assert!(approx(opt.size_like_value(&input, &m, false), 1.0));
}

#[test]
fn rotation_like_wraps() {
    let (m, input) = two_dab_stroke(1.0);
    let opt = CurveOption::new("Rotation");
    // sem sensores: volta o ângulo base normalizado, envolvido em -1..1
    let v = opt.rotation_like_value(&input, &m, 0.75, false, 1.0, false);
    assert!(approx(v, wrap_value(1.5, -1.0, 1.0)));
    assert!(approx(v, -0.5));
}

#[test]
fn mirror_option_liga_no_limiar() {
    let (m, input) = two_dab_stroke(1.0);
    let mut mo = MirrorOption::new();
    assert_eq!(mo.apply(&input, &m), (false, false), "desmarcada é noop");
    mo.option.is_checked = true;
    mo.enable_horizontal = true;
    assert_eq!(
        mo.apply(&input, &m),
        (true, false),
        "strength default 1.0 liga"
    );
    mo.option.strength = 0.4;
    assert_eq!(
        mo.apply(&input, &m),
        (false, false),
        "abaixo de 0.5 não liga"
    );
    mo.option.strength = 1.0;
    mo.enable_vertical = true;
    assert_eq!(mo.apply(&input, &m), (true, true));
}

#[test]
fn krita_ids_match_preset_keys() {
    assert_eq!(SensorId::TiltDirection.krita_id(), "ascension");
    assert_eq!(SensorId::TiltElevation.krita_id(), "declination");
    assert_eq!(SensorId::FuzzyPerDab.krita_id(), "fuzzy");
}

#[test]
fn speed_sensor_tracks_distance_over_time() {
    let mut m = StrokeMetrics::new(1);
    let s = SensorData::new(SensorId::Speed);
    // Dab 1: origem, sem velocidade.
    let i0 = m.register_dab(&timed(0.0, 0.0, 0.0));
    assert!(approx(s.raw_value(&i0, &m, "x").unwrap(), 0.0));
    // Dab 2: 300 px em 5 ms → 60 px/ms, acima da escala cheia (30) → 1.0.
    let i1 = m.register_dab(&timed(300.0, 0.0, 5.0));
    assert!(
        approx(s.raw_value(&i1, &m, "x").unwrap(), 1.0),
        "rápido satura em 1"
    );
    // Dois dabs lentos seguidos: a média exponencial (alpha 0.5) cai de
    // 30 → 15 → 7.5 px/ms (passos de 0.05 px); escala cheia 30 → 0.25.
    m.register_dab(&timed(300.05, 0.0, 2005.0));
    let i3 = m.register_dab(&timed(300.10, 0.0, 3005.0));
    let v = s.raw_value(&i3, &m, "x").unwrap();
    assert!(v > 0.0 && v < 1.0, "velocidade cai ao desacelerar: {v}");
}

#[test]
fn speed_sensor_keeps_last_speed_below_min_distance() {
    // Krita `KisSpeedSmoother`: the speed only updates once the recent
    // window accumulates MORE than MIN_TRACKING_DISTANCE (5 px); below that
    // the last value is kept (the buffer is never reset per dab).
    let mut m = StrokeMetrics::new(1);
    let s = SensorData::new(SensorId::Speed);
    // (a) primeiro dab = 0.
    let i0 = m.register_dab(&timed(0.0, 0.0, 0.0));
    assert!(approx(s.raw_value(&i0, &m, "x").unwrap(), 0.0));
    // (b) 6 px em 6 ms → 1 px/ms → 1/30 (just over the 5 px gate).
    let i1 = m.register_dab(&timed(6.0, 0.0, 6.0));
    let v1 = s.raw_value(&i1, &m, "x").unwrap();
    assert!(approx(v1, 1.0 / 30.0), "6px/6ms: {v1}");
    // (c) numa métrica nova, um passo curto inicial (< 5 px recentes) NÃO
    // define a velocidade (mantém 0).
    let mut m2 = StrokeMetrics::new(1);
    let s2 = SensorData::new(SensorId::Speed);
    m2.register_dab(&timed(0.0, 0.0, 0.0));
    let a = m2.register_dab(&timed(2.0, 0.0, 10.0)); // 2 px em 10 ms: < 5 px
    assert!(
        approx(s2.raw_value(&a, &m2, "x").unwrap(), 0.0),
        "abaixo de 5 px não define velocidade"
    );
    // (d) mais 4 px (total 6 px, > 5) passa a definir a velocidade.
    let b = m2.register_dab(&timed(6.0, 0.0, 20.0));
    let vb = s2.raw_value(&b, &m2, "x").unwrap();
    assert!(vb > 0.0, "acima de 5 px define velocidade: {vb}");
}

#[test]
fn speed_sensor_dt_zero_is_safe() {
    // dt == 0 (mesmo timestamp): não pode dar NaN/inf.
    let mut m = StrokeMetrics::new(1);
    let s = SensorData::new(SensorId::Speed);
    m.register_dab(&timed(0.0, 0.0, 0.0));
    let i1 = m.register_dab(&timed(5.0, 0.0, 0.0)); // dt = 0, dist = 5
    let v = s.raw_value(&i1, &m, "x").unwrap();
    assert!(
        v.is_finite() && (0.0..=1.0).contains(&v),
        "dt=0 seguro: {v}"
    );
    // Vários dabs no mesmo instante continuam finitos.
    let i2 = m.register_dab(&timed(9.0, 0.0, 0.0));
    assert!(s.raw_value(&i2, &m, "x").unwrap().is_finite());
}

#[test]
fn time_sensor_accumulates_since_stroke_start() {
    let mut m = StrokeMetrics::new(1);
    let mut s = SensorData::new(SensorId::Time);
    s.length = 100; // janela de 100 ms
    let i0 = m.register_dab(&timed(0.0, 0.0, 1000.0));
    assert!(
        approx(s.raw_value(&i0, &m, "x").unwrap(), 0.0),
        "início = 0"
    );
    let i1 = m.register_dab(&timed(1.0, 0.0, 1050.0));
    assert!(
        approx(s.raw_value(&i1, &m, "x").unwrap(), 0.5),
        "50ms/100ms = 0.5"
    );
    let i2 = m.register_dab(&timed(2.0, 0.0, 1200.0));
    assert!(
        approx(s.raw_value(&i2, &m, "x").unwrap(), 1.0),
        "satura em 1"
    );
}

#[test]
fn time_sensor_safe_when_timestamp_stalls() {
    // Timestamp que não avança: tempo fica 0 (não negativo, sem NaN).
    let mut m = StrokeMetrics::new(1);
    let mut s = SensorData::new(SensorId::Time);
    s.length = 100;
    m.register_dab(&timed(0.0, 0.0, 500.0));
    let i1 = m.register_dab(&timed(1.0, 0.0, 500.0));
    let v = s.raw_value(&i1, &m, "x").unwrap();
    assert!(v.is_finite() && v >= 0.0, "timestamp parado: {v}");
}

#[test]
fn tangential_pressure_and_perspective_fallbacks_are_neutral() {
    let mut m = StrokeMetrics::new(1);
    // Sem roda de airbrush e sem grade: neutros, finitos.
    let input = m.register_dab(&sample(0.0, 0.0, 1.0));
    let tp = SensorData::new(SensorId::TangentialPressure);
    assert!(approx(tp.raw_value(&input, &m, "x").unwrap(), 0.0));
    let pe = SensorData::new(SensorId::Perspective);
    assert!(approx(pe.raw_value(&input, &m, "x").unwrap(), 1.0));
    // Valores repassados do PenSample (quando o hardware fornecer).
    let mut s = sample(0.0, 0.0, 1.0);
    s.tangential_pressure = 0.6;
    s.perspective = 0.25;
    let input = m.register_dab(&s);
    assert!(approx(tp.raw_value(&input, &m, "x").unwrap(), 0.6));
    assert!(approx(pe.raw_value(&input, &m, "x").unwrap(), 0.25));
    // NaN no input → fallback neutro, nunca NaN.
    let mut bad = sample(0.0, 0.0, 1.0);
    bad.tangential_pressure = f32::NAN;
    bad.perspective = f32::NAN;
    let input = m.register_dab(&bad);
    assert!(tp.raw_value(&input, &m, "x").unwrap().is_finite());
    assert!(pe.raw_value(&input, &m, "x").unwrap().is_finite());
}
