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
//!   - `deformbrush` — deform / Liquify em campo de deslocamento (ADR-0030) [core]
//!   - mypaint, sketch, spray...                              [a portar]

pub mod colorsmudge;
pub mod deform;
pub mod pixel;
pub mod shared;

use crate::pen::PenSample;
use crate::surface::Surface;

pub use colorsmudge::{
    ColorSmudgeBrush, ColorSmudgeCurves, ColorSmudgeParams, OverlayProjectionProvider,
    PaintThicknessMode, SmudgeMode,
};
pub use deform::DeformBrush;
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
    &[pixel::FACTORY, colorsmudge::FACTORY, deform::FACTORY]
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
        dab: impl FnMut(f32, f32),
    ) {
        self.line_to_aniso_rot(step_x, step_y, 0.0, x, y, dab);
    }

    /// Like [`line_to_aniso`](Self::line_to_aniso), with the ellipse rotated by
    /// `rot_rad` (Krita `KisSpacingInformation::rotation` =
    /// `KisRotationOption::apply`, radians; `QTransform::rotateRadians` maps
    /// `(vx, vy)` to `(vx·cos − vy·sin, vx·sin + vy·cos)`).
    ///
    /// `self.acc_xy` stays stored in world/canvas coordinates and is rotated into
    /// the ellipse frame only for evaluating `gamma`/`alpha`/`beta`; emitted dab
    /// positions and accumulated deltas remain in world coordinates, so
    /// multi-segment walks stay consistent. With `rot_rad == 0.0` or isotropic
    /// axes the original code path runs bit-identically.
    pub fn line_to_aniso_rot(
        &mut self,
        step_x: f32,
        step_y: f32,
        rot_rad: f32,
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
        let mut guard = 0u32;

        if rot_rad == 0.0 {
            loop {
                let dx = x - lx;
                let dy = y - ly;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist <= 1e-6 || guard > 1_000_000 {
                    break;
                }
                guard += 1;
                let (ax, ay) = self.acc_xy;
                let gamma = (ax * a_rev) * (ax * a_rev) + (ay * b_rev) * (ay * b_rev) - 1.0;
                if gamma >= 0.0 {
                    dab(lx, ly);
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
                dab(nx, ny);
                self.acc_xy = (0.0, 0.0);
                lx = nx;
                ly = ny;
            }
            self.last = Some((x, y));
            return;
        }

        let (sin, cos) = rot_rad.sin_cos();
        loop {
            let dx = x - lx;
            let dy = y - ly;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 1e-6 || guard > 1_000_000 {
                break;
            }
            guard += 1;
            // Local ellipse frame: rotate world `acc_xy` and `(dx, dy)` by `rot_rad`.
            let (wx, wy) = self.acc_xy;
            let ax = cos * wx - sin * wy;
            let ay = sin * wx + cos * wy;
            let ldx = cos * dx - sin * dy;
            let ldy = sin * dx + cos * dy;
            let gamma = (ax * a_rev) * (ax * a_rev) + (ay * b_rev) * (ay * b_rev) - 1.0;
            if gamma >= 0.0 {
                dab(lx, ly);
                self.acc_xy = (0.0, 0.0);
                continue;
            }
            let alpha = (ldx * a_rev) * (ldx * a_rev) + (ldy * b_rev) * (ldy * b_rev);
            let beta = ax * ldx * a_rev * a_rev + ay * ldy * b_rev * b_rev;
            let d4 = beta * beta - alpha * gamma;
            if d4 < 0.0 || alpha <= 1e-12 {
                self.acc_xy = (wx + dx, wy + dy);
                break;
            }
            let k = (-beta + d4.sqrt()) / alpha;
            if !(0.0..=1.0).contains(&k) {
                self.acc_xy = (wx + dx, wy + dy);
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
    ///
    /// Delegates to the rotated ellipse walker with `rot_rad = 0.0`.
    pub fn line_to_aniso_dyn(
        &mut self,
        step0_x: f32,
        step0_y: f32,
        x: f32,
        y: f32,
        mut dab: impl FnMut(f32, f32) -> (f32, f32),
    ) {
        self.line_to_aniso_dyn_rot(step0_x, step0_y, 0.0, x, y, move |dx, dy| {
            let (nsx, nsy) = dab(dx, dy);
            (nsx, nsy, 0.0)
        });
    }

    /// Dynamic per-dab spacing on a rotated ellipse (Krita
    /// `KisDistanceInformation::getNextPointPositionAnisotropic` with
    /// `KisSpacingInformation::rotation` updated per dab).
    ///
    /// `dab` returns `(step_x, step_y, rot_rad)` for the next step from that dab.
    /// `acc_xy` is stored in world coordinates and rotated by `rot_rad` only to
    /// solve the ellipse; `rot_rad == 0.0` steps run bit-identically to the
    /// original unrotated walker.
    pub fn line_to_aniso_dyn_rot(
        &mut self,
        step0_x: f32,
        step0_y: f32,
        rot0_rad: f32,
        x: f32,
        y: f32,
        mut dab: impl FnMut(f32, f32) -> (f32, f32, f32),
    ) {
        let (mut sx, mut sy) = (step0_x.max(0.5), step0_y.max(0.5));
        let mut rot_rad = rot0_rad;
        let (mut lx, mut ly) = match self.last {
            None => {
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
            let (wx, wy) = self.acc_xy;
            let (ax, ay, ldx, ldy) = if rot_rad != 0.0 {
                let (sin, cos) = rot_rad.sin_cos();
                (
                    cos * wx - sin * wy,
                    sin * wx + cos * wy,
                    cos * dx - sin * dy,
                    sin * dx + cos * dy,
                )
            } else {
                (wx, wy, dx, dy)
            };
            let gamma = (ax * a_rev) * (ax * a_rev) + (ay * b_rev) * (ay * b_rev) - 1.0;
            if gamma >= 0.0 {
                let (nsx, nsy, nrot) = dab(lx, ly);
                sx = nsx.max(0.5);
                sy = nsy.max(0.5);
                rot_rad = nrot;
                self.acc_xy = (0.0, 0.0);
                continue;
            }
            let alpha = (ldx * a_rev) * (ldx * a_rev) + (ldy * b_rev) * (ldy * b_rev);
            let beta = ax * ldx * a_rev * a_rev + ay * ldy * b_rev * b_rev;
            let d4 = beta * beta - alpha * gamma;
            if d4 < 0.0 || alpha <= 1e-12 {
                self.acc_xy = (wx + dx, wy + dy);
                break;
            }
            let k = (-beta + d4.sqrt()) / alpha;
            if !(0.0..=1.0).contains(&k) {
                self.acc_xy = (wx + dx, wy + dy);
                break;
            }
            let (nx, ny) = (lx + dx * k, ly + dy * k);
            let (nsx, nsy, nrot) = dab(nx, ny);
            sx = nsx.max(0.5);
            sy = nsy.max(0.5);
            rot_rad = nrot;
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

    #[test]
    fn aniso_rot_memileo_steps_short_axis_on_h_v_d45_dm45() {
        // memileo 07: 160x93 tip at brush angle 270 deg -> (sx, sy) = (12.09, 20.8)
        // Krita rotation_angle values: H=0, V=270 deg, D45=315 deg, D-45=45 deg.
        let cases = [
            ("H", 0.0, (600.0, 0.0), 12.09f32),
            ("V", 1.5 * std::f32::consts::PI, (0.0, 600.0), 12.09f32),
            (
                "D45",
                1.75 * std::f32::consts::PI,
                (424.26407, 424.26407),
                12.09f32,
            ),
            (
                "D-45",
                std::f32::consts::FRAC_PI_4,
                (424.26407, -424.26407),
                12.09f32,
            ),
            // Perpendicular to the ellipse's local X (long-axis step 20.8):
            ("perp", 1.5 * std::f32::consts::PI, (600.0, 0.0), 20.8f32),
        ];
        for (label, rot, (x1, y1), want_step) in cases {
            let mut s = StrokeState::default();
            let mut pts = Vec::new();
            s.line_to_aniso_rot(12.09, 20.8, rot, 0.0, 0.0, |x, y| pts.push((x, y)));
            s.line_to_aniso_rot(12.09, 20.8, rot, x1, y1, |x, y| pts.push((x, y)));
            assert!(pts.len() > 20, "{label}: enough dabs ({})", pts.len());
            for w in pts.windows(2) {
                let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
                assert!(
                    (d - want_step).abs() < 0.02,
                    "{label}: step {d} != expected {want_step} (pts {w:?})"
                );
            }
        }
    }

    #[test]
    fn aniso_rot_zero_is_bit_identical_and_isotropic_ignores_rot() {
        let mut a = StrokeState::default();
        let mut b = StrokeState::default();
        let mut pa = Vec::new();
        let mut pb = Vec::new();
        let pts: Vec<(f32, f32)> = (0..=40)
            .map(|i| (i as f32 * 7.3, (i as f32 * 0.37).sin() * 23.0))
            .collect();
        for &(x, y) in &pts {
            a.line_to_aniso(9.0, 4.0, x, y, |px, py| pa.push((px, py)));
            b.line_to_aniso_rot(9.0, 4.0, 0.0, x, y, |px, py| pb.push((px, py)));
        }
        assert_eq!(
            pa, pb,
            "rot_rad == 0 must be bit-identical to line_to_aniso"
        );

        let mut c = StrokeState::default();
        let mut pc = Vec::new();
        let mut iso = StrokeState::default();
        let mut piso = Vec::new();
        for &(x, y) in &pts {
            c.line_to_aniso_rot(5.0, 5.0, 1.234, x, y, |px, py| pc.push((px, py)));
            iso.line_to(5.0, x, y, |px, py| piso.push((px, py)));
        }
        assert_eq!(
            pc, piso,
            "equal axes must stay isotropic regardless of rotation"
        );
    }

    #[test]
    fn aniso_rot_multi_segment_accumulates_consistently() {
        let rot = 1.75 * std::f32::consts::PI; // 315 deg, move along 45 deg
        let mut one = StrokeState::default();
        let mut many = StrokeState::default();
        let mut p1 = Vec::new();
        let mut p2 = Vec::new();
        one.line_to_aniso_rot(12.09, 20.8, rot, 0.0, 0.0, |x, y| p1.push((x, y)));
        one.line_to_aniso_rot(12.09, 20.8, rot, 424.26407, 424.26407, |x, y| {
            p1.push((x, y))
        });

        // 37 uneven small segments along the exact same ray (last reaches same endpoint).
        let total = 600.0f32;
        many.line_to_aniso_rot(12.09, 20.8, rot, 0.0, 0.0, |x, y| p2.push((x, y)));
        for i in 1..=37 {
            let d = if i == 37 {
                total
            } else {
                total * (i as f32 / 37.0) + (i as f32 * 0.13).sin() * 0.7
            };
            let s = d / 2.0f32.sqrt();
            many.line_to_aniso_rot(12.09, 20.8, rot, s, s, |x, y| p2.push((x, y)));
        }
        assert_eq!(
            p1.len(),
            p2.len(),
            "dab counts must match across multi-segment walk"
        );
        for (a, b) in p1.iter().zip(&p2) {
            assert!(
                (a.0 - b.0).abs() < 0.05 && (a.1 - b.1).abs() < 0.05,
                "position drift {a:?} vs {b:?}"
            );
        }
    }

    #[test]
    fn aniso_dyn_rot_steps_short_axis_on_h_v_d45_dm45_and_long_on_perp() {
        let cases = [
            ("H", 0.0, (600.0, 0.0), 12.09f32),
            ("V", 1.5 * std::f32::consts::PI, (0.0, 600.0), 12.09f32),
            (
                "D45",
                1.75 * std::f32::consts::PI,
                (424.26407, 424.26407),
                12.09f32,
            ),
            (
                "D-45",
                std::f32::consts::FRAC_PI_4,
                (424.26407, -424.26407),
                12.09f32,
            ),
            ("long", std::f32::consts::FRAC_PI_2, (600.0, 0.0), 20.8f32),
        ];
        for (label, rot, (x1, y1), want_step) in cases {
            let mut s = StrokeState::default();
            let mut pts = Vec::new();
            s.line_to_aniso_dyn_rot(12.09, 20.8, rot, 0.0, 0.0, |x, y| {
                pts.push((x, y));
                (12.09, 20.8, rot)
            });
            s.line_to_aniso_dyn_rot(12.09, 20.8, rot, x1, y1, |x, y| {
                pts.push((x, y));
                (12.09, 20.8, rot)
            });
            assert!(pts.len() > 20, "{label}: dabs {}", pts.len());
            for w in pts.windows(2) {
                let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
                assert!(
                    (d - want_step).abs() < 0.02,
                    "{label}: step {d} != {want_step}"
                );
            }
        }
    }

    #[test]
    fn aniso_dyn_rot_zero_is_bit_identical_to_line_to_aniso_dyn() {
        let mut ca = StrokeState::default();
        let mut cb = StrokeState::default();
        let mut va = Vec::new();
        let mut vb = Vec::new();
        for i in 0..=30 {
            let (x, y) = (i as f32 * 8.7, (i as f32 * 0.4).sin() * 19.0);
            ca.line_to_aniso_dyn(7.0, 3.5, x, y, |px, py| {
                va.push((px, py));
                (7.0, 3.5)
            });
            cb.line_to_aniso_dyn_rot(7.0, 3.5, 0.0, x, y, |px, py| {
                vb.push((px, py));
                (7.0, 3.5, 0.0)
            });
        }
        assert_eq!(va, vb);
    }

    #[test]
    fn aniso_dyn_rot_dynamic_rotation_change_and_multisegment_consistency() {
        // rot transitions from 0 to PI/2 after halfway along a 45-degree ray.
        let mut s = StrokeState::default();
        let mut pts = Vec::new();
        s.line_to_aniso_dyn_rot(12.0, 6.0, 0.0, 0.0, 0.0, |x, y| {
            pts.push((x, y));
            let next_rot = if x > 150.0 {
                std::f32::consts::FRAC_PI_2
            } else {
                0.0
            };
            (12.0, 6.0, next_rot)
        });
        s.line_to_aniso_dyn_rot(12.0, 6.0, 0.0, 400.0, 400.0, |x, y| {
            pts.push((x, y));
            let next_rot = if x > 150.0 {
                std::f32::consts::FRAC_PI_2
            } else {
                0.0
            };
            (12.0, 6.0, next_rot)
        });
        assert!(
            pts.len() > 15,
            "dabs emitted across rotation change: {}",
            pts.len()
        );
        for w in pts.windows(2) {
            assert!(
                w[1].0 >= w[0].0 - 1e-4 && w[1].1 >= w[0].1 - 1e-4,
                "monotonic progress: {w:?}"
            );
        }

        // Multi-segment consistency with constant rotated ellipse.
        let rot = 1.75 * std::f32::consts::PI;
        let mut one = StrokeState::default();
        let mut many = StrokeState::default();
        let mut p1 = Vec::new();
        let mut p2 = Vec::new();
        one.line_to_aniso_dyn_rot(12.09, 20.8, rot, 0.0, 0.0, |_, _| (12.09, 20.8, rot));
        one.line_to_aniso_dyn_rot(12.09, 20.8, rot, 424.26407, 424.26407, |x, y| {
            p1.push((x, y));
            (12.09, 20.8, rot)
        });
        let mut p0 = Vec::new();
        many.line_to_aniso_dyn_rot(12.09, 20.8, rot, 0.0, 0.0, |x, y| {
            p0.push((x, y));
            (12.09, 20.8, rot)
        });
        for i in 1..=41 {
            let d = if i == 41 {
                600.0
            } else {
                600.0 * (i as f32 / 41.0) + (i as f32 * 0.29).cos() * 0.5
            };
            let s = d / 2.0f32.sqrt();
            many.line_to_aniso_dyn_rot(12.09, 20.8, rot, s, s, |x, y| {
                p2.push((x, y));
                (12.09, 20.8, rot)
            });
        }
        assert_eq!(p1.len(), p2.len(), "dab counts equal");
        for (a, b) in p1.iter().zip(&p2) {
            assert!(
                (a.0 - b.0).abs() < 0.05 && (a.1 - b.1).abs() < 0.05,
                "drift {a:?} vs {b:?}"
            );
        }
        assert!(!p1.is_empty());
        assert_eq!(p0.len(), 1);
    }
}
