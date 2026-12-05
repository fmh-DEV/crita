//! Orquestração de um traço: filtro de caminho → paint op.
//!
//! Fica fora de `paintops`: aquele módulo contém as engines (port de
//! `plugins/paintops` do Krita), este contém o runner do traço — o papel que
//! no PhotoCraft é feito pelo runner de `paint` sobre o `Smoother` de
//! `dynamics.rs` e, no Krita, pelo `KisToolFreehandHelper` antes do paint op.
//! O futuro comando `paint.stroke` carrega `SmoothingOptions` e mantém um
//! [`StrokeSession`] por stroke.

use crate::paintops::PaintOp;
use crate::pen::PenSample;
use crate::smoothing::{SmoothingFilter, SmoothingOptions, StrokeSample};
use crate::surface::Surface;

/// Passa uma amostra crua pelo filtro e entrega os pontos ao paint op.
pub fn paint_smoothed(
    op: &mut dyn PaintOp,
    surface: &mut dyn Surface,
    filter: &mut SmoothingFilter,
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
    filter: &mut SmoothingFilter,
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
    filter: SmoothingFilter,
    scratch: Vec<PenSample>,
}

impl StrokeSession {
    pub fn new(op: Box<dyn PaintOp>, smoothing: SmoothingOptions) -> Self {
        StrokeSession { op, filter: SmoothingFilter::new(smoothing), scratch: Vec::new() }
    }

    pub fn op(&self) -> &dyn PaintOp {
        &*self.op
    }

    pub fn point(&mut self, surface: &mut dyn Surface, sample: StrokeSample) {
        paint_smoothed(&mut *self.op, surface, &mut self.filter, sample, &mut self.scratch);
    }

    pub fn finish(&mut self, surface: &mut dyn Surface) {
        finish_smoothed(&mut *self.op, surface, &mut self.filter, &mut self.scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smoothing::{SmoothingMode, SmoothingOptions};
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
    fn paint_smoothed_filters_before_the_op() {
        let mut op = Recorder(Vec::new());
        let mut surface = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut filter = SmoothingFilter::new(SmoothingOptions::krita_defaults(SmoothingMode::Basic));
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
}
