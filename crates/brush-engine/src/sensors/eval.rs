use super::metrics::StrokeMetrics;
use super::types::{SensorData, SensorId, SensorInput};
use crate::curve::interpolate_linear;
use crate::curve::CubicCurve;
use crate::pen::PenSample;

/// Whether the stroke moved between the last position and `now`: Krita falls
/// back to the previous angle when the points coincide.
pub(super) fn dist_is_known(last: &Option<(f32, f32)>, now: (f32, f32)) -> bool {
    match last {
        Some((lx, ly)) => ((now.0 - lx) as f64).hypot((now.1 - ly) as f64) >= 1e-6,
        None => false,
    }
}

pub(super) fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

pub(super) fn to_unit(u: u64) -> f64 {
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
    pub(super) fn raw_value(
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
    pub(super) fn parameter(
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
