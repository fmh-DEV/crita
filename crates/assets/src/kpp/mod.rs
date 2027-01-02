//! Krita `.kpp` preset reader → `crita_brush_engine::PixelBrushParams`.
//!
//! A `.kpp` is a PNG whose text chunk (`tEXt`/`zTXt`/`iTXt`) with keyword
//! `"preset"` carries the brush XML (Krita `KisPaintOpPreset`). This module:
//!
//! * during a scan, reads only the PNG header + text chunk presence (no XML
//!   parse) via [`read_kpp_header`];
//! * when applying a preset, extracts the XML and maps the Pixel-Brush fields to
//!   [`PixelBrushParams`], resolving referenced `.gbr`/`.gih`/`.png` tips and
//!   `.pat`/`.png` textures **by name** through a [`Catalog`];
//! * returns a [`KppImportReport`] listing mapped fields and exactly what has no
//!   equivalent in the pixel-engine, for side-by-side comparison with Krita.
//!
//! Everything here is pure CPU + parsing (no GUI), so it is headless-testable.

use std::path::Path;

use crita_brush_engine::{
    BrushApplication, BrushTip, BrushType, ColorMixMode, CubicCurve, CurveOption, CutoffPolicy,
    MaskType, MaskingCompositeOp, PaintingMode, PixelBrushParams, SensorId, Stabilization,
    TexturingMode, TipShape,
};

use crate::Catalog;

// Cohesive private submodules (mechanical split; items re-imported below).
mod audit;
mod brush_def;
mod colorsmudge_section;
mod dynamics_section;
mod embedded;
mod masked_section;
mod options;
mod resolve;
mod sensors;
mod texture_section;
use audit::*;
use brush_def::*;
use options::*;
use resolve::*;
use sensors::*;

/// Immutable preset view passed to the section helpers: the flattened
/// `<param>` key/value list and the parsed XML document. Methods mirror the
/// former local closures of `map_preset_xml` (same `mark_consumed` side effect).
pub(super) struct PresetParams<'a, 'input> {
    pub(super) params: &'a [(String, String)],
    pub(super) doc: &'a roxmltree::Document<'input>,
}

impl<'a, 'input> PresetParams<'a, 'input> {
    /// Last value for `name` (later duplicates win); marks it consumed on hit.
    pub(super) fn get(&self, name: &str) -> Option<&str> {
        let hit = self
            .params
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str());
        if hit.is_some() {
            mark_consumed(name);
        }
        hit
    }

    pub(super) fn f32(&self, name: &str) -> Option<f32> {
        self.get(name).and_then(|t| t.parse().ok())
    }

    pub(super) fn bool(&self, name: &str) -> Option<bool> {
        self.get(name)
            .map(|t| t.eq_ignore_ascii_case("true") || t == "1")
    }

    /// Legacy fallbacks (invented tags), still honoured.
    pub(super) fn text_of(&self, tag: &str) -> Option<String> {
        self.doc
            .descendants()
            .find(|n| n.tag_name().name() == tag)
            .and_then(|n| n.text())
            .map(|s| s.trim().to_owned())
    }

    pub(super) fn f32_of(&self, tag: &str) -> Option<f32> {
        self.text_of(tag).and_then(|t| t.parse().ok())
    }

    pub(super) fn bool_of(&self, tag: &str) -> Option<bool> {
        self.text_of(tag)
            .map(|t| t.eq_ignore_ascii_case("true") || t == "1")
    }

    /// Normalise a 0..255 or 0..1 opacity/flow to 0..1.
    pub(super) fn norm01(v: f32) -> f32 {
        let x = if v > 1.0 { v / 255.0 } else { v };
        x.clamp(0.0, 1.0)
    }
}

/// The Pixel-Brush paintop ids Krita uses.
const PAINTBRUSH_IDS: &[&str] = &["paintbrush", "KisBrushOp", "defaultbrush"];

/// The Color Smudge paintop ids Krita uses.
const COLORSMUDGE_IDS: &[&str] = &["colorsmudge", "ColorSmudgeOp"];

/// What a `.kpp` exposes from its PNG header (no XML parse) — enough for a scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KppHeader {
    pub width: u32,
    pub height: u32,
    /// Whether a `"preset"` text chunk is present (so a load will find XML).
    pub has_preset_chunk: bool,
    /// The Krita `paintopid` (`<Preset paintopid="...">`), read from the header's
    /// text chunk without a full XML parse. `None` when absent.
    pub paintop_id: Option<String>,
}

/// Why a `.kpp` could not be read/mapped. Never panics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KppError {
    Io(String),
    /// Not a readable PNG / no `"preset"` text chunk.
    NoPreset(String),
    /// The preset XML was malformed.
    BadXml(String),
}

impl std::fmt::Display for KppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KppError::Io(e) => write!(f, "io error: {e}"),
            KppError::NoPreset(e) => write!(f, "no preset chunk: {e}"),
            KppError::BadXml(e) => write!(f, "bad preset xml: {e}"),
        }
    }
}

impl std::error::Error for KppError {}

/// A side-by-side mapping report (what mapped, what didn't).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KppImportReport {
    pub preset_name: String,
    pub paintop_id: String,
    /// Human-readable fields that mapped into `PixelBrushParams`.
    pub mapped_fields: Vec<String>,
    /// Fields present in the preset with no equivalent in the pixel-engine.
    pub unsupported_fields: Vec<String>,
    /// Warnings (a resolved-by-name asset that was missing, etc.).
    pub warnings: Vec<String>,
    /// Keys that are known but intentionally not mapped (handled elsewhere,
    /// owned by another paint op, informational, or reported via
    /// `unsupported_fields`). Used by the unmapped-key audit so they don't show
    /// up as "silently ignored".
    pub recognized_keys: Vec<String>,
    /// `<param>` keys present in the XML that were neither consumed during the
    /// import nor listed as recognized — i.e. keys the importer silently
    /// ignored (typos, new Krita keys, bugs). Always populated.
    pub unmapped_keys: Vec<String>,
}

/// The full preset XML plus a display name, extracted from a `.kpp`'s PNG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KppPreset {
    pub xml: String,
    pub name: String,
}

/// Reads only the PNG header + whether a `"preset"` text chunk exists.
pub fn read_kpp_header(_path: &Path, bytes: &[u8]) -> Result<KppHeader, KppError> {
    let reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .map_err(|e| KppError::NoPreset(e.to_string()))?;
    let info = reader.info();
    let preset = find_preset_text(info);
    let has = preset.is_some();
    let paintop_id = preset.as_deref().and_then(paintop_id_from_preset_text);
    Ok(KppHeader {
        width: info.width,
        height: info.height,
        has_preset_chunk: has,
        paintop_id,
    })
}

/// Extracts the `paintopid="..."` attribute from the `<Preset ...>` tag of a
/// preset text chunk, without parsing the whole XML. Returns `None` if the tag
/// or attribute is absent.
fn preset_root_attr(text: &str, attr: &str) -> Option<String> {
    // Find a real `<Preset` opening tag (not `<PresetInfo` etc.) and scan its
    // key=value attributes by token so `name` never matches another key.
    let mut from = 0usize;
    let start = loop {
        let rel = text.get(from..)?.find("<Preset")?;
        let abs = from + rel;
        let after = abs + "<Preset".len();
        let ok = text
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
        if ok {
            break abs;
        }
        from = after;
    };
    let tag = &text[start + "<Preset".len()..];
    let tag_end = tag.find('>')?;
    let mut rest = tag[..tag_end].trim_start();
    while !rest.is_empty() {
        let key_end = rest.find(|c: char| c.is_whitespace() || c == '=')?;
        let key = &rest[..key_end];
        rest = rest[key_end..].trim_start();
        let after_eq = rest.strip_prefix('=')?.trim_start();
        let quote = after_eq.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let body = &after_eq[1..];
        let end = body.find(quote)?;
        if key == attr {
            let val = body[..end].trim();
            // Entities (`&amp;`, `&quot;`) need the XML parser to decode them.
            if val.contains('&') {
                return None;
            }
            return if val.is_empty() {
                None
            } else {
                Some(val.to_owned())
            };
        }
        rest = body[end + quote.len_utf8()..].trim_start();
    }
    None
}

fn paintop_id_from_preset_text(text: &str) -> Option<String> {
    preset_root_attr(text, "paintopid")
}

/// Reads the `.kpp` from disk and extracts its preset XML + name.
fn sanitize_xml_1_0(raw: &str) -> std::borrow::Cow<'_, str> {
    // In a valid Rust `&str`, the only characters illegal in XML 1.0 are ASCII
    // controls (<0x20 except tab/LF/CR) and U+FFFE/U+FFFF. Scanning bytes avoids
    // decoding millions of chars when the XML is clean.
    let has_ascii_ctrl = raw
        .as_bytes()
        .iter()
        .any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'));
    if !has_ascii_ctrl && !raw.contains('\u{FFFE}') && !raw.contains('\u{FFFF}') {
        return std::borrow::Cow::Borrowed(raw);
    }
    let legal = |c: char| -> bool {
        let u = c as u32;
        matches!(u, 0x9 | 0xA | 0xD)
            || (0x20..=0xD7FF).contains(&u)
            || (0xE000..=0xFFFD).contains(&u)
            || (0x10000..=0x10FFFF).contains(&u)
    };
    // Copy spans between illegal characters in bulk rather than pushing
    // tens of millions of characters one by one.
    let mut out = String::with_capacity(raw.len());
    let mut last = 0usize;
    for (idx, c) in raw.char_indices() {
        if !legal(c) {
            out.push_str(&raw[last..idx]);
            last = idx + c.len_utf8();
        }
    }
    out.push_str(&raw[last..]);
    std::borrow::Cow::Owned(out)
}

pub fn read_kpp(path: &Path) -> Result<KppPreset, KppError> {
    let bytes = std::fs::read(path).map_err(|e| KppError::Io(e.to_string()))?;
    read_kpp_bytes(&bytes)
}

/// Extracts the preset XML from `.kpp` bytes (a PNG carrying a `"preset"` chunk).
pub fn read_kpp_bytes(bytes: &[u8]) -> Result<KppPreset, KppError> {
    // `png::Decoder::read_info()` stops at the first IDAT, so post-IDAT text
    // chunks require reading past IDAT; calling `next_frame()` to do that also
    // inflates and allocates the preview image. Strip original IDAT (and other
    // non-text chunks) so `read_info()` parses all text chunks up to our dummy
    // 0-length IDAT header without touching a single pixel byte.
    let stripped = strip_png_to_preset_chunks(bytes)
        .ok_or_else(|| KppError::NoPreset("invalid or truncated PNG".to_owned()))?;
    let reader = png::Decoder::new(std::io::Cursor::new(&stripped))
        .read_info()
        .map_err(|e| KppError::NoPreset(e.to_string()))?;
    let raw_xml = find_preset_text(reader.info())
        .ok_or_else(|| KppError::NoPreset("no 'preset' text chunk".to_owned()))?;
    // Krita writes Texture/Pattern/PatternMD5 as a raw 16-byte binary MD5 inside
    // CDATA; bytes like 0x1b/0x1d are illegal in XML 1.0 and make strict parsers
    // (roxmltree) reject an otherwise valid preset. PatternMD5Sum carries the
    // clean hex hash and base64 strings never contain control chars, so
    // stripping XML-illegal characters is lossless for every field we read.
    let xml = sanitize_xml_1_0(&raw_xml).into_owned();
    let name = preset_name_from_xml(&xml).unwrap_or_default();
    Ok(KppPreset { xml, name })
}

/// Copies PNG signature + `IHDR` + all `tEXt`/`zTXt`/`iTXt` chunks (verbatim
/// length/type/payload/CRC bytes) and closes with an empty `IDAT` + `IEND`,
/// skipping every original `IDAT` and non-text chunk. `png::Decoder::read_info()`
/// stops as soon as it sees an `IDAT` header and errors on `IEND` without one, so
/// the trailing 0-length `IDAT` satisfies it while never decompressing pixels.
fn strip_png_to_preset_chunks(bytes: &[u8]) -> Option<Vec<u8>> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const EMPTY_IDAT: &[u8; 12] = &[0, 0, 0, 0, b'I', b'D', b'A', b'T', 0x35, 0xAF, 0x06, 0x1E];
    const STD_IEND: &[u8; 12] = &[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82];
    if bytes.get(..8)? != SIG {
        return None;
    }
    let mut out = Vec::new();
    out.extend_from_slice(SIG);
    let mut iend_chunk: Option<&[u8]> = None;
    let mut pos = 8usize;
    let mut saw_ihdr = false;
    while pos < bytes.len() {
        let len_end = pos.checked_add(4)?;
        let type_end = len_end.checked_add(4)?;
        let data_end = type_end.checked_add(
            usize::try_from(u32::from_be_bytes(
                bytes.get(pos..len_end)?.try_into().ok()?,
            ))
            .ok()?,
        )?;
        let chunk_end = data_end.checked_add(4)?;
        let kind = bytes.get(len_end..type_end)?;
        let chunk = bytes.get(pos..chunk_end)?;
        match kind {
            b"IHDR" => {
                saw_ihdr = true;
                out.extend_from_slice(chunk);
            }
            b"tEXt" | b"zTXt" | b"iTXt" => out.extend_from_slice(chunk),
            b"IEND" => iend_chunk = Some(chunk),
            _ => {}
        }
        pos = chunk_end;
        if iend_chunk.is_some() {
            break;
        }
    }
    if !saw_ihdr {
        return None;
    }
    out.extend_from_slice(EMPTY_IDAT);
    out.extend_from_slice(iend_chunk.unwrap_or(STD_IEND));
    Some(out)
}

/// Renders a colour RGBA thumbnail from a `.kpp`'s embedded PNG image (the
/// preview stored in the file itself), down-sampled to `side` square. Unlike a
/// brush-tip mask thumbnail this keeps the preset's colours, so the Asset
/// Manager card shows the preset preview, not a grayscale silhouette.
pub fn thumbnail_from_kpp_bytes(bytes: &[u8], side: u32) -> Option<crate::Thumbnail> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Expand paletted/sub-8-bit to 8-bit RGB/RGBA/Grayscale, and strip 16-bit to
    // 8-bit, so the pixel slicing below is uniform (Krita presets may be Indexed
    // or 16-bit).
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 {
        return None;
    }
    // After EXPAND/STRIP_16 the output must be 8-bit (guard against truncated or
    // unusual inputs that bypass the transform).
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    // Bounds guard: never slice past the decoded frame.
    if buf.len() < (w as usize) * (h as usize) * channels {
        return None;
    }
    let side = side.max(1);
    let mut rgba = vec![0u8; (side * side * 4) as usize];
    // Fit the source into the centred square, preserving aspect (box filter on
    // the source region under each thumbnail texel).
    let scale = side as f32 / w.max(h) as f32;
    let dw = ((w as f32 * scale).round() as u32).max(1);
    let dh = ((h as f32 * scale).round() as u32).max(1);
    let ox = (side - dw) / 2;
    let oy = (side - dh) / 2;
    let px_rgba = |idx: usize| -> [u8; 4] {
        let p = &buf[idx * channels..idx * channels + channels];
        match channels {
            1 => [p[0], p[0], p[0], 255],
            2 => [p[0], p[0], p[0], p[1]],
            3 => [p[0], p[1], p[2], 255],
            _ => [p[0], p[1], p[2], p[3]],
        }
    };
    for ty in 0..dh {
        for tx in 0..dw {
            let sx0 = (tx as f32 / dw as f32 * w as f32) as u32;
            let sx1 = (((tx + 1) as f32 / dw as f32 * w as f32).ceil() as u32).min(w);
            let sy0 = (ty as f32 / dh as f32 * h as f32) as u32;
            let sy1 = (((ty + 1) as f32 / dh as f32 * h as f32).ceil() as u32).min(h);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in sy0..sy1.max(sy0 + 1).min(h) {
                for sx in sx0..sx1.max(sx0 + 1).min(w) {
                    let c = px_rgba((sy * w + sx) as usize);
                    for k in 0..4 {
                        acc[k] += u32::from(c[k]);
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            let px = ((oy + ty) * side + (ox + tx)) as usize * 4;
            for k in 0..4 {
                rgba[px + k] = (acc[k] / n) as u8;
            }
        }
    }
    Some(crate::Thumbnail { side, rgba })
}

/// Finds the text of the `"preset"` chunk across tEXt/zTXt/iTXt.
fn find_preset_text(info: &png::Info<'_>) -> Option<String> {
    for t in &info.uncompressed_latin1_text {
        if t.keyword.eq_ignore_ascii_case("preset") {
            return Some(t.text.clone());
        }
    }
    for z in &info.compressed_latin1_text {
        if z.keyword.eq_ignore_ascii_case("preset") {
            if let Ok(s) = z.get_text() {
                return Some(s);
            }
        }
    }
    for i in &info.utf8_text {
        if i.keyword.eq_ignore_ascii_case("preset") {
            if let Ok(s) = i.get_text() {
                return Some(s);
            }
        }
    }
    None
}

/// Typed result of importing a `.kpp` preset, dispatched by `paintopid`.
#[derive(Clone, Debug)]
pub enum ImportedPreset {
    /// Pixel Engine (`paintbrush`, `KisBrushOp`, `defaultbrush`).
    Pixel(Box<PixelBrushParams>),
    /// Color Smudge (`colorsmudge`, `ColorSmudgeOp`). Holds the shared fields
    /// decoded from the `.kpp` (`base`) alongside the `ColorSmudgeParams` seed
    /// until the full Krita port lands.
    ColorSmudge {
        params: crita_brush_engine::ColorSmudgeParams,
        curves: Box<crita_brush_engine::ColorSmudgeCurves>,
        base: Box<PixelBrushParams>,
    },
    /// Any other `paintopid` not yet ported.
    Unsupported {
        paintop_id: String,
        fallback: Box<PixelBrushParams>,
    },
}

impl ImportedPreset {
    /// Canonical Crita engine id (`"defaultbrush"`, `"colorsmudge"`, or raw `paintopid`).
    pub fn engine_id(&self) -> &str {
        match self {
            Self::Pixel(_) => "defaultbrush",
            Self::ColorSmudge { .. } => "colorsmudge",
            Self::Unsupported { paintop_id, .. } => paintop_id.as_str(),
        }
    }

    pub fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported { .. })
    }

    pub fn as_pixel(&self) -> Option<&PixelBrushParams> {
        match self {
            Self::Pixel(p) => Some(p),
            _ => None,
        }
    }

    pub fn into_pixel(self) -> Option<PixelBrushParams> {
        match self {
            Self::Pixel(p) => Some(*p),
            _ => None,
        }
    }

    /// Returns the pixel params (or the shared/fallback mapping for non-pixel
    /// presets), keeping the legacy `import_kpp`/`map_preset_xml` contract.
    pub fn into_pixel_or_fallback(self) -> PixelBrushParams {
        match self {
            Self::Pixel(p) => *p,
            Self::ColorSmudge { base, .. } => *base,
            Self::Unsupported { fallback, .. } => *fallback,
        }
    }
}

/// Maps a `.kpp` on disk into `(ImportedPreset, KppImportReport)`, resolving
/// referenced tips/textures by name through `catalog`.
pub fn import_kpp_typed(
    path: &Path,
    catalog: &mut Catalog,
) -> Result<(ImportedPreset, KppImportReport), KppError> {
    let preset = read_kpp(path)?;
    map_preset_xml_typed(&preset.xml, catalog, Some(&preset.name))
}

/// Maps a `.kpp` on disk into `(PixelBrushParams, KppImportReport)`, resolving
/// referenced tips/textures by name through `catalog`.
pub fn import_kpp(
    path: &Path,
    catalog: &mut Catalog,
) -> Result<(PixelBrushParams, KppImportReport), KppError> {
    let preset = read_kpp(path)?;
    map_preset_xml(&preset.xml, catalog, Some(&preset.name))
}

/// Maps preset XML into `(PixelBrushParams, KppImportReport)`. `name_hint` is
/// used when the XML has no `name` attribute.
///
/// Supports the **real** Krita 4.x/5.x shape — `<Preset paintopid=… name=…>`
/// with `<param name="…" type="…">value</param>` — and falls back to the
/// legacy invented tags (`<Opacity>`, `<Size curve=…>`, `<Texture>`, …) so old
/// fixtures keep working. The real `<param name="brush_definition">` carries an
/// escaped inner XML (`<!DOCTYPE Brush><Brush><MaskGenerator …/></Brush>`),
/// parsed here with a second `roxmltree` pass.
/// Defaults de importação de um preset Krita (`.kpp`), num único lugar.
///
/// Parte de [`PixelBrushParams::default()`] (o default de um pincel NOVO na UI)
/// e aplica, explicitamente, o default do Krita para as chaves que o XML OMITE:
/// - `tip.antialias = false` — per-MaskGenerator `antialiasEdges` default false
///   (o atributo só é escrito quando ligado).
/// - `tip.auto_spacing = false` / `auto_spacing_coeff = 1.0` — `<Brush>`
///   `useAutoSpacing` default 0 e `autoSpacingCoeff` default 1.0.
/// - `airbrush.override_spacing = false` — `KisAirbrushOptionData`
///   (`ignoreSpacing` default false).
///
/// `map_brush_definition` re-aplica os atributos do `<Brush>` quando existem
/// (`apply_brush_spacing`), então o helper só precisa cobrir a ausência.
fn krita_import_defaults() -> PixelBrushParams {
    let mut p = PixelBrushParams::default();
    p.tip.antialias = false;
    p.tip.auto_spacing = false;
    p.tip.auto_spacing_coeff = 1.0;
    p.airbrush.override_spacing = false;
    p
}

pub fn map_preset_xml(
    xml: &str,
    catalog: &mut Catalog,
    name_hint: Option<&str>,
) -> Result<(PixelBrushParams, KppImportReport), KppError> {
    map_preset_xml_typed(xml, catalog, name_hint)
        .map(|(preset, report)| (preset.into_pixel_or_fallback(), report))
}

pub fn map_preset_xml_typed(
    xml: &str,
    catalog: &mut Catalog,
    name_hint: Option<&str>,
) -> Result<(ImportedPreset, KppImportReport), KppError> {
    let cleaned = strip_doctype(xml);
    let doc = roxmltree::Document::parse(&cleaned).map_err(|e| KppError::BadXml(e.to_string()))?;
    // Reset the per-import consumption tracker (see `mark_consumed`).
    reset_consumed_keys();
    let root = doc.root_element();
    let mut report = KppImportReport::default();
    let mut p = krita_import_defaults();

    let paintop_id = root
        .attribute("paintopid")
        .unwrap_or("paintbrush")
        .to_owned();
    report.paintop_id = paintop_id.clone();
    report.preset_name = root
        .attribute("name")
        .map(str::to_owned)
        .or_else(|| name_hint.map(str::to_owned))
        .unwrap_or_default();
    let is_pixel = PAINTBRUSH_IDS
        .iter()
        .any(|id| id.eq_ignore_ascii_case(&paintop_id));
    let is_colorsmudge = is_colorsmudge_paintop(&paintop_id);

    // All `<param name=…>` values (real Krita). Later duplicates win.
    let mut params: Vec<(String, String)> = Vec::new();
    for n in doc.descendants().filter(|n| n.tag_name().name() == "param") {
        if let Some(k) = n.attribute("name") {
            params.push((k.to_owned(), n.text().unwrap_or("").trim().to_owned()));
        }
    }
    let px = PresetParams {
        params: &params,
        doc: &doc,
    };

    // ---- brush definition (tip) ------------------------------------------
    // Real: <param name="brush_definition"> escaped <Brush> XML.
    if let Some(inner) = px.get("brush_definition") {
        map_brush_definition(
            inner,
            catalog,
            &mut p,
            &mut report,
            is_colorsmudge,
            Some(&doc),
        );
    } else if let Some(def) = doc
        .descendants()
        .find(|n| n.tag_name().name() == "brush_definition")
    {
        // Legacy: an element with inline attributes, or escaped text.
        let text = def.text().map(|s| s.trim()).unwrap_or("");
        if text.starts_with('<') {
            map_brush_definition(
                text,
                catalog,
                &mut p,
                &mut report,
                is_colorsmudge,
                Some(&doc),
            );
        } else if let Some(brush) = px
            .doc
            .descendants()
            .find(|n| n.tag_name().name() == "Brush")
        {
            map_brush_definition(
                &brush_doc_of(brush),
                catalog,
                &mut p,
                &mut report,
                is_colorsmudge,
                Some(&doc),
            );
        } else {
            map_legacy_inline_tip(def, catalog, &mut p, &mut report);
        }
    }

    // ---- painting (real param names, legacy tags fallback) ---------------
    if let Some(v) = px.f32("OpacityValue").or_else(|| px.f32_of("Opacity")) {
        p.opacity = PresetParams::norm01(v);
        report.mapped_fields.push("opacity".to_owned());
    }
    if let Some(v) = px.f32("FlowValue").or_else(|| px.f32_of("Flow")) {
        p.flow_option.strength = f64::from(PresetParams::norm01(v));
        report.mapped_fields.push("flow".to_owned());
    }
    if let Some(v) = px.get("PaintOpAction") {
        p.color_dynamics.painting_mode = match v.trim() {
            "2" => PaintingMode::Wash,
            _ => PaintingMode::BuildUp,
        };
        report
            .mapped_fields
            .push("painting_mode (PaintOpAction)".to_owned());
    } else if let Some(mode) = px.text_of("PaintingMode") {
        p.color_dynamics.painting_mode = match mode.to_ascii_lowercase().as_str() {
            "wash" => PaintingMode::Wash,
            _ => PaintingMode::BuildUp,
        };
        report.mapped_fields.push(format!("painting_mode: {mode}"));
    }
    // Blending mode (Krita: CompositeOp, e.g. "multiply"). Distinct from the
    // painting mode; a mapped op leaves the fast path only when != Normal.
    let composite_op = px.get("CompositeOp").map(str::to_owned).or_else(|| {
        let v = px.text_of("CompositeOp");
        if v.is_some() {
            mark_consumed_if_present(&params, "CompositeOp");
        }
        v
    });
    if let Some(v) = composite_op {
        if let Some(op) = crita_brush_engine::BrushCompositeOp::from_krita_id(&v) {
            p.composite_op = op;
            report
                .mapped_fields
                .push(format!("composite_op: {}", op.label()));
        } else {
            report.unsupported_fields.push(format!("CompositeOp ({v})"));
        }
    }
    if px
        .bool("EraserMode")
        .or_else(|| px.bool_of("Eraser"))
        .unwrap_or(false)
    {
        p.color_dynamics.painting_mode = PaintingMode::Erase;
        report.mapped_fields.push("eraser".to_owned());
    }
    // Legacy standalone Spacing (real spacing lives on <Brush spacing=…>).
    if let Some(spacing) = px.f32_of("Spacing") {
        p.spacing = (spacing / 100.0).clamp(0.01, 5.0);
        report.mapped_fields.push("spacing".to_owned());
    }

    dynamics_section::map_curve_and_color_dynamics(&px, &mut p, &mut report);

    masked_section::map_masked_brush(&px, &mut p, catalog, &mut report);

    // LightnessStrength (Krita: LightnessMap/GradientMap remap strength):
    // the scalar `LightnessStrengthValue` is the base and
    // `PressureLightnessStrength` is the master switch (absent → OFF so a
    // residual curve/sensor bundle cannot enable it by accident). Mapped
    // unconditionally (independent of Texture enabled).
    let lightness_strength_on = px.bool("PressureLightnessStrength");
    if map_curve_option_params_into(
        &mut p.lightness_strength_option,
        &params,
        "LightnessStrength",
        "",
    ) {
        p.lightness_strength_option.strength = p.lightness_strength_option.strength.clamp(0.0, 1.0);
        p.lightness_strength_option.strength_min = 0.0;
        p.lightness_strength_option.strength_max = 1.0;
        report
            .mapped_fields
            .push("lightness strength dynamics".to_owned());
    }
    let on = lightness_strength_on.unwrap_or(false);
    p.lightness_strength_option.is_checked = on;
    if !on {
        p.lightness_strength_option.sensors.clear();
    }
    if lightness_strength_on.is_some() {
        report.mapped_fields.push(format!(
            "lightness strength switch {}",
            if on { "on" } else { "off" }
        ));
    }

    texture_section::map_texture(
        &px,
        &mut p,
        catalog,
        &mut report,
        is_pixel || is_colorsmudge,
    );

    // ---- stabilisation / airbrush ---------------------------------------
    let smoothing = px
        .get("smoothingType")
        .and_then(|t| t.trim().parse::<i32>().ok());
    if let Some(kind) = smoothing {
        p.stabilization = map_stabilization_params(&params, kind);
        if kind > 0 {
            report.mapped_fields.push("stabilizer".to_owned());
        }
    } else if doc
        .descendants()
        .any(|n| n.tag_name().name() == "Stabilizer")
    {
        p.stabilization = map_stabilization(px.doc);
        report.mapped_fields.push("stabilizer".to_owned());
    }

    // Color mix (Crita extension / legacy).
    if let Some(v) = px.text_of("ColorMixMode") {
        p.color_mix_mode = match v.to_ascii_lowercase().as_str() {
            "spectral" => ColorMixMode::Spectral,
            "pbm" | "pigment" => ColorMixMode::Pbm,
            _ => ColorMixMode::None,
        };
        report.mapped_fields.push(format!("color_mix: {v}"));
    }
    // Crita Pixel Engine "pincel sujo" extensions (optional; absent in Krita presets).
    if let Some(on) = px.bool("MixPerDab").or_else(|| px.bool_of("MixPerDab")) {
        p.mix_per_dab = on;
        report.mapped_fields.push(format!("mix_per_dab: {on}"));
    }
    if let Some(amount) = px
        .f32("ColorMixAmount")
        .or_else(|| px.f32_of("ColorMixAmount"))
    {
        let amount = amount.clamp(0.0, 1.0);
        p.color_mix_amount = amount;
        report
            .mapped_fields
            .push(format!("color_mix_amount: {amount:.3}"));
    }

    map_airbrush(&px, &mut p, &mut report);

    // ---- report unsupported (present but no pixel-engine equivalent) -----

    // Precision (Krita `KisPrecisionOption`): read for real (not always the
    // default). `KisPrecisionOption/precisionLevel` (1..=5) and
    // `KisPrecisionOption/AutoPrecisionEnabled`.
    {
        let mut precision = p.precision;
        // Real Krita presets write BOTH the correct and the typo'd
        // `KisPresisionOption` key; read both so neither is left unconsumed.
        let level_correct = px.f32("KisPrecisionOption/precisionLevel");
        let level_typo = px.f32("KisPresisionOption/precisionLevel");
        if let Some(level) = level_correct
            .or(level_typo)
            .or_else(|| px.f32("BrushPrecision"))
        {
            precision.level = (level.round() as i64).clamp(1, 5) as u8;
        }
        let auto_correct = px.bool("KisPrecisionOption/AutoPrecisionEnabled");
        let auto_typo = px.bool("KisPresisionOption/AutoPrecisionEnabled");
        if let Some(auto) = auto_correct
            .or(auto_typo)
            .or_else(|| px.bool("useAutoPrecision"))
            .or_else(|| px.bool("KisPrecisionOption/useAutoPrecision"))
        {
            precision.auto = auto;
        }
        p.precision = precision;
    }

    // Sharpness softness (Krita `Sharpness/softness`, 0..=100).
    if let Some(v) = px.f32("Sharpness/softness") {
        p.sharpness_softness = v.clamp(0.0, 100.0) as u8;
        report.mapped_fields.push("sharpness softness".to_owned());
    }

    let colorsmudge_params = if is_colorsmudge_paintop(&paintop_id) {
        Some(colorsmudge_section::map_colorsmudge(&px, &p, &mut report))
    } else {
        None
    };

    // ---- unmapped-key audit + unsupported -------------------------------
    let consumed = take_consumed_keys();
    report_unsupported(&params, &doc, &mut report, &consumed, is_pixel);
    finish_key_audit(&params, &mut report, consumed);
    if !is_pixel && colorsmudge_params.is_none() {
        report
            .unsupported_fields
            .push(format!("paintop '{paintop_id}' (non-pixel)"));
    }
    let preset = if is_pixel {
        ImportedPreset::Pixel(Box::new(p))
    } else if let Some((params, curves)) = colorsmudge_params {
        ImportedPreset::ColorSmudge {
            params,
            curves: Box::new(curves),
            base: Box::new(p),
        }
    } else {
        ImportedPreset::Unsupported {
            paintop_id,
            fallback: Box::new(p),
        }
    };
    Ok((preset, report))
}

/// Maps a Krita `<Stabilizer>` element to the engine `Stabilization`.
fn map_stabilization(doc: &roxmltree::Document<'_>) -> Stabilization {
    let mut st = Stabilization::off();
    st.mode = crita_brush_engine::StabilizationMode::Stabilizer;
    for node in doc.descendants() {
        let tag = node.tag_name().name();
        let text = node.text().map(|s| s.trim()).unwrap_or("");
        match tag {
            "smoothnessDistanceMin" => {
                if let Ok(v) = text.parse() {
                    st.smoothness_distance_min = v;
                }
            }
            "smoothnessDistanceMax" => {
                if let Ok(v) = text.parse() {
                    st.smoothness_distance_max = v;
                }
            }
            "tailAggressiveness" => {
                if let Ok(v) = text.parse() {
                    st.tail_aggressiveness = v;
                }
            }
            "delayDistance" => {
                if let Ok(v) = text.parse() {
                    st.delay_distance = v;
                }
            }
            _ => {}
        }
    }
    st
}

/// Extracts a preset display name from the XML (for `KppHeader`/`read_kpp`).
fn preset_name_from_xml(xml: &str) -> Option<String> {
    // Fast path: read `name` from `<Preset ...>` directly. `.kpp` presets can
    // carry tens of MB of embedded base64 `<resources>`; running roxmltree on
    // the whole document just to read one root attribute cost ~300 ms.
    if let Some(name) = preset_root_attr(xml, "name") {
        return Some(name);
    }
    let cleaned = strip_doctype(xml);
    let doc = roxmltree::Document::parse(&cleaned).ok()?;
    doc.root_element().attribute("name").map(str::to_owned)
}

/// Whether `id` is one of the Pixel-Brush paintop ids Krita uses.
pub fn is_pixel_paintop(id: &str) -> bool {
    PAINTBRUSH_IDS.iter().any(|p| p.eq_ignore_ascii_case(id))
}

/// Whether `id` is one of the Color Smudge paintop ids Krita uses.
pub fn is_colorsmudge_paintop(id: &str) -> bool {
    COLORSMUDGE_IDS.iter().any(|p| p.eq_ignore_ascii_case(id))
}

/// The Krita paint-op display name for a `paintopid` (falls back to the id
/// itself for unknown engines).
pub fn paintop_display_name(id: &str) -> &str {
    match id.trim().to_ascii_lowercase().as_str() {
        "paintbrush" | "kisbrushop" | "defaultbrush" => "Pixel Engine",
        "colorsmudge" | "colorsmudgeop" => "Color Smudge",
        "mypaintbrush" | "mypaint" => "MyPaint",
        "filter" => "Filter",
        "deformbrush" | "deform" => "Deform",
        "duplicate" => "Clone",
        "sketchbrush" | "sketch" => "Sketch",
        "spraybrush" | "spray" => "Spray",
        "hairybrush" | "hairy" => "Bristle",
        "hatchingbrush" | "hatching" => "Hatching",
        "gridbrush" | "grid" => "Grid",
        "tangentnormal" => "Tangent Normal",
        "curvebrush" | "curve" => "Curve",
        "particlebrush" | "particle" => "Particle",
        "dynabrush" | "dyna" => "Dyna",
        "experimentbrush" => "Shape",
        "chalkbrush" | "chalk" => "Chalk",
        "roundmarker" | "quickbrush" | "quick" => "Quick Brush",
        _ => id,
    }
}

/// Whether a preset whose `paintopid` is `preset_paintop` can be applied to the
/// active engine `active_engine_id` (ADR-0002: never force a preset from a
/// different engine into the wrong one). The Pixel Engine (`defaultbrush`)
/// accepts presets with no `paintopid` and every pixel paintop; other engines
/// accept only their own id.
pub fn paintop_matches_engine(preset_paintop: Option<&str>, active_engine_id: &str) -> bool {
    if active_engine_id.eq_ignore_ascii_case("defaultbrush") {
        preset_paintop.is_none_or(is_pixel_paintop)
    } else if is_colorsmudge_paintop(active_engine_id) {
        preset_paintop.is_some_and(is_colorsmudge_paintop)
    } else {
        preset_paintop.is_some_and(|id| id.eq_ignore_ascii_case(active_engine_id))
    }
}

#[cfg(test)]
mod tests;

fn map_airbrush(px: &PresetParams<'_, '_>, p: &mut PixelBrushParams, report: &mut KppImportReport) {
    // ---- airbrush --------------------------------------------------------
    // Real Krita 5 keys: `AirbrushOption/isAirbrushing` + `AirbrushOption/rate`
    // and `PaintOpSettings/isAirbrushing` + `PaintOpSettings/rate` (the newer
    // spelling), with legacy `airbrushEnabled`/`airbrushRate` as fallback.
    //
    // UNIT CONVERSION (critical): in Krita 5 the `.kpp` `…/rate` is the interval
    // between dabs in MILLISECONDS (1000 = 1 dab/s = SLOW; 100 = 10 dab/s; the
    // observed range is ~5..1000 ms). The Crita engine (`emit_airbrush`) treats
    // `airbrush.rate` as FREQUENCY in Hz (`period = 1/rate`), so we MUST convert
    // `ms -> Hz`: `rate_hz = 1000.0 / rate_ms`. Copying the ms value straight in
    // turned a 1000 ms preset into 1000 dabs/s and exploded the hotpath.
    //
    // Both Krita families are read WITHOUT short-circuit so a preset carrying
    // both consumes both (no `unmapped_keys` noise); legacy `airbrushRate`/`Rate`
    // stay plain Hz for backward compatibility.
    {
        let ab_enabled = px.bool("AirbrushOption/isAirbrushing");
        let ps_enabled = px.bool("PaintOpSettings/isAirbrushing");
        let legacy_enabled = px.bool("airbrushEnabled");
        let ab_rate_ms = px.f32("AirbrushOption/rate");
        let ps_rate_ms = px.f32("PaintOpSettings/rate");
        let legacy_rate_hz = px.f32("airbrushRate").or_else(|| px.f32_of("Rate"));
        let ps_ignore = px.bool("PaintOpSettings/ignoreSpacing");
        let ab_ignore = px.bool("AirbrushOption/ignoreSpacing");

        let enabled = ab_enabled.or(ps_enabled).or(legacy_enabled);
        let krita_rate_ms = ab_rate_ms.or(ps_rate_ms);
        let rate_hz = match krita_rate_ms {
            // ms -> Hz; guard 0 / NaN / inf so we never divide into inf/NaN.
            Some(ms) => {
                if ms > 0.0 && ms.is_finite() {
                    1000.0 / ms
                } else {
                    crita_brush_engine::AIRBRUSH_RATE_MIN
                }
            }
            // Legacy already in Hz.
            None => legacy_rate_hz.unwrap_or(p.airbrush.rate),
        };
        let ignore = ps_ignore.or(ab_ignore);

        if enabled.is_some()
            || krita_rate_ms.is_some()
            || legacy_rate_hz.is_some()
            || ignore.is_some()
        {
            let mut airbrush = p.airbrush.clone();
            if let Some(on) = enabled {
                airbrush.enabled = on;
            }
            if krita_rate_ms.is_some() || legacy_rate_hz.is_some() {
                airbrush.rate = rate_hz.clamp(
                    crita_brush_engine::AIRBRUSH_RATE_MIN,
                    crita_brush_engine::AIRBRUSH_RATE_MAX,
                );
            }
            // Krita: `ignoreSpacing` ("Override spacing") — turn off the
            // distance spacing when the airbrush is on. Absent → false
            // (KisAirbrushOptionData default).
            airbrush.override_spacing = ignore.unwrap_or(false);
            p.airbrush = airbrush;
            report.mapped_fields.push("airbrush".to_owned());
        }
    }
}
