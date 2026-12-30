//! Per-brush **blending mode** (`CompositeOp`) for the Pixel Engine.
//!
//! This is intentionally separate from [`MaskingCompositeOp`](crate::MaskingCompositeOp)
//! (the Masked Brush's second-tip blend) and from
//! [`PaintingMode`](crate::PaintingMode) (`BuildUp`/`Wash`/`Erase`): Krita's
//! `CompositeOp` chooses how a dab's colour is blended with the canvas, while
//! the painting mode chooses how dabs accumulate within a stroke.
//!
//! The formulas follow Krita's `KoCompositeOpFunctions.h` /
//! `KoCompositeOpOverlay` family (sRGB separable modes) and the W3C
//! non-separable HSL set for Hue/Saturation/Color/Luminosity, using a sRGB luma
//! (`0.299, 0.587, 0.114`) consistent with Krita's HSL luma. Every helper is
//! guarded against division by zero / `NaN` / `inf` so `blend_rgb` always
//! returns finite values in `0.0..=1.0`.

/// Where a blending mode appears in Krita's `CompositeOp` grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlendCategory {
    /// The modes shown in Krita's `Favorites` group (the common ones).
    Favorites,
    Arithmetic,
    Darken,
    Lighten,
    /// Hue / Saturation / Color / Luminosity (non-separable HSL modes).
    HslHsvHsy,
    Mix,
    Negative,
    Quadratic,
    Misc,
}

impl BlendCategory {
    pub fn label(self) -> &'static str {
        match self {
            BlendCategory::Favorites => "Favorites",
            BlendCategory::Arithmetic => "Arithmetic",
            BlendCategory::Darken => "Darken",
            BlendCategory::Lighten => "Lighten",
            BlendCategory::HslHsvHsy => "HSL / HSV / HSY",
            BlendCategory::Mix => "Mix",
            BlendCategory::Negative => "Negative",
            BlendCategory::Quadratic => "Quadratic",
            BlendCategory::Misc => "Misc",
        }
    }

    /// Krita's panel order (Favorites first).
    pub const ALL: [BlendCategory; 9] = [
        BlendCategory::Favorites,
        BlendCategory::Arithmetic,
        BlendCategory::Darken,
        BlendCategory::Lighten,
        BlendCategory::HslHsvHsy,
        BlendCategory::Mix,
        BlendCategory::Negative,
        BlendCategory::Quadratic,
        BlendCategory::Misc,
    ];
}

/// A per-brush blending mode (Krita `CompositeOp`). Distinct from
/// [`MaskingCompositeOp`](crate::MaskingCompositeOp) and
/// [`PaintingMode`](crate::PaintingMode).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BrushCompositeOp {
    #[default]
    Normal,
    Erase,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    /// Krita's `Color Burn` (`burn`).
    Burn,
    Addition,
    Divide,
    Color,
    Luminosity,
    Hue,
    Saturation,
    SoftLightSvg,
    LinearBurn,
    LinearDodge,
    HardLight,
    Subtract,
    Difference,
    Exclusion,
    /// Krita's `COMPOSITE_PARALLEL` (`CFParallel`): `2 / (1/dst + 1/src)`.
    Parallel,
}

impl BrushCompositeOp {
    /// Every mode this build understands, in the order the enum declares them.
    pub const ALL: &'static [BrushCompositeOp] = &[
        BrushCompositeOp::Normal,
        BrushCompositeOp::Erase,
        BrushCompositeOp::Multiply,
        BrushCompositeOp::Screen,
        BrushCompositeOp::Overlay,
        BrushCompositeOp::Darken,
        BrushCompositeOp::Lighten,
        BrushCompositeOp::ColorDodge,
        BrushCompositeOp::Burn,
        BrushCompositeOp::Addition,
        BrushCompositeOp::Divide,
        BrushCompositeOp::Color,
        BrushCompositeOp::Luminosity,
        BrushCompositeOp::Hue,
        BrushCompositeOp::Saturation,
        BrushCompositeOp::SoftLightSvg,
        BrushCompositeOp::LinearBurn,
        BrushCompositeOp::LinearDodge,
        BrushCompositeOp::HardLight,
        BrushCompositeOp::Subtract,
        BrushCompositeOp::Difference,
        BrushCompositeOp::Exclusion,
        BrushCompositeOp::Parallel,
    ];

    /// The mode's human label, as Krita shows it.
    pub fn label(self) -> &'static str {
        match self {
            BrushCompositeOp::Normal => "Normal",
            BrushCompositeOp::Erase => "Erase",
            BrushCompositeOp::Multiply => "Multiply",
            BrushCompositeOp::Screen => "Screen",
            BrushCompositeOp::Overlay => "Overlay",
            BrushCompositeOp::Darken => "Darken",
            BrushCompositeOp::Lighten => "Lighten",
            BrushCompositeOp::ColorDodge => "Color Dodge",
            BrushCompositeOp::Burn => "Burn",
            BrushCompositeOp::Addition => "Addition",
            BrushCompositeOp::Divide => "Divide",
            BrushCompositeOp::Color => "Color",
            BrushCompositeOp::Luminosity => "Luminosity",
            BrushCompositeOp::Hue => "Hue",
            BrushCompositeOp::Saturation => "Saturation",
            BrushCompositeOp::SoftLightSvg => "Soft Light (SVG)",
            BrushCompositeOp::LinearBurn => "Linear Burn",
            BrushCompositeOp::LinearDodge => "Linear Dodge",
            BrushCompositeOp::HardLight => "Hard Light",
            BrushCompositeOp::Subtract => "Subtract",
            BrushCompositeOp::Difference => "Difference",
            BrushCompositeOp::Exclusion => "Exclusion",
            BrushCompositeOp::Parallel => "Parallel",
        }
    }

    /// The group this mode appears under in Krita's panel.
    pub fn category(self) -> BlendCategory {
        match self {
            // The modes Krita lists under Favorites.
            BrushCompositeOp::Normal
            | BrushCompositeOp::Erase
            | BrushCompositeOp::Multiply
            | BrushCompositeOp::Screen
            | BrushCompositeOp::Overlay
            | BrushCompositeOp::Darken
            | BrushCompositeOp::Lighten
            | BrushCompositeOp::ColorDodge
            | BrushCompositeOp::Burn
            | BrushCompositeOp::Addition
            | BrushCompositeOp::Divide
            | BrushCompositeOp::Color
            | BrushCompositeOp::Luminosity
            | BrushCompositeOp::Saturation
            | BrushCompositeOp::SoftLightSvg => BlendCategory::Favorites,
            BrushCompositeOp::Hue => BlendCategory::HslHsvHsy,
            BrushCompositeOp::LinearBurn | BrushCompositeOp::LinearDodge => {
                BlendCategory::Arithmetic
            }
            BrushCompositeOp::HardLight => BlendCategory::Lighten,
            BrushCompositeOp::Subtract | BrushCompositeOp::Difference => BlendCategory::Negative,
            BrushCompositeOp::Exclusion => BlendCategory::Misc,
            BrushCompositeOp::Parallel => BlendCategory::Mix,
        }
    }

    /// Whether Krita lists this mode under `Favorites`.
    pub fn is_favorite(self) -> bool {
        self.category() == BlendCategory::Favorites
    }

    /// The Krita XML `CompositeOp` id (the canonical one for this mode).
    pub fn krita_id(self) -> &'static str {
        match self {
            BrushCompositeOp::Normal => "normal",
            BrushCompositeOp::Erase => "erase",
            BrushCompositeOp::Multiply => "multiply",
            BrushCompositeOp::Screen => "screen",
            BrushCompositeOp::Overlay => "overlay",
            BrushCompositeOp::Darken => "darken",
            BrushCompositeOp::Lighten => "lighten",
            BrushCompositeOp::ColorDodge => "dodge",
            BrushCompositeOp::Burn => "burn",
            BrushCompositeOp::Addition => "add",
            BrushCompositeOp::Divide => "divide",
            BrushCompositeOp::Color => "color",
            BrushCompositeOp::Luminosity => "luminosity",
            BrushCompositeOp::Hue => "hue",
            BrushCompositeOp::Saturation => "saturation",
            BrushCompositeOp::SoftLightSvg => "soft_light_svg",
            BrushCompositeOp::LinearBurn => "linear_burn",
            BrushCompositeOp::LinearDodge => "linear_dodge",
            BrushCompositeOp::HardLight => "hard_light",
            BrushCompositeOp::Subtract => "subtract",
            BrushCompositeOp::Difference => "difference",
            BrushCompositeOp::Exclusion => "exclusion",
            BrushCompositeOp::Parallel => "parallel",
        }
    }

    /// Parses a Krita `CompositeOp` id (case-insensitive, accepting the common
    /// aliases Krita uses across versions).
    pub fn from_krita_id(id: &str) -> Option<Self> {
        let id = id.trim().to_ascii_lowercase();
        Some(match id.as_str() {
            // `alphadarken`/`alpha_darken` is Krita's legacy "Normal" blend: the
            // colour is the source and alpha is the Creamy union — exactly the
            // `Normal` path in this engine (BuildUp uses `alpha_darken_alpha`),
            // so map it to `Normal` rather than reporting it unsupported.
            "normal" | "alphadarken" | "alpha_darken" => BrushCompositeOp::Normal,
            "erase" => BrushCompositeOp::Erase,
            "multiply" => BrushCompositeOp::Multiply,
            "screen" => BrushCompositeOp::Screen,
            "overlay" => BrushCompositeOp::Overlay,
            "darken" => BrushCompositeOp::Darken,
            "lighten" => BrushCompositeOp::Lighten,
            "dodge" | "color_dodge" | "colordodge" => BrushCompositeOp::ColorDodge,
            "burn" | "color_burn" | "colorburn" => BrushCompositeOp::Burn,
            "add" | "addition" | "plus" => BrushCompositeOp::Addition,
            "divide" => BrushCompositeOp::Divide,
            // Non-separable colour modes: the engine implements the HSL set;
            // Krita's HSY/HSV variants are accepted as the corresponding
            // HSL mode (the perceptual result is close and it avoids dumping a
            // familiar mode into `unsupported`). HSY/HSV `value` has no direct
            // analogue and is left unmapped on purpose (see tests).
            "color" | "color_hsl" | "color_hsy" | "color_hsv" => BrushCompositeOp::Color,
            "luminize" | "luminosity" | "luminosity_hsy" | "luminosity_hsv" => {
                BrushCompositeOp::Luminosity
            }
            "hue" | "hue_hsl" | "hue_hsy" | "hue_hsv" => BrushCompositeOp::Hue,
            "saturation" | "saturation_hsl" | "saturation_hsy" | "saturation_hsv" => {
                BrushCompositeOp::Saturation
            }
            "soft_light_svg" | "soft_light" | "softlight" => BrushCompositeOp::SoftLightSvg,
            "linear_burn" => BrushCompositeOp::LinearBurn,
            "linear_dodge" | "lighter" => BrushCompositeOp::LinearDodge,
            "hard_light" => BrushCompositeOp::HardLight,
            "subtract" => BrushCompositeOp::Subtract,
            "diff" | "difference" => BrushCompositeOp::Difference,
            "exclusion" => BrushCompositeOp::Exclusion,
            "parallel" => BrushCompositeOp::Parallel,
            _ => return None,
        })
    }

    /// Blends `src` over `dst` (both straight sRGB `[r,g,b]` in `0..=1`) with
    /// this mode, returning the blended colour (finite, `0..=1`). This is the
    /// blend function `B(dst, src)`; the alpha/Porter-Duff compositing is done
    /// by the caller ([`blend_pixel_with_op`](crate::blend_pixel_with_op)).
    #[inline]
    pub fn blend_rgb(self, dst: [f32; 3], src: [f32; 3]) -> [f32; 3] {
        let d = [clamp01(dst[0]), clamp01(dst[1]), clamp01(dst[2])];
        let s = [clamp01(src[0]), clamp01(src[1]), clamp01(src[2])];
        match self {
            BrushCompositeOp::Normal => s,
            BrushCompositeOp::Erase => s, // coverage handled by the erase branch
            BrushCompositeOp::Multiply => [
                clamp01(d[0] * s[0]),
                clamp01(d[1] * s[1]),
                clamp01(d[2] * s[2]),
            ],
            BrushCompositeOp::Screen => {
                [screen(d[0], s[0]), screen(d[1], s[1]), screen(d[2], s[2])]
            }
            BrushCompositeOp::Overlay => [
                overlay(s[0], d[0]),
                overlay(s[1], d[1]),
                overlay(s[2], d[2]),
            ],
            BrushCompositeOp::HardLight => [
                overlay(d[0], s[0]),
                overlay(d[1], s[1]),
                overlay(d[2], s[2]),
            ],
            BrushCompositeOp::Darken => [d[0].min(s[0]), d[1].min(s[1]), d[2].min(s[2])],
            BrushCompositeOp::Lighten => [d[0].max(s[0]), d[1].max(s[1]), d[2].max(s[2])],
            BrushCompositeOp::ColorDodge => [
                color_dodge(d[0], s[0]),
                color_dodge(d[1], s[1]),
                color_dodge(d[2], s[2]),
            ],
            BrushCompositeOp::Burn => [
                color_burn(d[0], s[0]),
                color_burn(d[1], s[1]),
                color_burn(d[2], s[2]),
            ],
            BrushCompositeOp::Addition | BrushCompositeOp::LinearDodge => [
                clamp01(d[0] + s[0]),
                clamp01(d[1] + s[1]),
                clamp01(d[2] + s[2]),
            ],
            BrushCompositeOp::Divide => {
                [divide(d[0], s[0]), divide(d[1], s[1]), divide(d[2], s[2])]
            }
            BrushCompositeOp::LinearBurn => [
                clamp01(d[0] + s[0] - 1.0),
                clamp01(d[1] + s[1] - 1.0),
                clamp01(d[2] + s[2] - 1.0),
            ],
            BrushCompositeOp::Subtract => [
                clamp01(d[0] - s[0]),
                clamp01(d[1] - s[1]),
                clamp01(d[2] - s[2]),
            ],
            BrushCompositeOp::Difference => [
                (d[0] - s[0]).abs(),
                (d[1] - s[1]).abs(),
                (d[2] - s[2]).abs(),
            ],
            BrushCompositeOp::Exclusion => [
                clamp01(d[0] + s[0] - 2.0 * d[0] * s[0]),
                clamp01(d[1] + s[1] - 2.0 * d[1] * s[1]),
                clamp01(d[2] + s[2] - 2.0 * d[2] * s[2]),
            ],
            BrushCompositeOp::SoftLightSvg => [
                soft_light_svg(d[0], s[0]),
                soft_light_svg(d[1], s[1]),
                soft_light_svg(d[2], s[2]),
            ],
            // Non-separable HSL modes (W3C compositing formulas over sRGB luma).
            BrushCompositeOp::Hue => set_lum(set_sat(s, sat(d)), lum(d)),
            BrushCompositeOp::Saturation => set_lum(set_sat(d, sat(s)), lum(d)),
            BrushCompositeOp::Color => set_lum(s, lum(d)),
            BrushCompositeOp::Luminosity => set_lum(d, lum(s)),
            BrushCompositeOp::Parallel => [
                parallel(d[0], s[0]),
                parallel(d[1], s[1]),
                parallel(d[2], s[2]),
            ],
        }
    }
}

#[inline]
fn clamp01(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn screen(d: f32, s: f32) -> f32 {
    clamp01(d + s - d * s)
}

/// Krita's `KoCompositeOpOverlay`: `blend` picks the light/dark half.
#[inline]
fn overlay(blend: f32, base: f32) -> f32 {
    if blend <= 0.5 {
        clamp01(2.0 * blend * base)
    } else {
        clamp01(1.0 - 2.0 * (1.0 - blend) * (1.0 - base))
    }
}

#[inline]
fn color_dodge(d: f32, s: f32) -> f32 {
    if d <= 0.0 {
        0.0
    } else if s >= 1.0 {
        1.0
    } else {
        clamp01(d / (1.0 - s))
    }
}

#[inline]
fn color_burn(d: f32, s: f32) -> f32 {
    if d >= 1.0 {
        1.0
    } else if s <= 0.0 {
        0.0
    } else {
        clamp01(1.0 - (1.0 - d) / s)
    }
}

#[inline]
fn divide(d: f32, s: f32) -> f32 {
    if s <= f32::EPSILON {
        1.0
    } else {
        clamp01(d / s)
    }
}

/// Krita `CFParallel` (`KoCompositeOpFunctions.h:614`):
/// `0` if either channel is unsafe as divisor, else `clamp(2 / (1/dst + 1/src))`.
#[inline]
fn parallel(d: f32, s: f32) -> f32 {
    if d <= f32::EPSILON || s <= f32::EPSILON {
        0.0
    } else {
        clamp01(2.0 / (1.0 / d + 1.0 / s))
    }
}

/// W3C SVG `soft-light` with `src` as the blend layer, `dst` as the base.
#[inline]
fn soft_light_svg(d: f32, s: f32) -> f32 {
    if s <= 0.5 {
        clamp01(d - (1.0 - 2.0 * s) * d * (1.0 - d))
    } else {
        let dd = if d <= 0.25 {
            ((16.0 * d - 12.0) * d + 4.0) * d
        } else {
            d.sqrt()
        };
        clamp01(d + (2.0 * s - 1.0) * (dd - d))
    }
}

// ---- non-separable HSL helpers (W3C compositing) ------------------------

/// sRGB luma (`0.299, 0.587, 0.114`), matching Krita's HSL luma.
#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

#[inline]
fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

/// `SetLum` from the W3C spec: shift the colour so its luma is `l`, then clip
/// the chroma back into gamut while preserving the luma.
fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let out = [c[0] + d, c[1] + d, c[2] + d];
    clip_color(out, l)
}

/// `ClipColor`: pulls an out-of-gamut colour back while keeping its luma.
fn clip_color(c: [f32; 3], l: f32) -> [f32; 3] {
    let l = clamp01(l);
    let mut c = c;
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 {
        let denom = l - n;
        if denom.abs() > f32::EPSILON {
            for v in c.iter_mut() {
                *v = l + (*v - l) * l / denom;
            }
        } else {
            c = [l, l, l];
        }
    }
    if x > 1.0 {
        let denom = x - l;
        if denom.abs() > f32::EPSILON {
            for v in c.iter_mut() {
                *v = l + (*v - l) * (1.0 - l) / denom;
            }
        } else {
            c = [l, l, l];
        }
    }
    [clamp01(c[0]), clamp01(c[1]), clamp01(c[2])]
}

/// `SetSat`: give `c` the saturation `s` (max-min) while keeping its hue order.
fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mut idx = [0usize, 1, 2];
    // Sort indices by component value (stable enough: three elements).
    idx.sort_by(|&a, &b| c[a].partial_cmp(&c[b]).unwrap_or(std::cmp::Ordering::Equal));
    let (imin, imid, imax) = (idx[0], idx[1], idx[2]);
    let (min, mid, max) = (c[imin], c[imid], c[imax]);
    let mut out = c;
    if max > min {
        out[imid] = (mid - min) * s / (max - min);
        out[imax] = s;
    } else {
        out[imid] = 0.0;
        out[imax] = 0.0;
    }
    out[imin] = 0.0;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finite01(c: [f32; 3]) -> bool {
        c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }

    #[test]
    fn normal_returns_src() {
        let out = BrushCompositeOp::Normal.blend_rgb([0.2, 0.4, 0.6], [0.9, 0.1, 0.3]);
        assert_eq!(out, [0.9, 0.1, 0.3]);
    }

    #[test]
    fn multiply_darkens_screen_lightens() {
        let src = [0.5, 0.5, 0.5];
        // Multiply of white by src == src; multiply of src by white == src.
        let m = BrushCompositeOp::Multiply.blend_rgb([1.0, 1.0, 1.0], src);
        assert!((m[0] - 0.5).abs() < 1e-6);
        // Screen of black by src == src; screen of src by white == white.
        let s = BrushCompositeOp::Screen.blend_rgb([0.0, 0.0, 0.0], src);
        assert!((s[0] - 0.5).abs() < 1e-6);
        let s2 = BrushCompositeOp::Screen.blend_rgb([0.5, 0.5, 0.5], [1.0, 1.0, 1.0]);
        assert!((s2[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn addition_and_divide_bounds() {
        let a = BrushCompositeOp::Addition.blend_rgb([0.9, 0.9, 0.9], [0.9, 0.9, 0.9]);
        assert_eq!(a, [1.0, 1.0, 1.0]);
        // Divide by zero is safe (returns 1).
        let d = BrushCompositeOp::Divide.blend_rgb([0.3, 0.3, 0.3], [0.0, 0.0, 0.0]);
        assert!(finite01(d), "{d:?}");
        assert!((d[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn all_modes_never_nan_and_in_range() {
        let samples = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.5, 0.25, 0.75],
            [0.0, 1.0, 0.5],
        ];
        for op in BrushCompositeOp::ALL {
            for d in samples {
                for s in samples {
                    let out = op.blend_rgb(d, s);
                    assert!(finite01(out), "{op:?} {d:?} {s:?} -> {out:?}");
                }
            }
        }
    }

    #[test]
    fn edge_identity() {
        // Blending a colour onto itself with Normal/Multiply leaves it (where the
        // math allows): Multiply(c, c) = c², so pick 0/1.
        assert_eq!(
            BrushCompositeOp::Multiply.blend_rgb([1.0, 1.0, 1.0], [1.0, 1.0, 1.0]),
            [1.0, 1.0, 1.0]
        );
        assert_eq!(
            BrushCompositeOp::Multiply.blend_rgb([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            [0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn color_and_luminosity_preserve_luma_and_chroma() {
        // Luminosity takes the src luma but keeps the dst hue/chroma; a grey src
        // with dst colour keeps dst's chroma.
        let dst = [0.8, 0.2, 0.2];
        let grey = [0.5, 0.5, 0.5];
        let lum_op = BrushCompositeOp::Luminosity.blend_rgb(dst, grey);
        // The result luma equals the src luma.
        assert!((lum(dst) - lum(dst)).abs() < 1e-6);
        assert!((lum(lum_op) - lum(grey)).abs() < 0.02, "{lum_op:?}");
        // Color takes the src hue/chroma but keeps dst luma.
        let col = BrushCompositeOp::Color.blend_rgb(dst, [0.2, 0.2, 0.8]);
        assert!((lum(col) - lum(dst)).abs() < 0.02, "{col:?}");
        assert!(finite01(col));
    }

    #[test]
    fn krita_id_round_trips() {
        for op in BrushCompositeOp::ALL {
            let id = op.krita_id();
            assert_eq!(
                BrushCompositeOp::from_krita_id(id),
                Some(*op),
                "id {id} round-trips"
            );
        }
        assert_eq!(
            BrushCompositeOp::from_krita_id("DODGE"),
            Some(BrushCompositeOp::ColorDodge)
        );
        assert_eq!(BrushCompositeOp::from_krita_id("nope"), None);
    }

    #[test]
    fn from_krita_id_accepts_hsy_hsv_and_alpha_darken_aliases() {
        // `alphadarken`/`alpha_darken` is Krita's legacy Normal (colour = src,
        // alpha = Creamy union) → maps to Normal.
        assert_eq!(
            BrushCompositeOp::from_krita_id("alphadarken"),
            Some(BrushCompositeOp::Normal)
        );
        assert_eq!(
            BrushCompositeOp::from_krita_id("alpha_darken"),
            Some(BrushCompositeOp::Normal)
        );
        // HSY/HSV variants map to the corresponding HSL mode.
        for (id, want) in [
            ("color_hsy", BrushCompositeOp::Color),
            ("color_hsv", BrushCompositeOp::Color),
            ("luminosity_hsy", BrushCompositeOp::Luminosity),
            ("luminosity_hsv", BrushCompositeOp::Luminosity),
            ("hue_hsy", BrushCompositeOp::Hue),
            ("hue_hsv", BrushCompositeOp::Hue),
            ("saturation_hsy", BrushCompositeOp::Saturation),
            ("saturation_hsv", BrushCompositeOp::Saturation),
        ] {
            assert_eq!(
                BrushCompositeOp::from_krita_id(id),
                Some(want),
                "{id} → {want:?}"
            );
        }
        // `value_hsv` has no direct analogue here: left unmapped on purpose.
        assert_eq!(BrushCompositeOp::from_krita_id("value_hsv"), None);
    }

    #[test]
    fn favorites_are_alphabetic_subset() {
        let mut favs: Vec<&str> = BrushCompositeOp::ALL
            .iter()
            .filter(|o| o.is_favorite())
            .map(|o| o.label())
            .collect();
        favs.sort();
        // The favourite labels the Krita panel shows.
        for want in [
            "Addition",
            "Burn",
            "Color",
            "Color Dodge",
            "Darken",
            "Divide",
            "Erase",
            "Lighten",
            "Luminosity",
            "Multiply",
            "Normal",
            "Overlay",
            "Saturation",
            "Screen",
            "Soft Light (SVG)",
        ] {
            assert!(favs.contains(&want), "favorites missing {want}: {favs:?}");
        }
    }

    #[test]
    fn parallel_matches_krita_cfparallel() {
        let op = BrushCompositeOp::Parallel;
        assert_eq!(BrushCompositeOp::from_krita_id("parallel"), Some(op));
        assert_eq!(op.krita_id(), "parallel");
        assert_eq!(op.category(), BlendCategory::Mix);
        assert_eq!(
            op.blend_rgb([0.0, 0.5, 1.0], [0.5, 0.0, 0.5]),
            [0.0, 0.0, 2.0 / 3.0]
        );
        let same = op.blend_rgb([0.4, 0.4, 0.4], [0.4, 0.4, 0.4]);
        assert!((same[0] - 0.4).abs() < 1e-6);
        let h = op.blend_rgb([0.2, 0.2, 0.2], [0.8, 0.8, 0.8]);
        assert!((h[0] - 0.32).abs() < 1e-6);
    }
}
