//! Sensores dinâmicos e curve options — port de
//! plugins/paintops/libpaintop (KisDynamicSensor*, KisCurveOption,
//! KisSensorData; Krita: Cyrille Berger, Lukáš Tvrdý, Dmitry Kazakov,
//! Boudewijn Rempt, Silvio Heinrich) e das fórmulas de tilt de
//! libs/image/brushengine/kis_paint_information.cc (tiltDirection/
//! tiltElevation). Original GPL-2.0-or-later; o projeto é GPL-3.0-or-later.
//!
//! Sensores são infraestrutura COMUM a todas as engines — nenhuma paint op
//! implementa pressure/tilt/rotation por conta própria. Cada parâmetro
//! dinâmico de um preset (Size, Opacity, Flow...) é um `CurveOption`:
//! strength escalar + sensores ativos, cada um com sua curva (ou uma curva
//! comum), combinados pelo `CurveMode` — o "Enable Pen Settings" do brush
//! editor do Krita.
//!
//! Divergências conscientes nesta etapa (entradas sem fonte retornam None
//! e o sensor é IGNORADO na combinação — no Krita elas sempre existem no
//! KisPaintInformation):
//! - `Speed`/`Time`: PenSample não carrega timestamp — chegam com
//!   crates/input (ADR-0003);
//! - `TangentialPressure`: roda de airbrush, sem fonte de input ainda;
//! - `Perspective`: depende da grade de perspectiva do documento;
//! - hovering mode não existe no core (`hovering` vem sempre false);
//! - DrawingAngle: `lockedAngleMode` (ângulo travado no início do traço) e
//!   `fanCorners` (dabs extras com o ângulo interpolado na quina) portados.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::curve::{interpolate_linear, CubicCurve};
use std::collections::VecDeque;

use crate::pen::PenSample;

/// Pixels por milissegundo que correspondem a velocidade == 1.0 no sensor
/// Speed (saturação). Krita 6 normaliza por `maxAllowedSpeedValue`
/// (KisPaintingInformationBuilder, default 30 px/ms); valores acima disso
/// já são "cheio".
const SPEED_FULL_SCALE: f64 = 30.0;

/// Krita `kis_speed_smoother.cpp` defaults: distance history (MAX_SMOOTH_HISTORY),
/// time-diff rolling window (`KisFilteredRollingMean(200, 0.8)`), the
/// `speedValueSmoothing` sample gate and the tracking-distance gate.
const SPEED_MAX_HISTORY: usize = 512;
const SPEED_TIME_WINDOW: usize = 200;
const SPEED_TIME_EFFECTIVE_PORTION: f64 = 0.8;
const SPEED_SMOOTHING_SAMPLES: usize = 3;
const SPEED_MIN_TRACKING_DISTANCE: f64 = 5.0;

/// Krita `KisFilteredRollingMean::filteredMean`: drop the top/bottom
/// `(1 - effective_portion) / 2` of the samples, then average the rest.
fn filtered_rolling_mean(buf: &VecDeque<f64>, effective_portion: f64) -> f64 {
    let mut v: Vec<f64> = buf
        .iter()
        .copied()
        .filter(|x| x.is_finite() && *x >= 0.0)
        .collect();
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let cut = ((v.len() as f64) * (1.0 - effective_portion) * 0.5).floor() as usize;
    let v = if cut * 2 >= v.len() {
        &v[..]
    } else {
        &v[cut..v.len() - cut]
    };
    v.iter().sum::<f64>() / v.len() as f64
}

/// Sensores do Krita (KisDynamicSensorIds). As strings são os ids usados
/// nos presets .kpp — incluindo os legados "ascension"/"declination" para
/// tilt direction/elevation (compatibilidade com presets antigos).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SensorId {
    Pressure,
    PressureIn,
    TangentialPressure,
    DrawingAngle,
    XTilt,
    YTilt,
    TiltDirection,
    TiltElevation,
    Rotation,
    FuzzyPerDab,
    FuzzyPerStroke,
    Speed,
    Fade,
    Distance,
    Time,
    Perspective,
}

impl SensorId {
    /// Id usado na serialização .kpp (Krita: KoID).
    pub fn krita_id(&self) -> &'static str {
        match self {
            SensorId::Pressure => "pressure",
            SensorId::PressureIn => "pressurein",
            SensorId::TangentialPressure => "tangentialpressure",
            SensorId::DrawingAngle => "drawingangle",
            SensorId::XTilt => "xtilt",
            SensorId::YTilt => "ytilt",
            SensorId::TiltDirection => "ascension",
            SensorId::TiltElevation => "declination",
            SensorId::Rotation => "rotation",
            SensorId::FuzzyPerDab => "fuzzy",
            SensorId::FuzzyPerStroke => "fuzzystroke",
            SensorId::Speed => "speed",
            SensorId::Fade => "fade",
            SensorId::Distance => "distance",
            SensorId::Time => "time",
            SensorId::Perspective => "perspective",
        }
    }

    /// Sensores aditivos trabalham no domínio -1..1 e SOMAM no resultado
    /// (Krita: KisDynamicSensor::isAdditive).
    pub fn is_additive(&self) -> bool {
        matches!(
            self,
            SensorId::Rotation
                | SensorId::TiltDirection
                | SensorId::FuzzyPerDab
                | SensorId::FuzzyPerStroke
        )
    }

    /// Sensor de rotação absoluta: substitui o ângulo base em vez de
    /// escalar (Krita: KisDynamicSensor::isAbsoluteRotation — só o
    /// drawingangle).
    pub fn is_absolute_rotation(&self) -> bool {
        matches!(self, SensorId::DrawingAngle)
    }
}

/// Dados de um sensor num preset (Krita: KisSensorData /
/// KisSensorWithLengthData / KisDrawingAngleSensorData). `length`/
/// `is_periodic` só valem para Fade/Distance/Time; `angle_offset` só para
/// DrawingAngle — o Krita modela isso com subclasses; aqui é um struct só.
#[derive(Clone, Debug, PartialEq)]
pub struct SensorData {
    pub id: SensorId,
    /// Curva própria do sensor (usada quando a opção não compartilha uma
    /// curva comum — Krita: useSameCurve = false).
    pub curve: CubicCurve,
    pub is_active: bool,
    /// Comprimento do domínio (Krita: length = 30). Fade: em dabs;
    /// Distance: em px; Time (Krita: tag "duration"): em ms.
    pub length: i32,
    /// Reinicia o domínio ao completar `length` (Krita: isPeriodic).
    pub is_periodic: bool,
    /// Offset do DrawingAngle, em graus (Krita: angleOffset).
    pub angle_offset: f64,
    /// Trava o ângulo no início do traço (Krita: lockedAngleMode).
    pub locked_angle_mode: bool,
    /// Preenche a quina com dabs de ângulo intermediário (Krita:
    /// fanCornersEnabled + fanCornersStep).
    pub fan_corners: bool,
    /// Passo do fan, em graus (Krita: fanCornersStep, default 30).
    pub fan_corners_step: i32,
}

impl SensorData {
    pub fn new(id: SensorId) -> SensorData {
        SensorData {
            id,
            curve: CubicCurve::default(),
            is_active: false,
            length: 30,
            is_periodic: false,
            angle_offset: 0.0,
            locked_angle_mode: false,
            fan_corners: false,
            fan_corners_step: 30,
        }
    }
}

/// Como os valores de múltiplos sensores escalares combinam (Krita:
/// curveMode; multiply = 0 é o default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CurveMode {
    #[default]
    Multiply,
    Add,
    Max,
    Min,
    Difference,
}

impl CurveMode {
    /// Krita: `<id>curveMode` inteiro no preset.
    pub fn from_int(v: i32) -> CurveMode {
        match v {
            1 => CurveMode::Add,
            2 => CurveMode::Max,
            3 => CurveMode::Min,
            4 => CurveMode::Difference,
            _ => CurveMode::Multiply,
        }
    }
}

/// Entradas dos sensores para UM dab — o que o KisPaintInformation fornece
/// no Krita, derivado de PenSample + acumulados do traço (StrokeMetrics).
/// Campos temporais (speed/time) não existem até PenSample carregar
/// timestamp; os sensores correspondentes são ignorados até lá.
#[derive(Clone, Copy, Debug)]
pub struct SensorInput {
    pub sample: PenSample,
    /// Krita: isHoveringMode (sem hover no core ainda — sempre false).
    pub hovering: bool,
    /// Maior pressão do traço até aqui (Krita: maxPressure — usada pelo
    /// PressureIn).
    pub max_pressure: f32,
    /// Direção do traço em radianos, atan2(dy, dx) com y para baixo
    /// (Krita: drawingAngle). 0 no primeiro dab (fallback do Krita).
    pub drawing_angle: f64,
    /// Ângulo travado no início do traço (Krita: lockedDrawingAngle).
    pub locked_angle: Option<f64>,
    /// Comprimento do traço em px ANTES deste dab (Krita:
    /// totalStrokeLength).
    pub stroke_length: f64,
    /// Dabs pintados antes deste (Krita: currentDabSeqNo — usado pelo Fade).
    pub dab_seq_no: u32,
    /// Sorteio 0..1 deste dab (Krita: randomSource->generateNormalized).
    pub fuzzy_dab: f64,
    /// Velocidade instantânea suavizada 0..1 (Krita: drawingSpeed), das
    /// amostras recentes (dist/dt). 0 quando não há movimento/tempo.
    pub speed: f64,
    /// Tempo decorrido desde o início do traço em ms (Krita: currentTime),
    /// com guarda para timestamp que não avança.
    pub stroke_time_ms: f64,
}

/// Acumulados do traço que alimentam os sensores (Krita:
/// KisDistanceInformation + KisRandomSource/KisPerStrokeRandomSource).
/// Compartilhado por todas as engines; um por traço. Clone permite "espiar"
/// o valor dos sensores sem registrar o dab (usado no cálculo do spacing).
#[derive(Clone)]
pub struct StrokeMetrics {
    rng_dab: u64,
    seed_stroke: u64,
    per_stroke: RefCell<HashMap<String, f64>>,
    max_pressure: f32,
    total_length: f64,
    dab_count: u32,
    last_pos: Option<(f32, f32)>,
    last_angle: f64,
    locked_angle: Option<f64>,
    /// Última amostra registrada (Krita: a paint info anterior do mix).
    last_sample: Option<PenSample>,
    /// Tempo do início do traço em ms (primeiro dab com timestamp).
    start_time_ms: Option<f64>,
    /// Tempo do último dab em ms (para dt e stroke_time).
    last_time_ms: Option<f64>,
    /// Distâncias/tempos recentes (Krita `KisSpeedSmoother` janelas de
    /// distância e de dt; nunca zeradas por dab, só no início do stroke).
    speed_distances: VecDeque<f64>,
    speed_time_diffs: VecDeque<f64>,
    /// Velocidade crua (px/ms) da última medição; normalizada ao sair em
    /// `Speed`. Krita: rolling window (não zera por dab).
    speed_smoothed: f64,
    /// Passa-baixa da pressão entre dabs (Krita: sensor smoothing). Em traço
    /// lento cada evento curto traz poucos dabs, e o ruído de pressão por
    /// evento vira salto de dab; suavizar remove isso. None = sem amostra.
    pressure_smoothed: Option<f32>,
    /// Cursor for `.gih` Incremental frame selection (advances per dab only when
    /// the tip is a multi-frame hose).
    gih_counter: u32,
}

impl StrokeMetrics {
    /// Current `.gih` incremental frame cursor (read by the paintop).
    pub fn gih_counter(&self) -> u32 {
        self.gih_counter
    }

    /// Advances the `.gih` incremental cursor by one and returns the previous.
    pub fn next_gih_counter(&mut self) -> u32 {
        let c = self.gih_counter;
        self.gih_counter = self.gih_counter.wrapping_add(1);
        c
    }

    /// `seed` inicializa o RNG do traço (Krita: o stroke semeia o
    /// KisRandomSource). Determinístico: mesma seed, mesma sequência.
    pub fn new(seed: u64) -> StrokeMetrics {
        StrokeMetrics {
            rng_dab: seed | 1, // xorshift não pode partir de 0
            seed_stroke: seed,
            per_stroke: RefCell::new(HashMap::new()),
            max_pressure: 0.0,
            total_length: 0.0,
            dab_count: 0,
            last_pos: None,
            last_angle: 0.0,
            locked_angle: None,
            last_sample: None,
            start_time_ms: None,
            last_time_ms: None,
            speed_distances: VecDeque::new(),
            speed_time_diffs: VecDeque::new(),
            speed_smoothed: 0.0,
            pressure_smoothed: None,
            gih_counter: 0,
        }
    }

    pub fn total_length(&self) -> f64 {
        self.total_length
    }

    pub fn dab_count(&self) -> u32 {
        self.dab_count
    }

    /// Ângulo do último dab (Krita: lastDrawingAngle).
    pub fn last_angle(&self) -> f64 {
        self.last_angle
    }

    /// Última posição registrada (Krita: lastPosition).
    pub fn last_pos(&self) -> Option<(f32, f32)> {
        self.last_pos
    }

    /// Última amostra registrada, para interpolar pressão/tilt no segmento
    /// (Krita: KisPaintInformation::mix).
    pub fn last_sample(&self) -> Option<PenSample> {
        self.last_sample
    }

    /// Registra um dab e produz as entradas dos sensores para ele. Chamado
    /// uma vez por dab pela engine (Krita: registerPaintedDab).
    pub fn register_dab(&mut self, sample: &PenSample) -> SensorInput {
        self.register_dab_angled(sample, None)
    }

    /// Like `register_dab`, but forces the drawing angle (Krita: a fan-corner
    /// dab overrides the angle instead of using the segment's). `None` keeps
    /// the computed angle.
    pub fn register_dab_angled(
        &mut self,
        sample: &PenSample,
        angle_override: Option<f64>,
    ) -> SensorInput {
        let (x, y) = sample.pos;
        // Distância entre dabs (px) desde o dab anterior — decide o alpha do
        // filtro de pressão (abaixo).
        let step_dist = match self.last_pos {
            Some((lx, ly)) => {
                let dx = (x - lx) as f64;
                let dy = (y - ly) as f64;
                (dx * dx + dy * dy).sqrt()
            }
            None => 0.0,
        };
        // Krita: sensor smoothing — passa-baixa da pressão entre dabs. Amortece
        // o ruído de pressão que vira salto de matiz/valor de um dab para o
        // outro (visível com Opacity 100% e pincel grande). Medição (brush 77,
        // Hue+Pressure): filtrar mais é mais liso em traço RÁPIDO *e* LENTO
        // (0.25 → ~2.8°/2.3° de salto de matiz por dab; alpha 0.85/1.0 →
        // 5–9°, "gomado"). O único custo de 0.25 é ~1 px de atraso na
        // transição de pressão (imperceptível); reduzir o filtro em velocidade
        // alta (alpha→1) PIOROU. Por isso: alpha fixo leve (sem gate por
        // velocidade, que só aumentava o degrau no rápido).
        let alpha = 0.25f32;
        let pressure = match self.pressure_smoothed {
            None => {
                self.pressure_smoothed = Some(sample.pressure);
                sample.pressure
            }
            Some(prev) => {
                let p = prev + (sample.pressure - prev) * alpha;
                self.pressure_smoothed = Some(p);
                p
            }
        };
        let mut eff = *sample;
        eff.pressure = pressure;
        let sample = &eff;
        let mut drawing_angle = self.last_angle;
        let stroke_length = self.total_length;
        if let Some((lx, ly)) = self.last_pos {
            let dx = (x - lx) as f64;
            let dy = (y - ly) as f64;
            // Krita: directionBetweenPoints cai no ângulo anterior quando
            // os pontos coincidem
            if step_dist >= 1e-6 {
                drawing_angle = dy.atan2(dx);
                self.total_length += step_dist;
            }
        }
        // Krita: lockCurrentDrawingAngle trava o primeiro ângulo válido do
        // traço (o segundo dab define a direção).
        if self.locked_angle.is_none() && dist_is_known(&self.last_pos, (x, y)) {
            self.locked_angle = Some(drawing_angle);
        }
        if let Some(a) = angle_override {
            drawing_angle = a;
        }
        // --- Speed / Time (Krita: KisStrokeSpeedMeasurer + currentTime) ---
        // Tempo do traço a partir do primeiro timestamp válido; guarda para um
        // timestamp que não avança (dt <= 0 contribui 0, nunca NaN/inf).
        let now = sample.time_ms;
        let start = *self.start_time_ms.get_or_insert(now);
        let dt = match self.last_time_ms {
            Some(prev) => (now - prev).max(0.0),
            None => 0.0,
        };
        self.last_time_ms = Some(now);
        let stroke_time_ms = (now - start).max(0.0);
        // Krita `KisSpeedSmoother::getNextSpeedImpl`: first sample → speed 0;
        // afterwards keep a rolling distance/dt window (NOT reset per dab) and
        // recompute only once the recency gate passes.
        if self.speed_distances.is_empty() && dt == 0.0 {
            // Krita: first point (`lastPoint.isNull()`) → speed 0, not buffered.
            self.speed_smoothed = 0.0;
        } else {
            self.speed_distances.push_back(step_dist);
            while self.speed_distances.len() > SPEED_MAX_HISTORY {
                self.speed_distances.pop_front();
            }
            self.speed_time_diffs.push_back(dt);
            while self.speed_time_diffs.len() > SPEED_TIME_WINDOW {
                self.speed_time_diffs.pop_front();
            }
            let avg_dt =
                filtered_rolling_mean(&self.speed_time_diffs, SPEED_TIME_EFFECTIVE_PORTION);
            let mut items = 0usize;
            let mut total_dist = 0.0f64;
            let mut total_time = 0.0f64;
            for d in self.speed_distances.iter().rev() {
                items += 1;
                total_dist += *d;
                total_time += avg_dt;
                if items > SPEED_SMOOTHING_SAMPLES && total_dist > SPEED_MIN_TRACKING_DISTANCE {
                    break;
                }
            }
            if total_time > 0.0 && total_dist > SPEED_MIN_TRACKING_DISTANCE {
                self.speed_smoothed = total_dist / total_time;
            }
            if self.speed_smoothed < 0.0 || !self.speed_smoothed.is_finite() {
                self.speed_smoothed = 0.0;
            }
        }
        // Normaliza px/ms → 0..1, saturando (Krita `maxAllowedSpeedValue` 30).
        let speed = (self.speed_smoothed / SPEED_FULL_SCALE).clamp(0.0, 1.0);

        self.last_pos = Some((x, y));
        self.last_angle = drawing_angle;
        self.max_pressure = self.max_pressure.max(sample.pressure);
        self.last_sample = Some(*sample);
        let dab_seq_no = self.dab_count;
        self.dab_count += 1;

        SensorInput {
            sample: *sample,
            hovering: false,
            max_pressure: self.max_pressure,
            drawing_angle,
            locked_angle: self.locked_angle,
            stroke_length,
            dab_seq_no,
            fuzzy_dab: self.random_normalized(),
            speed,
            stroke_time_ms,
        }
    }

    /// Valor aleatório fixo do traço para a chave (Krita:
    /// KisPerStrokeRandomSource::generateNormalized(key) — mesmo valor em
    /// todos os dabs do traço, distinto por chave e por traço).
    pub fn per_stroke_random(&self, key: &str) -> f64 {
        if let Some(v) = self.per_stroke.borrow().get(key) {
            return *v;
        }
        // FNV-1a da chave, combinada com a seed do traço via splitmix64
        let mut h = 0xcbf29ce484222325u64;
        for b in key.as_bytes() {
            h = (h ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
        let v = to_unit(splitmix64(h ^ self.seed_stroke));
        self.per_stroke.borrow_mut().insert(key.to_string(), v);
        v
    }

    /// Próximo sorteio uniforme 0..1 do traço (Krita:
    /// randomSource()->generateNormalized()). Consome a sequência; opções
    /// que sorteiam no apply (Scatter) chamam uma vez por eixo.
    pub fn random_normalized(&mut self) -> f64 {
        // xorshift64* — determinístico por traço (Krita usa taus88; a
        // sequência exata não é compatível, o comportamento é)
        let mut x = self.rng_dab;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_dab = x;
        to_unit(x.wrapping_mul(0x2545F4914F6CDD1D))
    }
}

/// Whether the stroke moved between the last position and `now`: Krita falls
/// back to the previous angle when the points coincide.
fn dist_is_known(last: &Option<(f32, f32)>, now: (f32, f32)) -> bool {
    match last {
        Some((lx, ly)) => ((now.0 - lx) as f64).hypot((now.1 - ly) as f64) >= 1e-6,
        None => false,
    }
}

fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

fn to_unit(u: u64) -> f64 {
    (u >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

/// Krita: KisDynamicSensor::scalingToAdditive.
pub fn scaling_to_additive(x: f64) -> f64 {
    -1.0 + 2.0 * x
}

/// Krita: KisDynamicSensor::additiveToScaling.
pub fn additive_to_scaling(x: f64) -> f64 {
    0.5 * (1.0 + x)
}

/// Krita: KisAlgebra2D::wrapValue — envolve value em [min, max).
pub fn wrap_value(value: f64, min: f64, max: f64) -> f64 {
    min + (value - min).rem_euclid(max - min)
}

/// Krita: KisAlgebra2D::signPZ (zero conta como positivo).
fn sign_pz(v: f64) -> f64 {
    if v < 0.0 {
        -1.0
    } else {
        1.0
    }
}

/// Tilt do sample em graus no domínio do Krita (-60..60 por eixo).
/// PenSample carrega tilt normalizado -1..1; a conversão para o domínio
/// .kpp/Krita é ×60 na fronteira (ADR-0003).
fn tilt_degrees(sample: &PenSample) -> (f64, f64) {
    (
        f64::from(sample.tilt.0) * 60.0,
        f64::from(sample.tilt.1) * 60.0,
    )
}

/// Port de KisPaintInformation::tiltDirection(info, normalize = true),
/// sem o tiltDirectionOffset de canvas (não existe no core ainda).
fn tilt_direction(sample: &PenSample) -> f64 {
    let (xt, yt) = tilt_degrees(sample);
    let dir = if xt.abs() < 1e-6 && yt.abs() < 1e-6 {
        // caneta vertical: posição neutra "3 horas" (doc do Krita)
        -sign_pz(xt) * sign_pz(yt) * std::f64::consts::FRAC_PI_2
    } else {
        f64::atan2(-xt, yt)
    };
    dir / (2.0 * std::f64::consts::PI) + 0.5
}

/// Port de KisPaintInformation::tiltElevation(info, 60, 60, normalize).
fn tilt_elevation(sample: &PenSample) -> f64 {
    let (xt, yt) = tilt_degrees(sample);
    let xt = (xt / 60.0).clamp(-1.0, 1.0);
    let yt = (yt / 60.0).clamp(-1.0, 1.0);
    let e = if xt.abs() > yt.abs() {
        (1.0 + yt * yt).sqrt()
    } else {
        (1.0 + xt * xt).sqrt()
    };
    let cos_alpha = (xt * xt + yt * yt).sqrt() / e;
    cos_alpha.acos() / (std::f64::consts::PI * 0.5)
}

impl SensorData {
    /// Valor bruto do sensor (Krita: KisDynamicSensor::value). None =
    /// entrada ainda sem fonte no core (ver cabeçalho do módulo).
    fn raw_value(
        &self,
        input: &SensorInput,
        metrics: &StrokeMetrics,
        option_id: &str,
    ) -> Option<f64> {
        let sample = &input.sample;
        match self.id {
            SensorId::Pressure => Some(f64::from(sample.pressure)),
            SensorId::PressureIn => Some(if !input.hovering {
                f64::from(input.max_pressure)
            } else {
                0.0
            }),
            SensorId::XTilt => {
                let (xt, _) = tilt_degrees(sample);
                Some(1.0 - xt.abs() / 60.0)
            }
            SensorId::YTilt => {
                let (_, yt) = tilt_degrees(sample);
                Some(1.0 - yt.abs() / 60.0)
            }
            SensorId::TiltDirection => Some(scaling_to_additive(tilt_direction(sample))),
            SensorId::TiltElevation => Some(tilt_elevation(sample)),
            SensorId::Rotation => Some(f64::from(sample.rotation.to_degrees()) / 180.0),
            SensorId::DrawingAngle => {
                let angle = if self.locked_angle_mode {
                    input.locked_angle.unwrap_or(input.drawing_angle)
                } else {
                    input.drawing_angle
                };
                let mut v = 0.5 + angle / (2.0 * std::f64::consts::PI) + self.angle_offset / 360.0;
                if v > 1.0 {
                    v -= 1.0;
                }
                Some(v)
            }
            SensorId::FuzzyPerDab => Some(if input.hovering {
                0.0
            } else {
                2.0 * input.fuzzy_dab - 1.0
            }),
            SensorId::FuzzyPerStroke => Some(if input.hovering {
                0.0
            } else {
                let key = format!("{}FuzzyStroke", option_id);
                2.0 * metrics.per_stroke_random(&key) - 1.0
            }),
            SensorId::Fade => {
                if input.hovering {
                    return Some(1.0);
                }
                let length = self.length.max(1) as u32;
                let current = if self.is_periodic {
                    input.dab_seq_no % length
                } else {
                    input.dab_seq_no.min(length)
                };
                Some(f64::from(current) / f64::from(length))
            }
            SensorId::Distance => {
                if input.hovering {
                    return Some(1.0);
                }
                let length = f64::from(self.length.max(1));
                let distance = if self.is_periodic {
                    input.stroke_length % length
                } else {
                    input.stroke_length.min(length)
                };
                Some(distance / length)
            }
            // Velocidade instantânea suavizada, 0..1 (Krita: drawingSpeed).
            SensorId::Speed => Some(input.speed.clamp(0.0, 1.0)),
            // Tempo desde o início do traço, normalizado pela "duração" da
            // curva (Krita: KisDynamicSensorTime — min(currentTime, length) /
            // length; periódico usa fmod). `length` vem do KurveOption; 1 = sem
            // janela → satura em 1.
            SensorId::Time => {
                if input.hovering {
                    return Some(1.0);
                }
                let length = f64::from(self.length.max(1));
                let t = if self.is_periodic {
                    input.stroke_time_ms % length
                } else {
                    input.stroke_time_ms.min(length)
                };
                Some((t / length).clamp(0.0, 1.0))
            }
            // Roda de airbrush -1..1 (Krita: tangentialPressure). O backend
            // nativo ainda não expõe a roda; PenSample traz 0 neutro nesse caso.
            SensorId::TangentialPressure => {
                let v = f64::from(sample.tangential_pressure);
                Some(if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                })
            }
            // Perspectiva 0..1 (Krita: perspective). Sem grade de perspectiva
            // no Crita ainda: PenSample.perspective é 1.0 (neutro). Ponto de
            // integração: quando houver a grade, preencher aqui.
            SensorId::Perspective => {
                let v = f64::from(sample.perspective);
                Some(if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    1.0
                })
            }
        }
    }

    /// Valor com a curva aplicada (Krita: KisDynamicSensor::parameter).
    /// `common` é a curva comum da opção quando useSameCurve está ligado.
    fn parameter(
        &self,
        common: Option<&CubicCurve>,
        input: &SensorInput,
        metrics: &StrokeMetrics,
        option_id: &str,
    ) -> Option<f64> {
        let raw = self.raw_value(input, metrics, option_id)?;
        let curve = common.unwrap_or(&self.curve);
        // Krita: curva identidade é pulada (valor cru)
        if curve.is_identity() {
            return Some(raw);
        }
        let scaled = if self.id.is_additive() {
            additive_to_scaling(raw)
        } else if self.id.is_absolute_rotation() {
            wrap_value(raw + 0.5, 0.0, 1.0)
        } else {
            raw
        };
        let y = interpolate_linear(scaled, &curve.float_transfer(256));
        Some(if self.id.is_additive() {
            scaling_to_additive(y)
        } else if self.id.is_absolute_rotation() {
            wrap_value(y + 0.5, 0.0, 1.0)
        } else {
            y
        })
    }
}

/// Componentes do valor de uma opção dinâmica (Krita:
/// KisCurveOption::ValueComponents).
#[derive(Clone, Copy, Debug)]
pub struct ValueComponents {
    /// Soma dos sensores aditivos, no domínio -1..1.
    pub additive: f64,
    pub has_additive: bool,
    /// Offset absoluto (sensores de rotação absoluta, ex: DrawingAngle).
    pub absolute_offset: f64,
    pub has_absolute_offset: bool,
    /// Fator multiplicativo combinado dos demais sensores.
    pub scaling: f64,
    pub has_scaling: bool,
    /// Strength da opção (ou 1.0 quando não aplicada).
    pub constant: f64,
    pub min: f64,
    pub max: f64,
}

impl Default for ValueComponents {
    fn default() -> Self {
        ValueComponents {
            additive: 0.0,
            has_additive: false,
            absolute_offset: 0.0,
            has_absolute_offset: false,
            scaling: 1.0,
            has_scaling: false,
            constant: 1.0,
            min: 0.0,
            max: 1.0,
        }
    }
}

impl ValueComponents {
    /// Valor final para opções "de tamanho" (Size, Opacity, Flow...):
    /// strength × offset × scaling × parte aditiva, limitado a [min, max]
    /// (Krita: ValueComponents::sizeLikeValue).
    pub fn size_like_value(&self) -> f64 {
        let offset = if self.has_absolute_offset {
            self.absolute_offset
        } else {
            1.0
        };
        let scaling = if self.has_scaling { self.scaling } else { 1.0 };
        let additive = if self.has_additive {
            additive_to_scaling(self.additive)
        } else {
            1.0
        };
        (self.constant * offset * scaling * additive).clamp(self.min, self.max)
    }

    /// Valor final para opções de rotação (Rotation do brush tip):
    /// resultado no domínio -1..1, onde 1 = meia volta (Krita:
    /// ValueComponents::rotationLikeValue).
    pub fn rotation_like_value(
        &self,
        normalized_base_angle: f64,
        absolute_axes_flipped: bool,
        scaling_part_coeff: f64,
        disable_scaling_part: bool,
    ) -> f64 {
        let offset = if !self.has_absolute_offset {
            normalized_base_angle
        } else if absolute_axes_flipped {
            0.5 - self.absolute_offset
        } else {
            self.absolute_offset
        };
        let scaling = if self.has_scaling && !disable_scaling_part {
            scaling_to_additive(self.scaling)
        } else {
            0.0
        };
        let additive = if self.has_additive {
            self.additive
        } else {
            0.0
        };
        let value = wrap_value(
            2.0 * offset + self.constant * (scaling_part_coeff * scaling + additive),
            -1.0,
            1.0,
        );
        if value.is_nan() {
            0.0
        } else {
            value
        }
    }
}

/// Opção dinâmica de um preset: strength + sensores com curvas (Krita:
/// KisCurveOption). Uma por parâmetro dinâmico da engine (Size, Opacity...).
#[derive(Clone, Debug, PartialEq)]
pub struct CurveOption {
    /// Id da opção ("Size", "Opacity"...) — prefixo das chaves no .kpp e
    /// chave do FuzzyPerStroke.
    pub id: String,
    /// Opção habilitada no preset (Krita: isChecked). A engine decide o
    /// que fazer quando false (normalmente: usa só a strength... ou nem
    /// aplica a opção — semântica da opção específica).
    pub is_checked: bool,
    /// Krita: useCurve ("Enable Pen Settings" do brush editor).
    pub use_curve: bool,
    /// Todos os sensores usam `common_curve` (Krita: useSameCurve, o
    /// "Share curve across all settings" do editor).
    pub use_same_curve: bool,
    pub curve_mode: CurveMode,
    pub common_curve: CubicCurve,
    /// Valor escalar da opção (Krita: strengthValue — o slider
    /// "Strength" do editor).
    pub strength: f64,
    pub strength_min: f64,
    pub strength_max: f64,
    pub sensors: Vec<SensorData>,
}

impl CurveOption {
    pub fn new(id: &str) -> CurveOption {
        CurveOption {
            id: id.to_string(),
            is_checked: true,
            use_curve: true,
            use_same_curve: true,
            curve_mode: CurveMode::default(),
            common_curve: CubicCurve::default(),
            strength: 1.0,
            strength_min: 0.0,
            strength_max: 1.0,
            sensors: Vec::new(),
        }
    }

    /// Configuração padrão do Krita: sensor Pressure ativo (Krita:
    /// KisKritaSensorData — sensorPressure.isActive = true).
    pub fn with_pressure_default(mut self) -> CurveOption {
        let mut pressure = SensorData::new(SensorId::Pressure);
        pressure.is_active = true;
        self.sensors.push(pressure);
        self
    }

    /// Port de KisCurveOption::computeValueComponents. Sensores sem fonte
    /// de dados (None) são ignorados — ver cabeçalho do módulo.
    pub fn compute_value_components(
        &self,
        input: &SensorInput,
        metrics: &StrokeMetrics,
        use_strength: bool,
    ) -> ValueComponents {
        let mut c = ValueComponents::default();

        if self.use_curve {
            let common = if self.use_same_curve {
                Some(&self.common_curve)
            } else {
                None
            };
            let mut scaling_values: Vec<f64> = Vec::new();
            for sensor in self.sensors.iter().filter(|s| s.is_active) {
                let Some(value) = sensor.parameter(common, input, metrics, &self.id) else {
                    continue;
                };
                if sensor.id.is_additive() {
                    c.additive += value;
                    c.has_additive = true;
                } else if sensor.id.is_absolute_rotation() {
                    c.absolute_offset = value;
                    c.has_absolute_offset = true;
                } else {
                    scaling_values.push(value);
                    c.has_scaling = true;
                }
            }

            if scaling_values.len() == 1 {
                c.scaling = scaling_values[0];
            } else if scaling_values.len() > 1 {
                c.scaling = match self.curve_mode {
                    CurveMode::Add => scaling_values.iter().sum(),
                    CurveMode::Max => scaling_values
                        .iter()
                        .cloned()
                        .fold(f64::NEG_INFINITY, f64::max),
                    CurveMode::Min => scaling_values.iter().cloned().fold(f64::INFINITY, f64::min),
                    CurveMode::Difference => {
                        let max = scaling_values
                            .iter()
                            .cloned()
                            .fold(f64::NEG_INFINITY, f64::max);
                        let min = scaling_values.iter().cloned().fold(f64::INFINITY, f64::min);
                        max - min
                    }
                    CurveMode::Multiply => scaling_values.iter().product(),
                };
            }
        }

        if use_strength {
            c.constant = self.strength;
        }
        c.min = self.strength_min;
        c.max = self.strength_max;
        c
    }

    /// Krita: KisCurveOption::computeSizeLikeValue.
    pub fn size_like_value(
        &self,
        input: &SensorInput,
        metrics: &StrokeMetrics,
        use_strength: bool,
    ) -> f64 {
        self.compute_value_components(input, metrics, use_strength)
            .size_like_value()
    }

    /// Krita: KisCurveOption::computeRotationLikeValue (sempre com
    /// strength aplicada).
    pub fn rotation_like_value(
        &self,
        input: &SensorInput,
        metrics: &StrokeMetrics,
        normalized_base_angle: f64,
        absolute_axes_flipped: bool,
        scaling_part_coeff: f64,
        disable_scaling_part: bool,
    ) -> f64 {
        self.compute_value_components(input, metrics, true)
            .rotation_like_value(
                normalized_base_angle,
                absolute_axes_flipped,
                scaling_part_coeff,
                disable_scaling_part,
            )
    }
}

/// Opção Mirror — port de plugins/paintops/libpaintop/KisMirrorOption.cpp
/// (Krita: Lukáš Tvrdý, Dmitry Kazakov). Um curve option cujo valor liga o
/// espelhamento do dab: resultado ≥ 0.5 liga. O espelho de CANVAS (painter
/// mirror) não existe no core — aqui é só o espelho do brush tip.
#[derive(Clone, Debug, PartialEq)]
pub struct MirrorOption {
    pub option: CurveOption,
    /// Espelhar na horizontal/vertical quando o sensor ligar (Krita:
    /// enableHorizontalMirror/enableVerticalMirror).
    pub enable_horizontal: bool,
    pub enable_vertical: bool,
}

impl MirrorOption {
    /// Default do Krita: opção desmarcada, os dois eixos desligados.
    pub fn new() -> MirrorOption {
        let mut option = CurveOption::new("Mirror");
        option.is_checked = false;
        MirrorOption {
            option,
            enable_horizontal: false,
            enable_vertical: false,
        }
    }

    /// (horizontal, vertical) para este dab (Krita: KisMirrorOption::apply,
    /// sem os incrementos de mirror de canvas, que não existem no core).
    pub fn apply(&self, input: &SensorInput, metrics: &StrokeMetrics) -> (bool, bool) {
        if !self.option.is_checked || !(self.enable_horizontal || self.enable_vertical) {
            return (false, false);
        }
        let on = self.option.size_like_value(input, metrics, true) >= 0.5;
        (on && self.enable_horizontal, on && self.enable_vertical)
    }
}

impl Default for MirrorOption {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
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
}
