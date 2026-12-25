//! Shared colour gradient used by `BrushApplication::GradientMap`,
//! `TexturingMode::Gradient`, and the future `colorsmudge` engine (Krita
//! `KoAbstractGradient`). A pure colour type: no dabs, canvas or GPU.

use crate::surface::Rgba;

/// A single stop of a [`ColorGradient`]: `pos` in `0.0..=1.0` and its colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub pos: f32,
    pub color: Rgba,
}

/// A sorted list of colour stops, sampled by position `t` in `0.0..=1.0`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ColorGradient {
    pub stops: Vec<GradientStop>,
}

impl ColorGradient {
    /// Build from stops: clamps each `pos` to `0.0..=1.0` and sorts by position.
    pub fn new(mut stops: Vec<GradientStop>) -> Self {
        for s in &mut stops {
            s.pos = s.pos.clamp(0.0, 1.0);
        }
        stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        Self { stops }
    }

    /// A simple two-stop gradient from `start` (0.0) to `end` (1.0).
    pub fn two_stop(start: Rgba, end: Rgba) -> Self {
        Self {
            stops: vec![
                GradientStop {
                    pos: 0.0,
                    color: start,
                },
                GradientStop {
                    pos: 1.0,
                    color: end,
                },
            ],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.stops.is_empty()
    }

    /// Sample the gradient at `t` (clamped to `0.0..=1.0`). Empty → transparent;
    /// single stop → that colour; otherwise linear interpolation of RGBA.
    pub fn sample(&self, t: f32) -> Rgba {
        if self.stops.is_empty() {
            return Rgba::TRANSPARENT;
        }
        if self.stops.len() == 1 {
            return self.stops[0].color;
        }
        let t = t.clamp(0.0, 1.0);
        let first = &self.stops[0];
        let last = &self.stops[self.stops.len() - 1];
        if t <= first.pos {
            return first.color;
        }
        if t >= last.pos {
            return last.color;
        }
        for w in self.stops.windows(2) {
            let a = &w[0];
            let b = &w[1];
            if a.pos <= t && t <= b.pos {
                let d = b.pos - a.pos;
                if d.abs() <= f32::EPSILON {
                    return b.color;
                }
                let f = (t - a.pos) / d;
                return Rgba {
                    r: a.color.r + (b.color.r - a.color.r) * f,
                    g: a.color.g + (b.color.g - a.color.g) * f,
                    b: a.color.b + (b.color.b - a.color.b) * f,
                    a: a.color.a + (b.color.a - a.color.a) * f,
                };
            }
        }
        last.color
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_empty_and_single_stop() {
        let g = ColorGradient::default();
        assert!(g.is_empty());
        assert_eq!(g.sample(0.5), Rgba::TRANSPARENT);
        let one = ColorGradient::new(vec![GradientStop {
            pos: 0.3,
            color: Rgba::rgb(1.0, 0.0, 0.0),
        }]);
        assert_eq!(one.sample(0.0), Rgba::rgb(1.0, 0.0, 0.0));
        assert_eq!(one.sample(1.0), Rgba::rgb(1.0, 0.0, 0.0));
    }

    #[test]
    fn gradient_interpolates_and_clamps_stops() {
        let g = ColorGradient::two_stop(Rgba::rgb(0.0, 0.0, 0.0), Rgba::rgb(0.0, 1.0, 0.0));
        let mid = g.sample(0.5);
        assert!(
            (mid.r - 0.0).abs() < 1e-5 && (mid.g - 0.5).abs() < 1e-5 && (mid.b - 0.0).abs() < 1e-5
        );
        // Below the first / above the last stop clamp to the endpoint colours.
        assert_eq!(g.sample(-1.0).g, 0.0);
        assert_eq!(g.sample(2.0).g, 1.0);
    }

    #[test]
    fn gradient_new_sorts_unsorted_stops() {
        let g = ColorGradient::new(vec![
            GradientStop {
                pos: 1.0,
                color: Rgba::rgb(0.0, 1.0, 0.0),
            },
            GradientStop {
                pos: 0.0,
                color: Rgba::rgb(1.0, 0.0, 0.0),
            },
        ]);
        assert!(g.stops[0].pos <= g.stops[1].pos);
        let mid = g.sample(0.5);
        assert!((mid.r - 0.5).abs() < 1e-5 && (mid.g - 0.5).abs() < 1e-5);
    }
}
