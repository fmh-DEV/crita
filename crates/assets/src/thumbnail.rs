//! Tiny RGBA thumbnails for the UI grid, produced **without** any GUI
//! dependency: a `Vec<u8>` of `size × size` RGBA8 pixels.
//!
//! The UI (egui) wraps this in a `TextureHandle` keyed by `AssetId`; the asset
//! crate stays pure. A thumbnail down-samples the full bitmap with a box filter
//! (cheap, stable), preserving aspect inside a centred square.

/// A square RGBA8 thumbnail (row-major, `size × size × 4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    /// Side length in pixels (the image is always `side × side`).
    pub side: u32,
    /// `side * side * 4` RGBA bytes, straight (un)multiplied alpha.
    pub rgba: Vec<u8>,
}

impl Thumbnail {
    /// The default grid thumbnail side (matches the picker cells).
    pub const DEFAULT_SIDE: u32 = 48;

    /// Builds a thumbnail from 8-bit coverage (`w × h`, 0 = transparent).
    pub fn from_coverage(coverage: &[u8], w: u32, h: u32, side: u32) -> Thumbnail {
        let side = side.max(1);
        let mut rgba = vec![0u8; (side * side * 4) as usize];
        if w == 0 || h == 0 || coverage.len() < (w as usize) * (h as usize) || side == 0 {
            return Thumbnail { side, rgba };
        }
        // Fit the source into the centred square, preserving aspect.
        let scale = side as f32 / w.max(h) as f32;
        let dw = ((w as f32 * scale).round() as u32).max(1);
        let dh = ((h as f32 * scale).round() as u32).max(1);
        let ox = (side - dw) / 2;
        let oy = (side - dh) / 2;
        for ty in 0..dh {
            for tx in 0..dw {
                // Map the thumbnail texel back to a source region and box-filter.
                let sx0 = (tx as f32 / dw as f32 * w as f32) as u32;
                let sx1 = (((tx + 1) as f32 / dw as f32 * w as f32).ceil() as u32).min(w);
                let sy0 = (ty as f32 / dh as f32 * h as f32) as u32;
                let sy1 = (((ty + 1) as f32 / dh as f32 * h as f32).ceil() as u32).min(h);
                let mut sum = 0u32;
                let mut count = 0u32;
                for sy in sy0..sy1.max(sy0 + 1).min(h) {
                    for sx in sx0..sx1.max(sx0 + 1).min(w) {
                        sum += u32::from(coverage[(sy * w + sx) as usize]);
                        count += 1;
                    }
                }
                let a = (sum.checked_div(count).unwrap_or(0)) as u8;
                let px = ((oy + ty) * side + (ox + tx)) as usize * 4;
                rgba[px] = 0;
                rgba[px + 1] = 0;
                rgba[px + 2] = 0;
                rgba[px + 3] = a;
            }
        }
        Thumbnail { side, rgba }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_source_becomes_opaque_thumbnail() {
        let cov = vec![255u8; 16];
        let t = Thumbnail::from_coverage(&cov, 4, 4, 8);
        assert_eq!(t.side, 8);
        assert_eq!(t.rgba.len(), 8 * 8 * 4);
        assert!(t.rgba.chunks(4).all(|p| p[3] == 255), "tudo opaco");
    }

    #[test]
    fn empty_source_is_fully_transparent() {
        let cov = vec![0u8; 16];
        let t = Thumbnail::from_coverage(&cov, 4, 4, 8);
        assert!(t.rgba.chunks(4).all(|p| p[3] == 0));
    }

    #[test]
    fn aspect_is_preserved_within_the_square() {
        // A 4×1 fully-opaque strip in an 8×8 square: only the middle rows fill.
        let cov = vec![255u8; 4];
        let t = Thumbnail::from_coverage(&cov, 4, 1, 8);
        let row_y = |y: u32| (y * 8 * 4) as usize;
        // The bottom row must be transparent (strip is centred vertically).
        assert_eq!(t.rgba[row_y(0) + 3], 0, "topo transparente");
        assert_eq!(t.rgba[row_y(7) + 3], 0, "base transparente");
    }

    #[test]
    fn malformed_input_does_not_panic() {
        let t = Thumbnail::from_coverage(&[], 4, 4, 8);
        assert!(t.rgba.chunks(4).all(|p| p[3] == 0));
    }
}
