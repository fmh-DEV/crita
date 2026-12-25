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
    TexturePattern, TexturingMode, TipShape,
};

use crate::Catalog;

// Cohesive private submodules (mechanical split; items re-imported below).
mod audit;
mod brush_def;
mod options;
mod resolve;
mod sensors;
use audit::*;
use brush_def::*;
use options::*;
use resolve::*;
use sensors::*;

/// The Pixel-Brush paintop ids Krita uses.
const PAINTBRUSH_IDS: &[&str] = &["paintbrush", "KisBrushOp", "defaultbrush"];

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
fn paintop_id_from_preset_text(text: &str) -> Option<String> {
    // Find the `<Preset` opening tag.
    let start = text.find("<Preset")?;
    let tag = &text[start..];
    let tag_end = tag.find('>')?;
    let tag = &tag[..tag_end];
    let attr = "paintopid";
    let at = tag.find(attr)?;
    let rest = &tag[at + attr.len()..];
    // Expect optional whitespace, `=`, whitespace, then a quoted value.
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let body = &rest[1..];
    let end = body.find(quote)?;
    let id = body[..end].trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_owned())
    }
}

/// Reads the `.kpp` from disk and extracts its preset XML + name.
pub fn read_kpp(path: &Path) -> Result<KppPreset, KppError> {
    let bytes = std::fs::read(path).map_err(|e| KppError::Io(e.to_string()))?;
    read_kpp_bytes(&bytes)
}

/// Extracts the preset XML from `.kpp` bytes (a PNG carrying a `"preset"` chunk).
pub fn read_kpp_bytes(bytes: &[u8]) -> Result<KppPreset, KppError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Recover text chunks from zTXt/iTXt on read.
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder
        .read_info()
        .map_err(|e| KppError::NoPreset(e.to_string()))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    // Read one frame so the text chunks are parsed, then inspect `reader.info()`.
    reader
        .next_frame(&mut buf)
        .map_err(|e| KppError::NoPreset(e.to_string()))?;
    let xml = find_preset_text(reader.info())
        .ok_or_else(|| KppError::NoPreset("no 'preset' text chunk".to_owned()))?;
    let name = preset_name_from_xml(&xml).unwrap_or_default();
    Ok(KppPreset { xml, name })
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

    // All `<param name=…>` values (real Krita). Later duplicates win.
    let mut params: Vec<(String, String)> = Vec::new();
    for n in doc.descendants().filter(|n| n.tag_name().name() == "param") {
        if let Some(k) = n.attribute("name") {
            params.push((k.to_owned(), n.text().unwrap_or("").trim().to_owned()));
        }
    }
    let param = |name: &str| -> Option<&str> {
        let hit = params
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str());
        if hit.is_some() {
            mark_consumed(name);
        }
        hit
    };
    let f32_param = |name: &str| -> Option<f32> { param(name).and_then(|t| t.parse().ok()) };
    let bool_param = |name: &str| -> Option<bool> {
        param(name).map(|t| t.eq_ignore_ascii_case("true") || t == "1")
    };
    // Legacy fallbacks (invented tags), still honoured.
    let text_of = |tag: &str| -> Option<String> {
        doc.descendants()
            .find(|n| n.tag_name().name() == tag)
            .and_then(|n| n.text())
            .map(|s| s.trim().to_owned())
    };
    let f32_of = |tag: &str| -> Option<f32> { text_of(tag).and_then(|t| t.parse().ok()) };
    let bool_of = |tag: &str| -> Option<bool> {
        text_of(tag).map(|t| t.eq_ignore_ascii_case("true") || t == "1")
    };
    // Normalise a 0..255 or 0..1 opacity/flow to 0..1.
    let norm01 = |v: f32| -> f32 {
        let x = if v > 1.0 { v / 255.0 } else { v };
        x.clamp(0.0, 1.0)
    };

    // ---- brush definition (tip) ------------------------------------------
    // Real: <param name="brush_definition"> escaped <Brush> XML.
    if let Some(inner) = param("brush_definition") {
        map_brush_definition(inner, catalog, &mut p, &mut report);
    } else if let Some(def) = doc
        .descendants()
        .find(|n| n.tag_name().name() == "brush_definition")
    {
        // Legacy: an element with inline attributes, or escaped text.
        let text = def.text().map(|s| s.trim()).unwrap_or("");
        if text.starts_with('<') {
            map_brush_definition(text, catalog, &mut p, &mut report);
        } else if let Some(brush) = doc.descendants().find(|n| n.tag_name().name() == "Brush") {
            map_brush_definition(&brush_doc_of(brush), catalog, &mut p, &mut report);
        } else {
            map_legacy_inline_tip(def, catalog, &mut p, &mut report);
        }
    }

    // ---- painting (real param names, legacy tags fallback) ---------------
    if let Some(v) = f32_param("OpacityValue").or_else(|| f32_of("Opacity")) {
        p.opacity = norm01(v);
        report.mapped_fields.push("opacity".to_owned());
    }
    if let Some(v) = f32_param("FlowValue").or_else(|| f32_of("Flow")) {
        p.flow_option.strength = f64::from(norm01(v));
        report.mapped_fields.push("flow".to_owned());
    }
    if let Some(v) = param("PaintOpAction") {
        p.color_dynamics.painting_mode = match v.trim() {
            "2" => PaintingMode::Wash,
            _ => PaintingMode::BuildUp,
        };
        report
            .mapped_fields
            .push("painting_mode (PaintOpAction)".to_owned());
    } else if let Some(mode) = text_of("PaintingMode") {
        p.color_dynamics.painting_mode = match mode.to_ascii_lowercase().as_str() {
            "wash" => PaintingMode::Wash,
            _ => PaintingMode::BuildUp,
        };
        report.mapped_fields.push(format!("painting_mode: {mode}"));
    }
    // Blending mode (Krita: CompositeOp, e.g. "multiply"). Distinct from the
    // painting mode; a mapped op leaves the fast path only when != Normal.
    let composite_op = param("CompositeOp").map(str::to_owned).or_else(|| {
        let v = text_of("CompositeOp");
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
    if bool_param("EraserMode")
        .or_else(|| bool_of("Eraser"))
        .unwrap_or(false)
    {
        p.color_dynamics.painting_mode = PaintingMode::Erase;
        report.mapped_fields.push("eraser".to_owned());
    }
    // Legacy standalone Spacing (real spacing lives on <Brush spacing=…>).
    if let Some(spacing) = f32_of("Spacing") {
        p.spacing = (spacing / 100.0).clamp(0.01, 5.0);
        report.mapped_fields.push("spacing".to_owned());
    }

    // ---- curve options (real prefix params) ------------------------------
    // Each option maps sensors + curve from `<Sensor><Opt>` / `<Opt>UseCurve`…
    for (opt_name, target) in [
        ("Size", OptSlot::Size),
        ("Opacity", OptSlot::Opacity),
        ("Flow", OptSlot::Flow),
        ("Spacing", OptSlot::Spacing),
        ("Ratio", OptSlot::Ratio),
        ("Softness", OptSlot::Softness),
        ("Rotation", OptSlot::Rotation),
        ("Scatter", OptSlot::Scatter),
        ("Sharpness", OptSlot::Sharpness),
    ] {
        // Krita's on/off flag for a curve option is `Pressure<Opt>` (e.g.
        // `PressureSize`), NOT the sensor blob or the default. `PixelBrushParams`
        // defaults Size dynamics ON (`with_pressure_default`), so a preset with
        // `PressureSize=false` must explicitly turn it OFF — otherwise the brush
        // maps its size as pressure-driven when Krita shows the checkbox clear.
        let explicit_on = param(&format!("Pressure{opt_name}"))
            .map(|t| t == "1" || t.eq_ignore_ascii_case("true"));
        if let Some(on) = explicit_on {
            let opt = slot_mut(&mut p, target);
            opt.is_checked = on;
            if !on {
                // A disabled option carries no active sensor/curve.
                opt.sensors.clear();
            }
            report.mapped_fields.push(format!(
                "{opt_name} dynamics {}",
                if on { "on" } else { "off" }
            ));
        }
        if map_curve_option_params(&params, &mut p, opt_name, target) {
            report.mapped_fields.push(format!("{opt_name} dynamics"));
        }
        // Legacy element form `<Size isChecked=… curve=…>`.
        if param(&format!("{opt_name}Strength")).is_none() {
            if let Some(node) = doc.descendants().find(|n| n.tag_name().name() == opt_name) {
                let opt = slot_mut(&mut p, target);
                apply_curve_option(node, opt, opt_name);
                report.mapped_fields.push(format!("{opt_name} dynamics"));
            }
        }
        // `Pressure<Opt>=false` is authoritative: a residual `<Sensor><Opt>`
        // flag (e.g. `DrawingAngleSize="1"`) must NOT re-enable the option via
        // `map_curve_option_params`/`apply_curve_option` (which set
        // `is_checked = true` when they see any active sensor). Krita treats
        // `Pressure<Opt>` as the master switch, so re-assert OFF last.
        if explicit_on == Some(false) {
            let opt = slot_mut(&mut p, target);
            opt.is_checked = false;
            opt.sensors.clear();
        }
    }
    // ---- Color dynamics (Krita KisColorfulBrush / KisHSVOption / ...) ------
    // These engine options (ColorDynamics: darken/mix/hsv/sat/val) are tested
    // in the brush-engine, so map the real `.kpp` keys instead of only
    // reporting them. Same authoritativeness rule as the OptSlot loop:
    // `Pressure<Opt>` is the master switch (false => clear sensors), and the
    // `<Opt>Sensor` blob / `<Sensor><Opt>` flags fill sensors via the shared
    // `map_curve_option_params_into`. Krita spells the HSV families with single
    // letters: `h` (Hue -> hsv), `s` (Saturation -> sat), `v` (Value -> val);
    // legacy `Hue`/`Saturation`/`Value` are accepted as fallbacks.
    for (master, aliases, slot) in [
        ("PressureDarken", &["Darken"][..], ColorDynSlot::Darken),
        ("PressureMix", &["Mix"][..], ColorDynSlot::Mix),
        ("Pressureh", &["h", "Hue"][..], ColorDynSlot::Hsv),
        ("Pressures", &["s", "Saturation"][..], ColorDynSlot::Sat),
        ("Pressurev", &["v", "Value"][..], ColorDynSlot::Val),
    ] {
        let on = bool_param(master);
        // Try each alias; the first whose keys are present (or the primary)
        // drives the mapping. `map_curve_option_params_into` is a no-op-safe
        // function: it returns false when none of the option keys exist.
        let mut mapped = false;
        for opt in aliases {
            let target = color_dyn_slot_mut(&mut p, slot);
            if map_curve_option_params_into(target, &params, opt, "") {
                mapped = true;
                break;
            }
        }
        let target = color_dyn_slot_mut(&mut p, slot);
        if let Some(on) = on {
            target.is_checked = on;
            if !on {
                // Master switch OFF => no sensor/curve (a residual sensor must
                // not re-enable it, same as OptSlot).
                target.sensors.clear();
            }
            report.mapped_fields.push(format!(
                "color dynamics {} {}",
                slot.label(),
                if on { "on" } else { "off" }
            ));
        } else if mapped {
            report
                .mapped_fields
                .push(format!("color dynamics {}", slot.label()));
        }
    }

    // ---- option invariants (contract) -----------------------------------
    // Opacity's scalar lives ONLY in `p.opacity` (OpacityValue, norm01); its
    // curve option must stay a pure 0..1 multiplier (strength pinned to 1.0) so
    // `PressureOpacity=true` never applies the base a second time. Mirrors
    // `params.rs` / `engine` / the UI tests.
    p.opacity_option.strength = 1.0;
    p.opacity_option.strength_min = 0.0;
    p.opacity_option.strength_max = 1.0;
    // Flow's strength IS its base (0..1, already normalized above).
    p.flow_option.strength = p.flow_option.strength.clamp(0.0, 1.0);
    // Scatter range is 0..5 (500 %) on BOTH the primary and the masked brush.
    ensure_scatter_range(&mut p.scatter_option);
    ensure_scatter_range(&mut p.masked_brush.scatter_option);

    // Mirror (a `MirrorOption`, not a plain CurveOption): its checkbox is
    // `PressureMirror` (master switch); the horizontal/vertical axes ride along.
    {
        let param = |k: &str| -> Option<&str> {
            let hit = params
                .iter()
                .rev()
                .find(|(kk, _)| kk == k)
                .map(|(_, v)| v.as_str());
            if hit.is_some() {
                mark_consumed(k);
            }
            hit
        };
        let as_bool = |t: &str| t == "1" || t.eq_ignore_ascii_case("true");
        // Map the Mirror curve/sensors first (a preset with a Mirror curve but no
        // explicit `PressureMirror` must import its dynamics), THEN re-impose
        // `PressureMirror` as the master switch (same rule as the OptSlot loop:
        // `false` clears sensors and keeps `is_checked=false`).
        map_curve_option_params_into(&mut p.mirror_option.option, &params, "Mirror", "");
        if let Some(on) = param("PressureMirror").map(as_bool) {
            p.mirror_option.option.is_checked = on;
            if !on {
                p.mirror_option.option.sensors.clear();
            }
        }
        if let Some(v) = param("HorizontalMirrorEnabled").map(as_bool) {
            p.mirror_option.enable_horizontal = v;
        }
        if let Some(v) = param("VerticalMirrorEnabled").map(as_bool) {
            p.mirror_option.enable_vertical = v;
        }
    }
    // Scatter axes of the primary brush (defaults are both ON; Krita writes
    // `Scattering/AxisX` / `Scattering/AxisY` only when the preset changes them).
    if let Some(v) = bool_param("Scattering/AxisX") {
        p.scatter_x = v;
        report.mapped_fields.push("scatter axis X".to_owned());
    }
    if let Some(v) = bool_param("Scattering/AxisY") {
        p.scatter_y = v;
        report.mapped_fields.push("scatter axis Y".to_owned());
    }
    // Spacing anisotropy (Krita `Spacing/Isotropic`): false = anisotropic
    // ellipse (default), true = same step on both axes.
    if let Some(v) = bool_param("Spacing/Isotropic") {
        p.isotropic_spacing = v;
        report.mapped_fields.push(format!("isotropic spacing {v}"));
    }

    // ---- Masked Brush (secondary tip) ------------------------------------
    // Real Krita 5 keys live under `MaskingBrush/*` (`MaskingBrush/Enabled`,
    // `MaskingBrush/MaskingCompositeOp`, `MaskingBrush/UseMasterSize`,
    // `MaskingBrush/MasterSizeCoeff`, and the secondary tip's option params
    // under `MaskingBrush/Preset/*`). Map them faithfully; only options the
    // preset marks on end up `is_checked`.
    if let Some(enabled) = bool_param("MaskingBrush/Enabled") {
        p.masked_brush.enabled = enabled;
        report.mapped_fields.push(format!(
            "masked brush {}",
            if enabled { "on" } else { "off" }
        ));
    }
    if let Some(op) = param("MaskingBrush/MaskingCompositeOp") {
        match MaskingCompositeOp::from_krita_id(op) {
            Some(m) => {
                p.masked_brush.composite_op = m;
                report.mapped_fields.push("masked composite".to_owned());
            }
            None => report
                .unsupported_fields
                .push(format!("MaskingBrush/MaskingCompositeOp ({op})")),
        }
    }
    if let Some(v) = bool_param("MaskingBrush/UseMasterSize") {
        p.masked_brush.use_master_size = v;
    }
    if let Some(v) = f32_param("MaskingBrush/MasterSizeCoeff") {
        p.masked_brush.master_size_ratio = v.clamp(0.0, 8.0);
    }
    // Secondary tip definition, size/spacing when present.
    if let Some(inner) = param("MaskingBrush/Preset/brush_definition") {
        let mut scratch = krita_import_defaults();
        map_brush_definition(inner, catalog, &mut scratch, &mut report);
        p.masked_brush.brush_type = scratch.brush_type;
        p.masked_brush.tip = scratch.tip;
        p.masked_brush.sampled = scratch.sampled;
        // The 2nd tip also carries its own diameter/spacing. Keep them so a
        // preset that does NOT set `MaskingBrush/Preset/Size` still uses the tip's
        // real size (when `use_master_size` is off), instead of the 24 default.
        // `MaskingBrush/Preset/Size`/`Spacing` below still override when present.
        p.masked_brush.size = scratch.size.max(0.5);
        p.masked_brush.spacing = scratch.spacing.clamp(0.01, 5.0);
        report.mapped_fields.push("masked brush tip".to_owned());
    }
    if let Some(v) = f32_param("MaskingBrush/Preset/Size") {
        p.masked_brush.size = v.max(0.5);
    }
    if let Some(v) = f32_param("MaskingBrush/Preset/Spacing") {
        p.masked_brush.spacing = v.clamp(0.01, 5.0);
    }
    if let Some(v) = bool_param("MaskingBrush/Preset/Spacing/Isotropic") {
        p.masked_brush.isotropic_spacing = v;
    }
    // The secondary tip's dynamic options (Size/Ratio/Rotation/Mirror/Scatter
    // and the always-on Opacity/Flow). Keys are under `MaskingBrush/Preset/`;
    // each is enabled ONLY when the preset's `Pressure<Opt>` flag is true.
    {
        let mbp = "MaskingBrush/Preset/";
        let mparam = |k: &str| -> Option<&str> {
            let full = format!("{mbp}{k}");
            let hit = params
                .iter()
                .rev()
                .find(|(kk, _)| *kk == full)
                .map(|(_, v)| v.as_str());
            if hit.is_some() {
                mark_consumed(&full);
            }
            hit
        };
        let mas_bool = |t: &str| t == "1" || t.eq_ignore_ascii_case("true");
        // Sub-option on/off from `Pressure<Opt>` (Krita master switch).
        let sub_on = |opt: &str| mparam(&format!("Pressure{opt}")).map(mas_bool);
        // Sizes/ratios etc. each mapped into the masked option.
        type MaskedOpt = (
            &'static str,
            fn(&mut crita_brush_engine::MaskedBrush) -> &mut CurveOption,
        );
        let masked_opts: [MaskedOpt; 5] = [
            ("Size", |mb| &mut mb.size_option),
            ("Ratio", |mb| &mut mb.ratio_option),
            ("Rotation", |mb| &mut mb.rotation_option),
            ("Scatter", |mb| &mut mb.scatter_option),
            ("Opacity", |mb| &mut mb.opacity_option),
        ];
        for (opt, get) in masked_opts {
            // Opacity/Flow are "not checkable": always active. Size/Ratio/
            // Rotation/Scatter are gated by the preset's `Pressure<Opt>` flag.
            let is_not_checkable = opt == "Opacity" || opt == "Flow";
            let on = sub_on(opt);
            // base opacity slider first (avoids a borrow conflict with `target`).
            if opt == "Opacity" {
                if let Some(v) = mparam("OpacityValue").and_then(|t| t.parse::<f32>().ok()) {
                    p.masked_brush.opacity = norm01(v);
                }
            }
            let had_data =
                map_curve_option_params_into(get(&mut p.masked_brush), &params, opt, mbp);
            let target = get(&mut p.masked_brush);
            if is_not_checkable {
                target.is_checked = true;
                target.strength = 1.0;
                target.strength_min = 0.0;
                target.strength_max = 1.0;
            } else if let Some(on) = on {
                // `Pressure<Opt>` is the master switch.
                target.is_checked = on;
                if !on {
                    target.sensors.clear();
                }
            } else {
                // Krita (`KisKritaSensorPack::read`): a missing `Pressure<Opt>`
                // means the box is UNCHECKED — even when the preset carried a
                // curve/sensor blob for the option. Clear the sensors too so the
                // curve cannot modulate.
                let _ = had_data;
                target.is_checked = false;
                target.sensors.clear();
            }
            // Krita: the Scatter Strength range is 0..5 (500 %); the import must
            // never collapse it back to 1.0.
            if opt == "Scatter" {
                ensure_scatter_range(target);
            }
        }
        // Masked Flow master switch (Krita writes `MaskingBrush/Preset/PressureFlow`).
        // Flow is "not checkable" in the tree, but the switch still gates the
        // curve modulation in real presets; honour it.
        let masked_flow_on = sub_on("Flow");
        // Flow (not checkable in the tree, always active) + its base slider.
        map_curve_option_params_into(&mut p.masked_brush.flow_option, &params, "Flow", mbp);
        if let Some(on) = masked_flow_on {
            p.masked_brush.flow_option.use_curve = on;
            report.mapped_fields.push(format!(
                "masked flow dynamics {}",
                if on { "on" } else { "off" }
            ));
        }
        p.masked_brush.flow_option.is_checked = true;
        p.masked_brush.flow_option.strength = 1.0;
        p.masked_brush.flow_option.strength_min = 0.0;
        p.masked_brush.flow_option.strength_max = 1.0;
        if let Some(v) = mparam("FlowValue").and_then(|t| t.parse::<f32>().ok()) {
            p.masked_brush.flow = norm01(v);
        }
        // Mirror is a MirrorOption: same flow as the primary brush — map the
        // curve/sensors first, THEN re-impose `PressureMirror` as the master
        // switch (false clears the sensors), and read the axis flags.
        map_curve_option_params_into(
            &mut p.masked_brush.mirror_option.option,
            &params,
            "Mirror",
            mbp,
        );
        if let Some(on) = sub_on("Mirror") {
            p.masked_brush.mirror_option.option.is_checked = on;
            if !on {
                p.masked_brush.mirror_option.option.sensors.clear();
            }
        }
        if let Some(v) = mparam("HorizontalMirrorEnabled").map(mas_bool) {
            p.masked_brush.mirror_option.enable_horizontal = v;
        }
        if let Some(v) = mparam("VerticalMirrorEnabled").map(mas_bool) {
            p.masked_brush.mirror_option.enable_vertical = v;
        }
        // Scatter axes.
        if let Some(v) = mparam("Scattering/AxisX").map(mas_bool) {
            p.masked_brush.scatter_x = v;
        }
        if let Some(v) = mparam("Scattering/AxisY").map(mas_bool) {
            p.masked_brush.scatter_y = v;
        }
    }

    // LightnessStrength (Krita: LightnessMap/GradientMap remap strength):
    // the scalar `LightnessStrengthValue` is the base and
    // `PressureLightnessStrength` is the master switch (absent → OFF so a
    // residual curve/sensor bundle cannot enable it by accident). Mapped
    // unconditionally (independent of Texture enabled).
    let lightness_strength_on = bool_param("PressureLightnessStrength");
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

    // ---- texture (real Texture/Pattern/* params) -------------------------
    let tex_enabled = bool_param("Texture/Pattern/Enabled")
        .or_else(|| {
            doc.descendants()
                .find(|n| n.tag_name().name() == "Texture")
                .and_then(|t| t.attribute("isEnabled"))
                .map(|v| v == "true")
        })
        .unwrap_or(false);
    p.texture.enabled = tex_enabled;
    if tex_enabled {
        // `PatternMD5` (base64) / `PatternMD5Sum` (hex) identify the real pattern
        // by CONTENT even when `PatternFileName`/`Name` are empty (SK2/SK3 store
        // only the hash). Resolve by name first, then by MD5.
        let md5_b64 = param("Texture/Pattern/PatternMD5").map(str::to_owned);
        let md5_hex = param("Texture/Pattern/PatternMD5Sum").map(str::to_owned);
        let name = param("Texture/Pattern/PatternFileName")
            .map(str::to_owned)
            .or_else(|| {
                doc.descendants()
                    .find(|n| n.tag_name().name() == "Texture")
                    .and_then(|t| t.attribute("textureName"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        p.texture.strength = f32_param("Texture/Pattern/Strength")
            .or_else(|| f32_of("strength"))
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        // Krita 5+: `Texture/Strength/Value`; legacy `<Texture><strength>`.
        // The scalar slider is the BASE strength; `texture_option.strength` is
        // pinned to 1.0 so the curve (below) does not multiply it a second time
        // (`texture_strength = texture.strength * dynamic`).
        if let Some(v) = f32_param("Texture/Strength/Value") {
            p.texture.strength = norm01(v);
        }
        // Texture Strength curve option (Krita 5 `Texture/Strength/*`): sensors,
        // curve, useSameCurve, curveMode. The preset's `Texture/Strength/Value`
        // (above) is the base; the option's own `strength` stays 1.0.
        // The Texture Strength option's master switch in real Krita 5 presets is
        // the oddly-spelled `PressureTexture/Strength/` (338/396 bundles). Save
        // it as the master
        // switch and re-impose it AFTER `map_curve_option_params_into`, which
        // sets `is_checked = true` whenever any sensor is present — so an OFF
        // switch (with a residual sensor) must win (same pattern as OptSlot and
        // the Masked Brush Flow).
        let tex_strength_on = bool_param("PressureTexture/Strength/");
        if map_curve_option_params_into(&mut p.texture_option, &params, "Strength/", "Texture/") {
            p.texture_option.strength = 1.0;
            p.texture_option.strength_min = 0.0;
            p.texture_option.strength_max = 1.0;
            report
                .mapped_fields
                .push("texture strength dynamics".to_owned());
        }
        if let Some(on) = tex_strength_on {
            p.texture_option.is_checked = on;
            if !on {
                p.texture_option.sensors.clear();
            }
            report.mapped_fields.push(format!(
                "texture strength switch {}",
                if on { "on" } else { "off" }
            ));
        }
        // Scale is a multiplier of the texture's native size (1.00 = 1 texel per
        // canvas px). Krita 5 stores `Texture/Pattern/Scale`, the legacy tag
        // keeps the old name.
        p.texture.scale = f32_param("Texture/Pattern/Scale")
            .or_else(|| f32_of("scale"))
            .unwrap_or(1.0)
            .clamp(0.01, 10.0);
        // Texturing mode (int index or enum name), and the sample adjustments.
        // Krita 5 numbers these exactly as `KisTextureOptionData::TexturingMode`;
        // modes the engine does not model are REPORTED, not silently folded into
        // a wrong mode (the old code misread 2/3 as Darken/Lighten).
        if let Some(v) = param("Texture/Pattern/TexturingMode") {
            let mode = TexturingMode::from_str_or_index(v);
            p.texture.mode = mode;
            // Report EVERY mode the engine does not model faithfully (not just
            // Lightness/Gradient). `is_supported()` is the single source of
            // truth shared with the engine, so the still-unported modes
            // (ColorDodge, LinearDodge/Burn, the Photoshop hard mixes) are
            // reported too instead of being silently treated as "mapped".
            if mode.is_supported() {
                report.mapped_fields.push("texture mode".to_owned());
            } else {
                report
                    .unsupported_fields
                    .push(format!("Texture/Pattern/TexturingMode ({})", mode.label()));
            }
        }
        // Krita writes `UseSoftTexturing`; accept the older `SoftTexturing` too.
        if let Some(v) = bool_param("Texture/Pattern/UseSoftTexturing")
            .or_else(|| bool_param("Texture/Pattern/SoftTexturing"))
        {
            p.texture.soft_texturing = v;
        }
        if let Some(v) = f32_param("Texture/Pattern/Brightness") {
            p.texture.brightness = v.clamp(-1.0, 1.0);
        }
        if let Some(v) = f32_param("Texture/Pattern/Contrast") {
            p.texture.contrast = v.clamp(0.0, 2.0);
        }
        if let Some(v) = f32_param("Texture/Pattern/NeutralPoint") {
            p.texture.neutral_point = norm01(v);
        }
        if let Some(v) = param("Texture/Pattern/CutoffPolicy") {
            p.texture.cutoff_policy = CutoffPolicy::from_str_or_index(v);
        }
        if let Some(v) = param("Texture/Pattern/CutoffLeft").and_then(|t| t.parse::<f32>().ok()) {
            p.texture.cutoff_left = v.clamp(0.0, 255.0) as u8;
        }
        if let Some(v) = param("Texture/Pattern/CutoffRight").and_then(|t| t.parse::<f32>().ok()) {
            p.texture.cutoff_right = v.clamp(0.0, 255.0) as u8;
        }
        // Offsets: two DISTINCT fields in Krita. `Texture/Pattern/OffsetX/Y` is
        // the slider value (fixed offset); `Texture/Pattern/MaximumOffsetX/Y` is
        // the per-stroke random spread used only when `isRandomOffsetX/Y` is on.
        // Keep them separate (the old code overwrote the slider with the max).
        p.texture.offset = (
            f32_param("Texture/Pattern/OffsetX").unwrap_or(0.0),
            f32_param("Texture/Pattern/OffsetY").unwrap_or(0.0),
        );
        p.texture.max_offset = (
            f32_param("Texture/Pattern/MaximumOffsetX").unwrap_or(0.0),
            f32_param("Texture/Pattern/MaximumOffsetY").unwrap_or(0.0),
        );
        p.texture.random_offset_x = bool_param("Texture/Pattern/isRandomOffsetX").unwrap_or(false);
        p.texture.random_offset_y = bool_param("Texture/Pattern/isRandomOffsetY").unwrap_or(false);
        if let Some(v) = bool_param("Texture/Pattern/Invert") {
            p.texture.invert = v;
        }
        // Krita writes `AutoInvertOnErase`; accept `AutoInvertForEraser` too.
        if let Some(v) = bool_param("Texture/Pattern/AutoInvertOnErase")
            .or_else(|| bool_param("Texture/Pattern/AutoInvertForEraser"))
        {
            p.texture.auto_invert_for_eraser = v;
        }
        let mut resolved = false;
        if !name.is_empty() {
            if let Some(bitmap) = resolve_texture(catalog, &name) {
                p.texture.bitmap = Some(bitmap);
                report.mapped_fields.push(format!("texture: {name}"));
                resolved = true;
            }
        }
        if !resolved {
            if let Some((bitmap, label)) =
                resolve_texture_by_md5(catalog, md5_b64.as_deref(), md5_hex.as_deref())
            {
                p.texture.bitmap = Some(bitmap);
                report
                    .mapped_fields
                    .push(format!("texture by md5: {label}"));
                resolved = true;
            }
        }
        if !resolved {
            // Honest: never silently paint with the Checker placeholder — warn
            // so a missing/empty texture reference is visible (UI banner shows it).
            let what = match (&md5_b64, &md5_hex, &name) {
                (Some(m), _, _) if !m.is_empty() => format!("md5 {m}"),
                (_, Some(h), _) if !h.is_empty() => format!("md5sum {h}"),
                (_, _, n) if !n.is_empty() => format!("'{n}'"),
                _ => "empty reference".to_owned(),
            };
            p.texture.pattern = TexturePattern::Checker;
            report
                .warnings
                .push(format!("texture not found ({what}); using Checker"));
        }
    }

    // ---- stabilisation / airbrush ---------------------------------------
    let smoothing = param("smoothingType").and_then(|t| t.trim().parse::<i32>().ok());
    if let Some(kind) = smoothing {
        p.stabilization = map_stabilization_params(&params, kind);
        if kind > 0 {
            report.mapped_fields.push("stabilizer".to_owned());
        }
    } else if doc
        .descendants()
        .any(|n| n.tag_name().name() == "Stabilizer")
    {
        p.stabilization = map_stabilization(&doc);
        report.mapped_fields.push("stabilizer".to_owned());
    }

    // Color mix (Crita extension / legacy).
    if let Some(v) = text_of("ColorMixMode") {
        p.color_mix_mode = match v.to_ascii_lowercase().as_str() {
            "spectral" => ColorMixMode::Spectral,
            "pbm" | "pigment" => ColorMixMode::Pbm,
            _ => ColorMixMode::None,
        };
        report.mapped_fields.push(format!("color_mix: {v}"));
    }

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
        let ab_enabled = bool_param("AirbrushOption/isAirbrushing");
        let ps_enabled = bool_param("PaintOpSettings/isAirbrushing");
        let legacy_enabled = bool_param("airbrushEnabled");
        let ab_rate_ms = f32_param("AirbrushOption/rate");
        let ps_rate_ms = f32_param("PaintOpSettings/rate");
        let legacy_rate_hz = f32_param("airbrushRate").or_else(|| f32_of("Rate"));
        let ps_ignore = bool_param("PaintOpSettings/ignoreSpacing");
        let ab_ignore = bool_param("AirbrushOption/ignoreSpacing");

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
            let mut airbrush = p.airbrush;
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

    // ---- report unsupported (present but no pixel-engine equivalent) -----

    // Precision (Krita `KisPrecisionOption`): read for real (not always the
    // default). `KisPrecisionOption/precisionLevel` (1..=5) and
    // `KisPrecisionOption/AutoPrecisionEnabled`.
    {
        let mut precision = p.precision;
        // Real Krita presets write BOTH the correct and the typo'd
        // `KisPresisionOption` key; read both so neither is left unconsumed.
        let level_correct = f32_param("KisPrecisionOption/precisionLevel");
        let level_typo = f32_param("KisPresisionOption/precisionLevel");
        if let Some(level) = level_correct
            .or(level_typo)
            .or_else(|| f32_param("BrushPrecision"))
        {
            precision.level = (level.round() as i64).clamp(1, 5) as u8;
        }
        let auto_correct = bool_param("KisPrecisionOption/AutoPrecisionEnabled");
        let auto_typo = bool_param("KisPresisionOption/AutoPrecisionEnabled");
        if let Some(auto) = auto_correct
            .or(auto_typo)
            .or_else(|| bool_param("useAutoPrecision"))
            .or_else(|| bool_param("KisPrecisionOption/useAutoPrecision"))
        {
            precision.auto = auto;
        }
        p.precision = precision;
    }

    // Sharpness softness (Krita `Sharpness/softness`, 0..=100).
    if let Some(v) = f32_param("Sharpness/softness") {
        p.sharpness_softness = v.clamp(0.0, 100.0) as u8;
        report.mapped_fields.push("sharpness softness".to_owned());
    }

    // ---- unmapped-key audit + unsupported -------------------------------
    let consumed = take_consumed_keys();
    report_unsupported(&params, &doc, &mut report, &consumed, is_pixel);
    finish_key_audit(&params, &mut report, consumed);
    if !is_pixel {
        report
            .unsupported_fields
            .push(format!("paintop '{paintop_id}' (non-pixel)"));
    }
    Ok((p, report))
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
    let cleaned = strip_doctype(xml);
    let doc = roxmltree::Document::parse(&cleaned).ok()?;
    doc.root_element().attribute("name").map(str::to_owned)
}

/// Whether `id` is one of the Pixel-Brush paintop ids Krita uses.
pub fn is_pixel_paintop(id: &str) -> bool {
    PAINTBRUSH_IDS.iter().any(|p| p.eq_ignore_ascii_case(id))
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
    } else {
        preset_paintop.is_some_and(|id| id.eq_ignore_ascii_case(active_engine_id))
    }
}

#[cfg(test)]
mod tests;
