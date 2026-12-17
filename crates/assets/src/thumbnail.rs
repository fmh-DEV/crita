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

    /// Builds a **texture/pattern** thumbnail: real tones on an opaque square
    /// (`[lum, lum, lum, 255]`), never inverted (the historical default).
    pub fn from_coverage(coverage: &[u8], w: u32, h: u32, side: u32) -> Thumbnail {
        Thumbnail::render(coverage, w, h, side, false)
    }

    /// Builds a **brush-tip** thumbnail: black ink on a white square, so a
    /// monochrome mask reads with crisp contrast like Krita's tip list
    /// (`v = 255 - coverage` → `[v, v, v, 255]`; outside the tip the square is
    /// white paper).
    pub fn from_tip_coverage(coverage: &[u8], w: u32, h: u32, side: u32) -> Thumbnail {
        Thumbnail::render(coverage, w, h, side, true)
    }

    /// Builds a **texture** thumbnail (alias of [`Self::from_coverage`]).
    pub fn from_texture_coverage(coverage: &[u8], w: u32, h: u32, side: u32) -> Thumbnail {
        Thumbnail::render(coverage, w, h, side, false)
    }

    /// The shared box-filter renderer. `as_tip` = white-paper background with
    /// black ink (`v = 255 - coverage`, opaque); otherwise real tones on an
    /// opaque square (`[lum, lum, lum, 255]`).
    fn render(coverage: &[u8], w: u32, h: u32, side: u32, as_tip: bool) -> Thumbnail {
        let side = side.max(1);
        // Tips: white paper everywhere first. Textures: opaque black start.
        let bg = if as_tip { 255u8 } else { 0u8 };
        let mut rgba = vec![0u8; (side * side * 4) as usize];
        for p in rgba.as_chunks_mut::<4>().0 {
            p[0] = bg;
            p[1] = bg;
            p[2] = bg;
            p[3] = 255;
        }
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
                // Tip: coverage is ink → value = 255 - a (black ink on white).
                // Texture: coverage is the tone → value = a.
                let v = if as_tip { 255 - a } else { a };
                rgba[px] = v;
                rgba[px + 1] = v;
                rgba[px + 2] = v;
                rgba[px + 3] = 255;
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
        assert!(
            t.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            "tudo opaco"
        );
    }

    #[test]
    fn empty_source_is_flat() {
        let cov = vec![0u8; 16];
        let t = Thumbnail::from_coverage(&cov, 4, 4, 8);
        // Opacity is now opaque; a zero texture renders black.
        assert!(t
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255 && p[0] == 0));
    }

    #[test]
    fn tip_thumbnail_is_black_ink_on_white() {
        // All-ink coverage (255) tip: centre is black, corners stay white paper.
        let cov = vec![255u8; 16];
        let t = Thumbnail::from_tip_coverage(&cov, 4, 4, 8);
        assert!(t.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert_eq!(&t.rgba[0..3], &[0, 0, 0], "tinta preta no centro");
    }

    #[test]
    fn texture_thumbnail_keeps_tones() {
        // Mid-gray texture stays mid-gray (no inversion).
        let cov = vec![128u8; 16];
        let t = Thumbnail::from_texture_coverage(&cov, 4, 4, 8);
        assert!(t.rgba.as_chunks::<4>().0.iter().all(|p| p[0] == 128));
    }

    #[test]
    fn malformed_input_does_not_panic() {
        let t = Thumbnail::from_coverage(&[], 4, 4, 8);
        assert!(t.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }
}
