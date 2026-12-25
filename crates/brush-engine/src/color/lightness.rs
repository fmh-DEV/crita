//! Quadratic HSL lightness remapping shared across paintops (Krita
//! `KoColorSpacePreserveLightnessUtils.h:15-63`). Used by
//! `TexturingMode::Lightness`, `BrushApplication::LightnessMap`, and the
//! future `colorsmudge` engine.

/// HSL lightness in `0.0..=1.0`: `0.5 * (max(r,g,b) + min(r,g,b))`.
#[inline]
pub fn get_lightness_hsl(rgb: [f32; 3]) -> f32 {
    let r = rgb[0].clamp(0.0, 1.0);
    let g = rgb[1].clamp(0.0, 1.0);
    let b = rgb[2].clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    0.5 * (max + min)
}

/// Replaces the HSL lightness of `rgb` with `target_l` (clamped `0.0..=1.0`),
/// preserving hue and saturation. Achromatic inputs or extreme lightness
/// (`0.0` / `1.0`) yield neutral gray `[l, l, l]`.
#[inline]
pub fn set_lightness_hsl(rgb: [f32; 3], target_l: f32) -> [f32; 3] {
    let l = target_l.clamp(0.0, 1.0);
    if l <= 1e-6 || l >= 1.0 - 1e-6 {
        return [l, l, l];
    }
    let r = rgb[0].clamp(0.0, 1.0);
    let g = rgb[1].clamp(0.0, 1.0);
    let b = rgb[2].clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    if chroma <= 1e-6 {
        return [l, l, l];
    }
    let cur_l = 0.5 * (max + min);
    let denom = 1.0 - (2.0 * cur_l - 1.0).abs();
    let s = if denom > 1e-6 {
        (chroma / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let h = if (max - r).abs() <= 1e-7 {
        ((g - b) / chroma).rem_euclid(6.0)
    } else if (max - g).abs() <= 1e-7 {
        (b - r) / chroma + 2.0
    } else {
        (r - g) / chroma + 4.0
    };
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let m = l - 0.5 * c;
    let (r1, g1, b1) = match h.floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    ]
}

/// Krita `fillGrayBrushWithColorAndLightnessWithStrength`
/// (`KoColorSpacePreserveLightnessUtils.h:15-63`):
///   b = 4 * l_src - 1; a = 1 - b;
///   x = clamp((mask_l - 0.5) * strength + 0.5, 0, 1);
///   l_out = clamp(a * x^2 + b * x, 0, 1).
#[inline]
pub fn apply_lightness_map(src_rgb: [f32; 3], mask_l: f32, strength: f32) -> [f32; 3] {
    let l_src = get_lightness_hsl(src_rgb);
    let b = 4.0 * l_src - 1.0;
    let a = 1.0 - b;
    let x = ((mask_l.clamp(0.0, 1.0) - 0.5) * strength.clamp(0.0, 1.0) + 0.5).clamp(0.0, 1.0);
    let l_out = (a * x * x + b * x).clamp(0.0, 1.0);
    set_lightness_hsl(src_rgb, l_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_mask_preserves_source_lightness() {
        let src = [0.8, 0.2, 0.2];
        let l_src = get_lightness_hsl(src);
        for strength in [0.0, 0.35, 1.0] {
            let out = apply_lightness_map(src, 0.5, strength);
            assert!((get_lightness_hsl(out) - l_src).abs() < 1e-5);
        }
    }

    #[test]
    fn zero_strength_preserves_source_lightness() {
        let src = [0.2, 0.5, 0.9];
        let l_src = get_lightness_hsl(src);
        for mask_l in [0.0, 0.25, 0.75, 1.0] {
            let out = apply_lightness_map(src, mask_l, 0.0);
            assert!((get_lightness_hsl(out) - l_src).abs() < 1e-5);
        }
    }

    #[test]
    fn extreme_mask_maps_to_black_and_white() {
        let src = [0.7, 0.3, 0.2];
        let dark = apply_lightness_map(src, 0.0, 1.0);
        let light = apply_lightness_map(src, 1.0, 1.0);
        assert!(get_lightness_hsl(dark) < 1e-5);
        assert!((get_lightness_hsl(light) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn saturated_color_keeps_hue_ordering() {
        let src = [0.8, 0.2, 0.2];
        for mask_l in [0.2, 0.8] {
            let out = apply_lightness_map(src, mask_l, 1.0);
            assert!(out[0] > out[1], "R must stay above G: {out:?}");
            assert!(
                (out[1] - out[2]).abs() < 1e-5,
                "G==B must stay equal: {out:?}"
            );
        }
    }
}
