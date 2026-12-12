//! Estabilização de traço (stroke stabilization) — port do
//! `KisToolFreehandHelper` do Krita
//! (`libs/ui/tool/kis_tool_freehand_helper.cpp`), fora do widget e fora do
//! paint op. O paint op recebe pontos já filtrados (`PenSample`), como no
//! Krita o `KisPaintOp` recebe `KisPaintInformation` depois do freehand helper.
//!
//! Modos (Krita: `KisSmoothingOptions::SmoothingType`; aqui por-brush, como o
//! CSP — cada preset carrega o seu, ver [`crate::paintops::PixelBrushParams`]):
//! - `None` — passa direto;
//! - `Basic` (SIMPLE_SMOOTHING) — Bézier por tangentes entre pontos;
//! - `Weighted` — média gaussiana ponderada por distância/pressão + Bézier;
//! - `Stabilizer` — fila com média uniforme de posição/sensores;
//! - `Pixel` (PIXEL_PERFECT) — trava no grid de pixel e adia o pixel
//!   "tentativo".
//!
//! Determinístico e incremental: alimentar os pontos em qualquer chunking dá a
//! mesma sequência de saída. O que o Krita faz com `QTimer` (poll do
//! estabilizador e delayed paint) fica com o host: o filtro é síncrono por
//! amostra. O `finish` completa a curva estabilizada/pixel tentativo.
//!
//! Fora do escopo: airbrush, desenho do "string" na UI, e `drawingSpeed`
//! normalizada — a velocidade chega pronta em [`StrokeSample::speed`] (0..1),
//! calculada na normalização de input (ADR-0002).

use std::collections::VecDeque;

use crate::pen::PenSample;

/// Sanitiza uma amostra na fronteira do filtro: posição inválida volta
/// `None` (o ponto é descartado), e `pressure/tilt/rotation` são limitados
/// para não propagar NaN/Inf para os sensores (size/opacity/ratio). Input
/// válido passa inalterado — sem mudança de pixel.
fn sanitize(mut pen: PenSample) -> Option<PenSample> {
    if !(pen.pos.0.is_finite() && pen.pos.1.is_finite()) {
        return None;
    }
    pen.pressure = if pen.pressure.is_finite() {
        pen.pressure.clamp(0.0, 1.0)
    } else {
        1.0
    };
    pen.tilt = (
        if pen.tilt.0.is_finite() {
            pen.tilt.0.clamp(-1.0, 1.0)
        } else {
            0.0
        },
        if pen.tilt.1.is_finite() {
            pen.tilt.1.clamp(-1.0, 1.0)
        } else {
            0.0
        },
    );
    pen.rotation = if pen.rotation.is_finite() {
        pen.rotation
    } else {
        0.0
    };
    Some(pen)
}

/// Modo de suavização, na ordem e com os nomes do Krita.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StabilizationMode {
    #[default]
    None,
    Basic,
    Weighted,
    Stabilizer,
    Pixel,
}

impl StabilizationMode {
    pub fn name(self) -> &'static str {
        match self {
            StabilizationMode::None => "None",
            StabilizationMode::Basic => "Basic",
            StabilizationMode::Weighted => "Weighted",
            StabilizationMode::Stabilizer => "Stabilizer",
            StabilizationMode::Pixel => "Pixel",
        }
    }
}

/// Opções de suavização — port de `KisStabilization`
/// (`libs/ui/tool/kis_smoothing_options.h`) com os defaults do `KisConfig`
/// (`libs/ui/kis_config.cc`).
#[derive(Clone, Debug, PartialEq)]
pub struct Stabilization {
    pub mode: StabilizationMode,
    /// `smoothnessDistanceMin` (50 px): distância com traço rápido.
    pub smoothness_distance_min: f32,
    /// `smoothnessDistanceMax` (50 px): distância com traço lento.
    pub smoothness_distance_max: f32,
    /// `smoothnessDistanceKeepAspectRatio` (true) — UI.
    pub keep_aspect_ratio: bool,
    /// `tailAggressiveness` (0.15): puxa a cauda no fim.
    pub tail_aggressiveness: f32,
    /// `smoothPressure` (false).
    pub smooth_pressure: bool,
    /// `useScalableDistance` (true).
    pub scalable_distance: bool,
    /// `delayDistance` (50) do STABILIZER.
    pub delay_distance: f32,
    /// `useDelayDistance` (true).
    pub use_delay_distance: bool,
    /// `finishStabilizedCurve` (true).
    pub finish_stabilized_curve: bool,
    /// `stabilizeSensors` (true).
    pub stabilize_sensors: bool,
    /// `snapToAssistants` (Basic/Pixel no Krita, false) — a UI expõe; ainda
    /// não há assistentes no engine, então fica só como configuração do preset.
    pub snap_to_assistants: bool,
    /// STABILIZER: amostras (nº de pontos na fila) a velocidade mínima/suave.
    /// Krita: `sampleCountMin` (1) / `sampleCountMax` (`stabilizerSampleSize`,
    /// do KisConfig; aqui 12 por padrão). Substituem a distância do modo
    /// Stabilizer quando `stabilizer_use_samples` está ligado; caso contrário
    /// continua valendo `smoothness_distance_*` (retrocompatível).
    pub stabilizer_samples_min: u32,
    pub stabilizer_samples_max: u32,
    pub stabilizer_use_samples: bool,
    /// UI: link the two sample counts (like the H/V fade link); when set,
    /// editing one mirrors the other. Configuration only, not a stroke input.
    pub keep_stabilizer_aspect: bool,
    /// Zoom efetivo da view (Krita: `effectiveZoom`), para escalar distância.
    pub zoom: f32,
}

impl Default for Stabilization {
    fn default() -> Self {
        Stabilization {
            mode: StabilizationMode::None,
            smoothness_distance_min: 50.0,
            smoothness_distance_max: 50.0,
            keep_aspect_ratio: true,
            tail_aggressiveness: 0.15,
            smooth_pressure: false,
            scalable_distance: true,
            delay_distance: 50.0,
            use_delay_distance: true,
            finish_stabilized_curve: true,
            stabilize_sensors: true,
            snap_to_assistants: false,
            stabilizer_samples_min: 1,
            stabilizer_samples_max: 15,
            stabilizer_use_samples: true,
            keep_stabilizer_aspect: true,
            zoom: 1.0,
        }
    }
}

impl Stabilization {
    /// Defaults de qualidade do Krita quando o usuário escolhe um modo:
    /// distância 50 px, tail 0.15, sensores estabilizados. O modo fica por
    /// conta de quem constrói (o app começa em `None` para não mudar o traço).
    pub fn krita_defaults(mode: StabilizationMode) -> Self {
        Stabilization {
            mode,
            ..Default::default()
        }
    }

    /// Default de um brush novo, **ligado** (estilo CSP: o brush já nasce
    /// estabilizado). `Basic` com distância suave — o suficiente para não
    /// quebrar traços rápidos sem parecer "arrastado". Escolha do Crita,
    /// não existe no Krita (lá o default é `None` e é global).
    pub fn csp_default() -> Self {
        Stabilization {
            mode: StabilizationMode::Basic,
            ..Default::default()
        }
    }

    /// Desligado (`None`) — para presets que não querem estabilização.
    pub fn off() -> Self {
        Stabilization {
            mode: StabilizationMode::None,
            ..Default::default()
        }
    }

    /// Distância efetiva (px) pela velocidade; no Stabilizer com
    /// `stabilizer_use_samples` devolve o nº de amostras (o mesmo ponto de
    /// interpolação, mas medindo a fila em pontos em vez de px).
    fn effective_distance(&self, speed: f32, stabilizer: bool) -> f32 {
        let speed = speed.clamp(0.0, 1.0);
        if stabilizer && self.stabilizer_use_samples {
            let lo = self.stabilizer_samples_min.max(1) as f32;
            let hi = self
                .stabilizer_samples_max
                .max(self.stabilizer_samples_min)
                .max(1) as f32;
            return (1.0 - speed) * hi + speed * lo;
        }
        let base =
            (1.0 - speed) * self.smoothness_distance_max + speed * self.smoothness_distance_min;
        // Krita: `(type == STABILIZER) ^ useScalableDistance()` decide o
        // coeficiente de zoom. O stabilizer mede amostras, não distância.
        let invert = stabilizer ^ self.scalable_distance;
        if invert {
            base / self.zoom.max(0.01)
        } else {
            base
        }
    }
}

/// Uma amostra de entrada: pose + velocidade normalizada + timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeSample {
    pub pen: PenSample,
    /// `drawingSpeed` normalizada 0..1 (0 = lento). Vem da normalização de
    /// input; o filtro não a recalcula.
    pub speed: f32,
    /// Timestamp monotônico em ms (para tangentes e `finish`). Sem medida,
    /// use 0: as tangentes caem para diferença de posição por 1 ms.
    pub time_ms: f64,
}

impl StrokeSample {
    pub fn new(pen: PenSample, speed: f32, time_ms: f64) -> Self {
        let mut pen = pen;
        pen.time_ms = time_ms;
        StrokeSample {
            pen,
            speed: if speed.is_finite() {
                speed.clamp(0.0, 1.0)
            } else {
                0.0
            },
            time_ms: if time_ms.is_finite() {
                time_ms.max(0.0)
            } else {
                0.0
            },
        }
    }

    /// Amostra em repouso (mouse/sem tempo), útil em testes.
    pub fn still(x: f32, y: f32) -> Self {
        StrokeSample::new(PenSample::mouse(x, y), 0.0, 0.0)
    }
}

/// Filtro de caminho. Uso: `push` por amostra crua; `finish` no fim do traço.
/// A saída é a lista de pontos que o paint op deve pintar, em ordem.
pub struct StabilizationFilter {
    opts: Stabilization,
    state: State,
}

enum State {
    None,
    Basic(Basic),
    Weighted(Weighted),
    Stabilizer(Stabilizer),
    Pixel(Pixel),
}

impl State {
    fn new(mode: StabilizationMode) -> State {
        match mode {
            StabilizationMode::None => State::None,
            StabilizationMode::Basic => State::Basic(Basic::default()),
            StabilizationMode::Weighted => State::Weighted(Weighted::default()),
            StabilizationMode::Stabilizer => State::Stabilizer(Stabilizer::default()),
            StabilizationMode::Pixel => State::Pixel(Pixel::default()),
        }
    }
}

impl StabilizationFilter {
    pub fn new(opts: Stabilization) -> Self {
        let state = State::new(opts.mode);
        StabilizationFilter { opts, state }
    }

    /// Reinicia todos os estados para um novo traço, como o Krita cria o
    /// helper por stroke (`startStroke`).
    pub fn reset(&mut self) {
        self.state = State::new(self.opts.mode);
    }

    pub fn options(&self) -> &Stabilization {
        &self.opts
    }

    /// Alimenta uma amostra. Devolve em `out` os pontos a pintar.
    pub fn push(&mut self, mut input: StrokeSample, out: &mut Vec<PenSample>) {
        let Some(pen) = sanitize(input.pen) else {
            return;
        };
        input.pen = pen;
        match &mut self.state {
            State::None => out.push(input.pen),
            State::Basic(basic) => basic.push(input, out),
            State::Weighted(weighted) => weighted.push(&self.opts, input, out),
            State::Stabilizer(stabilizer) => stabilizer.push(&self.opts, input, out),
            State::Pixel(pixel) => pixel.push(input, out),
        }
    }

    /// Fim do traço: completa a curva/pixel pendente.
    pub fn finish(&mut self, out: &mut Vec<PenSample>) {
        match &mut self.state {
            State::None => {}
            State::Basic(basic) => basic.finish(out),
            State::Weighted(weighted) => weighted.finish(out),
            State::Stabilizer(stabilizer) => stabilizer.finish(&self.opts, out),
            State::Pixel(pixel) => pixel.finish(out),
        }
    }
}

// ---------------------------------------------------------------------------
// Basic (SIMPLE_SMOOTHING) — Bézier
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Basic {
    prev: Option<StrokeSample>,
    older: Option<StrokeSample>,
    prev_tangent: (f32, f32),
    have_tangent: bool,
}

impl Basic {
    fn push(&mut self, input: StrokeSample, out: &mut Vec<PenSample>) {
        let Some(prev) = self.prev else {
            // Krita: o primeiro ponto pinta direto (`paintAt`).
            self.prev = Some(input);
            out.push(input.pen);
            return;
        };
        let new_tangent = tangent(&prev, &input);
        if !self.have_tangent {
            self.have_tangent = true;
            self.prev_tangent = new_tangent;
            self.older = Some(prev);
            self.prev = Some(input);
            return;
        }
        if let Some(older) = self.older {
            if is_null(new_tangent) || is_null(self.prev_tangent) {
                out.push(input.pen);
            } else if let Some((c1, c2)) =
                bezier_controls(older.pen.pos, prev.pen.pos, self.prev_tangent, new_tangent)
            {
                emit_bezier(&older, &prev, c1, c2, out);
            }
        }
        self.prev_tangent = new_tangent;
        self.older = Some(prev);
        self.prev = Some(input);
    }

    fn finish(&mut self, out: &mut Vec<PenSample>) {
        if !self.have_tangent {
            return;
        }
        if let (Some(older), Some(prev)) = (self.older, self.prev) {
            let last_tangent = tangent(&older, &prev);
            if let Some((c1, c2)) =
                bezier_controls(older.pen.pos, prev.pen.pos, self.prev_tangent, last_tangent)
            {
                emit_bezier(&older, &prev, c1, c2, out);
            }
        }
        self.have_tangent = false;
    }
}

// ---------------------------------------------------------------------------
// Weighted (WEIGHTED_SMOOTHING) — Gaussiana + Basic
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Weighted {
    history: VecDeque<StrokeSample>,
    distances: VecDeque<f32>,
    basic: Basic,
}

const MAX_WEIGHTED_HISTORY: usize = 512;

impl Weighted {
    fn push(&mut self, opts: &Stabilization, mut input: StrokeSample, out: &mut Vec<PenSample>) {
        let prev_speed = self.history.back().map_or(input.speed, |s| s.speed);
        let prev_pos = self
            .history
            .back()
            .map(|s| s.pen.pos)
            .or(self.basic.prev.map(|s| s.pen.pos))
            .unwrap_or(input.pen.pos);
        let distance = dist(input.pen.pos, prev_pos);
        self.history.push_back(input);
        self.distances.push_back(distance);
        if self.history.len() > MAX_WEIGHTED_HISTORY {
            self.history.pop_front();
            self.distances.pop_front();
        }

        if (opts.smoothness_distance_min > 0.0 || opts.smoothness_distance_max > 0.0)
            && self.history.len() > 3
        {
            let sigma = (opts.effective_distance(prev_speed, false) / 3.0).max(1e-6);
            let gaussian_weight = 1.0 / ((std::f32::consts::TAU).sqrt() * sigma);
            let sigma2 = sigma * sigma;
            let (mut distance_sum, mut scale_sum) = (0.0f32, 0.0f32);
            let (mut x, mut y, mut pressure) = (0.0f32, 0.0f32, 0.0f32);
            let mut base_rate = 0.0f32;
            let n = self.history.len();
            for i in (0..n).rev() {
                let mut d = self.distances[i];
                let next = self.history[i];
                if i + 1 < n {
                    let mut pressure_grad = next.pen.pressure - self.history[i + 1].pen.pressure;
                    if pressure_grad > 0.0 {
                        let tail = 40.0 * opts.tail_aggressiveness;
                        pressure_grad *= tail * (1.0 - next.pen.pressure);
                        d += pressure_grad * 3.0 * sigma;
                    }
                }
                distance_sum += d;
                let rate =
                    gaussian_weight * (-(distance_sum * distance_sum) / (2.0 * sigma2)).exp();
                if n - i == 1 {
                    base_rate = rate;
                } else if rate > 0.0 && base_rate / rate > 100.0 {
                    break;
                }
                scale_sum += rate;
                x += rate * next.pen.pos.0;
                y += rate * next.pen.pos.1;
                if opts.smooth_pressure {
                    pressure += rate * next.pen.pressure;
                }
            }
            if scale_sum != 0.0 {
                x /= scale_sum;
                y /= scale_sum;
                if opts.smooth_pressure {
                    pressure /= scale_sum;
                    input.pen.pressure = pressure;
                }
                input.pen.pos = (x, y);
                if let Some(last) = self.history.back_mut() {
                    last.pen = input.pen;
                }
            }
        }
        self.basic.push(input, out);
    }

    fn finish(&mut self, out: &mut Vec<PenSample>) {
        self.basic.finish(out);
    }
}

// ---------------------------------------------------------------------------
// Stabilizer — média uniforme da fila
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Stabilizer {
    queue: VecDeque<PenSample>,
    previous: Option<PenSample>,
    last: Option<StrokeSample>,
    started: bool,
}

const MAX_STABILIZER_SAMPLES: usize = 4096;

impl Stabilizer {
    fn push(&mut self, opts: &Stabilization, input: StrokeSample, out: &mut Vec<PenSample>) {
        self.last = Some(input);
        if !self.started {
            let size = (opts.effective_distance(input.speed, true).round() as usize)
                .clamp(3, MAX_STABILIZER_SAMPLES);
            self.queue.clear();
            self.queue.resize(size, input.pen);
            self.previous = Some(input.pen);
            self.started = true;
            out.push(input.pen);
            return;
        }
        let previous = self.previous.unwrap_or(input.pen);
        if opts.use_delay_distance {
            let r = opts.delay_distance / opts.zoom.max(0.01);
            if dist(input.pen.pos, previous.pos) <= r {
                // Krita: a deque inteira volta a ser o último ponto pintado.
                for slot in self.queue.iter_mut() {
                    *slot = previous;
                }
                return;
            }
        }
        let stabilized = self.average(opts, input.pen);
        out.push(stabilized);
        self.previous = Some(stabilized);
        if !self.queue.is_empty() {
            self.queue.pop_front();
        }
        self.queue.push_back(input.pen);
    }

    /// Krita `getStabilizedPaintInfo`: média corrente de `input` +
    /// `queue[1..]`; `stabilize_sensors` decide se pose entra.
    fn average(&self, opts: &Stabilization, last: PenSample) -> PenSample {
        let mut result = last;
        if self.queue.len() > 1 {
            for (i, item) in (2usize..).zip(self.queue.iter().skip(1)) {
                let k = (i - 1) as f32 / i as f32;
                if opts.stabilize_sensors {
                    result = mix_pen(&result, item, k);
                } else {
                    result.pos = lerp(result.pos, item.pos, k);
                }
            }
        }
        result
    }

    fn finish(&mut self, opts: &Stabilization, out: &mut Vec<PenSample>) {
        if opts.finish_stabilized_curve {
            if let Some(last) = self.last {
                let done = self.previous.is_some_and(|p| p.pos == last.pen.pos);
                if !done {
                    out.push(last.pen);
                    self.previous = Some(last.pen);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Pixel perfect
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Pixel {
    last_drawn: Option<(i32, i32)>,
    tentative: Option<(i32, i32, PenSample)>,
}

impl Pixel {
    fn push(&mut self, mut input: StrokeSample, out: &mut Vec<PenSample>) {
        let current = to_pixel(input.pen.pos);
        let Some(last) = self.last_drawn else {
            set_pixel_pos(&mut input.pen, current);
            out.push(input.pen);
            self.last_drawn = Some(current);
            return;
        };
        let tentative_now = is_tentative(current, last);
        if let Some((tx, ty, tentative)) = self.tentative {
            if !tentative_now {
                let mut flushed = tentative;
                set_pixel_pos(&mut flushed, (tx, ty));
                out.push(flushed);
                self.last_drawn = Some((tx, ty));
                self.tentative = None;
                if is_tentative(current, (tx, ty)) {
                    self.tentative = Some((current.0, current.1, input.pen));
                    return;
                }
            }
        }
        if tentative_now {
            self.tentative = Some((current.0, current.1, input.pen));
        } else {
            set_pixel_pos(&mut input.pen, current);
            out.push(input.pen);
            self.last_drawn = Some(current);
        }
    }

    fn finish(&mut self, out: &mut Vec<PenSample>) {
        if let Some((x, y, mut info)) = self.tentative.take() {
            set_pixel_pos(&mut info, (x, y));
            out.push(info);
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    (dx * dx + dy * dy).sqrt()
}

fn sub(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0 - b.0, a.1 - b.1)
}

/// Krita: `(info.pos() - other.pos()) / max(1, dt)` (px/ms).
fn tangent(a: &StrokeSample, b: &StrokeSample) -> (f32, f32) {
    let dt = (b.time_ms - a.time_ms).max(1.0) as f32;
    (
        (b.pen.pos.0 - a.pen.pos.0) / dt,
        (b.pen.pos.1 - a.pen.pos.1) / dt,
    )
}

fn is_null(v: (f32, f32)) -> bool {
    v.0 * v.0 + v.1 * v.1 < 1e-12
}

fn lerp(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn wrap_angle(a: f32) -> f32 {
    let mut a = a % std::f32::consts::TAU;
    if a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    } else if a < -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

fn mix_pen(a: &PenSample, b: &PenSample, t: f32) -> PenSample {
    PenSample {
        pos: lerp(a.pos, b.pos, t),
        pressure: a.pressure + (b.pressure - a.pressure) * t,
        tilt: (
            a.tilt.0 + (b.tilt.0 - a.tilt.0) * t,
            a.tilt.1 + (b.tilt.1 - a.tilt.1) * t,
        ),
        rotation: a.rotation + wrap_angle(b.rotation - a.rotation) * t,
        tangential_pressure: a.tangential_pressure
            + (b.tangential_pressure - a.tangential_pressure) * t,
        perspective: a.perspective + (b.perspective - a.perspective) * t,
        time_ms: a.time_ms + (b.time_ms - a.time_ms) * f64::from(t),
        tip_type: b.tip_type,
    }
}

/// Krita `paintBezierSegment`: control points a partir das tangentes.
fn bezier_controls(
    p1: (f32, f32),
    p2: (f32, f32),
    t1: (f32, f32),
    t2: (f32, f32),
) -> Option<((f32, f32), (f32, f32))> {
    if is_null(t1) || is_null(t2) {
        return None;
    }
    let cd1 = (p1.0 + t1.0, p1.1 + t1.1);
    let cd2 = (p2.0 - t2.0, p2.1 - t2.1);
    let max_sane = 1e6f32;
    // line3 = (cd1, cd2), line4 = (p1, p2): interseção delimitada.
    let (target1, target2) = if intersect_bounded(cd1, sub(cd2, cd1), p1, sub(p2, p1)).is_some() {
        let len = dist(p1, p2) * 0.5;
        (extend(p1, t1, len), extend(p2, (-t2.0, -t2.1), len))
    } else {
        // line1 = (p1, cd1), line2 = (p2, cd2): interseção infinita.
        let hit = intersect_lines(p1, t1, p2, (-t2.0, -t2.1));
        let hit = match hit {
            Some(hit) if hit.0.abs() + hit.1.abs() <= max_sane => hit,
            _ => ((p1.0 + p2.0) * 0.5, (p1.1 + p2.1) * 0.5),
        };
        (hit, hit)
    };
    let v1 = (t1.0 * t1.0 + t1.1 * t1.1).sqrt().max(1e-6);
    let v2 = (t2.0 * t2.0 + t2.1 * t2.1).sqrt().max(1e-6);
    let similarity = (v1 / v2).min(v2 / v1).max(0.5);
    let mut coeff = 0.8;
    coeff *= 1.0 - (similarity - 0.8).max(0.0);
    let c1;
    let c2;
    if v1 > v2 {
        c1 = lerp(p1, target1, coeff);
        coeff *= similarity;
        c2 = lerp(p2, target2, coeff);
    } else {
        c2 = lerp(p2, target2, coeff);
        coeff *= similarity;
        c1 = lerp(p1, target1, coeff);
    }
    Some((c1, c2))
}

/// `origin` avançado `len` na direção `dir` (normalizada).
fn extend(origin: (f32, f32), dir: (f32, f32), len: f32) -> (f32, f32) {
    let d = (dir.0 * dir.0 + dir.1 * dir.1).sqrt();
    if d <= 1e-8 {
        return origin;
    }
    (origin.0 + dir.0 / d * len, origin.1 + dir.1 / d * len)
}

fn cross(a: (f32, f32), b: (f32, f32)) -> f32 {
    a.0 * b.1 - a.1 * b.0
}

/// Interseção de duas retas infinitas: `p1 + t*r`, `p2 + u*s`.
fn intersect_lines(
    p1: (f32, f32),
    r: (f32, f32),
    p2: (f32, f32),
    s: (f32, f32),
) -> Option<(f32, f32)> {
    let det = cross(r, s);
    if det.abs() < 1e-8 {
        return None;
    }
    let qp = sub(p2, p1);
    let t = cross(qp, s) / det;
    Some((p1.0 + r.0 * t, p1.1 + r.1 * t))
}

/// Interseção delimitada de dois segmentos.
fn intersect_bounded(
    p1: (f32, f32),
    r: (f32, f32),
    p2: (f32, f32),
    s: (f32, f32),
) -> Option<(f32, f32)> {
    let det = cross(r, s);
    if det.abs() < 1e-8 {
        return None;
    }
    let qp = sub(p2, p1);
    let t = cross(qp, s) / det;
    let u = cross(qp, r) / det;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u))
        .then_some((p1.0 + r.0 * t, p1.1 + r.1 * t))
}

/// Emite o Bézier `p1→p2`, amostrado a ~1 px, com a pose interpolada.
fn emit_bezier(
    p1: &StrokeSample,
    p2: &StrokeSample,
    c1: (f32, f32),
    c2: (f32, f32),
    out: &mut Vec<PenSample>,
) {
    let steps = ((dist(p1.pen.pos, p2.pen.pos) / 1.0).ceil() as usize).clamp(1, 4096);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let pos = cubic(p1.pen.pos, c1, c2, p2.pen.pos, t);
        let mut sample = mix_pen(&p1.pen, &p2.pen, t);
        sample.pos = pos;
        out.push(sample);
    }
}

fn cubic(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
        a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
    )
}

fn to_pixel(pos: (f32, f32)) -> (i32, i32) {
    (pos.0.floor() as i32, pos.1.floor() as i32)
}

fn set_pixel_pos(pen: &mut PenSample, pixel: (i32, i32)) {
    pen.pos = (pixel.0 as f32 + 0.5, pixel.1 as f32 + 0.5);
}

/// Krita `isTentativePixel`: a até 1 pixel do último pintado.
fn is_tentative(current: (i32, i32), last: (i32, i32)) -> bool {
    (current.0 - last.0).abs() <= 1 && (current.1 - last.1).abs() <= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f32, y: f32, t: f64) -> StrokeSample {
        StrokeSample::new(PenSample::mouse(x, y), 0.0, t)
    }

    fn run(filter: &mut StabilizationFilter, points: &[(f32, f32)]) -> Vec<PenSample> {
        let mut out = Vec::new();
        for (i, &(x, y)) in points.iter().enumerate() {
            filter.push(s(x, y, i as f64 * 10.0), &mut out);
        }
        filter.finish(&mut out);
        out
    }

    #[test]
    fn none_passes_every_point() {
        let mut f = StabilizationFilter::new(Stabilization {
            mode: StabilizationMode::None,
            ..Default::default()
        });
        let out = run(&mut f, &[(0.0, 0.0), (10.0, 0.0), (20.0, 10.0)]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].pos, (20.0, 10.0));
    }

    #[test]
    fn basic_emits_a_bezier_ending_on_the_previous_point() {
        let mut f =
            StabilizationFilter::new(Stabilization::krita_defaults(StabilizationMode::Basic));
        let mut out = Vec::new();
        f.push(s(0.0, 0.0, 0.0), &mut out);
        assert_eq!(out.len(), 1, "first point paints immediately");
        f.push(s(10.0, 0.0, 10.0), &mut out);
        assert_eq!(out.len(), 1, "second point only seeds the tangent");
        f.push(s(20.0, 10.0, 20.0), &mut out);
        assert!(out.len() > 2, "the first segment is a sampled curve");
        assert!((out.last().unwrap().pos.0 - 10.0).abs() < 1e-3);
        assert!((out.last().unwrap().pos.1 - 0.0).abs() < 1e-3);
        f.finish(&mut out);
        assert!((out.last().unwrap().pos.0 - 20.0).abs() < 1e-3);
        assert!((out.last().unwrap().pos.1 - 10.0).abs() < 1e-3);
    }

    #[test]
    fn basic_bends_at_a_corner() {
        let mut f =
            StabilizationFilter::new(Stabilization::krita_defaults(StabilizationMode::Basic));
        let out = run(&mut f, &[(0.0, 0.0), (20.0, 0.0), (20.0, 20.0)]);
        // A curva do primeiro segmento não é a reta y=0: a tangente final
        // aponta para o canto e o Bézier passa por baixo/acima dela.
        assert!(
            out.iter().any(|p| p.pos.1.abs() > 0.05),
            "corner should curve: {:?}",
            out.iter().map(|p| p.pos).collect::<Vec<_>>()
        );
    }

    #[test]
    fn weighted_smooths_jitter() {
        let mut f =
            StabilizationFilter::new(Stabilization::krita_defaults(StabilizationMode::Weighted));
        let mut out = Vec::new();
        for i in 0..30 {
            let y = if i % 2 == 0 { 0.0 } else { 20.0 };
            f.push(s(i as f32 * 10.0, y, i as f64 * 10.0), &mut out);
        }
        let tail = &out[out.len().saturating_sub(12)..];
        let max_step = tail
            .windows(2)
            .map(|w| (w[1].pos.1 - w[0].pos.1).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_step < 5.0,
            "weighted should turn the ±10 jitter into a ramp, step {max_step}"
        );
    }

    #[test]
    fn stabilizer_starts_at_the_first_point_and_lags() {
        let opts = Stabilization {
            mode: StabilizationMode::Stabilizer,
            smoothness_distance_min: 10.0,
            smoothness_distance_max: 10.0,
            use_delay_distance: false,
            finish_stabilized_curve: true,
            ..Default::default()
        };
        let mut f = StabilizationFilter::new(opts);
        let mut out = Vec::new();
        f.push(s(0.0, 0.0, 0.0), &mut out);
        assert_eq!(out.len(), 1);
        f.push(s(10.0, 0.0, 10.0), &mut out);
        assert!(
            out.last().unwrap().pos.0 < 5.0,
            "average should lag: {:?}",
            out.last().unwrap().pos
        );
        for i in 2..20 {
            f.push(s(i as f32 * 10.0, 0.0, i as f64 * 10.0), &mut out);
        }
        let last = out.last().unwrap().pos.0;
        assert!(last < 190.0 && last > 0.0, "lagging but advancing: {last}");
        f.finish(&mut out);
        assert!(
            (out.last().unwrap().pos.0 - 190.0).abs() < 1e-3,
            "finish reaches the pointer"
        );
    }

    #[test]
    fn stabilizer_delay_distance_holds_the_brush() {
        let opts = Stabilization {
            mode: StabilizationMode::Stabilizer,
            smoothness_distance_min: 4.0,
            smoothness_distance_max: 4.0,
            use_delay_distance: true,
            delay_distance: 100.0,
            finish_stabilized_curve: false,
            ..Default::default()
        };
        let mut f = StabilizationFilter::new(opts);
        let mut out = Vec::new();
        f.push(s(0.0, 0.0, 0.0), &mut out);
        let n = out.len();
        f.push(s(50.0, 0.0, 10.0), &mut out);
        assert_eq!(out.len(), n, "under the delay radius: no paint");
        f.push(s(150.0, 0.0, 20.0), &mut out);
        assert!(out.len() > n, "past the delay radius: paints");
    }

    #[test]
    fn pixel_perfect_snaps_and_flushes_tentative() {
        let mut f =
            StabilizationFilter::new(Stabilization::krita_defaults(StabilizationMode::Pixel));
        let mut out = Vec::new();
        f.push(s(0.1, 0.1, 0.0), &mut out);
        assert_eq!(out[0].pos, (0.5, 0.5));
        f.push(s(1.1, 0.1, 10.0), &mut out);
        assert_eq!(out.len(), 1, "adjacent pixel is tentative");
        f.push(s(1.9, 0.9, 20.0), &mut out);
        assert_eq!(out.len(), 1, "still tentative, the newer clobbers it");
        f.push(s(4.1, 0.1, 30.0), &mut out);
        assert_eq!(out.len(), 3, "flush the tentative pixel, then the far one");
        assert_eq!(out[1].pos, (1.5, 0.5));
        assert_eq!(out[2].pos, (4.5, 0.5));
    }

    #[test]
    fn pixel_perfect_finish_flushes_a_pending_pixel() {
        let mut f =
            StabilizationFilter::new(Stabilization::krita_defaults(StabilizationMode::Pixel));
        let mut out = Vec::new();
        f.push(s(0.1, 0.1, 0.0), &mut out);
        f.push(s(1.1, 0.1, 10.0), &mut out);
        f.finish(&mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].pos, (1.5, 0.5));
    }

    #[test]
    fn bezier_controls_stay_on_a_straight_line() {
        let c = bezier_controls((0.0, 0.0), (10.0, 0.0), (10.0, 0.0), (10.0, 0.0)).unwrap();
        assert!((c.0 .1).abs() < 1e-6 && (c.1 .1).abs() < 1e-6, "{c:?}");
    }

    #[test]
    fn rotation_mixes_the_short_way() {
        let a = PenSample {
            rotation: 350f32.to_radians(),
            ..PenSample::mouse(0.0, 0.0)
        };
        let b = PenSample {
            rotation: 10f32.to_radians(),
            ..PenSample::mouse(0.0, 0.0)
        };
        let m = mix_pen(&a, &b, 0.5);
        let deg = m.rotation.to_degrees();
        assert!(deg.abs() < 1e-3 || (deg - 360.0).abs() < 1e-3, "{deg}");
    }

    #[test]
    fn nan_and_inf_never_propagate() {
        // Input inválido deve ser sanitizado na fronteira: posição não-finita
        // descarta o ponto; pressão/tilt/rotation viram valores válidos.
        for mode in [
            StabilizationMode::None,
            StabilizationMode::Basic,
            StabilizationMode::Weighted,
            StabilizationMode::Stabilizer,
        ] {
            let mut f = StabilizationFilter::new(Stabilization::krita_defaults(mode));
            let mut out = Vec::new();
            // Ponto com posição NaN: descartado (não entra em `out`).
            let bad = PenSample {
                pos: (f32::NAN, 5.0),
                ..PenSample::mouse(0.0, 0.0)
            };
            f.push(StrokeSample::new(bad, 0.0, 0.0), &mut out);
            assert!(
                out.iter()
                    .all(|p| p.pos.0.is_finite() && p.pos.1.is_finite()),
                "{mode:?}: posição NaN vazou"
            );
            // Ponto válido com sensores inválidos: ainda pinta, com valores finitos.
            let weird = PenSample {
                pos: (10.0, 10.0),
                pressure: f32::INFINITY,
                tilt: (f32::NAN, f32::NEG_INFINITY),
                rotation: f32::NAN,
                ..PenSample::mouse(10.0, 10.0)
            };
            f.push(StrokeSample::new(weird, 0.0, 10.0), &mut out);
            f.finish(&mut out);
            for p in &out {
                assert!(
                    p.pos.0.is_finite() && p.pos.1.is_finite(),
                    "{mode:?}: posição não finita"
                );
                assert!(
                    p.pressure.is_finite() && (0.0..=1.0).contains(&p.pressure),
                    "{mode:?}: pressão {}",
                    p.pressure
                );
                assert!(
                    p.tilt.0.is_finite() && p.tilt.0.abs() <= 1.0,
                    "{mode:?}: tilt {}",
                    p.tilt.0
                );
                assert!(
                    p.tilt.1.is_finite() && p.tilt.1.abs() <= 1.0,
                    "{mode:?}: tilt {}",
                    p.tilt.1
                );
                assert!(p.rotation.is_finite(), "{mode:?}: rotação {}", p.rotation);
            }
            assert!(!out.is_empty(), "{mode:?}: o ponto válido foi pintado");
        }
    }

    #[test]
    fn valid_input_is_unchanged_by_sanitizing() {
        // Input válido passa inalterado (garante que a sanitização não muda pixels).
        let p = PenSample {
            pos: (3.0, 4.0),
            pressure: 0.37,
            tilt: (-0.5, 0.9),
            rotation: 1.2,
            ..PenSample::mouse(3.0, 4.0)
        };
        assert_eq!(sanitize(p), Some(p));
        // E valores fora da faixa válida são clampados.
        let hi = PenSample {
            pressure: 5.0,
            tilt: (2.0, -3.0),
            ..PenSample::mouse(0.0, 0.0)
        };
        let c = sanitize(hi).unwrap();
        assert_eq!((c.pressure, c.tilt), (1.0, (1.0, -1.0)));
    }

    #[test]
    fn stabilizer_sample_counts_scale_with_speed() {
        // STABILIZER com stabilizer_use_samples: a fila mede amostras, não px.
        // Velocidade mínima (speed 0) → sampleCountMax; máxima (1) → min.
        let mut st = Stabilization::krita_defaults(StabilizationMode::Stabilizer);
        st.stabilizer_use_samples = true;
        st.stabilizer_samples_min = 3;
        st.stabilizer_samples_max = 20;
        assert!((st.effective_distance(0.0, true) - 20.0).abs() < 1e-3);
        assert!((st.effective_distance(1.0, true) - 3.0).abs() < 1e-3);
        // Sem o flag, cai na distância em px (retrocompatível).
        st.stabilizer_use_samples = false;
        st.smoothness_distance_min = 10.0;
        st.smoothness_distance_max = 60.0;
        assert!((st.effective_distance(0.0, true) - 60.0).abs() < 1e-3);
        assert!((st.effective_distance(1.0, true) - 10.0).abs() < 1e-3);
    }

    #[test]
    fn stabilizer_queue_size_follows_sample_count() {
        // A fila do estabilizador tem o tamanho do nº de amostras.
        let mut st = Stabilization::krita_defaults(StabilizationMode::Stabilizer);
        st.stabilizer_use_samples = true;
        st.stabilizer_samples_min = 5;
        st.stabilizer_samples_max = 5;
        let mut f = StabilizationFilter::new(st);
        let mut out = Vec::new();
        f.push(
            StrokeSample::new(PenSample::mouse(0.0, 0.0), 0.0, 0.0),
            &mut out,
        );
        // A primeira amostra enche a fila com o próprio ponto.
        assert_eq!(out.len(), 1);
    }
}
