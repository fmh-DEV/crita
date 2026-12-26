//! JPEG dimensions + decode.

use super::{guard_pixels, DecodeRole, DecodedImage, FormatError};

// ---- JPEG (.jpg/.jpeg) ------------------------------------------------------

/// `(width, height)` of a JPEG, read from its headers only (cheap; used by the
/// catalog scan). Guarded by `guard_pixels`.
pub fn jpeg_dimensions(bytes: &[u8]) -> Result<(u32, u32), FormatError> {
    let mut dec = zune_jpeg::JpegDecoder::new(bytes);
    dec.decode_headers()
        .map_err(|e| FormatError::Decode(format!("jpeg: {e:?}")))?;
    let info = dec.info().ok_or(FormatError::BadHeader("jpeg: no info"))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if w == 0 || h == 0 {
        return Err(FormatError::BadDimensions);
    }
    guard_pixels(u64::from(w) * u64::from(h))?;
    Ok((w, h))
}

/// Decodes a JPEG to coverage bytes. Textures use the real LUMINANCE (grey) of
/// the image; a brush tip inverts it (black-on-white), like the PNG path. JPEG
/// has no alpha, so `is_color` reflects whether the RGB channels vary.
pub(super) fn decode_jpeg(bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
    let mut dec = zune_jpeg::JpegDecoder::new(bytes);
    // Read + validate dimensions BEFORE decoding so an oversized image is
    // rejected (guard_pixels) without allocating its pixel buffer.
    dec.decode_headers()
        .map_err(|e| FormatError::Decode(format!("jpeg: {e:?}")))?;
    let info = dec.info().ok_or(FormatError::BadHeader("jpeg: no info"))?;
    let (w, h, ncomp) = (
        u32::from(info.width),
        u32::from(info.height),
        info.components,
    );
    if w == 0 || h == 0 {
        return Err(FormatError::BadDimensions);
    }
    guard_pixels(u64::from(w) * u64::from(h))?;
    // zune-jpeg outputs 1 channel for greyscale and 3 for RGB; a 4-channel
    // (CMYK/YCCK) JPEG is not supported here — reject cleanly instead of
    // indexing with the wrong stride.
    let channels = match ncomp {
        1 => 1usize,
        3 => 3usize,
        other => {
            return Err(FormatError::Decode(format!(
                "jpeg: unsupported {other} components (only 1/3)"
            )))
        }
    };
    let pixels = dec
        .decode()
        .map_err(|e| FormatError::Decode(format!("jpeg: {e:?}")))?;
    let n = (w as usize) * (h as usize);
    if pixels.len() < n * channels {
        return Err(FormatError::Truncated);
    }
    let mut coverage = Vec::with_capacity(n);
    let mut color = false;
    for i in 0..n {
        let (r, g, b) = if channels == 3 {
            (pixels[i * 3], pixels[i * 3 + 1], pixels[i * 3 + 2])
        } else {
            (pixels[i], pixels[i], pixels[i])
        };
        if r != g || g != b {
            color = true;
        }
        let lum = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
        let cov = if role == DecodeRole::Texture {
            lum
        } else {
            255 - lum
        };
        coverage.push(cov);
    }
    Ok(DecodedImage {
        width: w,
        height: h,
        coverage,
        is_color: color,
        rgba: None,
        spacing: None,
    })
}
