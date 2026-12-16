//! On-disk asset file formats and their minimal, panic-free parsers.
//!
//! Each parser reads only what is needed to (a) index the asset during a scan
//! (dimensions, format, suggested spacing) and (b) prepare the coverage bitmap
//! lazily when the asset is actually selected. Bad/oversized/truncated files
//! return an error, never panic or allocate unbounded buffers.
//!
//! ## Real binary layout (all header integers are big-endian `u32`)
//!
//! `.gbr` (GIMP brush):
//! ```text
//!   0..4  header_size   4..8 version   8..12 width   12..16 height   16..20 bpp
//!   v>=2: 20..24 "GIMP"  24..28 spacing  28..header_size name (NUL-terminated)
//!   v==1: (no magic, no spacing; header_size >= 20)
//!   pixels start at `header_size`
//! ```
//!
//! `.gih` (GIMP image hose): two ASCII lines (name, then `<ncells> <params>`)
//! followed by `ncells` concatenated `.gbr` blocks; only the first is decoded.
//!
//! `.pat` (GIMP pattern):
//! ```text
//!   0..4 header_size  4..8 version  8..12 width  12..16 height  16..20 bpp
//!   20..24 "GPAT"  24..header_size name (NUL-terminated); pixels at `header_size`
//! ```
//!
//! Provenance: the `.gbr`/`.pat`/`.gih` headers are the public GIMP brush /
//! pattern formats (documented in GIMP's `libgimp` and Krita's `KisGbrBrush`,
//! `KisPatPaintDevice`, `KisGihBrush`); the parsers here are independent Rust
//! implementations, no code ported. License: GPL-3.0-or-later (this crate).

use std::path::Path;

/// The bitmap container a file uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetFormat {
    /// GIMP brush (`.gbr`): big-endian header + optional `GIMP` magic/spacing.
    Gbr,
    /// GIMP image hose (`.gih`): two text header lines then `.gbr` frames; the
    /// first frame is used as the tip (safe fallback).
    Gih,
    /// GIMP pattern (`.pat`): big-endian header + `GPAT` magic.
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

/// Reads just `(width, height, suggested_spacing)` without decoding pixels —
/// used by the catalog scan so listing a large library stays cheap.
pub fn read_dimensions(path: &Path, bytes: &[u8]) -> Result<(u32, u32, f32), FormatError> {
    let format = AssetFormat::from_extension(path).ok_or(FormatError::UnknownFormat)?;
    match format {
        AssetFormat::Gbr => {
            let h = parse_gimp_brush_header(bytes)?;
            Ok((h.width, h.height, h.spacing))
        }
        AssetFormat::Gih => {
            let off = parse_gih_first_frame_offset(bytes)?;
            let h = parse_gimp_brush_header(&bytes[off..])?;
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
        AssetFormat::Gbr => decode_gimp_brush(bytes),
        // `.gih`: decode only the first frame after the two text header lines.
        AssetFormat::Gih => {
            let off = parse_gih_first_frame_offset(bytes)?;
            decode_gimp_brush(&bytes[off..])
        }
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

// ---- GIMP brush (.gbr) -------------------------------------------------------

struct GimpBrushHeader {
    width: u32,
    height: u32,
    bpp: u32,
    /// Suggested spacing as a fraction (header `spacing` / 100), clamped sane.
    spacing: f32,
    /// Byte offset where the first frame's pixel data begins.
    data_offset: usize,
}

/// Parses a GIMP brush header (`.gbr`). Big-endian `u32` fields per the real
/// format: `header_size, version, width, height, bpp` at offsets `0..20`, then
/// (v≥2) `"GIMP"` magic at `20..24`, `spacing` at `24..28`, and a
/// `NUL`-terminated name from `28` to `header_size`.
fn parse_gimp_brush_header(b: &[u8]) -> Result<GimpBrushHeader, FormatError> {
    if b.len() < 20 {
        return Err(FormatError::Truncated);
    }
    let header_size = be_u32(b, 0);
    let version = be_u32(b, 4);
    let width = be_u32(b, 8);
    let height = be_u32(b, 12);
    let bpp = be_u32(b, 16);
    // GIMP brush bpp: 1 = grayscale, 4 = RGBA. Reject anything else.
    if bpp != 1 && bpp != 4 {
        return Err(FormatError::BadHeader("unsupported brush bpp"));
    }
    guard_pixels(u64::from(width) * u64::from(height))?;

    let (spacing, data_offset) = if version >= 2 {
        if header_size < 28 {
            return Err(FormatError::BadHeader("gbr header_size < 28"));
        }
        let hs = header_size as usize;
        if hs > b.len() {
            return Err(FormatError::Truncated);
        }
        if &b[20..24] != b"GIMP" {
            return Err(FormatError::BadHeader("missing GIMP magic"));
        }
        let spacing_raw = be_u32(b, 24);
        // Name lives at 28..header_size (NUL-terminated; not needed here).
        (clamp_spacing(spacing_raw), hs)
    } else {
        // GIMP 1.x brush: no magic, no spacing field.
        if header_size < 20 {
            return Err(FormatError::BadHeader("gbr header_size < 20"));
        }
        let hs = header_size as usize;
        if hs > b.len() {
            return Err(FormatError::Truncated);
        }
        (0.25, hs)
    };

    Ok(GimpBrushHeader {
        width,
        height,
        bpp,
        spacing,
        data_offset,
    })
}

/// GIMP spacing is a percentage; convert to a fraction of the diameter and
/// clamp to a sane range (0.01..=5.0) so a corrupt header can't wedge the dab
/// loop. A zero/absurd value falls back to the GIMP default (0.25).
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
    let mut coverage = Vec::with_capacity(n);
    if bpp == 4 {
        // Many real `.gbr` RGBA brushes carry black ink (R=G=B=0) with the shape
        // in the alpha channel. If we multiplied luminance × alpha, a black stamp
        // would come out fully transparent. So: if the brush has *any* real
        // transparency (some A < 255), the mask lives in alpha and we use A as
        // coverage (preserving black ink with A > 0). If alpha is fully opaque,
        // the shape is encoded in luminance (grayscale-in-RGB tip).
        let has_alpha = px.chunks(4).any(|p| p[3] < 255);
        for i in 0..n {
            let p = &px[i * 4..i * 4 + 4];
            let cov = if has_alpha {
                p[3]
            } else {
                ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8
            };
            coverage.push(cov);
        }
    } else {
        coverage.extend_from_slice(&px[..n]);
    }
    Ok(DecodedImage {
        width: h.width,
        height: h.height,
        coverage,
        is_color: bpp == 4,
        spacing: Some(h.spacing),
    })
}

// ---- GIMP image hose (.gih) --------------------------------------------------

/// Locates the byte offset of the first `.gbr` frame in a `.gih`: the file
/// starts with two ASCII/UTF-8 lines (`\n`-terminated) — the brush name, then
/// `<ncells> <params…>` — followed by `ncells` concatenated `.gbr` blocks.
/// Returns the offset just past the second `\n` (start of the first frame).
/// Validates that both lines exist and `ncells >= 1`.
fn parse_gih_first_frame_offset(b: &[u8]) -> Result<usize, FormatError> {
    // Line 1: brush name (ignored) up to the first '\n'.
    let l1_end = b
        .iter()
        .position(|&c| c == b'\n')
        .ok_or(FormatError::BadHeader("gih missing first header line"))?;
    let l2_start = l1_end + 1;
    // Line 2: "<ncells> <params…>" up to the next '\n'.
    let l2_rel_end = b[l2_start..]
        .iter()
        .position(|&c| c == b'\n')
        .ok_or(FormatError::BadHeader("gih missing second header line"))?;
    let l2_end = l2_start + l2_rel_end;
    // First whitespace-separated integer token is `ncells`.
    let line2 = &b[l2_start..l2_end];
    let first_tok = line2
        .split(|&c| c == b' ' || c == b'\t' || c == b'\r')
        .find(|t| !t.is_empty())
        .ok_or(FormatError::BadHeader("gih missing ncells"))?;
    let ncells_str = std::str::from_utf8(first_tok)
        .map_err(|_| FormatError::BadHeader("gih ncells not ASCII"))?;
    let ncells: u32 = ncells_str
        .parse()
        .map_err(|_| FormatError::BadHeader("gih ncells not an integer"))?;
    if ncells == 0 {
        return Err(FormatError::BadHeader("gih ncells == 0"));
    }
    Ok(l2_end + 1)
}

// ---- GIMP pattern (.pat) -----------------------------------------------------

struct GpatHeader {
    width: u32,
    height: u32,
    bpp: u32,
    data_offset: usize,
}

/// Parses a GIMP pattern header (`.pat`). Big-endian `u32` fields:
/// `header_size, version, width, height, bpp` at `0..20`, then `"GPAT"` magic at
/// `20..24` and a `NUL`-terminated name from `24` to `header_size`.
fn parse_gpat_header(b: &[u8]) -> Result<GpatHeader, FormatError> {
    if b.len() < 24 {
        return Err(FormatError::Truncated);
    }
    let header_size = be_u32(b, 0);
    let _version = be_u32(b, 4);
    let width = be_u32(b, 8);
    let height = be_u32(b, 12);
    let bpp = be_u32(b, 16);
    if !(1..=4).contains(&bpp) {
        return Err(FormatError::BadHeader("unsupported pattern bpp"));
    }
    guard_pixels(u64::from(width) * u64::from(height))?;
    if header_size < 24 {
        return Err(FormatError::BadHeader("pat header_size < 24"));
    }
    let hs = header_size as usize;
    if hs > b.len() {
        return Err(FormatError::Truncated);
    }
    if &b[20..24] != b"GPAT" {
        return Err(FormatError::BadHeader("missing GPAT magic"));
    }
    Ok(GpatHeader {
        width,
        height,
        bpp,
        data_offset: hs,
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
            1 => px[i],     // grayscale
            2 => px[i * 2], // grayscale + alpha (texture: keep gray)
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

// ---- big-endian readers ------------------------------------------------------

/// Reads a big-endian `u32` at `off` (bounds-checked).
fn be_u32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Real GIMP 2.0 brush: big-endian header, `header_size` at 0, `"GIMP"` at
    /// 20, `spacing` at 24, NUL-terminated name from 28.
    pub(crate) fn gbr_bytes(w: u32, h: u32, bpp: u32, spacing_pct: u32, pixels: &[u8]) -> Vec<u8> {
        let name = b"test\0";
        let header_size = (28 + name.len()) as u32;
        let mut v = Vec::new();
        v.extend_from_slice(&header_size.to_be_bytes()); // 0..4
        v.extend_from_slice(&2u32.to_be_bytes()); // 4..8 version
        v.extend_from_slice(&w.to_be_bytes()); // 8..12
        v.extend_from_slice(&h.to_be_bytes()); // 12..16
        v.extend_from_slice(&bpp.to_be_bytes()); // 16..20
        v.extend_from_slice(b"GIMP"); // 20..24
        v.extend_from_slice(&spacing_pct.to_be_bytes()); // 24..28
        v.extend_from_slice(name); // 28..header_size
        v.extend_from_slice(pixels);
        v
    }

    /// Legacy GIMP 1.x brush: header_size at 0, no magic/spacing.
    pub(crate) fn gbr_bytes_v1(w: u32, h: u32, bpp: u32, pixels: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&20u32.to_be_bytes()); // header_size
        v.extend_from_slice(&1u32.to_be_bytes()); // version 1
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&bpp.to_be_bytes());
        v.extend_from_slice(pixels);
        v
    }

    /// Real `.gih`: two text lines, then `cells` concatenated `.gbr` blocks.
    pub(crate) fn gih_bytes(name: &str, cells: &[Vec<u8>]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(name.as_bytes());
        v.push(b'\n');
        let n = cells.len().max(1);
        v.extend_from_slice(format!("{n} ncells:{n} rank0:{n} sel0:random\n").as_bytes());
        for c in cells {
            v.extend_from_slice(c);
        }
        v
    }

    /// Real GPAT: header_size at 0, `"GPAT"` at 20, name from 24.
    pub(crate) fn pat_bytes(w: u32, h: u32, bpp: u32, pixels: &[u8]) -> Vec<u8> {
        let name = b"tile\0";
        let header_size = (24 + name.len()) as u32;
        let mut v = Vec::new();
        v.extend_from_slice(&header_size.to_be_bytes());
        v.extend_from_slice(&1u32.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&bpp.to_be_bytes());
        v.extend_from_slice(b"GPAT");
        v.extend_from_slice(name);
        v.extend_from_slice(pixels);
        v
    }

    #[test]
    fn gbr_v2_bpp1_parses_dimensions_and_pixels() {
        let bytes = gbr_bytes(4, 4, 1, 25, &[10u8; 16]);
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
    fn gbr_v2_bpp4_black_ink_with_alpha_keeps_coverage() {
        // Black ink (R=G=B=0) with a half-alpha pixel and a transparent pixel.
        // The shape is the alpha channel: must NOT be zeroed by luminance.
        let mut px = Vec::new();
        px.extend_from_slice(&[0, 0, 0, 200]); // black, A=200
        px.extend_from_slice(&[0, 0, 0, 0]); // transparent
        px.extend_from_slice(&[0, 0, 0, 255]); // black, opaque
        px.extend_from_slice(&[10, 20, 30, 120]); // coloured, A=120
        let bytes = gbr_bytes(2, 2, 4, 0, &px);
        let img = decode(Path::new("x.gbr"), &bytes).unwrap();
        assert!(img.is_color);
        assert_eq!(img.coverage, vec![200, 0, 255, 120]);
    }

    #[test]
    fn gbr_v2_bpp4_opaque_uses_luminance() {
        // Fully opaque RGBA: shape is grayscale-in-RGB (alpha all 255).
        let mut px = Vec::new();
        px.extend_from_slice(&[0, 0, 0, 255]); // black → lum 0
        px.extend_from_slice(&[90, 90, 90, 255]); // gray → lum 90
        let bytes = gbr_bytes(2, 1, 4, 0, &px);
        let img = decode(Path::new("x.gbr"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![0, 90]);
    }

    #[test]
    fn gbr_v1_legacy_parses_with_default_spacing() {
        let bytes = gbr_bytes_v1(3, 2, 1, &[1u8, 2, 3, 4, 5, 6]);
        let (w, h, sp) = read_dimensions(Path::new("x.gbr"), &bytes).unwrap();
        assert_eq!((w, h), (3, 2));
        assert!((sp - 0.25).abs() < 1e-6, "v1 sem spacing -> default 0.25");
        let img = decode(Path::new("x.gbr"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn gbr_bad_magic_truncation_and_small_header_are_errors() {
        // Wrong magic at 20..24.
        let mut bad = gbr_bytes(2, 2, 1, 0, &[1u8; 4]);
        bad[20..24].copy_from_slice(b"XXXX");
        assert_eq!(
            read_dimensions(Path::new("x.gbr"), &bad),
            Err(FormatError::BadHeader("missing GIMP magic"))
        );
        // Truncated pixels.
        let trunc = gbr_bytes(8, 8, 1, 0, &[0u8; 4]);
        assert_eq!(
            decode(Path::new("x.gbr"), &trunc),
            Err(FormatError::Truncated)
        );
        // header_size below the minimum.
        let mut small = gbr_bytes(2, 2, 1, 0, &[1u8; 4]);
        small[0..4].copy_from_slice(&4u32.to_be_bytes());
        assert_eq!(
            read_dimensions(Path::new("x.gbr"), &small),
            Err(FormatError::BadHeader("gbr header_size < 28"))
        );
        // Too short overall.
        assert_eq!(
            decode(Path::new("x.gbr"), b"GIMP"),
            Err(FormatError::Truncated)
        );
    }

    #[test]
    fn gbr_absurd_dimensions_are_rejected() {
        let mut bytes = gbr_bytes(1, 1, 1, 0, &[0]);
        bytes[8..12].copy_from_slice(&u32::MAX.to_be_bytes()); // width
        assert_eq!(
            read_dimensions(Path::new("x.gbr"), &bytes),
            Err(FormatError::BadDimensions)
        );
    }

    #[test]
    fn gih_multi_cell_uses_first_frame() {
        let cell1 = gbr_bytes(3, 3, 1, 40, &[7u8; 9]);
        let cell2 = gbr_bytes(3, 3, 1, 40, &[9u8; 9]);
        let bytes = gih_bytes("hose", &[cell1, cell2]);
        let (w, h, sp) = read_dimensions(Path::new("x.gih"), &bytes).unwrap();
        assert_eq!((w, h), (3, 3));
        assert!((sp - 0.40).abs() < 1e-6, "spacing da primeira célula");
        let img = decode(Path::new("x.gih"), &bytes).unwrap();
        assert_eq!((img.width, img.height), (3, 3));
        assert_eq!(img.coverage, vec![7u8; 9], "primeiro frame");
    }

    #[test]
    fn gih_missing_or_bad_header_is_error() {
        // No newlines at all.
        assert!(matches!(
            read_dimensions(Path::new("x.gih"), b"no newlines here"),
            Err(FormatError::BadHeader(_))
        ));
        // ncells == 0.
        assert!(matches!(
            read_dimensions(Path::new("x.gih"), b"name\n0 ncells:0\n"),
            Err(FormatError::BadHeader(_))
        ));
        // Only one line (second line missing).
        assert!(matches!(
            read_dimensions(Path::new("x.gih"), b"name\n"),
            Err(FormatError::BadHeader(_))
        ));
    }

    #[test]
    fn pat_parses_dimensions_and_pixels_bpp1() {
        let bytes = pat_bytes(2, 3, 1, &[7u8, 8, 9, 10, 11, 12]);
        let (w, h, _) = read_dimensions(Path::new("p.pat"), &bytes).unwrap();
        assert_eq!((w, h), (2, 3));
        let img = decode(Path::new("p.pat"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![7, 8, 9, 10, 11, 12]);
        assert_eq!(img.spacing, None);
        assert!(!img.is_color);
    }

    #[test]
    fn pat_bpp3_and_bpp4_average_rgb() {
        let rgb = [10u8, 20, 30, 40, 50, 60]; // two 3-channel pixels
        let img = decode(Path::new("p.pat"), &pat_bytes(2, 1, 3, &rgb)).unwrap();
        assert_eq!(img.coverage, vec![20, 50]);
        assert!(img.is_color);
        let rgba = [10u8, 20, 30, 255, 40, 50, 60, 0];
        let img = decode(Path::new("p.pat"), &pat_bytes(2, 1, 4, &rgba)).unwrap();
        assert_eq!(img.coverage[0], 20); // lum 20 × a 255
        assert_eq!(img.coverage[1], 0); // a 0 → 0
    }

    #[test]
    fn pat_bad_magic_and_small_header_are_errors() {
        let mut bad = pat_bytes(2, 2, 1, &[1u8; 4]);
        bad[20..24].copy_from_slice(b"XXXX");
        assert_eq!(
            read_dimensions(Path::new("p.pat"), &bad),
            Err(FormatError::BadHeader("missing GPAT magic"))
        );
        let mut small = pat_bytes(2, 2, 1, &[1u8; 4]);
        small[0..4].copy_from_slice(&20u32.to_be_bytes());
        assert_eq!(
            read_dimensions(Path::new("p.pat"), &small),
            Err(FormatError::BadHeader("pat header_size < 24"))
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
