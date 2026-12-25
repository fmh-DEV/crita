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
    let mut color = false;
    if bpp == 4 {
        // Many real `.gbr` RGBA brushes carry black ink (R=G=B=0) with the shape
        // in the alpha channel. If we multiplied luminance × alpha, a black stamp
        // would come out fully transparent. So: if the brush has *any* real
        // transparency (some A < 255), the mask lives in alpha and we use A as
        // coverage (preserving black ink with A > 0). If alpha is fully opaque,
        // the shape is encoded in luminance (grayscale-in-RGB tip).
        let has_alpha = px.chunks(4).any(|p| p[3] < 255);
        // Grayscale-in-RGB when opaque (R≈G≈B); a colour tip otherwise.
        color = px
            .chunks(4)
            .any(|p| p[3] > 0 && (p[0] != p[1] || p[1] != p[2]));
        for i in 0..n {
            let p = &px[i * 4..i * 4 + 4];
            let lum = ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
            let cov = if has_alpha {
                // Mask in alpha (black ink on transparent).
                p[3]
            } else if color {
                // Opaque colour tip: keep luminance (no inversion of colour).
                lum
            } else {
                // Opaque black-on-white grayscale: invert so black = ink.
                255 - lum
            };
            coverage.push(cov);
        }
    } else {
        coverage.extend_from_slice(&px[..n]);
    }
    let rgba = if bpp == 4 && color {
        Some(px[..n * 4].to_vec())
    } else {
        None
    };
    Ok(DecodedImage {
        width: h.width,
        height: h.height,
        coverage,
        is_color: color,
        rgba,
        spacing: Some(h.spacing),
    })
}

// ---- GIMP image hose (.gih) --------------------------------------------------

/// Locates the byte offset of the first `.gbr` frame in a `.gih`: the file
/// starts with two ASCII/UTF-8 lines (`\n`-terminated) — the brush name, then
/// `<ncells> <params…>` — followed by `ncells` concatenated `.gbr` blocks.
/// Returns the offset just past the second `\n` (start of the first frame).
/// Validates that both lines exist and `ncells >= 1`.
/// How a `.gih` image hose picks the cell for each dab (`sel0:<mode>` in the
/// header, or higher `rankN` for multi-dimensional hoses). Mirrors GIMP/Krita
/// `KisGihBrush` selection modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GihSelectMode {
    Incremental,
    Random,
    Angular,
    Pressure,
    TiltX,
    TiltY,
    Constant,
    /// A mode token we don't recognise (reported, not silently guessed).
    Unknown,
}

impl GihSelectMode {
    fn from_token(t: &str) -> GihSelectMode {
        match t.to_ascii_lowercase().as_str() {
            "incremental" => GihSelectMode::Incremental,
            "random" => GihSelectMode::Random,
            "angular" => GihSelectMode::Angular,
            "pressure" => GihSelectMode::Pressure,
            "tiltx" | "x" => GihSelectMode::TiltX,
            "tilty" | "y" => GihSelectMode::TiltY,
            "constant" => GihSelectMode::Constant,
            _ => GihSelectMode::Unknown,
        }
    }
}

/// One selection "rank" of a hose (`rank{n}:<count> <sel{n}:<mode>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GihRank {
    pub count: u32,
    pub mode: GihSelectMode,
}

/// Parsed `.gih` header (two ASCII lines) — the SINGLE source of truth, shared
/// by `decode_gih_all`, `gih_cell_count` and `parse_gih_first_frame_offset`.
pub struct GihHeader {
    pub ncells: u32,
    /// `dim:1..3`.
    pub dim: u32,
    pub ranks: Vec<GihRank>,
    /// Byte offset where the first `.gbr` frame begins (past the 2nd `\n`).
    pub data_offset: usize,
}

/// Parses the two `.gih` header lines: name, then
/// `<ncells> ncells:<n> dim:<d> rank0:<c> sel0:<mode> [rank1... sel1...] ...`.
pub fn parse_gih_header(b: &[u8]) -> Result<GihHeader, FormatError> {
    let l1_end = b
        .iter()
        .position(|&c| c == b'\n')
        .ok_or(FormatError::BadHeader("gih missing first header line"))?;
    let l2_start = l1_end + 1;
    let l2_rel_end = b[l2_start..]
        .iter()
        .position(|&c| c == b'\n')
        .ok_or(FormatError::BadHeader("gih missing second header line"))?;
    let l2_end = l2_start + l2_rel_end;
    let line = std::str::from_utf8(&b[l2_start..l2_end])
        .map_err(|_| FormatError::BadHeader("gih header not ASCII"))?;
    let mut toks = line.split_whitespace();
    let ncells: u32 = toks
        .next()
        .ok_or(FormatError::BadHeader("gih missing ncells"))?
        .trim_end_matches(',')
        .parse()
        .map_err(|_| FormatError::BadHeader("gih ncells not an integer"))?;
    if ncells == 0 {
        return Err(FormatError::BadHeader("gih ncells == 0"));
    }
    let mut dim = 1u32;
    let mut rank_counts: Vec<(usize, u32)> = Vec::new();
    let mut rank_modes: Vec<(usize, GihSelectMode)> = Vec::new();
    for tok in toks {
        // Tokens are `key:value` (e.g. `dim:2`, `rank0:3`, `sel0:random`).
        let Some((k, v)) = tok.split_once(':') else {
            continue;
        };
        let v = v.trim_end_matches(',');
        if k == "dim" {
            dim = v.parse().unwrap_or(1).clamp(1, 3);
        } else if let Some(idx) = k.strip_prefix("rank") {
            if let Ok(i) = idx.parse::<usize>() {
                rank_counts.push((i, v.parse().unwrap_or(1).max(1)));
            }
        } else if let Some(idx) = k.strip_prefix("sel") {
            if let Ok(i) = idx.parse::<usize>() {
                rank_modes.push((i, GihSelectMode::from_token(v)));
            }
        }
    }
    // Build one GihRank per declared rank index (default count 1, Constant).
    let mut ranks: Vec<GihRank> = Vec::new();
    if rank_counts.is_empty() {
        ranks.push(GihRank {
            count: ncells,
            mode: rank_modes
                .iter()
                .find(|(i, _)| *i == 0)
                .map(|(_, m)| *m)
                .unwrap_or(GihSelectMode::Incremental),
        });
    } else {
        rank_counts.sort_by_key(|(i, _)| *i);
        for (i, count) in rank_counts {
            let mode = rank_modes
                .iter()
                .find(|(mi, _)| *mi == i)
                .map(|(_, m)| *m)
                .unwrap_or(GihSelectMode::Incremental);
            ranks.push(GihRank { count, mode });
        }
    }
    Ok(GihHeader {
        ncells,
        dim,
        ranks,
        data_offset: l2_end + 1,
    })
}

/// All decoded frames of a `.gih` (one `DecodedImage` per cell).
pub struct DecodedGih {
    pub header: GihHeader,
    pub frames: Vec<DecodedImage>,
}

/// Decodes EVERY `.gbr` frame of a `.gih`.
pub fn decode_gih_all(b: &[u8]) -> Result<DecodedGih, FormatError> {
    let header = parse_gih_header(b)?;
    let mut frames = Vec::with_capacity(header.ncells as usize);
    let mut off = header.data_offset;
    for _ in 0..header.ncells {
        if off >= b.len() {
            return Err(FormatError::Truncated);
        }
        let f = decode_gimp_brush(&b[off..])?;
        // Advance past this frame: header_size(4) + width*height*bpp at the
        // frame's own header (checked to avoid overrun on a truncated hose).
        let fh = parse_gimp_brush_header(&b[off..])?;
        let frame_len =
            fh.data_offset as u64 + (fh.width as u64) * (fh.height as u64) * (fh.bpp as u64);
        off = off
            .checked_add(frame_len as usize)
            .filter(|o| *o <= b.len())
            .ok_or(FormatError::Truncated)?;
        frames.push(f);
    }
    Ok(DecodedGih { header, frames })
}

/// Number of image-hose cells declared by a `.gih` header (`<ncells>` on line 2).
pub fn gih_cell_count(b: &[u8]) -> Option<usize> {
    parse_gih_header(b).ok().map(|h| h.ncells as usize)
}

fn parse_gih_first_frame_offset(b: &[u8]) -> Result<usize, FormatError> {
    Ok(parse_gih_header(b)?.data_offset)
}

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
fn decode_jpeg(bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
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
fn decode_svg(bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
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
                // Pattern (texture): keep real luminance; with transparency,
                // composite over white (paper) instead of darkening.
                let p = &px[i * 4..i * 4 + 4];
                let lum = (u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3;
                let a = u16::from(p[3]);
                if a == 255 {
                    lum as u8
                } else {
                    ((lum * a + 255 * (255 - a)) / 255) as u8
                }
            }
        };
        coverage.push(v);
    }
    Ok(DecodedImage {
        width: h.width,
        height: h.height,
        coverage,
        is_color: bpp >= 3,
        rgba: None,
        spacing: None,
    })
}

// ---- PNG ---------------------------------------------------------------------

fn decode_png(bytes: &[u8], role: DecodeRole) -> Result<DecodedImage, FormatError> {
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
        assert!(img.rgba.is_none(), "monochrome .gbr has no RGBA");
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
        assert!(img.rgba.is_some(), "colour .gbr must carry straight RGBA");
    }

    #[test]
    fn gbr_v2_bpp4_opaque_inverts_black_on_white() {
        // Fully opaque RGBA grayscale (alpha all 255, black-on-white brush):
        // ink is black → coverage 255; light gray is background → 165.
        let mut px = Vec::new();
        px.extend_from_slice(&[0, 0, 0, 255]); // black ink → 255
        px.extend_from_slice(&[90, 90, 90, 255]); // gray → 255-90 = 165
        let bytes = gbr_bytes(2, 1, 4, 0, &px);
        let img = decode(Path::new("x.gbr"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![255, 165]);
        assert!(!img.is_color);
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
        assert_eq!(img.coverage[0], 20); // lum 20, a 255 → 20
        assert_eq!(img.coverage[1], 255); // a 0 → composto sobre branco (paper)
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

    // ---- PNG decode role tests (item 1) ----------------------------------

    fn png_rgba(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().unwrap();
            wr.write_image_data(data).unwrap();
        }
        out
    }
    fn png_rgb(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().unwrap();
            wr.write_image_data(data).unwrap();
        }
        out
    }

    #[test]
    fn tip_rgba_black_ink_on_transparent_uses_alpha() {
        // 2×1: black ink with A=200 and fully transparent.
        let px = [0, 0, 0, 200, 0, 0, 0, 0];
        let bytes = png_rgba(2, 1, &px);
        let img = decode_for_tip(Path::new("t.png"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![200, 0], "coverage = alpha (não 0)");
    }

    #[test]
    fn tip_opaque_black_on_white_inverts() {
        // 3×1 grayscale-in-RGBA: black centre, white sides (opaque).
        let px = [255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255];
        let bytes = png_rgba(3, 1, &px);
        let img = decode_for_tip(Path::new("t.png"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![0, 255, 0], "preto=255, branco=0");
        assert!(!img.is_color);
    }

    #[test]
    fn texture_png_keeps_luminance_no_inversion() {
        // White / mid-gray / black grayscale texture.
        let bytes = png_rgb(3, 1, &[255, 255, 255, 128, 128, 128, 0, 0, 0]);
        let img = decode_for_texture(Path::new("p.png"), &bytes).unwrap();
        assert_eq!(img.coverage, vec![255, 128, 0], "luminância preservada");
    }

    #[test]
    fn indexed_and_16bit_png_decode() {
        // Indexed (palette): 2×1 all palette colour 0 = (200,50,50) → lum ~100.
        let mut idx = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut idx), 2, 1);
            enc.set_color(png::ColorType::Indexed);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_palette(vec![200, 50, 50]);
            let mut wr = enc.write_header().unwrap();
            wr.write_image_data(&[0u8, 0]).unwrap();
        }
        let img = decode_for_texture(Path::new("i.png"), &idx).unwrap();
        assert_eq!(img.coverage.len(), 2);
        assert!(
            img.coverage[0] > 90 && img.coverage[0] < 110,
            "lum {}",
            img.coverage[0]
        );
        // 16-bit grayscale: 0xFFFF → 255 after STRIP_16.
        let mut deep = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut deep), 1, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut wr = enc.write_header().unwrap();
            wr.write_image_data(&[0xFF, 0xFF]).unwrap();
        }
        let img2 = decode_for_texture(Path::new("d.png"), &deep).unwrap();
        assert_eq!(img2.coverage, vec![255]);
    }

    #[test]
    fn truncated_png_is_error_not_panic() {
        let bytes = png_rgb(4, 4, &[0u8; 48]);
        let truncated = &bytes[..bytes.len() - 10];
        assert!(decode_for_tip(Path::new("t.png"), truncated).is_err());
    }

    #[test]
    fn gih_cell_count_and_frame0_decode() {
        // Two 4x3 BPP=1 frames: frame 0 fully black ink (0), frame 1 white (255).
        let f0 = gbr_bytes(4, 3, 1, 10, &[0u8; 12]);
        let f1 = gbr_bytes(4, 3, 1, 10, &[255u8; 12]);
        let gih = gih_bytes("two cell hose", &[f0.clone(), f1]);
        assert_eq!(gih_cell_count(&gih), Some(2), "declares 2 cells");
        // Decoding uses only cell 0 → coverage must be the first frame (all 0),
        // NOT a frame-1 all-white (255) or a bogus opaque square.
        let img = decode_for_tip(Path::new("h.gih"), &gih).unwrap();
        assert_eq!((img.width, img.height), (4, 3));
        assert!(img.coverage.iter().all(|&c| c == 0), "frame 0 preserved");
        // A single-cell hose is reported as 1 (not flagged multi-frame).
        let one = gih_bytes("one", &[f0]);
        assert_eq!(gih_cell_count(&one), Some(1));
    }
}

#[cfg(test)]
mod gih_multi_tests {
    use super::tests::*;
    use super::*;

    #[test]
    fn parse_gih_header_multi_dim_ranks_modes() {
        // dim:2 with two ranks; sel0:random, sel1:pressure.
        let f = gbr_bytes(4, 4, 1, 10, &[0u8; 16]);
        let mut gih =
            b"hose\n4 ncells:4 dim:2 rank0:2 sel0:random rank1:2 sel1:pressure\n".to_vec();
        for _ in 0..4 {
            gih.extend_from_slice(&f);
        }
        let h = parse_gih_header(&gih).unwrap();
        assert_eq!(h.ncells, 4);
        assert_eq!(h.dim, 2);
        assert_eq!(h.ranks.len(), 2);
        assert_eq!(h.ranks[0].count, 2);
        assert_eq!(h.ranks[0].mode, GihSelectMode::Random);
        assert_eq!(h.ranks[1].count, 2);
        assert_eq!(h.ranks[1].mode, GihSelectMode::Pressure);
    }

    #[test]
    fn parse_gih_header_unknown_mode() {
        let f = gbr_bytes(4, 4, 1, 10, &[0u8; 16]);
        let mut gih = b"h\n2 ncells:2 dim:1 rank0:2 sel0:weirdmode\n".to_vec();
        gih.extend_from_slice(&f);
        gih.extend_from_slice(&f);
        let h = parse_gih_header(&gih).unwrap();
        assert_eq!(h.ranks[0].mode, GihSelectMode::Unknown);
    }

    #[test]
    fn decode_gih_all_distinct_frames() {
        // 3 frames with distinct coverage so we can prove they're all decoded.
        let f0 = gbr_bytes(4, 3, 1, 10, &[0u8; 12]);
        let f1 = gbr_bytes(4, 3, 1, 10, &[128u8; 12]);
        let f2 = gbr_bytes(4, 3, 1, 10, &[255u8; 12]);
        let mut gih = b"h\n3 ncells:3 dim:1 rank0:3 sel0:incremental\n".to_vec();
        for f in [&f0, &f1, &f2] {
            gih.extend_from_slice(f);
        }
        let all = decode_gih_all(&gih).unwrap();
        assert_eq!(all.frames.len(), 3);
        assert!(all.frames[0].coverage.iter().all(|&c| c == 0));
        assert!(all.frames[1].coverage.iter().all(|&c| c == 128));
        assert!(all.frames[2].coverage.iter().all(|&c| c == 255));
    }

    #[test]
    fn decode_gih_all_variable_frame_dims_does_not_panic() {
        // Real G_Sparks.gih has one frame with a different size — must not panic.
        let f0 = gbr_bytes(4, 4, 1, 10, &[10u8; 16]);
        let f1 = gbr_bytes(3, 4, 1, 10, &[20u8; 12]); // 3x4 vs 4x4
        let mut gih = b"h\n2 ncells:2 dim:1 rank0:2 sel0:random\n".to_vec();
        gih.extend_from_slice(&f0);
        gih.extend_from_slice(&f1);
        let all = decode_gih_all(&gih).unwrap();
        assert_eq!(all.frames.len(), 2);
        assert_eq!((all.frames[0].width, all.frames[0].height), (4, 4));
        assert_eq!((all.frames[1].width, all.frames[1].height), (3, 4));
    }
}

#[cfg(test)]
mod svg_tests {
    use super::*;
    use std::path::Path;

    // A filled black triangle on a transparent (no background rect) canvas.
    const TRANSPARENT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30" viewBox="0 0 40 30">
        <path d="M20 2 L38 28 L2 28 Z" fill="#000000"/></svg>"##;

    // A black shape on an opaque white background (no transparency).
    const OPAQUE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20">
        <rect width="20" height="20" fill="#ffffff"/>
        <rect x="5" y="5" width="10" height="10" fill="#000000"/></svg>"##;

    #[test]
    fn svg_dimensions_from_width_height_and_viewbox() {
        assert_eq!(
            svg_dimensions(TRANSPARENT_SVG.as_bytes()).unwrap(),
            (40, 30)
        );
        // Only a viewBox (no width/height) is accepted by usvg too.
        let vb_only = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 24"><rect width="32" height="24" fill="#000"/></svg>"##;
        assert_eq!(svg_dimensions(vb_only.as_bytes()).unwrap(), (32, 24));
    }

    #[test]
    fn svg_transparent_preserves_alpha_as_coverage() {
        let img = decode_for_tip(Path::new("t.svg"), TRANSPARENT_SVG.as_bytes()).unwrap();
        assert_eq!((img.width, img.height), (40, 30));
        let min = *img.coverage.iter().min().unwrap();
        let max = *img.coverage.iter().max().unwrap();
        assert_eq!(min, 0, "outside the triangle is transparent (0)");
        assert!(max > 200, "inside the triangle is ink ({max})");
        // Not treated as a colour tip.
        assert!(!img.is_color);
    }

    #[test]
    fn svg_opaque_black_on_white_inverts_for_tip_and_texture_keeps_luma() {
        let tip = decode_for_tip(Path::new("o.svg"), OPAQUE_SVG.as_bytes()).unwrap();
        // Centre (in the black square) is ink (255 after inversion); the white
        // border is 0.
        let c = tip.coverage[(10 * 20 + 10) as usize];
        let corner = tip.coverage[0];
        assert!(c > 200, "black square inverts to ink ({c})");
        assert!(corner < 40, "white background inverts to ~0 ({corner})");
        // Texture role keeps luminance (black square stays dark).
        let tex = decode_for_texture(Path::new("o.svg"), OPAQUE_SVG.as_bytes()).unwrap();
        assert!(
            tex.coverage[(10 * 20 + 10) as usize] < 40,
            "texture keeps black dark"
        );
        assert!(tex.coverage[0] > 200, "texture keeps white bright");
    }

    #[test]
    fn svg_invalid_returns_clean_error() {
        assert!(decode_for_tip(Path::new("bad.svg"), b"<svg><not closed").is_err());
        assert!(svg_dimensions(b"not an svg").is_err());
    }

    #[test]
    fn svg_extension_maps_to_format_and_dimensions() {
        assert_eq!(
            AssetFormat::from_extension(Path::new("a.svg")),
            Some(AssetFormat::Svg)
        );
        let (w, h, sp) = read_dimensions(Path::new("a.svg"), TRANSPARENT_SVG.as_bytes()).unwrap();
        assert_eq!((w, h), (40, 30));
        assert!((sp - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod jpeg_tests {
    use super::*;
    use std::path::Path;

    // A minimal valid 8x8 grey JPEG (all 128) generated with libjpeg.
    const JPEG8X8: &[u8] = &[
        255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0, 67,
        0, 8, 6, 6, 7, 6, 5, 8, 7, 7, 7, 9, 9, 8, 10, 12, 20, 13, 12, 11, 11, 12, 25, 18, 19, 15,
        20, 29, 26, 31, 30, 29, 26, 28, 28, 32, 36, 46, 39, 32, 34, 44, 35, 28, 28, 40, 55, 41, 44,
        48, 49, 52, 52, 52, 31, 39, 57, 61, 56, 50, 60, 46, 51, 52, 50, 255, 192, 0, 11, 8, 0, 8,
        0, 8, 1, 1, 17, 0, 255, 196, 0, 31, 0, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 255, 196, 0, 181, 16, 0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4,
        4, 0, 0, 1, 125, 1, 2, 3, 0, 4, 17, 5, 18, 33, 49, 65, 6, 19, 81, 97, 7, 34, 113, 20, 50,
        129, 145, 161, 8, 35, 66, 177, 193, 21, 82, 209, 240, 36, 51, 98, 114, 130, 9, 10, 22, 23,
        24, 25, 26, 37, 38, 39, 40, 41, 42, 52, 53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73,
        74, 83, 84, 85, 86, 87, 88, 89, 90, 99, 100, 101, 102, 103, 104, 105, 106, 115, 116, 117,
        118, 119, 120, 121, 122, 131, 132, 133, 134, 135, 136, 137, 138, 146, 147, 148, 149, 150,
        151, 152, 153, 154, 162, 163, 164, 165, 166, 167, 168, 169, 170, 178, 179, 180, 181, 182,
        183, 184, 185, 186, 194, 195, 196, 197, 198, 199, 200, 201, 202, 210, 211, 212, 213, 214,
        215, 216, 217, 218, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 241, 242, 243, 244,
        245, 246, 247, 248, 249, 250, 255, 218, 0, 8, 1, 1, 0, 0, 63, 0, 43, 255, 217,
    ];

    #[test]
    fn jpeg_dimensions_and_decode() {
        assert_eq!(jpeg_dimensions(JPEG8X8).unwrap(), (8, 8));
        // Texture role keeps luminance (~128).
        let tex = decode_for_texture(Path::new("t.jpg"), JPEG8X8).unwrap();
        assert_eq!((tex.width, tex.height), (8, 8));
        let mean = tex.coverage.iter().map(|&c| c as f64).sum::<f64>() / tex.coverage.len() as f64;
        assert!((mean - 128.0).abs() < 12.0, "grey ~128 (got {mean})");
        // Tip role inverts (black-on-white => ink).
        let tip = decode_for_tip(Path::new("t.jpg"), JPEG8X8).unwrap();
        let tmean = tip.coverage.iter().map(|&c| c as f64).sum::<f64>() / tip.coverage.len() as f64;
        assert!(
            (tmean - 127.0).abs() < 12.0,
            "tip inverts grey to ~127 ({tmean})"
        );
        // Extension mapping + dimensions via read_dimensions.
        assert_eq!(
            AssetFormat::from_extension(Path::new("a.jpg")),
            Some(AssetFormat::Jpeg)
        );
        assert_eq!(read_dimensions(Path::new("a.jpeg"), JPEG8X8).unwrap().0, 8);
    }

    #[test]
    fn decode_jpeg_rejects_oversized_dimensions_before_allocating() {
        // SOF0 declares 20000x20000 (400M px > MAX_PIXELS) -> Err from
        // guard_pixels BEFORE decode() is called (no huge allocation).
        const HUGE: &[u8] = &[
            255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0,
            67, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 255, 192, 0, 17, 8, 78, 32, 78, 32, 3, 1, 17, 0, 2, 17, 0, 3,
            17, 0, 255, 196, 0, 19, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 218, 0,
            12, 3, 1, 0, 2, 17, 3, 17, 0, 63, 0, 255, 217,
        ];
        assert!(
            decode_for_texture(Path::new("huge.jpg"), HUGE).is_err(),
            "oversized JPEG must be rejected"
        );
        assert!(jpeg_dimensions(HUGE).is_err(), "dimensions guard too");
    }
    #[test]
    fn invalid_jpeg_returns_clean_error() {
        assert!(jpeg_dimensions(b"not a jpeg").is_err());
        assert!(decode_for_texture(Path::new("bad.jpg"), b"\xff\xd8garbage").is_err());
    }
}
