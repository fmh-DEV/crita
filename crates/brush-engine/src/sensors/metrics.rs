use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;

use super::eval::{dist_is_known, splitmix64, to_unit};
use super::types::SensorInput;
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
    pub(super) pressure_smoothed: Option<f32>,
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
