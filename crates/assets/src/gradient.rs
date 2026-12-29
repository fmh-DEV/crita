//! GIMP Gradient (`.ggr`) parser -> `crita_brush_engine::ColorGradient`.
//!
//! Port of Krita v6.0.2.1 `KoSegmentGradient` / `KoGradientSegment`
//! (`libs/pigment/resources/KoSegmentGradient.cpp` at `06190602`):
//!
//! - Header/format: `loadFromDevice` (`KoSegmentGradient.cpp:75-187`):
//!   line 1 `"GIMP Gradient"`; line 2 optional `"Name: ..."` (older files put
//!   the segment count directly on line 2, `:94-103`); then `numSegments` lines
//!   with `left middle right r0 g0 b0 a0 r1 g1 b1 a1 interp color_interp
//!   [start_type end_type]` (`:121-168`).
//! - Segment validity: `isValid` (`:609-614`) requires `interpolation` in
//!   `0..=4` (`INTERP_LINEAR`..`INTERP_SPHERE_DECREASING`, `KoSegmentGradient.h:24-30`)
//!   and `colorInterpolation` in `0..=2` (`RGB`, `HSV_CCW`, `HSV_CW`,
//!   `KoSegmentGradient.h:32-36`). Endpoint type ints (`0..=4`,
//!   `KoSegmentGradient.h:39-45`) are stored verbatim by
//!   `KoGradientSegmentEndpoint` (`KoSegmentGradient.h:47-54`) and only replaced
//!   when `bakeVariableColors` runs with canvas FG/BG (`KoSegmentGradient.cpp:1138-1150`);
//!   since `.ggr` FG/BG baking is a canvas context step, this pure parser keeps
//!   the stored RGBA colours.
//! - Offset/middle clamping: constructor `:355-381` and `colorAt` `:566-582`.
//! - Position blend `valueAt`: `LinearInterpolationStrategy::calcValueAt`
//!   `:748-770`, `CurvedInterpolationStrategy::valueAt` `:792-806`,
//!   `SineInterpolationStrategy` `:818-824`, sphere strategies `:836-860`.
//! - Color blend: RGB linear (`:631-645`); HSV CCW/CW formulas at `:692-735` and
//!   `:662-690` (float HSV equivalent of Qt's int `QColor` HSV lerp).
//!
//! `ColorGradient` (`crates/brush-engine/src/color/gradient.rs:50-86`) is a
//! piecewise-linear list of stops. For `INTERP_LINEAR` with `RGB` color
//! interpolation, position blend is piecewise linear with its kink at
//! `middleOffset` (`colorT = 0.5`), so **3 stops per segment** represent the
//! Krita segment exactly (no approximation, midpoint honoured). Curved/sine/
//! sphere or HSV-interpolated segments are sampled at 64 subdivisions on each
//! side of `middleOffset` (128 sub-stops) so curvature stays faithful.

use crita_brush_engine::{ColorGradient, GradientStop, Rgba};

/// Upper bound on segment count so a hostile count field cannot force an
/// unbounded loop or allocation. (Also bounded by remaining lines.)
const MAX_SEGMENTS: usize = 10_000;
/// Subdivisions per half-segment for non-piecewise-linear segments.
const SUBDIV_HALF: usize = 64;
const DBL_EPS: f64 = f64::EPSILON;

#[derive(Clone, Copy, Debug)]
struct Segment {
    start: f64,
    middle: f64,
    end: f64,
    middle_t: f64,
    c0: Rgba,
    c1: Rgba,
    interp: i32,
    cinterp: i32,
}

fn parse_f64(tok: &str) -> Option<f64> {
    let v: f64 = tok.trim().parse().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn quantize_u16(v: f64) -> f32 {
    // KoSegmentGradient.cpp:152-162: quint16(v * 65535 + 0.5).
    let v = v.clamp(0.0, 1.0);
    ((v * 65535.0 + 0.5).floor() / 65535.0) as f32
}

fn rgba_from_tokens(r: f64, g: f64, b: f64, a: f64) -> Rgba {
    Rgba {
        r: quantize_u16(r),
        g: quantize_u16(g),
        b: quantize_u16(b),
        a: quantize_u16(a),
    }
}

impl Segment {
    fn new(
        start: f64,
        middle: f64,
        end: f64,
        c0: Rgba,
        c1: Rgba,
        interp: i32,
        cinterp: i32,
    ) -> Self {
        // Constructor normalization (`KoSegmentGradient.cpp:355-381`).
        let start = if start < DBL_EPS {
            0.0
        } else if start > 1.0 - DBL_EPS {
            1.0
        } else {
            start
        };
        let middle = if middle < start + DBL_EPS {
            start
        } else if middle > 1.0 - DBL_EPS {
            1.0
        } else {
            middle
        };
        let end = if end < middle + DBL_EPS {
            middle
        } else if end > 1.0 - DBL_EPS {
            1.0
        } else {
            end
        };
        let length = end - start;
        let middle_t = if length < DBL_EPS {
            0.5
        } else {
            (middle - start) / length
        };
        Self {
            start,
            middle,
            end,
            middle_t,
            c0,
            c1,
            interp,
            cinterp,
        }
    }

    /// `LinearInterpolationStrategy::calcValueAt` (`KoSegmentGradient.cpp:748-770`).
    fn linear_t(t: f64, middle: f64) -> f64 {
        if t <= middle {
            if middle < DBL_EPS {
                0.0
            } else {
                (t / middle) * 0.5
            }
        } else if middle > 1.0 - DBL_EPS {
            1.0
        } else {
            ((t - middle) / (1.0 - middle)) * 0.5 + 0.5
        }
    }

    /// `m_interpolator->valueAt(segmentT, m_middleT)` (`KoSegmentGradient.cpp:578`).
    fn position_value(&self, t: f64) -> f64 {
        let middle = self.middle_t;
        let v = match self.interp {
            // INTERP_LINEAR
            0 => Self::linear_t(t, middle),
            // INTERP_CURVED: pow(t, log(0.5)/log(middle))
            1 => {
                let m = if middle < DBL_EPS { DBL_EPS } else { middle };
                if t <= 0.0 {
                    0.0
                } else {
                    t.powf(0.5_f64.ln() / m.ln())
                }
            }
            // INTERP_SINE
            2 => {
                let lt = Self::linear_t(t, middle);
                ((-std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * lt).sin() + 1.0) / 2.0
            }
            // INTERP_SPHERE_INCREASING
            3 => {
                let lt = Self::linear_t(t, middle) - 1.0;
                (1.0 - lt * lt).max(0.0).sqrt()
            }
            // INTERP_SPHERE_DECREASING
            _ => {
                let lt = Self::linear_t(t, middle);
                1.0 - (1.0 - lt * lt).max(0.0).sqrt()
            }
        };
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// `segment->colorAt` (`KoSegmentGradient.cpp:566-582`) at position `t`.
    fn color_at(&self, t: f64) -> Rgba {
        let length = self.end - self.start;
        let segment_t = if length < DBL_EPS {
            0.5
        } else {
            ((t - self.start) / length).clamp(0.0, 1.0)
        };
        let ct = self.position_value(segment_t);
        match self.cinterp {
            0 => Rgba {
                r: self.c0.r + (self.c1.r - self.c0.r) * ct as f32,
                g: self.c0.g + (self.c1.g - self.c0.g) * ct as f32,
                b: self.c0.b + (self.c1.b - self.c0.b) * ct as f32,
                a: self.c0.a + (self.c1.a - self.c0.a) * ct as f32,
            },
            // COLOR_INTERP_HSV_CCW (`KoSegmentGradient.cpp:692-735`)
            1 => hsv_mix(&self.c0, &self.c1, ct, true),
            // COLOR_INTERP_HSV_CW (`KoSegmentGradient.cpp:662-690`)
            _ => hsv_mix(&self.c0, &self.c1, ct, false),
        }
    }

    fn push_stops(&self, out: &mut Vec<GradientStop>) {
        let push = |out: &mut Vec<GradientStop>, pos: f64, col: Rgba| {
            let mut pos_f = pos.clamp(0.0, 1.0) as f32;
            if let Some(last) = out.last() {
                if pos_f <= last.pos + f32::EPSILON {
                    // Shared boundary between adjacent segments: Krita's
                    // `segmentAt` (`:223-227`) picks the earlier segment at the
                    // exact offset. Keep its stop and place the next segment's
                    // start a hair to the right so discontinuous joins don't
                    // bleed across the whole next half-segment.
                    if last.pos >= 1.0 - 1e-5 {
                        return;
                    }
                    pos_f = last.pos + 1e-6;
                }
            }
            out.push(GradientStop {
                pos: pos_f,
                color: col,
            });
        };
        push(out, self.start, self.color_at(self.start));
        if self.interp == 0 && self.cinterp == 0 {
            // Exact for piecewise-linear RGB: kink only at middleOffset.
            push(out, self.middle, self.color_at(self.middle));
            push(out, self.end, self.color_at(self.end));
        } else {
            for i in 1..=SUBDIV_HALF {
                let u = i as f64 / SUBDIV_HALF as f64;
                let p1 = self.start + (self.middle - self.start) * u;
                push(out, p1, self.color_at(p1));
            }
            for i in 1..=SUBDIV_HALF {
                let u = i as f64 / SUBDIV_HALF as f64;
                let p2 = self.middle + (self.end - self.middle) * u;
                push(out, p2, self.color_at(p2));
            }
        }
    }
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f64, f64, f64) {
    let (r, g, b) = (r as f64, g as f64, b as f64);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let v = max;
    let s = if max > 0.0 { d / max } else { 0.0 };
    let h = if d <= 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h.rem_euclid(360.0), s, v)
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f32, f32, f32) {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h as i32) / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    ((r + m) as f32, (g + m) as f32, (b + m) as f32)
}

fn hsv_mix(c0: &Rgba, c1: &Rgba, t: f64, ccw: bool) -> Rgba {
    // Mirrors `KoSegmentGradient.cpp:662-735`: Qt HSV ints (hue 0..359, s/v 0..255),
    // `int(sc + t*(ec-sc) + 0.5)`, `setHsv` and alpha lerp.
    let (h0, s0, v0) = rgb_to_hsv(c0.r, c0.g, c0.b);
    let (h1, s1, v1) = rgb_to_hsv(c1.r, c1.g, c1.b);
    let (h0, s0, v0) = (
        h0.round() as i64 as f64,
        (s0 * 255.0).round(),
        (v0 * 255.0).round(),
    );
    let (h1, s1, v1) = (
        h1.round() as i64 as f64,
        (s1 * 255.0).round(),
        (v1 * 255.0).round(),
    );
    let s = (s0 + t * (s1 - s0) + 0.5).floor() as i64;
    let v = (v0 + t * (v1 - v0) + 0.5).floor() as i64;
    let h = if ccw {
        // HSVCCWColorInterpolationStrategy::colorAt (`:720-728`)
        if h0 < h1 {
            (h0 + t * (h1 - h0) + 0.5).floor() as i64
        } else {
            let mut x = (h0 + t * (360.0 - h0 + h1) + 0.5).floor() as i64;
            if x > 359 {
                x -= 360;
            }
            x
        }
    } else {
        // HSVCWColorInterpolationStrategy::colorAt (`:674-681`)
        if h1 < h0 {
            (h1 + (1.0 - t) * (h0 - h1) + 0.5).floor() as i64
        } else {
            let mut x = (h1 + (1.0 - t) * (360.0 - h1 + h0) + 0.5).floor() as i64;
            if x > 359 {
                x -= 360;
            }
            x
        }
    };
    let (r, g, b) = hsv_to_rgb(
        h as f64,
        (s.clamp(0, 255) as f64) / 255.0,
        (v.clamp(0, 255) as f64) / 255.0,
    );
    Rgba {
        r,
        g,
        b,
        a: (c0.a as f64 + t * (c1.a as f64 - c0.a as f64)).clamp(0.0, 1.0) as f32,
    }
}

/// Parse a GIMP `.ggr` text into a `ColorGradient`. Returns `None` (never panics)
/// on a wrong header, missing/invalid segment count, truncated or non-numeric
/// segment lines, non-finite numbers, or unsupported `interpolation` /
/// `colorInterpolation` codes (`KoSegmentGradient::isValid`).
pub fn parse_ggr(text: &str) -> Option<ColorGradient> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    if lines.next()? != "GIMP Gradient" {
        return None;
    }
    let second = lines.next()?;
    let count_line = if second.starts_with("Name: ") {
        lines.next()?
    } else {
        second
    };
    let num_segments: i64 = count_line.trim().parse().ok()?;
    if num_segments < 1 || num_segments > MAX_SEGMENTS as i64 {
        return None;
    }

    let mut stops = Vec::new();
    for _ in 0..num_segments {
        let line = lines.next()?;
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() < 13 {
            return None;
        }
        let left = parse_f64(toks[0])?;
        let middle = parse_f64(toks[1])?;
        let right = parse_f64(toks[2])?;
        let lr = parse_f64(toks[3])?;
        let lg = parse_f64(toks[4])?;
        let lb = parse_f64(toks[5])?;
        let la = parse_f64(toks[6])?;
        let rr = parse_f64(toks[7])?;
        let rg = parse_f64(toks[8])?;
        let rb = parse_f64(toks[9])?;
        let ra = parse_f64(toks[10])?;
        let interp: i32 = toks[11].parse().ok()?;
        let cinterp: i32 = toks[12].parse().ok()?;
        // `KoGradientSegment::isValid` (`KoSegmentGradient.cpp:609-614`).
        if !(0..=4).contains(&interp) || !(0..=2).contains(&cinterp) {
            return None;
        }
        if toks.len() >= 15 {
            // Endpoint type ints (`KoSegmentGradient.cpp:144-147`): must be ints
            // if present, never panic on malformed suffixes.
            let _: i32 = toks[13].parse().ok()?;
            let _: i32 = toks[14].parse().ok()?;
        }
        let c0 = rgba_from_tokens(lr, lg, lb, la);
        let c1 = rgba_from_tokens(rr, rg, rb, ra);
        let seg = Segment::new(left, middle, right, c0, c1, interp, cinterp);
        seg.push_stops(&mut stops);
    }

    if stops.is_empty() {
        return None;
    }
    Some(ColorGradient::new(stops))
}

/// Load and parse a `.ggr` file from disk. Never panics on I/O or decode errors.
pub fn load_ggr(path: impl AsRef<std::path::Path>) -> Option<ColorGradient> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    parse_ggr(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG_KRITA2: &str = "GIMP Gradient\nName: BG-Krita2. Gradient background for brush preset icons.\n1\n0.000000 0.266667 1.000000 1.000000 1.000000 1.000000 1.000000 0.418039 0.414625 0.480392 1.000000 0 0 0 0\n";

    #[test]
    fn bg_krita2_midpoint_is_exact_piecewise_linear() {
        let g = parse_ggr(BG_KRITA2).expect("parse BG-Krita2");
        assert_eq!(g.stops.len(), 3, "linear segment -> 3 exact stops");
        let mid_pos = g.stops[1].pos;
        assert!((mid_pos - 0.266667).abs() < 1e-6);
        // At middleOffset, colorT = 0.5 -> 50% mix of white and end colour.
        let end = g.stops[2].color;
        let mid_expected_r = 0.5 + 0.5 * end.r;
        assert!((g.sample(mid_pos).r - mid_expected_r).abs() < 1e-5);
        // Krita LinearInterpolationStrategy::calcValueAt at t = 0.1333335 (half of mid):
        // segmentT = t (0..1), t <= middleT -> value = (t/middleT)*0.5 = 0.25.
        let q = g.sample(0.1333335);
        let expected_r = 1.0 + (end.r - 1.0) * 0.25;
        assert!(
            (q.r - expected_r).abs() < 1e-4,
            "got {} expected {}",
            q.r,
            expected_r
        );
        // Endpoints preserved.
        assert_eq!(g.sample(0.0).r, 1.0);
        assert!((g.sample(1.0).r - end.r).abs() < 1e-6);
    }

    #[test]
    fn midpoint_asymmetric_and_reference_formula_match() {
        let one = "GIMP Gradient\nName: x\n1\n0.0 0.75 1.0 0.0 0.0 0.0 1.0 1.0 1.0 1.0 1.0 0 0\n";
        let g = parse_ggr(one).unwrap();
        assert_eq!(g.stops.len(), 3);
        assert!((g.stops[1].pos - 0.75).abs() < 1e-6);
        assert!((g.sample(0.375).r - 0.25).abs() < 1e-5);
        assert!((g.sample(0.875).r - 0.75).abs() < 1e-5);
        assert!((g.sample(0.75).r - 0.5).abs() < 1e-5);
    }

    #[test]
    fn curved_sine_and_sphere_types_supported_and_match_reference_at_midpoint() {
        for interp in [1, 2, 3, 4] {
            let s = format!(
                "GIMP Gradient\nName: g\n1\n0.2 0.5 0.9 1.0 0.2 0.3 1.0 0.2 0.8 0.9 0.5 {interp} 0 0 0\n"
            );
            let g = parse_ggr(&s).expect("parse non-linear segment");
            // Evaluate `colorAt(0.5)` via Krita's valueAt formulas directly.
            let seg_t: f64 = (0.5 - 0.2) / 0.7;
            let middle_t: f64 = 0.3 / 0.7;
            assert!((seg_t - middle_t).abs() < 1e-9);
            let ct: f64 = match interp {
                1 => seg_t.powf(0.5_f64.ln() / middle_t.ln()),
                2 => {
                    ((-std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * 0.5).sin() + 1.0) / 2.0
                }
                3 => {
                    let lt: f64 = 0.5 - 1.0;
                    (1.0 - lt * lt).sqrt()
                }
                _ => 1.0 - (1.0 - 0.25_f64).sqrt(),
            };
            let m = g.sample(0.5);
            assert!(
                (m.r - (1.0 + (0.2 - 1.0) * ct) as f32).abs() < 1e-3,
                "interp {interp} mid {:?}",
                m
            );
            assert!(
                (m.a - (1.0 + (0.5 - 1.0) * ct) as f32).abs() < 1e-3,
                "interp {interp} mid alpha {:?}",
                m
            );
        }
    }

    #[test]
    fn discontinuous_segment_join_preserves_both_sides() {
        let s = "GIMP Gradient\n2\n0.0 0.5 0.5 1.0 0.0 0.0 1.0 1.0 0.0 0.0 1.0 0 0\n0.5 0.75 1.0 0.0 0.0 1.0 1.0 0.0 0.0 1.0 1.0 0 0\n";
        let g = parse_ggr(s).unwrap();
        assert!(
            (g.sample(0.5).r - 1.0).abs() < 1e-5,
            "earlier segment at exact boundary"
        );
        assert!(
            g.sample(0.50001).b > 0.99 && g.sample(0.50001).r < 0.01,
            "later segment right after join"
        );
    }

    #[test]
    fn old_format_without_name_crlf_and_bom_accepted() {
        let s = "GIMP Gradient\r\n1\r\n0.0 0.5 1.0 0 0 0 1 1 1 1 1 0 0\r\n";
        let g = parse_ggr(s).expect("no-name format");
        assert!((g.sample(0.5).r - 0.5).abs() < 1e-4);
        let with_bom = format!("\u{feff}{s}");
        assert!(parse_ggr(&with_bom).is_some());
    }

    #[test]
    fn malformed_inputs_never_panic_and_return_none() {
        let bads = [
            "",
            "GIMP Gradient\n",
            "GIMP Gradient v2\nName: x\n1\n0 0.5 1 1 1 1 1 1 1 1 1 0 0\n",
            "GIMP Gradient\nName: x\n0\n",
            "GIMP Gradient\nName: x\n-3\n",
            "GIMP Gradient\nName: x\n999999999999999\n",
            "GIMP Gradient\nName: x\n1\n",
            "GIMP Gradient\nName: x\n1\n0 0.5 1 1 1 1 1\n",
            "GIMP Gradient\nName: x\n1\n0 0.5 x 1 1 1 1 1 1 1 1 0 0\n",
            "GIMP Gradient\nName: x\n1\n0 0.5 1 nan 1 1 1 1 1 1 1 0 0\n",
            "GIMP Gradient\nName: x\n1\n0 0.5 1 inf 1 1 1 1 1 1 1 0 0\n",
            "GIMP Gradient\nName: x\n1\n0 0.5 1 1 1 1 1 1 1 1 1 99 0\n",
            "GIMP Gradient\nName: x\n1\n0 0.5 1 1 1 1 1 1 1 1 1 0 99\n",
            "GIMP Gradient\nName: x\n2\n0 0.5 0.5 1 1 1 1 1 1 1 1 0 0\n",
        ];
        for s in bads {
            assert!(parse_ggr(s).is_none(), "expected None for {:?}", s);
        }
    }

    #[test]
    fn hsv_color_interp_codes_parse_without_panic() {
        for cinterp in [1, 2] {
            let s = format!(
                "GIMP Gradient\nName: h\n1\n0.0 0.5 1.0 1.0 0.0 0.0 1.0 0.0 0.0 1.0 1.0 0 {cinterp} 0 0\n"
            );
            let g = parse_ggr(&s).expect("hsv segment");
            let m = g.sample(0.5);
            assert!(m.r.is_finite() && m.g.is_finite() && m.b.is_finite());
            assert!(m.r >= 0.0 && m.g >= 0.0 && m.b >= 0.0);
        }
    }
}
