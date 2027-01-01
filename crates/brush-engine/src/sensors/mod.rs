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

mod eval;
mod metrics;
mod option;
#[cfg(test)]
mod tests;
mod types;

pub use eval::{additive_to_scaling, scaling_to_additive, wrap_value};
pub use metrics::StrokeMetrics;
pub use option::{CurveOption, MirrorOption, ValueComponents};
pub use types::{CurveMode, SensorData, SensorId, SensorInput};

#[cfg(test)]
use crate::curve::CubicCurve;
#[cfg(test)]
use crate::pen::PenSample;
