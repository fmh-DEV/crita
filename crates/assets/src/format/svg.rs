//! SVG dimensions + decode.

use super::{guard_pixels, DecodeRole, DecodedImage, FormatError};

// ---- SVG (.svg) --------------------------------------------------------------

/// Parse an SVG document into a usvg tree with sane defaults (no external
/// resources are loaded — tips are self-contained; missing fonts fall back).
fn parse_svg(bytes: &[u8]) -> Result<resvg::usvg::Tree, FormatError> {
    let opt = resvg::usvg::Options::default();
    resvg::usvg::Tree::from_data(bytes, &opt).map_err(|e| FormatError::Decode(format!("svg: {e}")))
}

/// Raster size (w, h) for an SVG: the root `width`/`height` if present, else the
/// viewBox extent. Guarded by `MAX_PIXELS`. Returns integer px (ceil).
pub fn svg_dimensions(bytes: &[u8]) -> Result<(u32, u32), FormatError> {
    let tree = parse_svg(bytes)?;
    let size = tree.size();
    let w = size.width().ceil() as u32;
    let h = size.height().ceil() as u32;
    if w == 0 || h == 0 {
        return Err(FormatError::BadDimensions);
    }
    guard_pixels(u64::from(w) * u64::from(h))?;
    Ok((w, h))
}

/// Rasterises an SVG to coverage bytes. Same role rules as `decode_png`:
/// BrushTip/Texture both take the rendered ALPHA when the SVG has transparency
/// (the common Krita tip case: solid paths on a transparent canvas), else
/// invert the luminance for an opaque black-on-white shape.
pub(super) fn decode_svg(bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
    let tree = parse_svg(bytes)?;
    let size = tree.size();
    let w = size.width().ceil().max(1.0) as u32;
    let h = size.height().ceil().max(1.0) as u32;
    guard_pixels(u64::from(w) * u64::from(h))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or(FormatError::BadDimensions)?;
    // Render at the SVG's intrinsic size (identity transform).
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    let data = pixmap.data(); // RGBA8, premultiplied
    let n = (w as usize) * (h as usize);
    // `has_transparency`: any pixel with alpha < 255 → the shape lives in alpha
    // (solid paths on a transparent canvas). Opacity via `fill-opacity` also
    // lands here.
    let has_transparency = (0..n).any(|i| data[i * 4 + 3] < 255);
    // `is_color`: a fully-opaque opaque SVG whose RGB varies (colour artwork).
    let mut color = false;
    let mut coverage = Vec::with_capacity(n);
    for i in 0..n {
        let (r, g, b, a) = (
            data[i * 4],
            data[i * 4 + 1],
            data[i * 4 + 2],
            data[i * 4 + 3],
        );
        // tiny-skia premultiplies; un-premultiply to recover true RGB for both
        // the colour test and the luminance fallback.
        let un = |v: u8| -> u8 {
            if a == 0 {
                0
            } else {
                ((u16::from(v) * 255) / u16::from(a)).min(255) as u8
            }
        };
        let (ur, ug, ub) = (un(r), un(g), un(b));
        if a == 255 && (ur != ug || ug != ub) {
            color = true;
        }
        let cov = if has_transparency {
            // Mask in alpha (shape on transparent background).
            a
        } else if role == DecodeRole::Texture {
            // Texture: real luminance, never inverted.
            ((u16::from(ur) + u16::from(ug) + u16::from(ub)) / 3) as u8
        } else {
            // Opaque black-on-white brush tip: invert so black = ink.
            let lum = ((u16::from(ur) + u16::from(ug) + u16::from(ub)) / 3) as u8;
            255 - lum
        };
        coverage.push(cov);
    }
    Ok(DecodedImage {
        width: w,
        height: h,
        coverage,
        is_color: color && !has_transparency,
        rgba: None,
        spacing: None,
    })
}
