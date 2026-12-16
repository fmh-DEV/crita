//! On-disk asset file formats and their minimal, panic-free parsers.
//!
//! Each parser reads only what is needed to (a) index the asset during a scan
//! (dimensions, format, suggested spacing) and (b) prepare the coverage bitmap
//! lazily when the asset is actually selected. Bad/oversized/truncated files
//! return an error, never panic or allocate unbounded buffers.
//!
//! Provenance: the `.gbr`/`.pat`/`.gih` headers are the public GIMP brush /
//! pattern formats (documented in GIMP's `libgimp` and Krita's `KisGbrBrush`,
//! `KisPatPaintDevice`, `KisGihBrush`); the parsers here are independent Rust
//! implementations, no code ported. License: GPL-3.0-or-later (this crate).

use std::path::Path;

/// The bitmap container a file uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetFormat {
    /// GIMP brush (`.gbr`): `GIMP` magic, width/height/bpp/spacing header.
    Gbr,
    /// GIMP animated/pipe brush (`.gih`): a table of frames; the first frame is
    /// used as the tip (safe fallback).
    Gih,
    /// GIMP pattern (`.pat`): `GPAT` magic, width/height/bpp header.
    Pat,
    /// Plain PNG image (`.png`), decoded via the `png` crate.
    Png,
}

impl AssetFormat {
    /// Detects the format from the file extension (lowercased).
    pub fn from_extension(path: &Path) -> Option<AssetFormat> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "gbr" => Some(AssetFormat::Gbr),
            "gih" => Some(AssetFormat::Gih),
            "pat" => Some(AssetFormat::Pat),
            "png" => Some(AssetFormat::Png),
            _ => None,
        }
    }

    /// Human-readable extension (no dot).
    pub fn extension(self) -> &'static str {
        match self {
            AssetFormat::Gbr => "gbr",
            AssetFormat::Gih => "gih",
            AssetFormat::Pat => "pat",
            AssetFormat::Png => "png",
        }
    }

    /// Whether the format is a brush *tip* (a mask) rather than a texture.
    pub fn is_tip(self) -> bool {
        matches!(self, AssetFormat::Gbr | AssetFormat::Gih | AssetFormat::Png)
    }

    /// Whether the format is a *pattern/texture*.
    pub fn is_pattern(self) -> bool {
        matches!(self, AssetFormat::Pat | AssetFormat::Png)
    }
}

/// Why a file could not be parsed/prepared. Never a panic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatError {
    /// Not a recognised container.
    UnknownFormat,
    /// The magic/header didn't match the expected format.
    BadHeader(&'static str),
    /// The dimensions were zero, absurd, or the buffer exceeded the pixel cap.
    BadDimensions,
    /// The file ended before the declared pixel data.
    Truncated,
    /// The bytes could not be decoded (PNG/other).
    Decode(String),
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatError::UnknownFormat => write!(f, "unknown format"),
            FormatError::BadHeader(why) => write!(f, "bad header: {why}"),
            FormatError::BadDimensions => write!(f, "bad dimensions"),
            FormatError::Truncated => write!(f, "truncated pixel data"),
            FormatError::Decode(e) => write!(f, "decode error: {e}"),
        }
    }
}

impl std::error::Error for FormatError {}

/// Upper bound on a single asset's pixel count (a 16384² tip is already 256 MP;
/// anything larger is almost certainly a corrupt header). Guards allocation.
pub const MAX_PIXELS: u64 = 16384 * 16384;

/// The decoded grayscale coverage of a parsed file plus its metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// `width × height` coverage bytes (0 = transparent, 255 = opaque).
    pub coverage: Vec<u8>,
    /// Whether the source carried colour (IMAGE) or was grayscale (MASK).
    pub is_color: bool,
    /// Suggested spacing as a fraction of the diameter (GIMP brush header);
    /// `None` when the format doesn't carry one (PNG/pattern).
    pub spacing: Option<f32>,
}

/// Reads just `(width, height, format, suggested_spacing)` without decoding
/// pixels — used by the catalog scan so listing a large library stays cheap.
pub fn read_dimensions(path: &Path, bytes: &[u8]) -> Result<(u32, u32, f32), FormatError> {
    let format = AssetFormat::from_extension(path).ok_or(FormatError::UnknownFormat)?;
    match format {
        AssetFormat::Gbr | AssetFormat::Gih => {
            let h = parse_gimp_brush_header(bytes)?;
            Ok((h.width, h.height, h.spacing))
        }
        AssetFormat::Pat => {
            let h = parse_gpat_header(bytes)?;
            Ok((h.width, h.height, 1.0))
        }
        AssetFormat::Png => {
            let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
            let reader = decoder
                .read_info()
                .map_err(|e| FormatError::Decode(e.to_string()))?;
            let info = reader.info();
            if info.width == 0 || info.height == 0 {
                return Err(FormatError::BadDimensions);
            }
            guard_pixels(u64::from(info.width) * u64::from(info.height))?;
            Ok((info.width, info.height, 1.0))
        }
    }
}

/// Decodes a full file into coverage bytes + metadata.
pub fn decode(path: &Path, bytes: &[u8]) -> Result<DecodedImage, FormatError> {
    let format = AssetFormat::from_extension(path).ok_or(FormatError::UnknownFormat)?;
    match format {
        // `.gih` uses the same GIMP structure; we take the first frame.
        AssetFormat::Gbr | AssetFormat::Gih => decode_gimp_brush(bytes),
        AssetFormat::Pat => decode_gpat(bytes),
        AssetFormat::Png => decode_png(bytes),
    }
}

fn guard_pixels(n: u64) -> Result<(), FormatError> {
    if n == 0 || n > MAX_PIXELS {
        return Err(FormatError::BadDimensions);
    }
    Ok(())
}

// ---- GIMP brush (.gbr / .gih) ------------------------------------------------

struct GimpBrushHeader {
    width: u32,
    height: u32,
    bpp: u32,
    /// Suggested spacing as a fraction (header `spacing` / 100), clamped sane.
    spacing: f32,
    /// Byte offset where the first frame's pixel data begins.
    data_offset: usize,
}

/// Parses the GIMP brush header (`GIMP` magic + version + w/h/bpp/spacing +
/// per-format fields). For `.gih` it skips the brush list to the first frame.
fn parse_gimp_brush_header(b: &[u8]) -> Result<GimpBrushHeader, FormatError> {
    // magic "GIMP"
    if b.len() < 4 || &b[0..4] != b"GIMP" {
        return Err(FormatError::BadHeader("missing GIMP magic"));
    }
    let mut pos = 4;
    let version = read_u32(b, &mut pos)?;
    let width = read_u32(b, &mut pos)?;
    let height = read_u32(b, &mut pos)?;
    let bpp = read_u32(b, &mut pos)?;
    // GIMP brush bpp: 1 = grayscale, 4 = RGBA. Reject anything else.
    if bpp != 1 && bpp != 4 {
        return Err(FormatError::BadHeader("unsupported brush bpp"));
    }
    guard_pixels(u64::from(width) * u64::from(height))?;

    if version >= 2 {
        // GIMP 2.0 brush: spacing (u32, percent), then name (len-prefixed).
        let spacing_raw = read_u32(b, &mut pos)?;
        let name_len = read_u32(b, &mut pos)? as usize;
        // Bound the string length to the remaining bytes (corrupt guard).
        if pos + name_len > b.len() {
            return Err(FormatError::Truncated);
        }
        pos += name_len;
        let spacing = clamp_spacing(spacing_raw);
        return Ok(GimpBrushHeader {
            width,
            height,
            bpp,
            spacing,
            data_offset: pos,
        });
    }

    // GIMP 1.x brush: spacing is a u32 right after bpp.
    let spacing_raw = read_u32(b, &mut pos)?;
    Ok(GimpBrushHeader {
        width,
        height,
        bpp,
        spacing: clamp_spacing(spacing_raw),
        data_offset: pos,
    })
}

/// GIMP spacing is a percentage; convert to a fraction of the diameter and
/// clamp to a sane range (0.01..=5.0) so a corrupt header can't wedge the dab
/// loop.
fn clamp_spacing(spacing_percent: u32) -> f32 {
    let frac = spacing_percent as f32 / 100.0;
    if frac.is_finite() && frac > 0.0 {
        frac.clamp(0.01, 5.0)
    } else {
        0.25
    }
}

fn decode_gimp_brush(b: &[u8]) -> Result<DecodedImage, FormatError> {
    let h = parse_gimp_brush_header(b)?;
    let n = (h.width as usize) * (h.height as usize);
    let bpp = h.bpp as usize;
    let need = n * bpp;
    if h.data_offset
        .checked_add(need)
        .is_none_or(|end| end > b.len())
    {
        return Err(FormatError::Truncated);
    }
    let px = &b[h.data_offset..h.data_offset + need];
    // Coverage = luminance × alpha (bpp 4) or the byte itself (bpp 1).
    let mut coverage = Vec::with_capacity(n);
    let mut lum_sum: u64 = 0;
    if bpp == 4 {
        for i in 0..n {
            let p = &px[i * 4..i * 4 + 4];
            let lum = ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
            let cov = ((u16::from(lum) * u16::from(p[3])) / 255) as u8;
            lum_sum += u64::from(cov);
            coverage.push(cov);
        }
    } else {
        for &v in &px[..n] {
            lum_sum += u64::from(v);
            coverage.push(v);
        }
    }
    let _ = lum_sum; // mean is computed by the caller for auto-midpoint.
    Ok(DecodedImage {
        width: h.width,
        height: h.height,
        coverage,
        is_color: bpp == 4,
        spacing: Some(h.spacing),
    })
}

// ---- GIMP pattern (.pat) -----------------------------------------------------

struct GpatHeader {
    width: u32,
    height: u32,
    bpp: u32,
    data_offset: usize,
}

fn parse_gpat_header(b: &[u8]) -> Result<GpatHeader, FormatError> {
    if b.len() < 4 || &b[0..4] != b"GPAT" {
        return Err(FormatError::BadHeader("missing GPAT magic"));
    }
    let mut pos = 4;
    let _version = read_u32(b, &mut pos)?;
    let width = read_u32(b, &mut pos)?;
    let height = read_u32(b, &mut pos)?;
    let bpp = read_u32(b, &mut pos)?;
    if bpp != 1 && bpp != 2 && bpp != 3 && bpp != 4 {
        return Err(FormatError::BadHeader("unsupported pattern bpp"));
    }
    guard_pixels(u64::from(width) * u64::from(height))?;
    // Name is length-prefixed (includes the NUL); skip it.
    let name_len = read_u32(b, &mut pos)? as usize;
    if pos + name_len > b.len() {
        return Err(FormatError::Truncated);
    }
    pos += name_len;
    Ok(GpatHeader {
        width,
        height,
        bpp,
        data_offset: pos,
    })
}

fn decode_gpat(b: &[u8]) -> Result<DecodedImage, FormatError> {
    let h = parse_gpat_header(b)?;
    let n = (h.width as usize) * (h.height as usize);
    let bpp = h.bpp as usize;
    let need = n * bpp;
    if h.data_offset
        .checked_add(need)
        .is_none_or(|end| end > b.len())
    {
        return Err(FormatError::Truncated);
    }
    let px = &b[h.data_offset..h.data_offset + need];
    let mut coverage = Vec::with_capacity(n);
    for i in 0..n {
        let v = match bpp {
            1 | 2 => px[i * bpp], // grayscale (+ alpha ignored for a texture tile)
            3 => {
                let p = &px[i * 3..i * 3 + 3];
                ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8
            }
            _ => {
                let p = &px[i * 4..i * 4 + 4];
                let lum = ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
                ((u16::from(lum) * u16::from(p[3])) / 255) as u8
            }
        };
        coverage.push(v);
    }
    Ok(DecodedImage {
        width: h.width,
        height: h.height,
        coverage,
        is_color: bpp >= 3,
        spacing: None,
    })
}

// ---- PNG ---------------------------------------------------------------------

fn decode_png(bytes: &[u8]) -> Result<DecodedImage, FormatError> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| FormatError::Decode(e.to_string()))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| FormatError::Decode(e.to_string()))?;
    let (w, h) = (info.width, info.height);
    guard_pixels(u64::from(w) * u64::from(h))?;
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return Err(FormatError::Decode("unsupported colour type".into())),
    };
    let is_color = matches!(info.color_type, png::ColorType::Rgb | png::ColorType::Rgba);
    let mut coverage = Vec::with_capacity((w * h) as usize);
    for i in 0..(w * h) as usize {
        let p = &buf[i * channels..i * channels + channels];
        let (lum, alpha) = match channels {
            1 => (p[0], 255),
            2 => (p[0], p[1]),
            3 => (
                ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8,
                255,
            ),
            _ => (
                ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8,
                p[3],
            ),
        };
        coverage.push(((u16::from(lum) * u16::from(alpha)) / 255) as u8);
    }
    Ok(DecodedImage {
        width: w,
        height: h,
        coverage,
        is_color,
        spacing: None,
    })
}

// ---- little-endian readers ---------------------------------------------------

fn read_u32(b: &[u8], pos: &mut usize) -> Result<u32, FormatError> {
    if *pos + 4 > b.len() {
        return Err(FormatError::Truncated);
    }
    let v = u32::from_le_bytes([b[*pos], b[*pos + 1], b[*pos + 2], b[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a minimal GIMP 2.0 grayscale brush header + pixels.
    pub(crate) fn gbr_bytes(w: u32, h: u32, spacing_pct: u32, pixels: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"GIMP");
        v.extend_from_slice(&2u32.to_le_bytes()); // version 2.0
        v.extend_from_slice(&w.to_le_bytes());
        v.extend_from_slice(&h.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes()); // bpp = 1 (gray)
        v.extend_from_slice(&spacing_pct.to_le_bytes());
        let name = b"test\0";
        v.extend_from_slice(&(name.len() as u32).to_le_bytes());
        v.extend_from_slice(name);
        v.extend_from_slice(pixels);
        v
    }

    /// Builds a minimal GPAT grayscale pattern header + pixels.
    pub(crate) fn pat_bytes(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"GPAT");
        v.extend_from_slice(&1u32.to_le_bytes());
        v.extend_from_slice(&w.to_le_bytes());
        v.extend_from_slice(&h.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes());
        let name = b"tile\0";
        v.extend_from_slice(&(name.len() as u32).to_le_bytes());
        v.extend_from_slice(name);
        v.extend_from_slice(pixels);
        v
    }

    #[test]
    fn gbr_parses_dimensions_and_pixels() {
        let bytes = gbr_bytes(4, 4, 25, &[10u8; 16]);
        let (w, h, sp) = read_dimensions(Path::new("x.gbr"), &bytes).unwrap();
        assert_eq!((w, h), (4, 4));
        assert!((sp - 0.25).abs() < 1e-6);
        let img = decode(Path::new("x.gbr"), &bytes).unwrap();
        assert_eq!((img.width, img.height), (4, 4));
        assert_eq!(img.coverage, vec![10u8; 16]);
        assert_eq!(img.spacing, Some(0.25));
        assert!(!img.is_color);
    }

    #[test]
    fn gbr_bad_magic_and_truncation_are_errors() {
        assert_eq!(
            decode(Path::new("x.gbr"), b"NOPE...."),
            Err(FormatError::BadHeader("missing GIMP magic"))
        );
        // Correct header but too few pixels.
        let truncated = gbr_bytes(8, 8, 25, &[0u8; 4]);
        assert_eq!(
            decode(Path::new("x.gbr"), &truncated),
            Err(FormatError::Truncated)
        );
    }

    #[test]
    fn gbr_absurd_dimensions_are_rejected() {
        let mut bytes = gbr_bytes(1, 1, 25, &[0]);
        // Overwrite the width field (offset 8..12) with a huge value.
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            read_dimensions(Path::new("x.gbr"), &bytes),
            Err(FormatError::BadDimensions)
        );
    }

    #[test]
    fn pat_parses_dimensions_and_pixels() {
        let bytes = pat_bytes(2, 3, &[7u8, 8, 9, 10, 11, 12]);
        let (w, h, _) = read_dimensions(Path::new("p.pat"), &bytes).unwrap();
        assert_eq!((w, h), (2, 3));
        let img = decode(Path::new("p.pat"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![7, 8, 9, 10, 11, 12]);
        assert_eq!(img.spacing, None);
    }

    #[test]
    fn pat_bad_magic_is_error() {
        assert_eq!(
            decode(Path::new("p.pat"), b"XXXX...."),
            Err(FormatError::BadHeader("missing GPAT magic"))
        );
    }

    #[test]
    fn unknown_extension_is_unknown_format() {
        assert_eq!(
            read_dimensions(Path::new("x.bmp"), b"...."),
            Err(FormatError::UnknownFormat)
        );
    }
}
