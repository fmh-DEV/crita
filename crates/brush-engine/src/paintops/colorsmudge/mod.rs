//! Color Smudge — modular port of Krita 6.0.2.1 `KisColorSmudgeOp` (see
//! `strategy.rs` for the faithful core). The legacy seed (`params.krita_engine =
//! false`) is preserved bit-for-bit for `tests/golden/stroke.ppm` until CS3.

mod overlay;
mod params;
pub mod strategy;

pub use overlay::OverlayProjectionProvider;
pub use params::{ColorSmudgeCurves, ColorSmudgeParams, PaintThicknessMode, SmudgeMode};

use crate::blend::mix;
use crate::mask::AutoBrushMask;
use crate::paintops::{PaintOp, PaintOpFactory, StrokeState};
use crate::pen::PenSample;
use crate::surface::{Image, Rgba, Surface};

/// Registry entry for this engine (ADR-0006).
pub const FACTORY: PaintOpFactory = PaintOpFactory {
    id: "colorsmudge",
    name: "Color Smudge",
    create: || Box::new(ColorSmudgeBrush::new(ColorSmudgeParams::default())),
};

/// Per-stroke state: dab spacing + the currently loaded ink (the "dirty brush"
/// of the smudge). Internal to the engine.
struct ColorSmudgeState {
    stroke: StrokeState,
    smudge_color: Option<Rgba>,
    /// Anchor of the last rendered dab (Krita: `m_lastPaintPos`).
    last_pos: Option<(f32, f32)>,
    /// Scratch buffer for one dab's blended pixels (delta, f32).
    blend_buf: Vec<Rgba>,
    /// Sensor accumulators for the Krita core (scatter/tip/density dynamics).
    metrics: crate::sensors::StrokeMetrics,
    /// Painted-dab counter (multi-frame `.gih` frame selection).
    dab_index: u32,
    /// Reusable mask scratch (`AutoBrushMask::into_data` → next dab).
    mask_buf: Vec<f32>,
    /// Per-dab effective coverage (`m` after texture/cutoff × `final_opacity`)
    /// for pixels the final blit paints; 0 on skipped pixels.
    eff_buf: Vec<f32>,
    /// Per-stroke texture offset (Krita: `isRandomOffsetX/Y`), drawn once on
    /// the first dab of the stroke when `base.texture` is active.
    tex_offset: Option<(f32, f32)>,
    /// Lazy sparse 128×128 tile maps for `StrategyLightness` heightmap and
    /// color-only state. Empty `BTreeMap`s allocate zero heap bytes; only
    /// tiles actually touched by a LightnessMap brush are allocated, and
    /// `reset_stroke` drops every box immediately.
    heightmap_buf: strategy::SparseTileSurface,
    color_only_buf: strategy::SparseTileSurface,
    light_color_rect: Vec<Rgba>,
    light_height_rect: Vec<Rgba>,
    /// Projection overlay scratch for `OverlayMode` (`m_imageOverlayDevice`):
    /// seeded from the caller's projection snapshot only when `overlay_mode`
    /// is true, so non-overlay brushes allocate zero bytes here.
    overlay_buf: Option<overlay::OverlayDevice>,
}

impl Default for ColorSmudgeState {
    fn default() -> Self {
        ColorSmudgeState {
            stroke: StrokeState::default(),
            smudge_color: None,
            last_pos: None,
            blend_buf: Vec::new(),
            // Deterministic per-stroke seed (same convention as `PixelBrush`).
            metrics: crate::sensors::StrokeMetrics::new(0),
            dab_index: 0,
            mask_buf: Vec::new(),
            eff_buf: Vec::new(),
            tex_offset: None,
            heightmap_buf: strategy::SparseTileSurface::default(),
            color_only_buf: strategy::SparseTileSurface::default(),
            light_color_rect: Vec::new(),
            light_height_rect: Vec::new(),
            overlay_buf: None,
        }
    }
}

impl ColorSmudgeState {
    fn reset(&mut self) {
        self.stroke.reset();
        self.smudge_color = None;
        self.last_pos = None;
        self.blend_buf.clear();
        self.metrics = crate::sensors::StrokeMetrics::new(0);
        self.dab_index = 0;
        self.mask_buf.clear();
        self.eff_buf.clear();
        self.tex_offset = None;
        self.heightmap_buf.clear();
        self.color_only_buf.clear();
        self.light_color_rect.clear();
        self.light_height_rect.clear();
        self.overlay_buf = None;
    }
}

pub struct ColorSmudgeBrush {
    pub params: ColorSmudgeParams,
    state: ColorSmudgeState,
    /// Full decoded preset (`PixelBrushParams`) for the real brush tip and the
    /// pixel dynamics (Krita `KisBrush` + paint-op options). `None` = the legacy
    /// circular mask from `ColorSmudgeParams.hardness`.
    tip_base: Option<Box<crate::paintops::PixelBrushParams>>,
    /// Pressure/sensor curves for the smudge-specific options (Krita
    /// `SmudgeRate*`/`ColorRate*`/`SmudgeRadius*`). `None` = the scalars apply
    /// verbatim (the manual sliders path).
    curves: Option<Box<ColorSmudgeCurves>>,
    /// Projection snapshot supplied by the caller for `OverlayMode` strokes
    /// (`image->projection()`). Consumed once into `state.overlay_buf`.
    overlay_source: Option<Image>,
    overlay_provider: Option<std::sync::Arc<dyn OverlayProjectionProvider>>,
}

impl ColorSmudgeBrush {
    pub fn new(params: ColorSmudgeParams) -> Self {
        ColorSmudgeBrush {
            params,
            state: ColorSmudgeState::default(),
            tip_base: None,
            curves: None,
            overlay_source: None,
            overlay_provider: None,
        }
    }

    /// Attaches the full decoded `PixelBrushParams` so the Krita Color Smudge
    /// core renders the real brush tip (`Auto` or `.gbr`/`.gih`/`.png`) and
    /// reuses `ratio`, `rotation`, `softness`, `mirror`, `scatter`, and `size`
    /// dynamics without duplicating them.
    pub fn with_base(mut self, base: Box<crate::paintops::PixelBrushParams>) -> Self {
        self.tip_base = Some(base);
        self
    }

    /// Attaches the smudge-specific pressure curves (`SmudgeRate`,
    /// `ColorRate`, `SmudgeRadius`). Without them the scalar params apply
    /// verbatim; with them Krita's `isChecked ? sizeLikeValue : fallback`
    /// rules decide each rate per dab.
    pub fn with_curves(mut self, curves: Box<ColorSmudgeCurves>) -> Self {
        self.curves = Some(curves);
        self
    }

    /// Supplies the image projection snapshot (`image->projection()`) used by
    /// `OverlayMode` (`MergedPaint`) as its source device
    /// (`KisColorSmudgeStrategyWithOverlay.cpp:26-33`). Consumed on the next
    /// stroke's first dab when `params.overlay_mode` is true; ignored otherwise.
    pub fn with_overlay_source(mut self, projection: Image) -> Self {
        self.set_overlay_source(Some(projection));
        self
    }

    pub fn set_overlay_source(&mut self, projection: Option<Image>) {
        self.overlay_provider = None;
        self.overlay_source = projection;
        self.state.overlay_buf = None;
    }

    /// Supplies a lazy projection provider (`image->projection()` over the
    /// pre-stroke document layers) for `OverlayMode` (`MergedPaint`). Tiles are
    /// composited on demand (at most once per 128×128 tile per stroke).
    pub fn with_overlay_provider(
        mut self,
        provider: std::sync::Arc<dyn OverlayProjectionProvider>,
    ) -> Self {
        self.set_overlay_provider(Some(provider));
        self
    }

    pub fn set_overlay_provider(
        &mut self,
        provider: Option<std::sync::Arc<dyn OverlayProjectionProvider>>,
    ) {
        self.overlay_provider = provider;
        self.overlay_source = None;
        self.state.overlay_buf = None;
    }

    #[cfg(test)]
    pub(crate) fn heightmap_buffer_len(&self) -> usize {
        self.state.heightmap_buf.allocated_pixels()
    }

    #[cfg(test)]
    pub(crate) fn overlay_allocated_tiles(&self) -> usize {
        self.state
            .overlay_buf
            .as_ref()
            .map_or(0, |d| d.allocated_tiles())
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
            if self.params.overlay_mode && self.state.overlay_buf.is_none() {
                self.state.overlay_buf = self
                    .overlay_provider
                    .take()
                    .map(overlay::OverlayDevice::from_provider)
                    .or_else(|| {
                        self.overlay_source
                            .take()
                            .map(overlay::OverlayDevice::Dense)
                    });
            }
            let sample = PenSample {
                pressure,
                ..PenSample::mouse(x, y)
            };
            let ColorSmudgeState {
                last_pos,
                blend_buf,
                metrics,
                dab_index,
                mask_buf,
                eff_buf,
                tex_offset,
                heightmap_buf,
                color_only_buf,
                light_color_rect,
                light_height_rect,
                overlay_buf,
                ..
            } = &mut self.state;
            let input = metrics.register_dab(&sample);
            let mut ctx = strategy::SmudgeDabCtx {
                base: self.tip_base.as_deref(),
                curves: self.curves.as_deref(),
                input,
                metrics: &mut *metrics,
                dab_index: &mut *dab_index,
                mask_buf: &mut *mask_buf,
                blend_buf: &mut *blend_buf,
                eff_buf: &mut *eff_buf,
                tex_offset: &mut *tex_offset,
                overlay_buf: overlay_buf.as_mut(),
            };
            let mut scratch = strategy::LightnessScratch {
                heightmap: heightmap_buf,
                color_only: color_only_buf,
                last_pos,
                color_rect: light_color_rect,
                height_rect: light_height_rect,
            };
            strategy::paint_dab_dispatch(
                &self.params,
                surface,
                x,
                y,
                pressure,
                &mut ctx,
                &mut scratch,
            );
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
            if params.overlay_mode && self.state.overlay_buf.is_none() {
                self.state.overlay_buf = self
                    .overlay_provider
                    .take()
                    .map(overlay::OverlayDevice::from_provider)
                    .or_else(|| {
                        self.overlay_source
                            .take()
                            .map(overlay::OverlayDevice::Dense)
                    });
            }
            let base = self.tip_base.as_deref();
            let curves = self.curves.as_deref();
            // Krita `KisPaintInformation::mix`: pressure (and tilt) are
            // interpolated along the segment, so every dab sees its own
            // pressure. With constant rates this only mattered for size; now
            // that `SmudgeRate`/`ColorRate`/`SmudgeRadius` curves are live the
            // segment-end pressure would otherwise be applied to the whole
            // segment and the first/last ramps would paint wrong.
            let seg_start = self.state.stroke.last().unwrap_or(sample.pos);
            let seg_dx = x - seg_start.0;
            let seg_dy = y - seg_start.1;
            let seg_len = seg_dx.hypot(seg_dy);
            let prev_sample = self.state.metrics.last_sample().unwrap_or(*sample);
            // Krita `KisBrushBasedPaintOp::effectiveSpacing` uses the rotated tip
            // AABB (`characteristicSize`) × `spacing` — anisotropic when
            // `Spacing/Isotropic` is off. Probe `dynamics` on a cloned `metrics`
            // so the live RNG/sensor accumulators are never advanced twice.
            // Krita `KisBrushBasedPaintOp::effectiveSpacing` keeps `(sx, sy)` on
            // the static brush-angle AABB and carries the dynamic Rotation angle
            // separately in `KisSpacingInformation` (`line_to_aniso_rot`).
            let aniso_step = base.map(|b| {
                if crate::paintops::pixel::dynamics::distance_spacing_enabled(&b.airbrush) {
                    let mut peek = self.state.metrics.clone();
                    let input = peek.register_dab(sample);
                    let dyn_ = crate::paintops::pixel::dynamics::dynamics(b, &input, &mut peek);
                    crate::paintops::pixel::dynamics::spacing_and_rot_for(b, &dyn_, &input, &peek)
                } else {
                    (1.0e9, 1.0e9, 0.0)
                }
            });
            let ColorSmudgeState {
                stroke,
                last_pos,
                blend_buf,
                metrics,
                dab_index,
                mask_buf,
                eff_buf,
                tex_offset,
                heightmap_buf,
                color_only_buf,
                light_color_rect,
                light_height_rect,
                overlay_buf,
                ..
            } = &mut self.state;
            let mut paint_dab_at = |dx: f32, dy: f32| {
                let t = if seg_len > 1e-6 {
                    ((dx - seg_start.0).hypot(dy - seg_start.1) / seg_len).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let dab_pressure =
                    prev_sample.pressure + (sample.pressure - prev_sample.pressure) * t;
                let dab_sample = PenSample {
                    pos: (dx, dy),
                    pressure: dab_pressure,
                    tilt: (
                        prev_sample.tilt.0 + (sample.tilt.0 - prev_sample.tilt.0) * t,
                        prev_sample.tilt.1 + (sample.tilt.1 - prev_sample.tilt.1) * t,
                    ),
                    rotation: prev_sample.rotation + (sample.rotation - prev_sample.rotation) * t,
                    tangential_pressure: prev_sample.tangential_pressure
                        + (sample.tangential_pressure - prev_sample.tangential_pressure) * t,
                    perspective: prev_sample.perspective
                        + (sample.perspective - prev_sample.perspective) * t,
                    ..*sample
                };
                let input = metrics.register_dab(&dab_sample);
                let mut ctx = strategy::SmudgeDabCtx {
                    base,
                    curves,
                    input,
                    metrics: &mut *metrics,
                    dab_index: &mut *dab_index,
                    mask_buf: &mut *mask_buf,
                    blend_buf: &mut *blend_buf,
                    eff_buf: &mut *eff_buf,
                    tex_offset: &mut *tex_offset,
                    overlay_buf: overlay_buf.as_mut(),
                };
                let mut scratch = strategy::LightnessScratch {
                    heightmap: heightmap_buf,
                    color_only: color_only_buf,
                    last_pos,
                    color_rect: light_color_rect,
                    height_rect: light_height_rect,
                };
                strategy::paint_dab_dispatch(
                    &params,
                    surface,
                    dx,
                    dy,
                    dab_pressure,
                    &mut ctx,
                    &mut scratch,
                );
            };
            match aniso_step {
                Some((sx, sy, rot)) => {
                    stroke.line_to_aniso_rot(sx, sy, rot, x, y, &mut paint_dab_at)
                }
                None => stroke.line_to(step, x, y, &mut paint_dab_at),
            }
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
        let r = strategy::compute_rates(&p, 0.5, 0.6, 0.8);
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
        let r_no_sa = strategy::compute_rates(&p_no_sa, 0.5, 0.6, 0.8);
        assert!(!r_no_sa.smear_copy);
        assert!(r_no_sa.final_copy);

        // Legacy: linear colorRate, final_opacity = sr*op, smear_copy = true.
        p.use_new_engine = false;
        p.max_smudge_rate = 0.3;
        p.smear_alpha = false;
        let r2 = strategy::compute_rates(&p, 0.5, 0.6, 0.8);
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
        let avg1 = strategy::sample_dulling_color(&canvas, 30, 30, &mask, 1.0, false);
        let avg3 = strategy::sample_dulling_color(&canvas, 30, 30, &mask, 3.0, false);
        assert!(
            avg1.b > avg1.r,
            "radius 1.0 deve predominar o bloco azul: {avg1:?}"
        );
        assert!(
            avg3.r > avg1.r,
            "radius 3.0 (blowRect) deve expandir sobre o vermelho: {avg3:?} vs {avg1:?}"
        );
    }

    #[test]
    fn krita_with_base_uses_auto_ratio_and_sampled_tip() {
        use crate::paintops::PixelBrushParams;
        use crate::tip::{BrushType, GrayTile, SampledTip};

        let params = ColorSmudgeParams {
            krita_engine: true,
            size: 32.0,
            opacity: 1.0,
            mode: SmudgeMode::Smearing,
            use_new_engine: true,
            smear_alpha: true,
            smudge_rate: 0.0,
            color_rate: 1.0,
            color: Rgba::rgb(1.0, 0.0, 0.0),
            ..Default::default()
        };

        // 1) Auto tip with ratio = 0.25: the dab is a real ellipse (rx = 16,
        // ry = 4), not a circle.
        let base = PixelBrushParams {
            size: 32.0,
            brush_type: BrushType::Auto,
            tip: crate::mask::BrushTip {
                ratio: 0.25,
                ..Default::default()
            },
            ..PixelBrushParams::default()
        };
        let mut brush = ColorSmudgeBrush::new(params).with_base(Box::new(base));
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::WHITE);
        brush.reset_stroke();
        brush.dab(&mut canvas, 32.0, 32.0, 1.0);
        brush.dab(&mut canvas, 32.5, 32.0, 1.0);
        assert!(
            is_reddish(canvas.get(32 + 12, 32)),
            "eixo horizontal deve pintar: {:?}",
            canvas.get(44, 32)
        );
        assert!(
            is_white(canvas.get(32, 32 + 12)),
            "eixo vertical fora da elipse (ratio 0.25) deve ficar intacto: {:?}",
            canvas.get(32, 44)
        );

        // 2) Predefined tip: an 8x8 GrayTile with only the left half opaque.
        let base = PixelBrushParams {
            size: 32.0,
            brush_type: BrushType::Predefined,
            sampled: SampledTip {
                bitmap: GrayTile::from_fn(8, 8, |x, _| if x < 4 { 1.0 } else { 0.0 }),
                ..Default::default()
            },
            ..PixelBrushParams::default()
        };
        let mut brush = ColorSmudgeBrush::new(params).with_base(Box::new(base));
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::WHITE);
        brush.reset_stroke();
        brush.dab(&mut canvas, 32.0, 32.0, 1.0);
        brush.dab(&mut canvas, 32.5, 32.0, 1.0);
        assert!(
            is_reddish(canvas.get(32 - 8, 32)),
            "metade esquerda do SampledTip deve pintar: {:?}",
            canvas.get(24, 32)
        );
        assert!(
            is_white(canvas.get(32 + 8, 32)),
            "metade direita do SampledTip deve ficar intacta: {:?}",
            canvas.get(40, 32)
        );
    }

    #[test]
    fn krita_with_base_applies_texture_mask() {
        use crate::paintops::{PixelBrushParams, Texture, TexturingMode};
        use crate::tip::GrayTile;

        // 2x2 checker: t == 0 where (x+y) is even, t == 1 where odd.
        let texture = Texture {
            enabled: true,
            strength: 1.0,
            mode: TexturingMode::Multiply,
            bitmap: Some(GrayTile::from_fn(2, 2, |x, y| {
                if (x + y) % 2 == 0 {
                    0.0
                } else {
                    1.0
                }
            })),
            ..Texture::default()
        };
        let base = PixelBrushParams {
            size: 16.0,
            texture,
            ..PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            size: 16.0,
            opacity: 1.0,
            mode: SmudgeMode::Smearing,
            use_new_engine: true,
            smear_alpha: true,
            smudge_rate: 0.0,
            color_rate: 1.0,
            color: Rgba::rgb(0.0, 0.0, 1.0),
            ..Default::default()
        };
        let mut brush = ColorSmudgeBrush::new(params).with_base(Box::new(base));
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::WHITE);
        brush.reset_stroke();
        brush.dab(&mut canvas, 32.0, 32.0, 1.0);
        brush.dab(&mut canvas, 32.5, 32.0, 1.0);
        let mut blue = 0;
        let mut white = 0;
        for y in 28..36 {
            for x in 28..36 {
                let p = canvas.get(x, y);
                if p.b > 0.9 && p.r < 0.1 && p.a > 0.9 {
                    blue += 1;
                } else if is_white(p) {
                    white += 1;
                }
            }
        }
        assert!(blue > 0, "textura Multiply deve pintar onde t == 1");
        assert!(white > 0, "textura Multiply deve mascarar onde t == 0");
    }

    #[test]
    fn krita_with_base_applies_composite_op_darken_and_erase() {
        use crate::composite::BrushCompositeOp;
        use crate::paintops::PixelBrushParams;

        // Darken: gray brush over a half-black / half-white canvas.
        let base = PixelBrushParams {
            size: 16.0,
            composite_op: BrushCompositeOp::Darken,
            ..PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            size: 16.0,
            opacity: 1.0,
            mode: SmudgeMode::Smearing,
            use_new_engine: true,
            smear_alpha: true,
            smudge_rate: 0.0,
            color_rate: 1.0,
            color: Rgba::rgb(0.5, 0.5, 0.5),
            ..Default::default()
        };
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::WHITE);
        for y in 0..64 {
            for x in 0..32 {
                canvas.set_pixel(x, y, Rgba::rgb(0.0, 0.0, 0.0));
            }
        }
        let mut brush = ColorSmudgeBrush::new(params).with_base(Box::new(base));
        brush.reset_stroke();
        brush.dab(&mut canvas, 16.0, 32.0, 1.0); // anchor (black side)
        brush.dab(&mut canvas, 16.5, 32.0, 1.0); // paint on black
        brush.dab(&mut canvas, 48.0, 32.0, 1.0); // paint on white
        assert!(
            canvas.get(16, 32).r < 0.05,
            "Darken sobre preto deve permanecer preto: {:?}",
            canvas.get(16, 32)
        );
        assert!(
            canvas.get(48, 32).r < 0.6,
            "Darken sobre branco deve escurecer: {:?}",
            canvas.get(48, 32)
        );

        // Erase: destination-out over an opaque red canvas.
        let base = PixelBrushParams {
            size: 16.0,
            composite_op: BrushCompositeOp::Erase,
            ..PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            color: Rgba::rgb(1.0, 0.0, 0.0),
            ..params
        };
        let mut canvas = crate::surface::Image::new(64, 64, Rgba::rgb(1.0, 0.0, 0.0));
        let mut brush = ColorSmudgeBrush::new(params).with_base(Box::new(base));
        brush.reset_stroke();
        brush.dab(&mut canvas, 32.0, 32.0, 1.0); // anchor
        brush.dab(&mut canvas, 32.5, 32.0, 1.0); // paint (erase)
        let p = canvas.get(32, 32);
        assert!(p.a < 0.2, "Erase deve reduzir o alpha no centro: {p:?}");
    }

    /// The smear pass must mix yellow canvas ink with blue canvas ink through
    /// K-M / PBM (`color_mix_mode`), which plain COPY (`None`) cannot do.
    #[test]
    fn krita_smearing_mixes_yellow_and_blue_to_green_in_pbm_and_spectral() {
        use crate::color::ColorMixMode;

        let render = |mode: ColorMixMode| {
            let mut canvas = crate::surface::Image::new(48, 48, Rgba::TRANSPARENT);
            for y in 0..48 {
                for x in 0..48 {
                    let c = if x < 24 {
                        Rgba::rgb(1.0, 1.0, 0.0)
                    } else {
                        Rgba::rgb(0.0, 0.0, 1.0)
                    };
                    canvas.set_pixel(x, y, c);
                }
            }
            let params = ColorSmudgeParams {
                krita_engine: true,
                mode: SmudgeMode::Smearing,
                use_new_engine: true,
                smear_alpha: true,
                smudge_rate: 0.5,
                max_smudge_rate: 0.5,
                color_rate: 0.0,
                size: 20.0,
                hardness: 1.0,
                opacity: 1.0,
                color: Rgba::rgb(0.0, 0.0, 1.0),
                color_mix_mode: mode,
                ..Default::default()
            };
            let mut brush = ColorSmudgeBrush::new(params);
            brush.reset_stroke();
            brush.dab(&mut canvas, 16.0, 24.0, 1.0); // anchor on yellow
            brush.dab(&mut canvas, 32.0, 24.0, 1.0); // smear yellow into blue
            canvas.get(32, 24)
        };

        // Plain COPY only lerps the channels: no green dominance, no gain.
        let none = render(ColorMixMode::None);
        assert!(
            !(none.g > none.r && none.g > none.b),
            "None não deve gerar verde dominante: {none:?}"
        );
        for mode in [ColorMixMode::Pbm, ColorMixMode::Spectral] {
            let px = render(mode);
            assert!(
                px.g > px.r && px.g > px.b,
                "amarelo carregado sobre azul em {mode:?} deve dar verde: {px:?}"
            );
            assert!(
                px.g > none.g + 0.05,
                "{mode:?} deve misturar mais verde que None ({:.3} vs {:.3}): {px:?}",
                px.g,
                none.g
            );
        }
    }
}

#[cfg(test)]
mod cs_curve_tests {
    use super::*;
    use crate::curve::CubicCurve;
    use crate::sensors::{SensorData, SensorId};

    /// The Color Rate pressure curve must suppress paint at low pressure and
    /// allow it at full pressure (Krita `kis_colorsmudgeop.cpp:197`).
    #[test]
    fn krita_color_rate_curve_suppresses_paint_at_low_pressure() {
        let mut color_rate = crate::sensors::CurveOption::new("ColorRate");
        color_rate.is_checked = true;
        color_rate.use_curve = true;
        color_rate.use_same_curve = true;
        color_rate.strength = 1.0;
        color_rate.common_curve = CubicCurve::from_string("0,0;0.5,0;1,1;");
        let mut pressure = SensorData::new(SensorId::Pressure);
        pressure.is_active = true;
        color_rate.sensors = vec![pressure];
        let curves = ColorSmudgeCurves {
            color_rate,
            ..ColorSmudgeCurves::default()
        };

        let params = ColorSmudgeParams {
            krita_engine: true,
            size: 20.0,
            opacity: 1.0,
            spacing: 0.02,
            mode: SmudgeMode::Smearing,
            use_new_engine: true,
            smear_alpha: true,
            smudge_rate: 0.0,
            max_smudge_rate: 0.0,
            color_rate: 1.0,
            color: Rgba::rgb(0.0, 0.0, 1.0),
            ..Default::default()
        };

        let render = |pressure: f32| {
            let mut brush = ColorSmudgeBrush::new(params).with_curves(Box::new(curves.clone()));
            let mut canvas = crate::surface::Image::new(48, 48, Rgba::rgb(1.0, 0.0, 0.0));
            brush.reset_stroke();
            brush.dab(&mut canvas, 24.0, 24.0, pressure);
            brush.dab(&mut canvas, 25.0, 24.0, pressure);
            canvas.get(25, 24)
        };

        // Low pressure: the curve is 0 → no color deposited (stays red).
        let low = render(0.3);
        assert!(
            low.r > 0.95 && low.b < 0.05,
            "pressão 0.3 (curva 0) não deve pintar: {low:?}"
        );
        // Full pressure: the curve is 1 → blue.
        let high = render(1.0);
        assert!(
            high.b > 0.95,
            "pressão 1.0 (curva 1) deve pintar azul: {high:?}"
        );
    }

    fn eval_color_rate(params: &ColorSmudgeParams, curves: &ColorSmudgeCurves) -> (f32, f32) {
        use crate::sensors::StrokeMetrics;
        let mut metrics = StrokeMetrics::new(0);
        let input = metrics.register_dab(&crate::pen::PenSample::mouse(0.0, 0.0));
        let cr = if curves.color_rate.is_checked {
            (params.color_rate * curves.color_rate.size_like_value(&input, &metrics, true) as f32)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rates = strategy::compute_rates(params, params.opacity, 0.0, cr);
        (cr, rates.color_rate_opacity)
    }

    #[test]
    fn krita_color_rate_value_zero_with_curve_stays_zero_like_krita() {
        let mut color_rate = crate::sensors::CurveOption::new("ColorRate");
        color_rate.is_checked = true;
        color_rate.use_curve = true;
        color_rate.use_same_curve = true;
        color_rate.common_curve =
            CubicCurve::from_string("0.115208,0;0.357142,0.148077;0.608977,0.768072;0.663594,1;");
        color_rate.sensors = vec![{
            let mut s = SensorData::new(SensorId::Pressure);
            s.is_active = true;
            s
        }];
        let curves = ColorSmudgeCurves {
            color_rate,
            ..ColorSmudgeCurves::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            smudge_rate: 0.0,
            color_rate: 0.0,
            color: Rgba::rgb(0.0, 0.0, 1.0),
            ..Default::default()
        };
        let (cr, cr_op) = eval_color_rate(&params, &curves);
        assert_eq!(cr, 0.0, "ColorRateValue=0 zeroes effective cr in Krita too");
        assert_eq!(cr_op, 0.0);

        let mut brush = ColorSmudgeBrush::new(params).with_curves(Box::new(curves));
        let mut canvas = crate::surface::Image::new(48, 48, Rgba::TRANSPARENT);
        brush.reset_stroke();
        brush.dab(&mut canvas, 24.0, 24.0, 1.0);
        brush.dab(&mut canvas, 25.0, 24.0, 1.0);
        assert_eq!(
            canvas.get(25, 24).a,
            0.0,
            "no blue pigment deposited on transparent canvas"
        );
    }

    #[test]
    fn krita_color_rate_scalar_is_applied_once_not_ignored_or_doubled() {
        // `ColorRateValue = 0.2` + flat curve 1.0 → effective cr = 0.2 (NewEngine
        // color_rate_opacity = cr²·op = 0.04, not 0 and not 1).
        let mut color_rate = crate::sensors::CurveOption::new("ColorRate");
        color_rate.is_checked = true;
        color_rate.use_curve = true;
        color_rate.use_same_curve = true;
        color_rate.common_curve = CubicCurve::from_string("0,1;1,1;");
        color_rate.sensors = vec![{
            let mut s = SensorData::new(SensorId::Pressure);
            s.is_active = true;
            s
        }];
        let mut curves = ColorSmudgeCurves {
            color_rate,
            ..ColorSmudgeCurves::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            smudge_rate: 0.0,
            color_rate: 0.2,
            ..Default::default()
        };
        let (cr, cr_op) = eval_color_rate(&params, &curves);
        assert!((cr - 0.2).abs() < 1e-6, "eff cr must be 0.2, got {cr}");
        assert!(
            (cr_op - 0.04).abs() < 1e-5,
            "NewEngine crOp=cr²·op=0.04, got {cr_op}"
        );

        // Real `23_i_wet_paint` shape: `ColorRateValue=1`, `UseCurve=false`,
        // legacy MaskLegacy (`use_new_engine=false`) with `max_smudge_rate=1`:
        // cr = 1.0 and legacy max_color_rate = max(1-1, 0.2) = 0.2 → crOp = 0.2
        // (matches Krita black-bg/white-fg core deposit 195.6/255).
        curves.color_rate.use_curve = false;
        let legacy_params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: false,
            smudge_rate: 1.0,
            max_smudge_rate: 1.0,
            color_rate: 1.0,
            ..Default::default()
        };
        let (lcr, lcr_op) = eval_color_rate(&legacy_params, &curves);
        assert!((lcr - 1.0).abs() < 1e-6);
        assert!((lcr_op - 0.2).abs() < 1e-6);
    }

    #[test]
    fn krita_pressure_color_rate_false_still_gates_color_rate_off() {
        let mut color_rate = crate::sensors::CurveOption::new("ColorRate");
        color_rate.is_checked = false;
        color_rate.use_curve = true;
        color_rate.common_curve = CubicCurve::from_string("0,1;1,1;");
        let curves = ColorSmudgeCurves {
            color_rate,
            ..ColorSmudgeCurves::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            color_rate: 1.0,
            ..Default::default()
        };
        let (cr, cr_op) = eval_color_rate(&params, &curves);
        assert_eq!(cr, 0.0);
        assert_eq!(cr_op, 0.0);
    }

    fn aniso_test_brush(
        size: f32,
        bw: u32,
        bh: u32,
        spacing: f32,
        angle: f32,
        isotropic: bool,
    ) -> ColorSmudgeBrush {
        let sampled = crate::tip::SampledTip {
            bitmap: crate::tip::GrayTile::from_fn(bw, bh, |_, _| 1.0),
            kind: crate::tip::TipKind::Image,
            ..crate::tip::SampledTip::default()
        };
        let mut base = crate::paintops::PixelBrushParams {
            size,
            spacing,
            brush_type: crate::tip::BrushType::Predefined,
            sampled,
            isotropic_spacing: isotropic,
            ..crate::paintops::PixelBrushParams::default()
        };
        base.tip.angle = angle;
        base.tip.ratio = 1.0;
        base.tip.auto_spacing = false;
        let cs = ColorSmudgeParams {
            krita_engine: true,
            size,
            spacing,
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(cs).with_base(Box::new(base))
    }

    #[test]
    fn m01_rotated_tip_spacing_is_anisotropic_horizontal_vs_vertical() {
        let angle = 4.712_39f32; // <Brush angle="4.71239"> (270 deg)
        let mut b = aniso_test_brush(100.0, 200, 140, 0.06, angle, false);
        let mut img = crate::surface::Image::new(500, 400, Rgba::rgb(1.0, 1.0, 1.0));
        b.reset_stroke();
        b.line_to(&mut img, &PenSample::mouse(150.0, 160.0));
        b.line_to(&mut img, &PenSample::mouse(350.0, 160.0));
        let h_dabs = b.state.dab_index;
        assert!(
            (44..=50).contains(&h_dabs),
            "expected ~47 horizontal dabs, got {h_dabs}"
        );

        let mut b2 = aniso_test_brush(100.0, 200, 140, 0.06, angle, false);
        let mut img2 = crate::surface::Image::new(500, 400, Rgba::rgb(1.0, 1.0, 1.0));
        b2.reset_stroke();
        b2.line_to(&mut img2, &PenSample::mouse(160.0, 150.0));
        b2.line_to(&mut img2, &PenSample::mouse(160.0, 350.0));
        let v_dabs = b2.state.dab_index;
        assert!(
            (31..=36).contains(&v_dabs),
            "expected ~33 vertical dabs, got {v_dabs}"
        );
        assert!(
            h_dabs > v_dabs + 10,
            "horizontal uses narrow 4.2px axis ({h_dabs} vs {v_dabs})"
        );
    }

    #[test]
    fn m09_rotated_tip_short_segment_fires_one_painted_dab() {
        let angle = 4.712_39f32;
        let mut b = aniso_test_brush(196.0, 196, 124, 0.24, angle, false);
        let mut img = crate::surface::Image::new(500, 320, Rgba::rgb(1.0, 1.0, 1.0));
        b.reset_stroke();
        b.line_to(&mut img, &PenSample::mouse(150.0, 160.0));
        b.line_to(&mut img, &PenSample::mouse(197.0, 160.0));
        assert_eq!(
            b.state.dab_index, 1,
            "47px segment > 29.76px step must paint 1 dab"
        );
    }

    #[test]
    fn isotropic_spacing_flag_keeps_axes_equal_counts() {
        let angle = 4.712_39f32;
        let mut b = aniso_test_brush(100.0, 200, 140, 0.06, angle, true);
        let mut img = crate::surface::Image::new(500, 400, Rgba::rgb(1.0, 1.0, 1.0));
        b.reset_stroke();
        b.line_to(&mut img, &PenSample::mouse(150.0, 160.0));
        b.line_to(&mut img, &PenSample::mouse(350.0, 160.0));
        let h_dabs = b.state.dab_index;

        let mut b2 = aniso_test_brush(100.0, 200, 140, 0.06, angle, true);
        let mut img2 = crate::surface::Image::new(500, 400, Rgba::rgb(1.0, 1.0, 1.0));
        b2.reset_stroke();
        b2.line_to(&mut img2, &PenSample::mouse(160.0, 150.0));
        b2.line_to(&mut img2, &PenSample::mouse(160.0, 350.0));
        assert_eq!(b2.state.dab_index, h_dabs);
    }

    #[test]
    fn colorsmudge_rotated_hose_spacing_uses_dynamic_rotation_frame() {
        use crate::sensors::{CurveOption, SensorData, SensorId, StrokeMetrics};
        let mut b = aniso_test_brush(160.0, 160, 93, 0.13, 4.712_39, false);
        let mut ro = CurveOption::new("Rotation");
        ro.is_checked = true;
        ro.use_curve = true;
        ro.use_same_curve = false;
        ro.strength = 1.0;
        ro.sensors = vec![SensorData {
            id: SensorId::DrawingAngle,
            curve: crate::curve::CubicCurve::from_points(&[
                crate::curve::CurvePoint {
                    x: 0.0,
                    y: 0.0,
                    is_corner: false,
                },
                crate::curve::CurvePoint {
                    x: 1.0,
                    y: 1.0,
                    is_corner: false,
                },
            ]),
            is_active: true,
            length: 30,
            is_periodic: false,
            angle_offset: 0.0,
            locked_angle_mode: false,
            fan_corners: false,
            fan_corners_step: 30,
        }];
        b.tip_base.as_mut().unwrap().rotation_option = ro;

        // spacing_and_rot_for returns static-angle (sx, sy) for every direction.
        let mut m = StrokeMetrics::new(7);
        for (dx, dy) in [
            (100.0f32, 0.0f32),
            (0.0, 100.0),
            (100.0, 100.0),
            (100.0, -100.0),
        ] {
            let input = m.register_dab(&PenSample::mouse(dx, dy));
            let dyn_ = crate::paintops::pixel::dynamics::dynamics(
                b.tip_base.as_ref().unwrap(),
                &input,
                &mut m,
            );
            let (sx, sy, _rot) = crate::paintops::pixel::dynamics::spacing_and_rot_for(
                b.tip_base.as_ref().unwrap(),
                &dyn_,
                &input,
                &m,
            );
            assert!(
                (sx - 12.09).abs() < 0.02 && (sy - 20.8).abs() < 0.02,
                "got ({sx}, {sy})"
            );
        }

        // End-to-end through ColorSmudgeBrush::line_to: H, V, D45, D-45 all use
        // the short-axis step along the stroke -> equal dab counts on equal length.
        let run = |x0: f32, y0: f32, x1: f32, y1: f32| {
            let mut brush = aniso_test_brush(160.0, 160, 93, 0.13, 4.712_39, false);
            brush.tip_base.as_mut().unwrap().rotation_option =
                b.tip_base.as_ref().unwrap().rotation_option.clone();
            let mut img = crate::surface::Image::new(800, 800, Rgba::WHITE);
            brush.reset_stroke();
            brush.line_to(&mut img, &PenSample::mouse(x0, y0));
            brush.line_to(&mut img, &PenSample::mouse(x1, y1));
            brush.state.dab_index
        };
        let h = run(200.0, 400.0, 600.0, 400.0);
        let v = run(400.0, 200.0, 400.0, 600.0);
        let d45 = run(200.0, 200.0, 482.8427, 482.8427);
        let dm45 = run(200.0, 600.0, 482.8427, 317.1573);
        assert!(
            (31..=35).contains(&h),
            "H dab count ~33 (12.09 px step over 400px): {h}"
        );
        assert!(h.abs_diff(v) <= 1, "V count {v} vs H {h}");
        assert!(
            h.abs_diff(d45) <= 1,
            "D45 count {d45} vs H {h} (was ~half before fix)"
        );
        assert!(h.abs_diff(dm45) <= 1, "D-45 count {dm45} vs H {h}");
    }
}
