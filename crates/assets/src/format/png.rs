//! PNG dimensions + decode.

use super::{guard_pixels, DecodeRole, DecodedImage, FormatError};

// ---- PNG ---------------------------------------------------------------------

pub(super) fn decode_png(bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Expand paletted/sub-8-bit to 8-bit RGB/RGBA/Grayscale and strip 16-bit,
    // so slicing is uniform (Krita tips/patterns can be Indexed or 16-bit).
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| FormatError::Decode(e.to_string()))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| FormatError::Decode(e.to_string()))?;
    let (w, h) = (info.width, info.height);
    guard_pixels(u64::from(w) * u64::from(h))?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(FormatError::Decode("non-8-bit PNG after transform".into()));
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return Err(FormatError::Decode("unsupported colour type".into())),
    };
    let n = (w as usize) * (h as usize);
    if buf.len() < n * channels {
        return Err(FormatError::Truncated);
    }
    // `has_alpha`: the file actually carries an alpha channel.
    let has_alpha_channel = matches!(channels, 2 | 4);
    // Whether any pixel is genuinely transparent (some alpha < 255).
    let has_transparency = has_alpha_channel
        && (0..n).any(|i| {
            let a = if channels == 2 {
                buf[i * 2 + 1]
            } else {
                buf[i * 4 + 3]
            };
            a < 255
        });
    // `is_color`: a real colour tip (channels differ across the image), as
    // opposed to grayscale-in-RGB / monochrome ink.
    let is_color = match info.color_type {
        png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha => false,
        png::ColorType::Rgb => (0..n).any(|i| {
            let p = &buf[i * 3..i * 3 + 3];
            p[0] != p[1] || p[1] != p[2]
        }),
        _ => (0..n).any(|i| {
            let p = &buf[i * 4..i * 4 + 4];
            p[3] > 0 && (p[0] != p[1] || p[1] != p[2])
        }),
    };
    let mut coverage = Vec::with_capacity(n);
    for i in 0..n {
        let p = &buf[i * channels..i * channels + channels];
        let lum: u8 = match channels {
            1 => p[0],
            2 => p[0],
            3 => ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8,
            _ => ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8,
        };
        let alpha: u8 = match channels {
            2 => p[1],
            4 => p[3],
            _ => 255,
        };
        let cov = match role {
            DecodeRole::Texture => {
                // Preserve real luminance (no inversion). If the texture has
                // genuine transparency, composite over white so the visible tone
                // is `lum·a + 255·(1-a)` (a transparent texture shows paper white).
                if has_alpha_channel && has_transparency {
                    let a = u16::from(alpha);
                    let l = u16::from(lum);
                    ((l * a + 255 * (255 - a)) / 255) as u8
                } else {
                    lum
                }
            }
            DecodeRole::BrushTip => {
                if has_alpha_channel && has_transparency {
                    // Krita RGBA tips carry the mask in alpha (black ink on
                    // transparent). Coverage = alpha; keep colour tips as image.
                    alpha
                } else {
                    // Opaque black-on-white tip: white is transparent, black is
                    // ink → invert luminance. A real colour tip keeps luminance.
                    if is_color {
                        lum
                    } else {
                        255 - lum
                    }
                }
            }
        };
        coverage.push(cov);
    }
    let rgba = if is_color {
        match channels {
            4 => Some(buf[..n * 4].to_vec()),
            3 => {
                let mut out = Vec::with_capacity(n * 4);
                for i in 0..n {
                    out.push(buf[i * 3]);
                    out.push(buf[i * 3 + 1]);
                    out.push(buf[i * 3 + 2]);
                    out.push(255);
                }
                Some(out)
            }
            _ => None,
        }
    } else {
        None
    };
    Ok(DecodedImage {
        width: w,
        height: h,
        coverage,
        is_color,
        rgba,
        spacing: None,
    })
}
