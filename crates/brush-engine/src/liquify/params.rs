//! Parameters and modes of the liquify brush (CSP Liquify controls, ADR-0030).

use crate::pen::PenSample;
use crate::sensors::{CurveOption, StrokeMetrics};

/// Liquify deformation mode. `Push` is the default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LiquifyMode {
    /// Drag pixels along the stroke delta (CSP `Push`).
    #[default]
    Push,
    /// Push pixels away from the brush center (CSP `Expand`).
    Expand,
    /// Pull pixels toward the brush center (CSP `Pinch`).
    Pinch,
    /// Push pixels to the left of the stroke direction, in screen space.
    PushLeft,
    /// Push pixels to the right of the stroke direction, in screen space.
    PushRight,
    /// Rotate clockwise in screen space (Y down).
    TwirlCw,
    /// Rotate counter-clockwise in screen space (Y down).
    TwirlCcw,
    /// Relax the displacement field back toward identity (Krita undo/GEGL).
    Reconstruct,
    /// Diffuse the displacement field toward neighbor means.
    Smooth,
}

/// Source sampling filter used when resampling the intact layer through the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResampleFilter {
    /// Nearest texel (no anti-aliasing).
    Nearest,
    /// 2×2 linear interpolation in premultiplied alpha.
    Bilinear,
    /// Catmull-Rom 4×4 interpolation in premultiplied alpha.
    Bicubic,
}

/// Settings of the liquify tool (defaults mirror CSP's Liquify dialog).
#[derive(Clone, Debug, PartialEq)]
pub struct LiquifyParams {
    /// Active deformation mode.
    pub mode: LiquifyMode,
    /// Brush diameter in document pixels (clamped to `>= 1.0` in use).
    pub size: f32,
    /// Base strength 0..100 (CSP default 70).
    pub strength: f32,
    /// Pressure/dynamics curve option modulating `strength`; unchecked by default.
    pub strength_option: CurveOption,
    /// Pressure/dynamics curve option modulating `size`; unchecked by default.
    pub size_option: CurveOption,
    /// Inner plateau radius 0..100 (CSP default 50; 0 = smooth to center, 100 = crisp disc).
    pub hardness: f32,
    /// Anti-aliasing toggle: Bilinear on preview and Bicubic on commit, or Nearest.
    pub anti_aliasing: bool,
    /// Only sample inside the editing area (`editing_bounds` at resample time).
    pub only_refer_to_editing_area: bool,
}

impl Default for LiquifyParams {
    fn default() -> Self {
        let mut strength_option = CurveOption::new("LiquifyStrength").with_pressure_default();
        strength_option.is_checked = false;
        let mut size_option = CurveOption::new("LiquifySize").with_pressure_default();
        size_option.is_checked = false;
        Self {
            mode: LiquifyMode::Push,
            size: 80.0,
            strength: 70.0,
            strength_option,
            size_option,
            hardness: 50.0,
            anti_aliasing: true,
            only_refer_to_editing_area: false,
        }
    }
}

impl LiquifyParams {
    /// Filter for interactive preview frames.
    pub fn preview_filter(&self) -> ResampleFilter {
        if self.anti_aliasing {
            ResampleFilter::Bilinear
        } else {
            ResampleFilter::Nearest
        }
    }

    /// Filter for committing the result to the layer (Catmull-Rom when AA is on).
    pub fn commit_filter(&self) -> ResampleFilter {
        if self.anti_aliasing {
            ResampleFilter::Bicubic
        } else {
            ResampleFilter::Nearest
        }
    }

    /// Effective strength in `0..=1`: `strength / 100` modulated by
    /// `strength_option` when checked (identity factor when it has no sensors).
    pub fn effective_strength(&self, pressure: f32) -> f32 {
        let base = (self.strength / 100.0).clamp(0.0, 1.0);
        if !self.strength_option.is_checked {
            return base;
        }
        let factor = curve_factor_at_pressure(&self.strength_option, pressure);
        if factor.is_finite() {
            (base * factor).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Effective diameter in pixels: `size` scaled by `size_option` when checked.
    pub fn effective_size(&self, pressure: f32) -> f32 {
        let base = self.size.max(1.0);
        if !self.size_option.is_checked {
            return base;
        }
        let factor = curve_factor_at_pressure(&self.size_option, pressure);
        if factor.is_finite() {
            (base * factor).max(1.0)
        } else {
            base
        }
    }
}

fn curve_factor_at_pressure(option: &CurveOption, pressure: f32) -> f32 {
    let mut metrics = StrokeMetrics::new(0);
    let sample = PenSample {
        pressure: pressure.clamp(0.0, 1.0),
        ..PenSample::mouse(0.0, 0.0)
    };
    let input = metrics.register_dab(&sample);
    option.size_like_value(&input, &metrics, false) as f32
}
