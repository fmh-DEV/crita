use super::eval::{additive_to_scaling, scaling_to_additive, wrap_value};
use super::metrics::StrokeMetrics;
use super::types::{CurveMode, SensorData, SensorId, SensorInput};
use crate::curve::CubicCurve;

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
