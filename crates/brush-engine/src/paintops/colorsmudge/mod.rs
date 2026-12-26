//! Color Smudge — modular port of Krita 6.0.2.1 `KisColorSmudgeOp` (see
//! `krita.rs` for the faithful core). The legacy seed (`params.krita_engine =
//! false`) is preserved bit-for-bit for `tests/golden/stroke.ppm` until CS3.

pub mod krita;
mod params;

pub use params::{ColorSmudgeParams, SmudgeMode};

use crate::blend::mix;
use crate::mask::AutoBrushMask;
use crate::paintops::{PaintOp, PaintOpFactory, StrokeState};
use crate::pen::PenSample;
use crate::surface::{Rgba, Surface};

/// Registry entry for this engine (ADR-0006).
pub const FACTORY: PaintOpFactory = PaintOpFactory {
    id: "colorsmudge",
    name: "Color Smudge",
    create: || Box::new(ColorSmudgeBrush::new(ColorSmudgeParams::default())),
};

/// Per-stroke state: dab spacing + the currently loaded ink (the "dirty brush"
/// of the smudge). Internal to the engine.
#[derive(Default)]
struct ColorSmudgeState {
    stroke: StrokeState,
    smudge_color: Option<Rgba>,
    /// Anchor of the last rendered dab (Krita: `m_lastPaintPos`).
    last_pos: Option<(f32, f32)>,
    /// Scratch buffer for one dab's blended pixels (delta, f32).
    blend_buf: Vec<Rgba>,
}

impl ColorSmudgeState {
    fn reset(&mut self) {
        self.stroke.reset();
        self.smudge_color = None;
        self.last_pos = None;
        self.blend_buf.clear();
    }
}

pub struct ColorSmudgeBrush {
    pub params: ColorSmudgeParams,
    state: ColorSmudgeState,
}

impl ColorSmudgeBrush {
    pub fn new(params: ColorSmudgeParams) -> Self {
        ColorSmudgeBrush {
            params,
            state: ColorSmudgeState::default(),
        }
    }

    fn step(params: &ColorSmudgeParams, pressure: f32) -> f32 {
        (params.size * pressure * params.spacing).max(1.0)
    }

    /// Legacy seed: colour deposited this dab (dragged ink + brush colour).
    fn deposit_color<S: ?Sized + Surface>(
        params: &ColorSmudgeParams,
        surface: &S,
        smudge_color: &mut Option<Rgba>,
        x: f32,
        y: f32,
        radius: f32,
    ) -> Rgba {
        if params.smudge <= 0.0 {
            return params.color;
        }
        let picked = surface.average_color(x, y, radius);
        let base = match *smudge_color {
            Some(c) => c,
            None => picked,
        };
        let dragged = mix(base, picked, params.smudge);
        *smudge_color = Some(dragged);
        mix(dragged, params.color, params.smudge_mix)
    }

    fn dab_inner<S: ?Sized + Surface>(
        params: &ColorSmudgeParams,
        surface: &mut S,
        smudge_color: &mut Option<Rgba>,
        x: f32,
        y: f32,
        pressure: f32,
    ) {
        let radius = (params.size * pressure * 0.5).max(0.5);
        let mask = AutoBrushMask::new(radius, params.hardness);
        let deposit = Self::deposit_color(params, surface, smudge_color, x, y, radius);

        let left = (x - mask.extent_x) as i32;
        let top = (y - mask.extent_y) as i32;
        for my in 0..mask.height {
            for mx in 0..mask.width {
                let px = left + mx as i32;
                let py = top + my as i32;
                if px < 0 || py < 0 || px >= surface.width() as i32 || py >= surface.height() as i32
                {
                    continue;
                }
                let w = mask.at(mx, my);
                if w < 0.02 {
                    continue;
                }
                let k = (w * params.opacity * params.deposit_rate).min(1.0);
                if k <= f32::EPSILON {
                    continue;
                }
                let dst = surface.get(px as usize, py as usize);
                surface.set_pixel(px as usize, py as usize, mix(dst, deposit, k));
            }
        }
    }

    /// Stamps one dab at `(x, y)`: legacy deposit or the faithful Krita core.
    pub fn dab<S: ?Sized + Surface>(&mut self, surface: &mut S, x: f32, y: f32, pressure: f32) {
        if self.params.krita_engine {
            let ColorSmudgeState {
                last_pos,
                blend_buf,
                ..
            } = &mut self.state;
            krita::paint_krita_dab(&self.params, surface, last_pos, x, y, pressure, blend_buf);
        } else {
            Self::dab_inner(
                &self.params,
                surface,
                &mut self.state.smudge_color,
                x,
                y,
                pressure,
            );
        }
    }
}

impl PaintOp for ColorSmudgeBrush {
    fn id(&self) -> &'static str {
        FACTORY.id
    }

    fn reset_stroke(&mut self) {
        self.state.reset();
    }

    /// Continues the stroke up to `sample.pos`, placing dabs at the configured
    /// spacing.
    fn line_to(&mut self, surface: &mut dyn Surface, sample: &PenSample) {
        let params = self.params;
        let pressure = sample.pressure;
        let step = Self::step(&params, pressure);
        let (x, y) = sample.pos;
        if params.krita_engine {
            let ColorSmudgeState {
                stroke,
                last_pos,
                blend_buf,
                ..
            } = &mut self.state;
            stroke.line_to(step, x, y, |dx, dy| {
                krita::paint_krita_dab(&params, surface, last_pos, dx, dy, pressure, blend_buf)
            });
        } else {
            let ColorSmudgeState {
                stroke,
                smudge_color,
                ..
            } = &mut self.state;
            stroke.line_to(step, x, y, |dx, dy| {
                Self::dab_inner(&params, surface, smudge_color, dx, dy, pressure)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::ColorMixMode;
    use crate::surface::Rgba;

    fn is_white(p: Rgba) -> bool {
        p.r > 0.97 && p.g > 0.97 && p.b > 0.97
    }
    fn is_reddish(p: Rgba) -> bool {
        p.r > 0.5 && p.g < 0.5 && p.b < 0.5
    }

    #[test]
    fn krita_first_dab_only_sets_anchor() {
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::WHITE);
        let mut params = ColorSmudgeParams {
            krita_engine: true,
            size: 20.0,
            hardness: 1.0,
            opacity: 1.0,
            ..Default::default()
        };
        params.color = Rgba::rgb(1.0, 0.0, 0.0);
        params.color_rate = 1.0;
        params.use_new_engine = true;
        let mut brush = ColorSmudgeBrush::new(params);
        brush.reset_stroke();
        // 1st dab only anchors — canvas untouched.
        brush.dab(&mut canvas, 20.0, 20.0, 1.0);
        assert!(is_white(canvas.get(20, 20)), "1º dab não deve pintar");
        // 2nd dab displaced → paints around (22,20).
        brush.dab(&mut canvas, 22.0, 20.0, 1.0);
        assert!(
            !is_white(canvas.get(22, 20)),
            "2º dab deslocado deve pintar"
        );
    }

    #[test]
    fn krita_smearing_drags_red_into_white() {
        // Left half red, right half white; drag left→right with colour_rate 0.
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::WHITE);
        for y in 0..64 {
            for x in 0..32 {
                canvas.set_pixel(x, y, Rgba::rgb(1.0, 0.0, 0.0));
            }
        }
        let params = ColorSmudgeParams {
            krita_engine: true,
            size: 16.0,
            hardness: 1.0,
            opacity: 1.0,
            mode: SmudgeMode::Smearing,
            use_new_engine: true,
            smear_alpha: true,
            smudge_rate: 1.0,
            color_rate: 0.0,
            ..Default::default()
        };
        let mut brush = ColorSmudgeBrush::new(params);
        brush.reset_stroke();
        // Drag from the red side into the white side.
        brush.line_to(&mut canvas, &PenSample::mouse(24.0, 32.0));
        brush.line_to(&mut canvas, &PenSample::mouse(44.0, 32.0));
        // Some pixel that was white (right of 32) now carries dragged red.
        let dragged = canvas.get(40, 32);
        assert!(
            is_reddish(dragged),
            "smearing deve arrastar vermelho para a região branca: {dragged:?}"
        );
    }

    #[test]
    fn krita_rates_match_new_engine_and_legacy_formulas() {
        let mut p = ColorSmudgeParams {
            use_new_engine: true,
            smear_alpha: true,
            ..Default::default()
        };
        let r = krita::compute_rates(&p, 0.5, 0.6, 0.8);
        assert_eq!(r.final_opacity, 1.0);
        assert!(r.smear_copy);
        assert!(r.final_copy);
        assert!((r.color_rate_opacity - 0.8 * 0.8 * 0.5).abs() < 1e-6);
        assert!((r.dulling_rate_opacity - 0.8 * 0.6 * 0.5).abs() < 1e-6);
        assert!((r.smear_rate_opacity - 0.6 * 0.5).abs() < 1e-6);

        // NewEngine with smear_alpha=false: the smear pass uses OVER, but the
        // final blit is always COPY (Krita Base::finalCompositeOp ignores
        // smearAlpha; only MaskLegacy returns OVER).
        let p_no_sa = ColorSmudgeParams {
            use_new_engine: true,
            smear_alpha: false,
            ..Default::default()
        };
        let r_no_sa = krita::compute_rates(&p_no_sa, 0.5, 0.6, 0.8);
        assert!(!r_no_sa.smear_copy);
        assert!(r_no_sa.final_copy);

        // Legacy: linear colorRate, final_opacity = sr*op, smear_copy = true.
        p.use_new_engine = false;
        p.max_smudge_rate = 0.3;
        p.smear_alpha = false;
        let r2 = krita::compute_rates(&p, 0.5, 0.6, 0.8);
        let max_color_rate = (1.0f32 - 0.3).max(0.2);
        assert!(r2.smear_copy);
        assert!(!r2.final_copy);
        assert_eq!(r2.smear_rate_opacity, 1.0);
        assert_eq!(r2.dulling_rate_opacity, 1.0);
        assert!((r2.final_opacity - 0.6 * 0.5).abs() < 1e-6);
        assert!(
            (r2.color_rate_opacity - (max_color_rate * 0.8 * 0.5).clamp(0.0, 1.0)).abs() < 1e-6
        );
    }

    #[test]
    fn krita_smear_alpha_copy_vs_over() {
        let base = ColorSmudgeParams {
            krita_engine: true,
            size: 20.0,
            hardness: 1.0,
            opacity: 1.0,
            mode: SmudgeMode::Smearing,
            use_new_engine: true,
            smear_alpha: true,
            smudge_rate: 1.0,
            color_rate: 0.0,
            color: Rgba::TRANSPARENT,
            ..Default::default()
        };
        // Left half transparent, right half opaque red.
        let make = || {
            let mut c = crate::surface::Image::new(64, 64, Rgba::TRANSPARENT);
            for y in 0..64 {
                for x in 24..64 {
                    c.set_pixel(x, y, Rgba::rgb(1.0, 0.0, 0.0));
                }
            }
            c
        };

        // Drag transparent -> opaque red at identical smudge_rate = 1.0.
        let mut c_copy = make();
        let mut b_copy = ColorSmudgeBrush::new(base);
        b_copy.reset_stroke();
        b_copy.line_to(&mut c_copy, &PenSample::mouse(12.0, 32.0));
        b_copy.line_to(&mut c_copy, &PenSample::mouse(30.0, 32.0));
        let copy_px = c_copy.get(30, 32);

        let mut over_params = base;
        over_params.smear_alpha = false;
        let mut c_over = make();
        let mut b_over = ColorSmudgeBrush::new(over_params);
        b_over.reset_stroke();
        b_over.line_to(&mut c_over, &PenSample::mouse(12.0, 32.0));
        b_over.line_to(&mut c_over, &PenSample::mouse(30.0, 32.0));
        let over_px = c_over.get(30, 32);

        assert!(
            copy_px.a < 0.1,
            "COPY com src transparente deve apagar alpha: {copy_px:?}"
        );
        assert!(
            over_px.a > 0.99,
            "OVER com src transparente deve preservar alpha do dst: {over_px:?}"
        );

        // Partial COPY of opaque red onto transparent must keep pure red RGB (no dark halo).
        let mut partial_copy = base;
        partial_copy.smudge_rate = 0.5;
        let mut c_rev = make();
        let mut b_rev = ColorSmudgeBrush::new(partial_copy);
        b_rev.reset_stroke();
        b_rev.dab(&mut c_rev, 36.0, 32.0, 1.0); // anchor in opaque red
        b_rev.dab(&mut c_rev, 12.0, 32.0, 1.0); // paint into transparent
        let p = c_rev.get(12, 32);
        assert!(p.a > 0.4 && p.a < 0.6, "alpha parcial esperado ~0.5: {p:?}");
        assert!(
            p.r > 0.99,
            "COPY premultiplicado não deve escurecer RGB: {p:?}"
        );
    }

    #[test]
    fn krita_color_mix_pbm_and_spectral_yellow_plus_blue_is_green() {
        for mode in [ColorMixMode::Pbm, ColorMixMode::Spectral] {
            // Yellow canvas; blue brush; color_rate 0.7.
            let mut canvas = crate::surface::Image::new(48, 48, Rgba::rgb(1.0, 1.0, 0.0));
            let params = ColorSmudgeParams {
                krita_engine: true,
                size: 16.0,
                hardness: 1.0,
                opacity: 1.0,
                mode: SmudgeMode::Dulling,
                use_new_engine: true,
                smear_alpha: true,
                smudge_rate: 0.0,
                color: Rgba::rgb(0.0, 0.0, 1.0),
                color_rate: 0.7,
                color_mix_mode: mode,
                ..Default::default()
            };
            let mut brush = ColorSmudgeBrush::new(params);
            brush.reset_stroke();
            brush.dab(&mut canvas, 24.0, 24.0, 1.0); // anchor
            brush.dab(&mut canvas, 24.5, 24.0, 1.0); // paint
            let px = canvas.get(24, 24);
            assert!(
                px.g > px.r && px.g > px.b,
                "amarelo+azul em {mode:?} deve dar verde: {px:?}"
            );
        }
    }

    #[test]
    fn krita_dulling_legacy_allows_radius_above_one() {
        use crate::mask::AutoBrushMask;
        // Center 4x4 blue block on a red canvas.
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::rgb(1.0, 0.0, 0.0));
        for y in 30..34 {
            for x in 30..34 {
                canvas.set_pixel(x, y, Rgba::rgb(0.0, 0.0, 1.0));
            }
        }
        let mask = AutoBrushMask::new(2.0, 1.0);
        // Legacy (weighted = false) needs the 3.0 cap to blow past the blue block.
        let avg1 = krita::sample_dulling_color(&canvas, 30, 30, &mask, 1.0, false);
        let avg3 = krita::sample_dulling_color(&canvas, 30, 30, &mask, 3.0, false);
        assert!(
            avg1.b > avg1.r,
            "radius 1.0 deve predominar o bloco azul: {avg1:?}"
        );
        assert!(
            avg3.r > avg1.r,
            "radius 3.0 (blowRect) deve expandir sobre o vermelho: {avg3:?} vs {avg1:?}"
        );
    }
}
