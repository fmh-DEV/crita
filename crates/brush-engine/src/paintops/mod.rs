//! Paint ops — uma engine por paint op do Krita, nunca misturadas.
//!
//! Cada módulo é o port fiel de um paint op do Krita
//! (plugins/paintops/<nome>), identificado pelo MESMO `paintopid` que os
//! presets .kpp usam. É isso que garante compatibilidade: um preset do Krita
//! carrega a engine equivalente e produz o mesmo traço.
//!
//! O registry (`registry()`/`factory_for()`) é o único ponto de registro:
//! adicionar engine = 1 módulo novo + 1 entrada no slice (ADR-0006). Engines
//! de outros ecossistemas (Photoshop via adaptador PhotoCraft, eventual CSP)
//! entram pelo mesmo registry, cada uma lendo seu formato de preset nativo.
//!
//! Roadmap de ports (um por vez, cada um com golden test próprio):
//!   - `pixel`       — defaultpaintops (KisBrushOp)          [portado]
//!   - `colorsmudge` — colorsmudge (KisColorSmudgeOp): Mask, MaskLegacy, LightnessMap
//!     e Stamp portados + OverlayMode (`MergedPaint`); ver ADR-0027
//!   - mypaint, sketch, spray...                              [a portar]

pub mod colorsmudge;
pub mod pixel;
pub mod shared;

use crate::pen::PenSample;
use crate::surface::Surface;

pub use colorsmudge::{
    ColorSmudgeBrush, ColorSmudgeCurves, ColorSmudgeParams, PaintThicknessMode, SmudgeMode,
};
pub use pixel::{
    Airbrush, AutoMix, ColorDynamics, PaintingMode, PixelBrush, PixelBrushParams, PrecisionMode,
    SourceMode, AIRBRUSH_RATE_MAX, AIRBRUSH_RATE_MIN,
};
pub use shared::{
    cut, CutoffPolicy, MaskedBrush, MaskingBehavior, MaskingCompositeOp, Texture, TexturePattern,
    TextureScaleMult, TexturingMode,
};

/// Interface de uma paint op (Krita: `KisPaintOp`). Object-safe: chamadores
/// conhecem só `Box<dyn PaintOp>` — a engine concreta fica atrás do
/// `paintopid`. Cada instância carrega seu estado de traço interno, como o
/// paint op do Krita, criado por stroke. A factory é o registry
/// (`factory_for`); plugins dinâmicos não existem (ADR-0002, ADR-0006).
pub trait PaintOp {
    /// Identidade da engine: o `paintopid` nativo ("defaultbrush"...).
    /// Deve bater com o `id` da `FACTORY` que a criou.
    fn id(&self) -> &'static str;
    /// Reinicia o estado por traço (novo stroke).
    fn reset_stroke(&mut self);
    /// Continua o traço até `sample.pos` (Krita: paintLine com
    /// KisPaintInformation). Cada engine usa pressure/tilt/rotation conforme
    /// seus parâmetros.
    fn line_to(&mut self, surface: &mut dyn Surface, sample: &PenSample);

    /// Avança o relógio de um traço ativo em `dt` segundos, para as engines
    /// que pintam por **tempo** (Airbrush). Um `dt` inválido (`NaN`/`inf`/`≤ 0`)
    /// deve ser tratado como 0 pela engine. Retorna a bbox (inclusive, px do
    /// documento) do que foi pintado neste tick, para o chamador marcar o
    /// dirty rect; `None` = nada pintado (o default: engines sem tempo).
    fn airbrush_tick(
        &mut self,
        _surface: &mut dyn Surface,
        _dt: f32,
    ) -> Option<([usize; 2], [usize; 2])> {
        None
    }
}

/// Factory de uma paint op no registry (Krita: plugin + factory do
/// KisPaintOpRegistry). Cada módulo de engine exporta sua `FACTORY` como
/// const; `registry()` é a lista completa e o único ponto de registro.
pub struct PaintOpFactory {
    /// Identidade da engine: o `paintopid` dos presets ("defaultbrush"...).
    pub id: &'static str,
    /// Nome de exibição na UI ("Pixel Brush").
    pub name: &'static str,
    /// Cria a engine com parâmetros default. Passa a receber as settings do
    /// preset quando a leitura de .kpp/.cbrush chegar (ADR-0006, item 4).
    pub create: fn() -> Box<dyn PaintOp>,
}

/// Todas as engines registradas, na ordem de exibição da UI.
pub fn registry() -> &'static [PaintOpFactory] {
    &[pixel::FACTORY, colorsmudge::FACTORY]
}

/// Resolve o `paintopid` de um preset. `None` = engine ainda não portada —
/// o preset não deve carregar como outra engine (ADR-0002).
pub fn factory_for(id: &str) -> Option<&'static PaintOpFactory> {
    registry().iter().find(|f| f.id == id)
}

/// Estado do espaçamento de dabs ao longo de um traço — o equivalente ao
/// controle de spacing do KisPaintOp (Krita). Compartilhado por todas as
/// engines; estados específicos (ex: tinta carregada do smudge) ficam nas
/// structs de estado de cada paint op.
pub struct StrokeState {
    last: Option<(f32, f32)>,
    acc: f32,
    /// Acumulador 2D do spacing anisotrópico (Krita: `accumDistance`), medido
    /// como o vetor do último dab até o último ponto do traço.
    acc_xy: (f32, f32),
}

impl Default for StrokeState {
    fn default() -> Self {
        StrokeState {
            last: None,
            acc: 0.0,
            acc_xy: (0.0, 0.0),
        }
    }
}

impl StrokeState {
    /// Último ponto do traço (início do próximo segmento).
    pub fn last(&self) -> Option<(f32, f32)> {
        self.last
    }

    pub fn reset(&mut self) {
        self.last = None;
        self.acc = 0.0;
        self.acc_xy = (0.0, 0.0);
    }

    /// Avança o traço até (x, y), disparando `dab` a cada `step` px
    /// (Krita: spacing é fração do diâmetro; o step já vem calculado).
    pub fn line_to(&mut self, step: f32, x: f32, y: f32, mut dab: impl FnMut(f32, f32)) {
        match self.last {
            None => dab(x, y),
            Some((lx, ly)) => {
                let dx = x - lx;
                let dy = y - ly;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 1e-6 {
                    return;
                }
                let (ux, uy) = (dx / dist, dy / dist);
                let first = step - self.acc;
                if dist >= first {
                    let mut travelled = first;
                    let (mut px, mut py) = (lx + ux * first, ly + uy * first);
                    dab(px, py);
                    while travelled + step <= dist {
                        px += ux * step;
                        py += uy * step;
                        travelled += step;
                        dab(px, py);
                    }
                    self.acc = dist - travelled;
                } else {
                    self.acc += dist;
                }
            }
        }
        self.last = Some((x, y));
    }

    /// Avança o traço até (x, y) com spacing **anisotrópico** por eixo (Krita:
    /// `KisDistanceInformation::getNextPointPositionAnisotropic`, rotação 0).
    /// Os dabs caem na elipse de semieixos `(step_x, step_y)`: num traço
    /// vertical o passo é `step_y`, num horizontal `step_x`. É o que evita as
    /// frestas de um pincel de ratio baixo (a elipse é fina no eixo curto,
    /// então os dabs ficam mais próximos no sentido do traço vertical).
    ///
    /// Com `step_x == step_y` delega ao caminho isotrópico, byte-idêntico ao
    /// comportamento anterior (golden).
    pub fn line_to_aniso(
        &mut self,
        step_x: f32,
        step_y: f32,
        x: f32,
        y: f32,
        mut dab: impl FnMut(f32, f32),
    ) {
        // Krita: MIN_DISTANCE_SPACING = 0.5 (px de dispositivo).
        let sx = step_x.max(0.5);
        let sy = step_y.max(0.5);
        if (sx - sy).abs() <= 1e-6 {
            self.acc_xy = (0.0, 0.0);
            self.line_to(sx, x, y, dab);
            return;
        }
        let (mut lx, mut ly) = match self.last {
            None => {
                dab(x, y);
                self.last = Some((x, y));
                self.acc_xy = (0.0, 0.0);
                return;
            }
            Some(p) => p,
        };
        let (a_rev, b_rev) = (1.0 / sx, 1.0 / sy);
        // Safety guard: a bounded number of dabs per segment.
        let mut guard = 0u32;
        loop {
            let dx = x - lx;
            let dy = y - ly;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 1e-6 || guard > 1_000_000 {
                break;
            }
            guard += 1;
            // accumDistance = vetor do último dab até o ponto atual (lx, ly).
            let (ax, ay) = self.acc_xy;
            let gamma = (ax * a_rev) * (ax * a_rev) + (ay * b_rev) * (ay * b_rev) - 1.0;
            if gamma >= 0.0 {
                // Já passou da elipse: pinta no ponto atual e recomeça (Krita
                // devolve t = 0).
                dab(lx, ly);
                self.acc_xy = (0.0, 0.0);
                continue;
            }
            let alpha = (dx * a_rev) * (dx * a_rev) + (dy * b_rev) * (dy * b_rev);
            let beta = ax * dx * a_rev * a_rev + ay * dy * b_rev * b_rev;
            let d4 = beta * beta - alpha * gamma;
            if d4 < 0.0 || alpha <= 1e-12 {
                // Sem solução neste segmento: acumula e espera o próximo.
                self.acc_xy = (ax + dx, ay + dy);
                break;
            }
            let k = (-beta + d4.sqrt()) / alpha;
            if !(0.0..=1.0).contains(&k) {
                self.acc_xy = (ax + dx, ay + dy);
                break;
            }
            let (nx, ny) = (lx + dx * k, ly + dy * k);
            dab(nx, ny);
            self.acc_xy = (0.0, 0.0);
            lx = nx;
            ly = ny;
        }
        self.last = Some((x, y));
    }

    /// Como [`line_to_aniso`](Self::line_to_aniso), mas o espaçamento pode
    /// **mudar a cada dab**: o callback devolve o `(step_x, step_y)` a usar
    /// dali para frente (Krita: `KisDistanceInformation` reavalia o spacing
    /// por dab, com a pressão do ponto atual). A elipse é resolvida a cada
    /// passo — com `step_x == step_y` vira o círculo (isotrópico).
    pub fn line_to_aniso_dyn(
        &mut self,
        step0_x: f32,
        step0_y: f32,
        x: f32,
        y: f32,
        mut dab: impl FnMut(f32, f32) -> (f32, f32),
    ) {
        let (mut sx, mut sy) = (step0_x.max(0.5), step0_y.max(0.5));
        let (mut lx, mut ly) = match self.last {
            None => {
                // Primeiro ponto do traço: um dab na origem; o espaçamento
                // devolvido vale para o próximo segmento.
                dab(x, y);
                self.last = Some((x, y));
                self.acc_xy = (0.0, 0.0);
                return;
            }
            Some(p) => p,
        };
        let mut guard = 0u32;
        loop {
            let dx = x - lx;
            let dy = y - ly;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 1e-6 || guard > 1_000_000 {
                break;
            }
            guard += 1;
            let (a_rev, b_rev) = (1.0 / sx, 1.0 / sy);
            let (ax, ay) = self.acc_xy;
            let gamma = (ax * a_rev) * (ax * a_rev) + (ay * b_rev) * (ay * b_rev) - 1.0;
            if gamma >= 0.0 {
                let (nsx, nsy) = dab(lx, ly);
                sx = nsx.max(0.5);
                sy = nsy.max(0.5);
                self.acc_xy = (0.0, 0.0);
                continue;
            }
            let alpha = (dx * a_rev) * (dx * a_rev) + (dy * b_rev) * (dy * b_rev);
            let beta = ax * dx * a_rev * a_rev + ay * dy * b_rev * b_rev;
            let d4 = beta * beta - alpha * gamma;
            if d4 < 0.0 || alpha <= 1e-12 {
                self.acc_xy = (ax + dx, ay + dy);
                break;
            }
            let k = (-beta + d4.sqrt()) / alpha;
            if !(0.0..=1.0).contains(&k) {
                self.acc_xy = (ax + dx, ay + dy);
                break;
            }
            let (nx, ny) = (lx + dx * k, ly + dy * k);
            let (nsx, nsy) = dab(nx, ny);
            sx = nsx.max(0.5);
            sy = nsy.max(0.5);
            self.acc_xy = (0.0, 0.0);
            lx = nx;
            ly = ny;
        }
        self.last = Some((x, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aniso_vertical_uses_the_y_step() {
        let mut s = StrokeState::default();
        let mut ys = Vec::new();
        s.line_to_aniso(10.0, 2.0, 0.0, 0.0, |_, y| ys.push(y));
        s.line_to_aniso(10.0, 2.0, 0.0, 10.0, |_, y| ys.push(y));
        // Primeiro dab na origem, depois a cada 2 px em y (não 10).
        assert_eq!(ys[0], 0.0);
        for w in ys.windows(2) {
            assert!((w[1] - w[0] - 2.0).abs() < 1e-3, "passo y: {ys:?}");
        }
        assert!((ys.last().unwrap() - 10.0).abs() < 1e-3);
    }

    #[test]
    fn aniso_horizontal_uses_the_x_step() {
        let mut s = StrokeState::default();
        let mut xs = Vec::new();
        s.line_to_aniso(2.0, 10.0, 0.0, 0.0, |x, _| xs.push(x));
        s.line_to_aniso(2.0, 10.0, 10.0, 0.0, |x, _| xs.push(x));
        assert_eq!(xs[0], 0.0);
        for w in xs.windows(2) {
            assert!((w[1] - w[0] - 2.0).abs() < 1e-3, "passo x: {xs:?}");
        }
        assert!((xs.last().unwrap() - 10.0).abs() < 1e-3);
    }

    #[test]
    fn aniso_diagonal_follows_the_ellipse() {
        let mut s = StrokeState::default();
        let mut first: Option<(f32, f32)> = None;
        s.line_to_aniso(10.0, 2.0, 0.0, 0.0, |_, _| {});
        s.line_to_aniso(10.0, 2.0, 10.0, 10.0, |x, y| {
            if first.is_none() {
                first = Some((x, y));
            }
        });
        let (x, y) = first.expect("um dab no primeiro cruzamento");
        // Elipse (x/10)² + (y/2)² = 1 na diagonal x = y = d/√2:
        // d²·(1/200 + 1/8) = 1.
        let d = (x * x + y * y).sqrt();
        let expected = 1.0 / (1.0f32 / 200.0 + 1.0f32 / 8.0).sqrt();
        assert!((d - expected).abs() < 1e-2, "d={d} esperado={expected}");
    }

    #[test]
    fn aniso_equal_axes_matches_isotropic() {
        let mut iso = StrokeState::default();
        let mut aniso = StrokeState::default();
        let mut a = Vec::new();
        let mut b = Vec::new();
        for i in 0..=12 {
            let x = i as f32 * 3.0;
            let y = (i as f32 * 0.6).sin() * 7.0;
            iso.line_to(4.0, x, y, |px, py| a.push((px, py)));
            aniso.line_to_aniso(4.0, 4.0, x, y, |px, py| b.push((px, py)));
        }
        assert_eq!(a, b, "spacing igual nos dois eixos = caminho antigo");
    }

    #[test]
    fn aniso_dyn_recomputes_the_step_per_dab() {
        // Item 2 (Krita: effectiveSpacing em paintAt): o passo muda a cada dab.
        // Começa em 8, cai geometricamente até 1; o espaçamento entre dabs no
        // fim do traço deve ser ~1 (não congelado em 8).
        let mut s = StrokeState::default();
        let mut xs = Vec::new();
        let mut step = 8.0f32;
        let mut dab = |x: f32| {
            xs.push(x);
            step = (step * 0.95).max(1.0);
            (step, step)
        };
        s.line_to_aniso_dyn(8.0, 8.0, 0.0, 0.0, |x, _| dab(x));
        s.line_to_aniso_dyn(8.0, 8.0, 300.0, 0.0, |x, _| dab(x));
        assert!(xs.len() > 40, "muitos dabs: {}", xs.len());
        let gaps: Vec<f32> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        // Os primeiros dabs andam ~8 px; os últimos, ~1 px.
        assert!(gaps[0] > 5.0, "início com passo grande: {}", gaps[0]);
        assert!(
            *gaps.last().unwrap() < 1.5,
            "fim com passo pequeno: {:?}",
            gaps.last()
        );
        assert!(
            (xs.last().unwrap() - 300.0).abs() < 2.0,
            "alcança o fim: {:?}",
            xs.last()
        );
    }
}
