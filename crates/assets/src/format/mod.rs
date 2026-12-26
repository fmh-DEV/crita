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

mod gimp;
mod jpeg;
mod png;
mod svg;
#[cfg(test)]
pub(crate) mod tests;

pub use gimp::{
    decode_gih_all, gih_cell_count, parse_gih_header, DecodedGih, GihHeader, GihRank, GihSelectMode,
};
use gimp::{
    decode_gimp_brush, decode_gpat, parse_gih_first_frame_offset, parse_gimp_brush_header,
    parse_gpat_header,
};
use jpeg::decode_jpeg;
pub use jpeg::jpeg_dimensions;
use png::decode_png;
use svg::decode_svg;
pub use svg::svg_dimensions;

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
    /// Scalable Vector Graphics (`.svg`), rasterised via `resvg`.
    Svg,
    /// JPEG image (`.jpg`/`.jpeg`), decoded via `zune-jpeg`.
    Jpeg,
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
            "svg" => Some(AssetFormat::Svg),
            "jpg" | "jpeg" => Some(AssetFormat::Jpeg),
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
            AssetFormat::Svg => "svg",
            AssetFormat::Jpeg => "jpg",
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
    /// Straight RGBA pixels (`width * height * 4`) when the source carries
    /// real colour (`is_color`), `None` for monochrome/alpha-only assets.
    pub rgba: Option<Vec<u8>>,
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
            let decoder = ::png::Decoder::new(std::io::Cursor::new(bytes));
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
        AssetFormat::Svg => {
            let (w, h) = svg_dimensions(bytes)?;
            Ok((w, h, 1.0))
        }
        AssetFormat::Jpeg => {
            let (w, h) = jpeg_dimensions(bytes)?;
            Ok((w, h, 1.0))
        }
    }
}

/// Which role a decode serves: a brush-tip *mask* vs a texture/pattern *tone*.
/// The coverage bytes mean different things for each (see [`decode_png`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeRole {
    /// A brush tip: coverage is the mask (alpha, or inverted luminance for an
    /// opaque black-on-white tip).
    BrushTip,
    /// A texture/pattern: coverage is the real luminance (never inverted).
    Texture,
}

/// Decodes a full file into coverage bytes + metadata, **as a texture** (the
/// historical default; tags/gradients/patterns read real luminance).
pub fn decode(path: &Path, bytes: &[u8]) -> Result<DecodedImage, FormatError> {
    decode_as(path, bytes, DecodeRole::Texture)
}

/// Decodes a file as a brush tip (mask semantics).
pub fn decode_for_tip(path: &Path, bytes: &[u8]) -> Result<DecodedImage, FormatError> {
    decode_as(path, bytes, DecodeRole::BrushTip)
}

/// Decodes a file as a texture/pattern (real luminance, no inversion).
pub fn decode_for_texture(path: &Path, bytes: &[u8]) -> Result<DecodedImage, FormatError> {
    decode_as(path, bytes, DecodeRole::Texture)
}

/// Decodes a file for the given role.
pub fn decode_as(path: &Path, bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
    let format = AssetFormat::from_extension(path).ok_or(FormatError::UnknownFormat)?;
    match format {
        AssetFormat::Gbr => decode_gimp_brush(bytes),
        // `.gih`: decode only the first frame after the two text header lines.
        AssetFormat::Gih => {
            let off = parse_gih_first_frame_offset(bytes)?;
            decode_gimp_brush(&bytes[off..])
        }
        AssetFormat::Pat => decode_gpat(bytes),
        AssetFormat::Png => decode_png(bytes, role),
        AssetFormat::Svg => decode_svg(bytes, role),
        AssetFormat::Jpeg => decode_jpeg(bytes, role),
    }
}

fn guard_pixels(n: u64) -> Result<(), FormatError> {
    if n == 0 || n > MAX_PIXELS {
        return Err(FormatError::BadDimensions);
    }
    Ok(())
}

/// Reads a big-endian `u32` at `off` (bounds-checked).
fn be_u32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
