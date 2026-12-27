//! GIMP formats: `.gbr` brush, `.gih` image hose, `.pat` pattern.

use super::{be_u32, guard_pixels, DecodedImage, FormatError};

// ---- GIMP brush (.gbr) -------------------------------------------------------

pub(super) struct GimpBrushHeader {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bpp: u32,
    /// Suggested spacing as a fraction (header `spacing` / 100), clamped sane.
    pub(super) spacing: f32,
    /// Byte offset where the first frame's pixel data begins.
    pub(super) data_offset: usize,
}

/// Parses a GIMP brush header (`.gbr`). Big-endian `u32` fields per the real
/// format: `header_size, version, width, height, bpp` at offsets `0..20`, then
/// (v≥2) `"GIMP"` magic at `20..24`, `spacing` at `24..28`, and a
/// `NUL`-terminated name from `28` to `header_size`.
pub(super) fn parse_gimp_brush_header(b: &[u8]) -> Result<GimpBrushHeader, FormatError> {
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

/// `true` when the RGBA tip's RGB channels carry real *luminance* detail among
/// the substantially opaque (`a >= 128`) texels: the max–min luma spread exceeds
/// one 8-bit step. Such a tip is a grayscale-in-RGB brush whose shape is in alpha
/// but whose *lightness* (bristle grooves, impasto texture) lives in RGB — Krita
/// keeps both (a MASK tip for coverage, an IMAGE tip for LightnessMap/GradientMap).
/// A constant black/white RGB with only the alpha varying is a pure mask.
/// Fringe texels with tiny alpha (`a < 128`) are ignored because their unassociated
/// RGB often carries residual/background colour noise.
fn has_lightness_detail(px: &[u8]) -> bool {
    let mut min_luma: Option<u8> = None;
    let mut max_luma: u8 = 0;
    for p in px.as_chunks::<4>().0 {
        if p[3] < 128 {
            continue;
        }
        let lum = ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
        match min_luma {
            Some(min) if lum < min => min_luma = Some(lum),
            None => min_luma = Some(lum),
            _ => {}
        }
        if lum > max_luma {
            max_luma = lum;
        }
    }
    match min_luma {
        Some(min) => max_luma - min > 1,
        None => false,
    }
}

pub(super) fn decode_gimp_brush(b: &[u8]) -> Result<DecodedImage, FormatError> {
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
        // Colour tip (R≠G≠B somewhere), OR a grayscale-in-RGB tip whose
        // *luminance* carries real detail independent of the alpha channel
        // (e.g. the memileo impasto `.gih`: R=G=B, but luma 0.29..1.0 inside
        // the opaque pixels). A pure mask that is a constant black/white RGB
        // with the shape only in alpha stays `color == false` (AlphaMask).
        // With an alpha channel the RGB is independent detail (Krita keeps it
        // for LightnessMap/GradientMap); without one the RGB *is* the shape,
        // so it stays a grayscale mask (inverted below) as before.
        color = px
            .chunks(4)
            .any(|p| p[3] > 0 && (p[0] != p[1] || p[1] != p[2]))
            || (has_alpha && has_lightness_detail(px));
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

pub(super) fn parse_gih_first_frame_offset(b: &[u8]) -> Result<usize, FormatError> {
    Ok(parse_gih_header(b)?.data_offset)
}

// ---- GIMP pattern (.pat) -----------------------------------------------------

pub(super) struct GpatHeader {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bpp: u32,
    pub(super) data_offset: usize,
}

/// Parses a GIMP pattern header (`.pat`). Big-endian `u32` fields:
/// `header_size, version, width, height, bpp` at `0..20`, then `"GPAT"` magic at
/// `20..24` and a `NUL`-terminated name from `24` to `header_size`.
pub(super) fn parse_gpat_header(b: &[u8]) -> Result<GpatHeader, FormatError> {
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

pub(super) fn decode_gpat(b: &[u8]) -> Result<DecodedImage, FormatError> {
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
