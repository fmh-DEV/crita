use crate::curve::CubicCurve;
use crate::pen::PenSample;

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
