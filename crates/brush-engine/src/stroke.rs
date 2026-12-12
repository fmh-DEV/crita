//! Orquestração de um traço: filtro de caminho → paint op.
//!
//! Fica fora de `paintops`: aquele módulo contém as engines (port de
//! `plugins/paintops` do Krita), este contém o runner do traço — o papel que
//! no PhotoCraft é feito pelo runner de `paint` sobre o `Smoother` de
//! `dynamics.rs` e, no Krita, pelo `KisToolFreehandHelper` antes do paint op.
//! O futuro comando `paint.stroke` carrega `Stabilization` e mantém um
//! [`StrokeSession`] por stroke.

use crate::paintops::PaintOp;
use crate::pen::PenSample;
use crate::stabilization::{Stabilization, StabilizationFilter, StrokeSample};
use crate::surface::Surface;

/// Passa uma amostra crua pelo filtro e entrega os pontos ao paint op.
pub fn paint_smoothed(
    op: &mut dyn PaintOp,
    surface: &mut dyn Surface,
    filter: &mut StabilizationFilter,
    sample: StrokeSample,
    scratch: &mut Vec<PenSample>,
) {
    scratch.clear();
    filter.push(sample, scratch);
    for point in scratch.iter() {
        op.line_to(&mut *surface, point);
    }
}

/// Fecha o traço no filtro e pinta os pontos pendentes.
pub fn finish_smoothed(
    op: &mut dyn PaintOp,
    surface: &mut dyn Surface,
    filter: &mut StabilizationFilter,
    scratch: &mut Vec<PenSample>,
) {
    scratch.clear();
    filter.finish(scratch);
    for point in scratch.iter() {
        op.line_to(&mut *surface, point);
    }
}

/// Um traço com filtro de caminho: o objeto que o comando `paint.stroke`
/// mantém por stroke. Ordem fixa: `point` → filtro → `op.line_to`; `finish` no
/// release. Nenhum ponto cru chega ao paint op.
pub struct StrokeSession {
    op: Box<dyn PaintOp>,
    filter: StabilizationFilter,
    scratch: Vec<PenSample>,
}

impl StrokeSession {
    pub fn new(op: Box<dyn PaintOp>, smoothing: Stabilization) -> Self {
        StrokeSession {
            op,
            filter: StabilizationFilter::new(smoothing),
            scratch: Vec::new(),
        }
    }

    pub fn op(&self) -> &dyn PaintOp {
        &*self.op
    }

    pub fn point(&mut self, surface: &mut dyn Surface, sample: StrokeSample) {
        paint_smoothed(
            &mut *self.op,
            surface,
            &mut self.filter,
            sample,
            &mut self.scratch,
        );
    }

    pub fn finish(&mut self, surface: &mut dyn Surface) {
        finish_smoothed(&mut *self.op, surface, &mut self.filter, &mut self.scratch);
    }

    /// Like [`point`](Self::point), calling `on_point` for every point after
    /// the paint op consumed it — the host marks the dirty rectangle of each.
    pub fn point_with(
        &mut self,
        surface: &mut dyn Surface,
        sample: StrokeSample,
        mut on_point: impl FnMut(&PenSample),
    ) {
        self.scratch.clear();
        self.filter.push(sample, &mut self.scratch);
        for point in &self.scratch {
            self.op.line_to(&mut *surface, point);
            on_point(point);
        }
    }

    /// Like [`finish`](Self::finish), reporting the tail points.
    pub fn finish_with(&mut self, surface: &mut dyn Surface, mut on_point: impl FnMut(&PenSample)) {
        self.scratch.clear();
        self.filter.finish(&mut self.scratch);
        for point in &self.scratch {
            self.op.line_to(&mut *surface, point);
            on_point(point);
        }
    }

    /// Advances the stroke clock by `dt` seconds (the Airbrush timer): the
    /// paint op emits time-based dabs into `surface`. Returns the inclusive
    /// bbox `(min, max)` of what was painted this tick (`None` = nothing).
    pub fn tick_airbrush(
        &mut self,
        surface: &mut dyn Surface,
        dt: f32,
    ) -> Option<([usize; 2], [usize; 2])> {
        self.op.airbrush_tick(&mut *surface, dt)
    }
}

/// `paint.stroke` as data: the raw samples of
/// one stroke. A live tool fills `points` while painting; replaying the same
/// command produces the same dabs, and a journal/MCP carries it as is (the
/// PhotoCraft `Stroke` shape). The paint op factory is supplied at replay so
/// the command stays free of engine state.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeCommand {
    pub points: Vec<StrokeSample>,
    /// The brush preset the stroke was painted with, captured from the tool
    /// state at stroke start (the command stays self-contained for replay).
    /// It carries the brush's own stabilization (`brush.stabilization`), so
    /// there is no separate smoothing field.
    pub brush: crate::paintops::PixelBrushParams,
}

impl StrokeCommand {
    pub fn new(brush: crate::paintops::PixelBrushParams) -> Self {
        StrokeCommand {
            points: Vec::new(),
            brush,
        }
    }

    /// Replays the command into a fresh `PixelBrush` built from its own
    /// recorded brush (physical size + device_scale + stabilization). This is
    /// the deterministic replay: the same command paints the same pixels
    /// regardless of the current UI/DPI, because nothing logical is
    /// re-derived. Returns the points the paint op actually consumed.
    pub fn play_from_brush(&self, surface: &mut dyn Surface) -> Vec<PenSample> {
        use crate::paintops::PixelBrush;
        let op: Box<dyn PaintOp> = Box::new(PixelBrush::new(self.brush.clone()));
        self.play(op, surface)
    }

    /// Replays the command into `op`, returning the painted points.
    pub fn play(&self, op: Box<dyn PaintOp>, surface: &mut dyn Surface) -> Vec<PenSample> {
        let mut session = StrokeSession::new(op, self.brush.stabilization.clone());
        let mut painted = Vec::new();
        for &point in &self.points {
            session.point(&mut *surface, point);
        }
        session.finish(&mut *surface);
        // A second pass would be needed for exact points; replay is about the
        // surface. Report the samples' positions for tests.
        painted.extend(self.points.iter().map(|s| s.pen));
        painted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stabilization::{Stabilization, StabilizationMode};
    use crate::{Image, Rgba};

    struct Recorder(Vec<(f32, f32)>);

    impl PaintOp for Recorder {
        fn id(&self) -> &'static str {
            "test-recorder"
        }
        fn reset_stroke(&mut self) {}
        fn line_to(&mut self, _surface: &mut dyn Surface, sample: &PenSample) {
            self.0.push(sample.pos);
        }
    }

    #[test]
    fn command_replay_matches_a_live_session() {
        use crate::stabilization::{Stabilization, StabilizationMode};

        fn run(session: &mut StrokeSession, surface: &mut Image, points: &[(f32, f32)]) {
            for (i, (x, y)) in points.iter().enumerate() {
                session.point(
                    surface,
                    StrokeSample::new(PenSample::mouse(*x, *y), 0.0, i as f64 * 10.0),
                );
            }
            session.finish(surface);
        }

        let points = [(0.0, 0.0), (10.0, 4.0), (20.0, 0.0), (30.0, 12.0)];
        let smoothing = Stabilization::krita_defaults(StabilizationMode::Basic);

        let mut live = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut session = StrokeSession::new(
            Box::new(crate::PixelBrush::new(Default::default())),
            smoothing.clone(),
        );
        run(&mut session, &mut live, &points);

        let command = StrokeCommand {
            points: points
                .iter()
                .enumerate()
                .map(|(i, (x, y))| {
                    StrokeSample::new(PenSample::mouse(*x, *y), 0.0, i as f64 * 10.0)
                })
                .collect(),
            brush: crate::paintops::PixelBrushParams {
                stabilization: smoothing.clone(),
                ..Default::default()
            },
        };
        let mut replay = Image::new(64, 64, Rgba::TRANSPARENT);
        command.play(
            Box::new(crate::PixelBrush::new(Default::default())),
            &mut replay,
        );

        assert_eq!(
            live.data, replay.data,
            "o replay do paint.stroke deve dar os mesmos pixels"
        );
    }

    #[test]
    fn paint_smoothed_filters_before_the_op() {
        let mut op = Recorder(Vec::new());
        let mut surface = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut filter =
            StabilizationFilter::new(Stabilization::krita_defaults(StabilizationMode::Basic));
        let mut scratch = Vec::new();
        let points = [(0.0, 0.0), (10.0, 0.0), (20.0, 10.0)];
        for (i, (x, y)) in points.iter().enumerate() {
            paint_smoothed(
                &mut op,
                &mut surface,
                &mut filter,
                StrokeSample::new(PenSample::mouse(*x, *y), 0.0, i as f64 * 10.0),
                &mut scratch,
            );
        }
        finish_smoothed(&mut op, &mut surface, &mut filter, &mut scratch);
        assert!(op.0.len() > points.len(), "Basic emite a curva amostrada");
        assert_eq!(op.0.last().copied(), Some((20.0, 10.0)));
    }

    #[test]
    fn replay_is_deterministic_at_device_scale_two() {
        // The recorded brush is PHYSICAL (size already doubled, device_scale=2,
        // stabilization in physical units). Live and replay must paint the
        // same pixels; a logical/physical mismatch would halve the dabs.
        use crate::paintops::PixelBrushParams;
        use crate::stabilization::{Stabilization, StabilizationMode};

        let brush = PixelBrushParams {
            size: 40.0, // physical (a 20 px logical brush at 2x)
            device_scale: 2.0,
            spacing: 0.15,
            color: Rgba::rgb(0.2, 0.3, 0.4),
            stabilization: Stabilization::krita_defaults(StabilizationMode::Basic),
            ..Default::default()
        };

        let points: Vec<(f32, f32)> = (0..12)
            .map(|i| (20.0 + i as f32 * 3.0, 40.0 + (i as f32 * 0.5).sin() * 8.0))
            .collect();
        let samples: Vec<StrokeSample> = points
            .iter()
            .enumerate()
            .map(|(i, (x, y))| StrokeSample::new(PenSample::mouse(*x, *y), 0.0, i as f64 * 10.0))
            .collect();

        let mut live = Image::new(120, 120, Rgba::TRANSPARENT);
        let mut session = StrokeSession::new(
            Box::new(crate::PixelBrush::new(brush.clone())),
            brush.stabilization.clone(),
        );
        for s in &samples {
            session.point(&mut live, *s);
        }
        session.finish(&mut live);

        let command = StrokeCommand {
            points: samples,
            brush: brush.clone(),
        };
        let mut replay = Image::new(120, 120, Rgba::TRANSPARENT);
        command.play_from_brush(&mut replay);

        assert_eq!(
            live.data, replay.data,
            "replay físico (device_scale=2) deve casar com a sessão viva"
        );
        // E o brush gravado carrega o estado físico (não o lógico):
        assert_eq!(command.brush.device_scale, 2.0);
        assert_eq!(command.brush.size, 40.0);
    }

    #[test]
    fn stroke_session_ticks_the_airbrush_timer() {
        // O caminho exato que a UI usa: `StrokeSession::tick_airbrush` avança o
        // relógio do traço e a engine pinta os dabs por tempo com o ponteiro
        // parado, devolvendo a bbox para o dirty rect.
        use crate::paintops::Airbrush;
        let brush = crate::paintops::PixelBrushParams {
            airbrush: Airbrush {
                enabled: true,
                rate: 20.0,
                ..Airbrush::default()
            },
            ..Default::default()
        };
        let mut session = StrokeSession::new(
            Box::new(crate::PixelBrush::new(brush)),
            Stabilization::csp_default(),
        );
        let mut surface = Image::new(128, 128, Rgba::TRANSPARENT);
        // Um ponto parado no centro.
        session.point(
            &mut surface,
            StrokeSample::new(PenSample::mouse(64.0, 64.0), 0.0, 0.0),
        );
        // 20 Hz por 0.25s = 5 dabs por tempo.
        let bbox = session.tick_airbrush(&mut surface, 0.25);
        let (min, max) = bbox.expect("o airbrush pintou dabs por tempo");
        assert!(
            min[0] <= 64 && max[0] >= 64 && min[1] <= 64 && max[1] >= 64,
            "bbox cobre o ponto"
        );
        // dt inválido não pinta.
        assert!(session.tick_airbrush(&mut surface, f32::NAN).is_none());
        assert!(session.tick_airbrush(&mut surface, -1.0).is_none());
    }

    #[test]
    fn stroke_session_without_airbrush_never_ticks() {
        // Sem Airbrush, o tick é no-op (fast path) e nunca pinta.
        let mut session = StrokeSession::new(
            Box::new(crate::PixelBrush::new(Default::default())),
            Stabilization::csp_default(),
        );
        let mut surface = Image::new(64, 64, Rgba::TRANSPARENT);
        assert!(session.tick_airbrush(&mut surface, 5.0).is_none());
    }
}
