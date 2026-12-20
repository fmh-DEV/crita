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

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use crita_brush_engine::{
    BrushApplication, BrushTip, BrushType, ColorMixMode, CubicCurve, CurveMode, CurveOption,
    CutoffPolicy, MaskType, MaskingCompositeOp, PaintingMode, PixelBrushParams, SensorData,
    SensorId, Stabilization, TexturePattern, TexturingMode, TipShape,
};

use crate::{AssetId, Catalog};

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

thread_local! {
    /// Keys of the `<param>`s consumed during the CURRENT `map_preset_xml` call.
    /// A thread-local (not a parameter) because the nested curve-option/blob
    /// helpers take `&[(String, String)]`; the audit must see what THEY read too.
    static CONSUMED_KEYS: RefCell<Option<HashSet<String>>> = const { RefCell::new(None) };
}

/// Marks `key` as consumed by the current import (no-op outside an import).
fn mark_consumed(key: &str) {
    CONSUMED_KEYS.with(|c| {
        if let Some(set) = c.borrow_mut().as_mut() {
            set.insert(key.to_owned());
        }
    });
}

/// Marks `key` consumed only when it exists in `params` (so a defaulted or
/// legacy-absent key is not "claimed").
fn mark_consumed_if_present(params: &[(String, String)], key: &str) {
    if params.iter().any(|(k, _)| k == key) {
        mark_consumed(key);
    }
}

/// Collects the current thread-local consumed keys into `report.unmapped_keys`
/// (vs. `report.recognized_keys`) and clears the tracker. Always runs, even if
/// the caller returns early.
fn finish_key_audit(
    params: &[(String, String)],
    report: &mut KppImportReport,
    consumed: HashSet<String>,
) {
    let present: BTreeSet<&str> = params.iter().map(|(k, _)| k.as_str()).collect();
    let recognized: BTreeSet<&str> = report.recognized_keys.iter().map(String::as_str).collect();
    let mut unmapped: BTreeSet<String> = BTreeSet::new();
    for key in present {
        if !consumed.contains(key) && !recognized.contains(key) {
            unmapped.insert(key.to_owned());
        }
    }
    report.unmapped_keys = unmapped.into_iter().collect();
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
pub fn map_preset_xml(
    xml: &str,
    catalog: &mut Catalog,
    name_hint: Option<&str>,
) -> Result<(PixelBrushParams, KppImportReport), KppError> {
    let cleaned = strip_doctype(xml);
    let doc = roxmltree::Document::parse(&cleaned).map_err(|e| KppError::BadXml(e.to_string()))?;
    // Reset the per-import consumption tracker (see `mark_consumed`).
    CONSUMED_KEYS.with(|c| *c.borrow_mut() = Some(HashSet::new()));
    let root = doc.root_element();
    let mut report = KppImportReport::default();
    let mut p = PixelBrushParams::default();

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
        let mut scratch = PixelBrushParams::default();
        map_brush_definition(inner, catalog, &mut scratch, &mut report);
        p.masked_brush.brush_type = scratch.brush_type;
        p.masked_brush.tip = scratch.tip;
        p.masked_brush.sampled = scratch.sampled;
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
            } else if had_data {
                // No explicit `Pressure<Opt>` flag but the option carried a
                // curve/sensor → leave the option ON (don't force it off).
            } else {
                // No data for the option at all → OFF (engine default is OFF).
                target.is_checked = false;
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
            // truth shared with the engine, so the blend-library modes
            // (ColorDodge/Burn, LinearDodge/Burn), the Photoshop hard mixes and
            // LinearHeightPhotoshop are reported too instead of being silently
            // treated as "mapped".
            if mode.is_supported() {
                report.mapped_fields.push("texture mode".to_owned());
            } else {
                report
                    .unsupported_fields
                    .push(format!("Texture/Pattern/TexturingMode ({})", mode.label()));
            }
        }
        if let Some(v) = bool_param("Texture/Pattern/SoftTexturing") {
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
        if let Some(v) = bool_param("Texture/Pattern/AutoInvertForEraser") {
            p.texture.auto_invert_for_eraser = v;
        }
        if !name.is_empty() {
            if let Some(bitmap) = resolve_texture(catalog, &name) {
                p.texture.bitmap = Some(bitmap);
                report.mapped_fields.push(format!("texture: {name}"));
            } else {
                report.warnings.push(format!("texture '{name}' not found"));
            }
        } else {
            p.texture.pattern = TexturePattern::Checker;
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
            // distance spacing when the airbrush is on.
            if let Some(ig) = ignore {
                airbrush.override_spacing = ig;
            }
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
    let consumed = CONSUMED_KEYS
        .with(|c| c.borrow_mut().take())
        .unwrap_or_default();
    report_unsupported(&params, &doc, &mut report, &consumed);
    finish_key_audit(&params, &mut report, consumed);
    if !is_pixel {
        report
            .unsupported_fields
            .push(format!("paintop '{paintop_id}' (non-pixel)"));
    }
    Ok((p, report))
}

/// Color-dynamics slots (Krita KisColorfulBrush / KisHSVOption tests in the
/// engine). Mapped like OptSlot but touching `p.color_dynamics` fields.
#[derive(Clone, Copy)]
enum ColorDynSlot {
    Darken,
    Mix,
    Hsv,
    Sat,
    Val,
}

impl ColorDynSlot {
    fn label(self) -> &'static str {
        match self {
            ColorDynSlot::Darken => "Darken",
            ColorDynSlot::Mix => "Mix",
            ColorDynSlot::Hsv => "Hue",
            ColorDynSlot::Sat => "Saturation",
            ColorDynSlot::Val => "Value",
        }
    }
}

fn color_dyn_slot_mut(
    p: &mut PixelBrushParams,
    slot: ColorDynSlot,
) -> &mut crita_brush_engine::CurveOption {
    match slot {
        ColorDynSlot::Darken => &mut p.color_dynamics.darken,
        ColorDynSlot::Mix => &mut p.color_dynamics.mix,
        ColorDynSlot::Hsv => &mut p.color_dynamics.hsv,
        ColorDynSlot::Sat => &mut p.color_dynamics.sat,
        ColorDynSlot::Val => &mut p.color_dynamics.val,
    }
}

/// A slot in `PixelBrushParams` a curve option maps into.
#[derive(Clone, Copy)]
enum OptSlot {
    Size,
    Opacity,
    Flow,
    Spacing,
    Ratio,
    Softness,
    Rotation,
    Scatter,
    Sharpness,
}

fn slot_mut(p: &mut PixelBrushParams, slot: OptSlot) -> &mut CurveOption {
    match slot {
        OptSlot::Size => &mut p.size_option,
        OptSlot::Opacity => &mut p.opacity_option,
        OptSlot::Flow => &mut p.flow_option,
        OptSlot::Spacing => &mut p.spacing_option,
        OptSlot::Ratio => &mut p.ratio_option,
        OptSlot::Softness => &mut p.softness_option,
        OptSlot::Rotation => &mut p.rotation_option,
        OptSlot::Scatter => &mut p.scatter_option,
        OptSlot::Sharpness => &mut p.sharpness_option,
    }
}

/// Sensor param key prefixes → `SensorId`, for `<Sensor><Opt>` param names.
const SENSOR_PREFIXES: &[(&str, SensorId)] = &[
    ("Pressure", SensorId::Pressure),
    ("PressureIn", SensorId::PressureIn),
    ("TangentialPressure", SensorId::TangentialPressure),
    ("DrawingAngle", SensorId::DrawingAngle),
    ("XTilt", SensorId::XTilt),
    ("YTilt", SensorId::YTilt),
    ("TiltDirection", SensorId::TiltDirection),
    ("TiltElevation", SensorId::TiltElevation),
    ("Rotation", SensorId::Rotation),
    ("FuzzyPerDab", SensorId::FuzzyPerDab),
    ("FuzzyPerStroke", SensorId::FuzzyPerStroke),
    ("Speed", SensorId::Speed),
    ("Fade", SensorId::Fade),
    ("Distance", SensorId::Distance),
    ("Time", SensorId::Time),
    ("Perspective", SensorId::Perspective),
];

/// Enforces the Krita Scatter range: `strength_max` must be at least 5.0 (the
/// 0..500 % slider), so `size_like_value` never truncates dynamics above 100 %
/// and the UI slider shows the full range.
fn ensure_scatter_range(opt: &mut CurveOption) {
    opt.strength_max = opt.strength_max.max(5.0);
    if opt.strength > opt.strength_max {
        opt.strength = opt.strength_max;
    }
}

/// Reads an option's `<Opt>UseCurve` / `<Opt>CurveMode` / `<Opt>Strength` /
/// `<Curve><Opt>` / `<Sensor><Opt>` params into `p`. Returns true if any was set.
fn map_curve_option_params(
    params: &[(String, String)],
    p: &mut PixelBrushParams,
    opt: &str,
    slot: OptSlot,
) -> bool {
    map_curve_option_params_into(slot_mut(p, slot), params, opt, "")
}

/// Maps one option's curve params into `target`, reading keys under `key_prefix`
/// (e.g. `"MaskingBrush/Preset/"` for the secondary tip; `""` for the primary).
/// Handles real Krita 5 key shapes: `<key_prefix><Opt>UseCurve`,
/// `<key_prefix><Opt>UseSameCurve`, `<key_prefix><Opt>curveMode`,
/// `<key_prefix><Opt>Value`, `<key_prefix><Opt>commonCurve`,
/// `<key_prefix><Sensor><Opt>` (per-sensor activity) and (when use_same_curve is
/// false) `<key_prefix><Sensor><Opt>UseCurve` + `<key_prefix><Sensor><Opt>Curve`
/// for the per-sensor curves. Returns true if anything was read.
fn map_curve_option_params_into(
    target: &mut CurveOption,
    params: &[(String, String)],
    opt: &str,
    key_prefix: &str,
) -> bool {
    let lookup = |key: &str| -> Option<&str> {
        let full = format!("{key_prefix}{key}");
        let hit = params
            .iter()
            .rev()
            .find(|(k, _)| *k == full)
            .map(|(_, v)| v.as_str());
        if hit.is_some() {
            mark_consumed(&full);
        }
        hit
    };
    // Case-insensitive lookup for a key under the prefix, trying each candidate
    // suffix in order (real Krita 5 spelling first, then legacy variants).
    let lookup_ci = |suffixes: &[&str]| -> Option<&str> {
        for suffix in suffixes {
            let full = format!("{key_prefix}{suffix}");
            if let Some((k, v)) = params
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(&full))
            {
                mark_consumed(k);
                return Some(v.as_str());
            }
        }
        None
    };
    let param = |key: &str| lookup(key);
    let as_bool = |t: &str| t == "1" || t.eq_ignore_ascii_case("true");
    let mut any = false;
    let use_curve = param(&format!("{opt}UseCurve")).map(as_bool);
    let use_same = param(&format!("{opt}UseSameCurve")).map(as_bool);
    let curve_mode = param(&format!("{opt}curveMode"))
        .or_else(|| param(&format!("{opt}CurveMode")))
        .and_then(|t| t.trim().parse::<i32>().ok());
    // Real Krita 5 uses `<Opt>Value`; legacy used `<Opt>Strength`.
    // Opacity/Flow are "not checkable" and their `<Opt>Value` is a 0..=255 or
    // 0..=1 scalar (the base value), NOT a curve strength — normalize it so it
    // never lands in `strength` as e.g. 128.0 (double/base gotcha).
    let norm01 = |v: f64| {
        if v > 1.0 {
            (v / 255.0).clamp(0.0, 1.0)
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let raw_strength = param(&format!("{opt}Value"))
        .or_else(|| param(&format!("{opt}Strength")))
        .and_then(|t| t.parse::<f64>().ok());
    // Opacity/Flow are always a 0..1 multiplier (their `Value` may arrive as
    // 0..255 in some presets). The ColorDynamics options (Darken/Mix/h/s/v) and
    // the other curve options are already stored 0..1 by Krita 5: a scan of the
    // real `.kpp` set shows DarkenValue/MixValue always 1.0 and hValue/sValue/
    // vValue within 0.18..1.0 — never 0..100 or 0..255 — so they are passed
    // through unchanged. `color_dynamics_value_range_is_0_1` locks this.
    let strength = raw_strength.map(|v| {
        if opt == "Opacity" || opt == "Flow" {
            norm01(v)
        } else {
            v
        }
    });
    // The shared curve is `commonCurve` (Krita 5) or `Curve<Opt>` (legacy).
    // `<Opt>commonCurve` is accepted case-insensitively (`CommonCurve`).
    let common_curve = lookup_ci(&[&format!("{opt}commonCurve"), &format!("{opt}CommonCurve")])
        .or_else(|| param(&format!("Curve{opt}")));

    // ---- sensors from the `<Opt>Sensor` blob (Krita 5, authoritative) ------
    let sensor_blob = param(&format!("{opt}Sensor"));
    let blob_sensors: Vec<(SensorId, Option<CubicCurve>, bool)> =
        sensor_blob.map(sensors_from_blob).unwrap_or_default();
    // A real (non-identity) curve on an ACTIVE sensor is the one we promote as
    // the common curve; only when no active sensor carries one do we fall back
    // to an inactive sensor's curve (explained at the promotion site below).
    let active_curve = blob_sensors
        .iter()
        .find(|(_, c, active)| *active && c.as_ref().is_some_and(|cv| !cv.is_identity()));
    let inactive_curve = blob_sensors
        .iter()
        .find(|(_, c, active)| !*active && c.as_ref().is_some_and(|cv| !cv.is_identity()));
    let promoted_curve = active_curve.or(inactive_curve);
    let blob_has_valid = promoted_curve.is_some();

    // ---- legacy `<Sensor><Opt>` prefix flags ------------------------------
    // `Pressure<Opt>` is NOT a sensor flag: in Krita 5 it is the option's
    // master switch (`isChecked`), already handled by the caller. Treat it as a
    // legacy Pressure *fallback* only when no explicit sensor list exists.
    let mut prefix_sensors: Vec<SensorData> = Vec::new();
    let mut any_non_pressure_flag = false;
    for (prefix, sid) in SENSOR_PREFIXES {
        if *sid == SensorId::Pressure {
            continue;
        }
        if let Some(v) = param(&format!("{prefix}{opt}")) {
            if as_bool(v) {
                let mut sd = SensorData::new(*sid);
                sd.is_active = true;
                prefix_sensors.push(sd);
                any_non_pressure_flag = true;
                any = true;
            }
        }
    }
    let has_explicit_list = !blob_sensors.is_empty() || any_non_pressure_flag;

    // Build the final sensor list. When the preset names an explicit list, it
    // REPLACES `target.sensors` (whose defaults, e.g. Size's seeded Pressure,
    // would otherwise linger). Otherwise keep the existing defaults.
    let mut replaced = false;
    if !blob_sensors.is_empty() {
        let mut list: Vec<SensorData> = Vec::new();
        for (sid, curve, active) in &blob_sensors {
            let mut sd = SensorData::new(*sid);
            sd.is_active = *active;
            if let Some(cv) = curve {
                sd.curve = cv.clone();
            }
            list.push(sd);
        }
        target.sensors = list;
        replaced = true;
        any = true;
    }
    // Legacy fallback: `Pressure<Opt>=true` only when there is no explicit
    // sensor list at all (no `<Opt>Sensor` blob, no `<Sensor><Opt>` flag).
    if !has_explicit_list {
        if let Some(true) = param(&format!("Pressure{opt}")).map(as_bool) {
            let mut sd = SensorData::new(SensorId::Pressure);
            sd.is_active = true;
            if let Some(existing) = target
                .sensors
                .iter_mut()
                .find(|e| e.id == SensorId::Pressure)
            {
                existing.is_active = true;
            } else {
                target.sensors.push(sd);
            }
            any = true;
        }
    }

    if any_non_pressure_flag {
        if !replaced {
            target.sensors = prefix_sensors;
        } else {
            for sd in prefix_sensors {
                if let Some(existing) = target.sensors.iter_mut().find(|e| e.id == sd.id) {
                    existing.is_active = true;
                } else {
                    target.sensors.push(sd);
                }
            }
        }
        any = true;
    }
    if let Some(u) = use_curve {
        target.use_curve = u;
        any = true;
    }
    if let Some(u) = use_same {
        target.use_same_curve = u;
        any = true;
    }
    if let Some(m) = curve_mode {
        target.curve_mode = CurveMode::from_int(m);
        any = true;
    }
    if let Some(s) = strength {
        target.strength = s;
        any = true;
    }
    if let Some(c) = common_curve {
        if !c.trim().is_empty() {
            target.common_curve = CubicCurve::from_string(c);
            any = true;
        }
    }
    // If no shared curve is set but the option shares one curve and a parsed
    // `…Sensor` carries a real `<curve>`, adopt it as the common curve so the
    // UI (`dynamics_tab`) and the engine (`sensors`) display/apply it.
    // Prefer an ACTIVE sensor's curve; fall back to an inactive one only when
    // NO active sensor has a non-identity curve.
    if common_curve.map(|c| c.trim().is_empty()).unwrap_or(true)
        && target.use_same_curve
        && blob_has_valid
    {
        if let Some((_, Some(cv), _)) = promoted_curve {
            target.common_curve = cv.clone();
            any = true;
        }
    }

    // `use_same_curve = false` → each curve stays on its own `SensorData`
    // (already set from the blob); nothing to collapse.
    if !target.sensors.is_empty() {
        target.is_checked = true;
    }
    any
}

/// Maps a Krita sensor blob string (an id) to a `SensorId`. Supports the real
/// Krita ids plus legacy aliases and both double and single quotes.
fn map_sensor_id(id: &str) -> Option<SensorId> {
    let id = id
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    match id.as_str() {
        // fuzzy lives in *two* sensors; `sensor_id_from_blob` intentionally
        // resolves the plain "fuzzy" id to FuzzyPerDab (the per-dab random).
        "fuzzy" | "fuzzyperdab" | "fuzzydab" => Some(SensorId::FuzzyPerDab),
        "fuzzystroke" | "fuzzyperstroke" => Some(SensorId::FuzzyPerStroke),
        "ascension" | "tiltdirection" => Some(SensorId::TiltDirection),
        "declination" | "tiltelevation" => Some(SensorId::TiltElevation),
        "tangentialpressure" => Some(SensorId::TangentialPressure),
        "pressurein" => Some(SensorId::PressureIn),
        "drawingangle" => Some(SensorId::DrawingAngle),
        "xtilt" => Some(SensorId::XTilt),
        "ytilt" => Some(SensorId::YTilt),
        "pressure" => Some(SensorId::Pressure),
        "rotation" => Some(SensorId::Rotation),
        "distance" => Some(SensorId::Distance),
        "perspective" => Some(SensorId::Perspective),
        "speed" => Some(SensorId::Speed),
        "fade" => Some(SensorId::Fade),
        "time" => Some(SensorId::Time),
        _ => None,
    }
}

/// The primary `SensorId` named in a `<params id="pressure">…</params>` blob.
/// Kept as a small convenience wrapper over [`sensors_from_blob`] (only the
/// tests use it; the importer calls `sensors_from_blob` directly).
#[cfg(test)]
fn sensor_id_from_blob(blob: &str) -> Option<SensorId> {
    sensors_from_blob(blob)
        .into_iter()
        .next()
        .map(|(id, _, _)| id)
}

/// Parses a Krita sensor blob into `(SensorId, curve?, is_active)` entries.
///
/// Reads an XML attribute value (`name="…"` or `name='…'`) from a raw element
/// slice. Used by the textual fallback to recover `is_active` without a parser.
fn find_attr_value<'a>(slice: &'a str, name: &str) -> Option<&'a str> {
    let mut idx = 0;
    while let Some(pos) = slice[idx..].find(name) {
        let abs = idx + pos;
        idx = abs + name.len();
        // Must be preceded by whitespace/`<` and followed by optional spaces + `=`
        // so `is_active` does not match e.g. `not_is_active`.
        let before_ok = abs == 0
            || slice[..abs]
                .chars()
                .last()
                .map(|c| c.is_whitespace() || c == '<')
                .unwrap_or(true);
        let after = slice[idx..].trim_start();
        if before_ok {
            if let Some(rest) = after.strip_prefix('=') {
                let rest = rest.trim_start();
                if let Some(b) = rest.strip_prefix('"') {
                    if let Some(end) = b.find('"') {
                        return Some(&b[..end]);
                    }
                } else if let Some(b) = rest.strip_prefix('\'') {
                    if let Some(end) = b.find('\'') {
                        return Some(&b[..end]);
                    }
                }
            }
        }
    }
    None
}

/// Handles:
/// - `<params id="sensorslist">` with nested `<params id="…">` children (each
///   may carry `is_active` and a `<curve>`);
/// - a single `<params id="…">` with its `<curve>`;
/// - single/double quotes and whitespace inside the curves.
///
/// A textual fallback (regex-free scan for `id="…"`) is used only when the XML
/// fails to parse.
fn sensors_from_blob(blob: &str) -> Vec<(SensorId, Option<CubicCurve>, bool)> {
    let mut out: Vec<(SensorId, Option<CubicCurve>, bool)> = Vec::new();
    let cleaned = strip_doctype(blob);
    if let Ok(doc) = roxmltree::Document::parse(cleaned.trim()) {
        // Real Krita 5 `sensorslist` blobs use `<ChildSensor id="…">` children;
        // single-sensor blobs use `<params id="…">`. Accept both tag names so
        // the tree path handles `SK2-06`-style presets (instead of always
        // falling into the textual fallback).
        let is_params =
            |n: &roxmltree::Node<'_, '_>| matches!(n.tag_name().name(), "params" | "ChildSensor");
        // A `<params>`/`<ChildSensor>` whose id is a real sensor.
        let mut collect = |n: roxmltree::Node<'_, '_>| {
            let Some(id_attr) = n.attribute("id") else {
                return;
            };
            let Some(sid) = map_sensor_id(id_attr) else {
                return;
            };
            let active = n
                .attribute("is_active")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(true);
            let curve = n
                .children()
                .find(|c| c.tag_name().name() == "curve")
                .and_then(|c| c.text())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(CubicCurve::from_string);
            out.push((sid, curve, active));
        };
        // Any `<params>` node carrying a sensor id (covers both the single-blob
        // and the sensorslist-with-children shapes; the outer `sensorslist`
        // itself does not map to an id, so it is skipped).
        for n in doc.descendants().filter(is_params) {
            collect(n);
        }
        if !out.is_empty() {
            return out;
        }
    }
    // Textual fallback: scan every `id="…"` / `id='…'` and pair it with the
    // nearest following `<curve>…</curve>`.
    let mut rest = blob;
    while let Some(pos) = rest.find("id=") {
        let after = &rest[pos + 3..];
        let after = after.trim_start();
        let (quote, body) = if let Some(b) = after.strip_prefix('"') {
            ('"', b)
        } else if let Some(b) = after.strip_prefix('\'') {
            ('\'', b)
        } else {
            rest = &after[after.len().min(1)..];
            continue;
        };
        let Some(endq) = body.find(quote) else {
            break;
        };
        let id = &body[..endq];
        let consumed = &body[endq + 1..];
        // Restrict the `<curve>`/`is_active` search to THIS element: stop at the
        // first closing tag / self-closing `/>` / the next opening tag of either
        // shape (`<params>` or `<ChildSensor>`). Otherwise a sensor with no
        // `<curve>` (e.g. `<ChildSensor id="fuzzy"></ChildSensor>`) would steal
        // the curve of the following sibling.
        let scope = {
            let mut end = consumed.len();
            for delim in [
                "</params>",
                "</ChildSensor>",
                "/>",
                "<params",
                "<ChildSensor",
            ] {
                if let Some(p) = consumed.find(delim) {
                    end = end.min(p);
                }
            }
            &consumed[..end]
        };
        if let Some(sid) = map_sensor_id(id) {
            let curve = scope
                .find("<curve>")
                .and_then(|cs| {
                    let after_c = &scope[cs + 7..];
                    after_c.find("</curve>").map(|ce| after_c[..ce].trim())
                })
                .filter(|t| !t.is_empty())
                .map(CubicCurve::from_string);
            // Preserve `is_active` (the textual fallback used to always say
            // `true`, losing an inactive sibling's flag).
            let active = match find_attr_value(scope, "is_active") {
                Some(v) => !(v == "0" || v.eq_ignore_ascii_case("false")),
                None => true,
            };
            out.push((sid, curve, active));
        }
        rest = consumed;
    }
    out
}

/// Maps the escaped inner `<Brush>` XML of `brush_definition`.
fn map_brush_definition(
    inner: &str,
    catalog: &mut Catalog,
    p: &mut PixelBrushParams,
    report: &mut KppImportReport,
) {
    // Krita prefixes the brush XML with a `<!DOCTYPE Brush>` — roxmltree
    // refuses documents with a DTD, so strip the prolog before parsing.
    let cleaned = strip_doctype(inner);
    let Ok(doc) = roxmltree::Document::parse(&cleaned) else {
        report
            .warnings
            .push("brush_definition: unparsable inner XML".to_owned());
        return;
    };
    let Some(brush) = doc.descendants().find(|n| n.tag_name().name() == "Brush") else {
        report
            .warnings
            .push("brush_definition: no <Brush>".to_owned());
        return;
    };
    let btype = brush.attribute("type").unwrap_or("");
    let filename = brush.attribute("filename").unwrap_or("");
    let spacing = brush
        .attribute("spacing")
        .and_then(|s| s.parse::<f32>().ok());
    // Krita stores `<Brush angle>` in RADIANS (e.g. 0.174533 = 10°, 1.5708 = 90°),
    // not degrees — so it is assigned to `tip.angle` (already radians) as-is.
    let angle_rad = brush.attribute("angle").and_then(|s| s.parse::<f32>().ok());
    let scale = brush.attribute("scale").and_then(|s| s.parse::<f32>().ok());

    let is_gbr = filename.to_ascii_lowercase().ends_with(".gbr");
    let is_gih = filename.to_ascii_lowercase().ends_with(".gih");
    let is_png = filename.to_ascii_lowercase().ends_with(".png");
    let predefined = matches!(btype, "gbr_brush" | "png_brush" | "gih_brush")
        || !filename.is_empty()
        || is_gbr
        || is_gih
        || is_png;

    if predefined {
        let application = map_brush_application(&brush);
        // Krita's predefined size = `scale` × the tip's NATURAL diameter (max of
        // width/height of the decoded bitmap), NOT the default brush size (24).
        // Track whether the tip really resolved so a missing tip falls back to
        // the old default instead of scaling a leftover 1x1 dot.
        let mut resolved = false;
        match resolve_tip_with_app(catalog, filename, application) {
            Some((sampled, name)) => {
                p.sampled = sampled;
                p.brush_type = BrushType::Predefined;
                resolved = true;
                report.mapped_fields.push(format!("tip: {btype} {name}"));
                // Multi-frame `.gih` (image hose): only cell 0 is imported today.
                // Don't pretend full support — surface it (v1 keeps scope tight).
                if is_gih {
                    if let Some(meta) = find_asset_by_name(catalog, filename, |k| k.is_tip()) {
                        if let Ok(bytes) = std::fs::read(&meta.source) {
                            if let Some(n) = crate::format::gih_cell_count(&bytes) {
                                if n > 1 {
                                    report.unsupported_fields.push(format!(
                                        "gih multi-frame ({n} cells; only cell 0 imported)"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            None => report
                .warnings
                .push(format!("tip '{filename}' not found in catalog")),
        }
        if let Some(sp) = spacing {
            // Krita spacing on <Brush> is a fraction already.
            p.spacing = sp.clamp(0.01, 5.0);
        }
        if let Some(sc) = scale {
            if sc > 0.0 {
                let base = if resolved {
                    let (w, h) = (p.sampled.bitmap.width, p.sampled.bitmap.height);
                    w.max(h).max(1) as f32
                } else {
                    // No tip decoded: keep the default-relative behaviour.
                    p.size
                };
                p.size = (base * sc).clamp(1.0, 1000.0);
            }
        }
        if let Some(a) = angle_rad {
            p.tip.angle = a;
        }
        return;
    }

    // auto_brush (or a MaskGenerator-bearing Brush): map the generator.
    p.brush_type = BrushType::Auto;
    // Krita's per-MaskGenerator default for `antialiasEdges` is FALSE (the
    // attribute is only written when on). `BrushTip::default()` is `true` (a
    // sensible app default for a NEW brush), so reset it here before reading the
    // generator — otherwise a preset with no `antialiasEdges` (e.g. the Opaque
    // Brush) shows Anti-alias checked when Krita shows it off.
    p.tip.antialias = false;
    // Krita keeps `density`/`randomness` on the `<Brush>` element (not the
    // MaskGenerator): `density` (0..1, e.g. 0.7 = 70%) gives the grainy tip and
    // `randomness` (0..1) randomises coverage per cell. Map both so a preset
    // like SK2-03 (density 0.7) reproduces the granular tip.
    if let Some(v) = brush
        .attribute("density")
        .and_then(|s| s.parse::<f32>().ok())
    {
        p.tip.density = v.clamp(0.0, 1.0);
    }
    if let Some(v) = brush
        .attribute("randomness")
        .and_then(|s| s.parse::<f32>().ok())
    {
        p.tip.randomness = v.clamp(0.0, 1.0);
    }
    if let Some(mg) = brush
        .descendants()
        .find(|n| n.tag_name().name() == "MaskGenerator")
    {
        map_auto_tip(mg, &mut p.tip);
        if let Some(d) = mg.attribute("diameter").and_then(|s| s.parse::<f32>().ok()) {
            p.size = d.clamp(1.0, 1000.0);
        }
        // Some presets put density/randomness on the MaskGenerator instead.
        if let Some(v) = mg.attribute("density").and_then(|s| s.parse::<f32>().ok()) {
            p.tip.density = v.clamp(0.0, 1.0);
        }
        if let Some(v) = mg
            .attribute("randomness")
            .and_then(|s| s.parse::<f32>().ok())
        {
            p.tip.randomness = v.clamp(0.0, 1.0);
        }
    }
    if let Some(sp) = spacing {
        // Krita: `useAutoSpacing` is a SEPARATE boolean (default 0), not
        // "spacing != 0". The auto-spacing coefficient is `autoSpacingCoeff`
        // (default 1), not the spacing. Reading spacing as auto_spacing made
        // every preset auto-space with a tiny coefficient and fire thousands of
        // dabs per stroke (the freeze). Map both faithfully.
        let use_auto = brush
            .attribute("useAutoSpacing")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let coeff = brush
            .attribute("autoSpacingCoeff")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0)
            .clamp(0.01, 10.0);
        p.tip.auto_spacing = use_auto;
        p.tip.auto_spacing_coeff = coeff;
        p.spacing = sp.clamp(0.01, 5.0);
    }
    if let Some(a) = angle_rad {
        p.tip.angle = a;
    }
    report.mapped_fields.push("tip: Auto".to_owned());
}

/// Maps `Brush@BrushApplication` / `preserveColor` to a `BrushApplication`.
fn map_brush_application(brush: &roxmltree::Node<'_, '_>) -> BrushApplication {
    if let Some(v) = brush.attribute("BrushApplication") {
        return match v {
            "1" | "lightnessmap" | "LightnessMap" => BrushApplication::LightnessMap,
            "2" | "gradientmap" | "GradientMap" => BrushApplication::GradientMap,
            "3" | "colorimage" | "ColorImage" => BrushApplication::ColorImage,
            _ => BrushApplication::AlphaMask,
        };
    }
    if brush
        .attribute("preserveColor")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        || brush
            .attribute("useColorAsMask")
            .is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("false"))
    {
        return BrushApplication::ColorImage;
    }
    BrushApplication::AlphaMask
}

/// Removes a leading `<!DOCTYPE …>` prolog (roxmltree rejects DTDs).
fn strip_doctype(s: &str) -> String {
    // Remove a leading BOM, then walk past any leading `<?xml …?>` prolog and
    // whitespace before a `<!DOCTYPE …>` directive. Only the DOCTYPE is dropped;
    // everything before/after is preserved (roxmltree rejects documents with a
    // DTD, but tolerates the XML declaration, which we keep if it precedes the
    // doctype only by re-emitting nothing since it is itself a prolog — we
    // simply drop the DOCTYPE and any prolog before it, keeping the rest).
    let mut rest = s.strip_prefix('\u{feff}').unwrap_or(s).trim_start();
    // Drop an XML declaration if present (it, like the DOCTYPE, is a prolog).
    if let Some(after) = rest.strip_prefix("<?xml") {
        if let Some(end) = after.find("?>") {
            // `end` is relative to `after`; skip the `<?xml` prefix (5) + `?>` (2).
            rest = after[end + 2..].trim_start();
        }
    }
    if let Some(after) = rest.strip_prefix("<!DOCTYPE") {
        if let Some(end) = after.find('>') {
            return after[end + 1..].trim_start().to_owned();
        }
    }
    s.to_owned()
}

/// Serialises a `<Brush>` node back to a string (for the legacy nested path).
fn brush_doc_of(brush: roxmltree::Node<'_, '_>) -> String {
    // roxmltree has no pretty-printer; build a minimal `<Brush ...>` start tag
    // plus its main attributes (enough for `map_brush_definition`).
    let mut s = String::from("<Brush");
    for a in brush.attributes() {
        s.push_str(&format!(" {}=\"{}\"", a.name(), a.value()));
    }
    s.push_str("></Brush>");
    s
}

/// Legacy inline `<brush_definition ratio=…>` element (old invented shape).
fn map_legacy_inline_tip(
    def: roxmltree::Node<'_, '_>,
    catalog: &mut Catalog,
    p: &mut PixelBrushParams,
    report: &mut KppImportReport,
) {
    let a = |k: &str| def.attribute(k);
    let filename = a("filename").unwrap_or("");
    let def_type = a("type").unwrap_or("");
    if !filename.is_empty() || matches!(def_type, "gbr" | "gih" | "png") {
        if let Some((sampled, name)) =
            resolve_tip_with_app(catalog, filename, BrushApplication::AlphaMask)
        {
            p.sampled = sampled;
            p.brush_type = BrushType::Predefined;
            report.mapped_fields.push(format!("tip: {def_type} {name}"));
        } else {
            report.warnings.push(format!("tip '{filename}' not found"));
        }
    } else {
        map_auto_attrs(def, &mut p.tip);
        p.brush_type = BrushType::Auto;
        report.mapped_fields.push("tip: Auto".to_owned());
    }
}

/// Maps auto-brush attributes (both `MaskGenerator` and legacy inline shapes).
fn map_auto_tip(mg: roxmltree::Node<'_, '_>, tip: &mut BrushTip) {
    let a = |k: &str| mg.attribute(k);
    if let Some(v) = a("ratio").and_then(|s| s.parse::<f32>().ok()) {
        tip.ratio = v.clamp(0.01, 1.0);
    }
    if let Some(v) = a("spikes").and_then(|s| s.parse::<u32>().ok()) {
        tip.spikes = v.max(2);
    }
    if let Some(v) = a("hfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_h = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("vfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_v = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("antialiasEdges").or_else(|| a("antialias")) {
        tip.antialias = v == "1" || v.eq_ignore_ascii_case("true");
    }
    // Krita writes the generator family in `type` (and sometimes `id`, e.g.
    // `id="gaussrect"` / `id="softrect"`); fall back to `shape`.
    let kind = a("type")
        .or_else(|| a("shape"))
        .or_else(|| a("id"))
        .map(|s| s.to_ascii_lowercase());
    if let Some(s) = &kind {
        // circle, rect/rectangle, softrect, gaussrect. Any non-circle rect
        // variant is a Rectangle footprint (soft/gauss are rectangles,
        // distinguished by the falloff below).
        if s.contains("rect") {
            tip.shape = TipShape::Rectangle;
        } else if s.contains("circle") {
            tip.shape = TipShape::Circle;
        }
    }
    // `maskType`/`softness` take precedence; otherwise derive the falloff from
    // the generator family: `gauss*` → Gaussian, `soft*` → Soft, else Default.
    // This makes `type="softrect"`/`type="gaussrect"` (often with no `maskType`)
    // map correctly instead of staying `Default`.
    if let Some(mask) = a("maskType").or_else(|| a("softness")) {
        tip.mask_type = match mask.to_ascii_lowercase().as_str() {
            "gaussian" | "gauss" => MaskType::Gaussian,
            "soft" => MaskType::Soft,
            _ => MaskType::Default,
        };
    } else if let Some(s) = &kind {
        tip.mask_type = if s.contains("gauss") {
            MaskType::Gaussian
        } else if s.contains("soft") {
            MaskType::Soft
        } else {
            MaskType::Default
        };
    }
}

/// Legacy inline auto-brush attributes (no MaskGenerator).
fn map_auto_attrs(def: roxmltree::Node<'_, '_>, tip: &mut BrushTip) {
    let a = |k: &str| def.attribute(k);
    if let Some(v) = a("ratio").and_then(|s| s.parse::<f32>().ok()) {
        tip.ratio = v.clamp(0.01, 1.0);
    }
    if let Some(v) = a("angle").and_then(|s| s.parse::<f32>().ok()) {
        // Radians in Krita's `<Brush angle>` (see map_brush_definition).
        tip.angle = v;
    }
    if let Some(v) = a("spikes").and_then(|s| s.parse::<u32>().ok()) {
        tip.spikes = v.max(2);
    }
    if let Some(v) = a("hfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_h = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("vfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_v = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("antialias").map(|s| s == "true") {
        tip.antialias = v;
    }
    if let Some(v) = a("spacing").and_then(|s| s.parse::<f32>().ok()) {
        tip.auto_spacing_coeff = v;
    }
    if let Some(shape) = a("shape") {
        tip.shape = if shape.to_ascii_lowercase().contains("rect") {
            TipShape::Rectangle
        } else {
            TipShape::Circle
        };
    }
    if let Some(v) = a("density").and_then(|s| s.parse::<f32>().ok()) {
        tip.density = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("randomness").and_then(|s| s.parse::<f32>().ok()) {
        tip.randomness = v.clamp(0.0, 1.0);
    }
    if let Some(mask) = a("maskType") {
        tip.mask_type = match mask.to_ascii_lowercase().as_str() {
            "gaussian" => MaskType::Gaussian,
            "soft" => MaskType::Soft,
            _ => MaskType::Default,
        };
    }
}

/// Builds a `Stabilization` from real `smoothingType` + distance params.
fn map_stabilization_params(params: &[(String, String)], kind: i32) -> Stabilization {
    let param = |key: &str| -> Option<&str> {
        params
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let mut st = Stabilization::off();
    st.mode = match kind {
        1 => crita_brush_engine::StabilizationMode::Basic,
        2 => crita_brush_engine::StabilizationMode::Weighted,
        3 => crita_brush_engine::StabilizationMode::Stabilizer,
        _ => crita_brush_engine::StabilizationMode::None,
    };
    let f = |name: &str| param(name).and_then(|t| t.parse::<f32>().ok());
    if let Some(v) = f("smoothnessDistanceMin") {
        st.smoothness_distance_min = v;
    }
    if let Some(v) = f("smoothnessDistanceMax") {
        st.smoothness_distance_max = v;
    }
    if let Some(v) = f("tailAggressiveness") {
        st.tail_aggressiveness = v;
    }
    if let Some(v) = f("delayDistance") {
        st.delay_distance = v;
    }
    st
}

/// Appends `name` to `v` unless already present.
fn push_unique(v: &mut Vec<String>, name: &str) {
    if !v.iter().any(|f| f == name) {
        v.push(name.to_owned());
    }
}

/// Collects preset fields that exist but have no pixel-engine equivalent, and
/// classifies every other present key as intentionally recognized so the
/// unmapped-key audit reports only genuine surprises.
fn report_unsupported(
    params: &[(String, String)],
    doc: &roxmltree::Document<'_>,
    report: &mut KppImportReport,
    consumed: &HashSet<String>,
) {
    // Prefix groups: real `.kpp` families that are intentionally NOT mapped here
    // (owned by another paint op, unported, or purely informational). A `None`
    // label = recognized and silent; `Some` = reported in `unsupported_fields`.
    // Keys that match NONE of these AND were not consumed end up in
    // `unmapped_keys`.
    //
    // NOTE: no single-letter prefixes here — `starts_with("h")` would swallow
    // any key/typo beginning with `h` (`version`/`scatter`/`hardness` typos must
    // still surface). The abbreviated fade flags (`h`/`s`/`v`) are matched
    // EXACTLY below instead.
    const KNOWN_GROUPS: &[(&str, Option<&str>)] = &[
        // ---- unported features (reported) ----
        ("ColorSource", Some("ColorSource")),
        ("SmudgeRadius", Some("SmudgeRadius")),
        ("SmudgeLength", Some("SmudgeLength")),
        ("ColorRate", Some("ColorRate")),
        ("Texture/Pattern/Mode", Some("Texture mode")),
        // Color dynamics NOT ported (still reported, never silent): Rate and
        // LightnessStrength have no engine equivalent yet. Darken/Mix/Hue/
        // Saturation/Value ARE mapped now (see the color-dynamics block), so
        // they are no longer listed here.
        ("Rate", Some("Color dynamics: Rate")),
        (
            "LightnessStrength",
            Some("Color dynamics: Lightness strength"),
        ),
        ("PressureRate", Some("Color dynamics: Rate")),
        (
            "PressureLightnessStrength",
            Some("Color dynamics: Lightness strength"),
        ),
        // ---- recognized / informational (silent) ----
        ("PaintOpSettings/", None), // airbrush: also mapped in the airbrush block
        ("AirbrushOption/", None),  // airbrush: mapped in the airbrush block
        // `Scattering/Amount` is an internal Krita property (0.51/1/4.9): it is
        // NOT the effective amount — `ScatterValue` (0..5) drives the engine and
        // the two differ independently in real presets (e.g. ScatterValue=5 &
        // Amount=1). Recognized so it is not flagged as unmapped.
        ("Scattering/Amount", None),
        // Asset resolution keys (which brush tips/textures the preset needs);
        // the importer resolves by name from the catalog, not from these.
        ("requiredBrushFile", None),
        ("requiredBrushFilesList", None),
        ("MaskingBrush/Preset/requiredBrushFile", None),
        ("MaskingBrush/Preset/requiredBrushFilesList", None),
        ("Texture/Strength/StrengthVersion", None),
        // Precision option sub-keys not used by the engine's placement model.
        ("KisPrecisionOption/DeltaValue", None),
        ("KisPrecisionOption/SizeToStartFrom", None),
        ("KisPresisionOption/DeltaValue", None),
        ("KisPresisionOption/SizeToStartFrom", None),
        // Runtime-only / informational state written by Krita.
        ("runtimeCanvasRotation", None),
        ("runtimeCanvasMirroredX", None),
        ("runtimeCanvasMirroredY", None),
        ("lodSizeThreshold", None),
        ("OpacityVersion", None),
        ("Krita/", None), // Krita/compositeop|erase|mirror*|opacity — runtime dupes
        // Sharpness sub-keys beyond the modeled threshold/softness.
        ("Sharpness/threshold", None),
        ("Sharpness/factor", None),
        ("Sharpness/alignoutline", None),
        ("Texture/Pattern/Name", None), // display name (PatternFileName used)
        ("Texture/Pattern/Pattern", None),
        ("Texture/Pattern/AutoInvertOnErase", None),
        ("Texture/Pattern/UseSoftTexturing", None),
        ("Texture/Pattern/PatternMD5", None),
        ("Texture/Pattern/PatternMD5Sum", None),
    ];
    // Exact-key recognized keys (safe: no prefix swallowing). The `h`/`s`/`v`
    // families (Hue/Saturation/Value of `KisHSVOption`) are mapped in the
    // color-dynamics block, not here. `PressureTexture/Strength/` is the Texture
    // Strength master switch, mapped in the texture block. No 1-letter prefixes,
    // so a `hardness_typo`/`scatter_typo`/`version_typo` still surfaces.
    const EXACT_RECOGNIZED: &[&str] = &[
        "ColorSource/Type",
        "paintop",
        "lodUserAllowed",
        "PressureTexture/Strength/",
    ];

    // Classify every present key. Already-consumed keys are ALWAYS recognized
    // (skip from unsupported), so a mapped key that shares a prefix with a
    // KNOWN_GROUP (e.g. `ColorSource/Type` vs `ColorSource`) never becomes a
    // false positive.
    for (k, _) in params {
        if consumed.contains(k) {
            continue;
        }
        if EXACT_RECOGNIZED.contains(&k.as_str()) {
            if !report.recognized_keys.iter().any(|r| r == k) {
                report.recognized_keys.push(k.clone());
            }
            continue;
        }
        let mut best: Option<(usize, Option<&'static str>)> = None;
        for (prefix, label) in KNOWN_GROUPS {
            if k.starts_with(prefix) {
                let len = prefix.len();
                if best.map(|(bl, _)| len > bl).unwrap_or(true) {
                    best = Some((len, *label));
                }
            }
        }
        if let Some((_, label)) = best {
            if let Some(label) = label {
                push_unique(&mut report.unsupported_fields, label);
            }
            if !report.recognized_keys.iter().any(|r| r == k) {
                report.recognized_keys.push(k.clone());
            }
        }
    }
    // Legacy element tags. `MaskedBrush` is mapped now (`MaskingBrush/*`), so a
    // bare legacy `<MaskedBrush/>` stub with no data under `MaskingBrush/` is
    // the only case worth flagging.
    if !params.iter().any(|(k, _)| k.starts_with("MaskingBrush/"))
        && doc
            .descendants()
            .any(|n| n.tag_name().name() == "MaskedBrush")
    {
        push_unique(&mut report.unsupported_fields, "MaskedBrush");
    }
    // `Mirror` and `Sharpness` are mapped now (curve-option loop + the Mirror
    // block), so only genuinely-unsupported legacy tags are flagged.
    for name in ["ColorSource", "Smudge"] {
        if doc.descendants().any(|n| n.tag_name().name() == name) {
            push_unique(&mut report.unsupported_fields, name);
        }
    }
}
/// Applies a legacy `<Size>`/`<Opacity>`… curve-option element.
fn apply_curve_option(node: roxmltree::Node<'_, '_>, opt: &mut CurveOption, id: &str) {
    opt.id = id.to_owned();
    let a = |k: &str| node.attribute(k);
    if let Some(v) = a("isChecked") {
        opt.is_checked = v == "true";
    }
    if let Some(v) = a("useCurve") {
        opt.use_curve = v == "true";
    }
    if let Some(v) = a("curveMode").and_then(|s| s.parse::<i32>().ok()) {
        opt.curve_mode = CurveMode::from_int(v);
    }
    if let Some(c) = a("curve") {
        opt.common_curve = CubicCurve::from_string(c);
    }
    if let Some(v) = a("strength").and_then(|s| s.parse::<f64>().ok()) {
        opt.strength = v;
    }
    for child in node.children().filter(|c| c.is_element()) {
        let tag = child.tag_name().name();
        if let Some(sid) = sensor_from_tag(tag) {
            let mut sd = SensorData::new(sid);
            sd.is_active = child
                .attribute("isActive")
                .map(|v| v == "true")
                .unwrap_or(false);
            if let Some(c) = child.attribute("curve") {
                sd.curve = CubicCurve::from_string(c);
            }
            opt.sensors.push(sd);
        }
    }
}

/// Maps an XML sensor tag (`<Pressure>`, `<DrawingAngle>`…) to a `SensorId`.
fn sensor_from_tag(tag: &str) -> Option<SensorId> {
    let t = tag.to_ascii_lowercase();
    Some(match t.as_str() {
        "pressure" => SensorId::Pressure,
        "pressurein" => SensorId::PressureIn,
        "tangentialpressure" => SensorId::TangentialPressure,
        "drawingangle" => SensorId::DrawingAngle,
        "xtilt" => SensorId::XTilt,
        "ytilt" => SensorId::YTilt,
        "tiltdirection" => SensorId::TiltDirection,
        "tiltelevation" => SensorId::TiltElevation,
        "rotation" => SensorId::Rotation,
        "fuzzyperdab" => SensorId::FuzzyPerDab,
        "fuzzyperstroke" => SensorId::FuzzyPerStroke,
        "speed" => SensorId::Speed,
        "fade" => SensorId::Fade,
        "distance" => SensorId::Distance,
        "time" | "duration" => SensorId::Time,
        "perspective" => SensorId::Perspective,
        _ => return None,
    })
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

/// Like [`resolve_tip`] but with an explicit `BrushApplication`.
fn resolve_tip_with_app(
    catalog: &mut Catalog,
    filename: &str,
    application: BrushApplication,
) -> Option<(crita_brush_engine::SampledTip, String)> {
    let meta = find_asset_by_name(catalog, filename, |k| k.is_tip())?;
    let id = meta.id.clone();
    let name = meta.name.clone();
    let sampled = catalog_to_sampled(catalog, &id, application)?;
    Some((sampled, name))
}

fn resolve_texture(catalog: &mut Catalog, filename: &str) -> Option<crita_brush_engine::GrayTile> {
    let meta = find_asset_by_name(catalog, filename, |k| k.is_texture())?;
    let id = meta.id.clone();
    // Decode via the shared texture path.
    crate::prepare_texture(id, meta.name.clone(), &meta.source.clone())
        .ok()
        .map(|t| t.bitmap)
}

/// Finds the first asset whose name matches `filename` (stem or full) and whose
/// kind satisfies `kind_ok`.
fn find_asset_by_name(
    catalog: &Catalog,
    filename: &str,
    kind_ok: impl Fn(crate::AssetKind) -> bool,
) -> Option<crate::AssetMetadata> {
    let want_full = filename.to_ascii_lowercase();
    let want_stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename)
        .to_ascii_lowercase();
    catalog
        .assets()
        .iter()
        .filter(|m| kind_ok(m.kind))
        .find(|m| {
            let n = m.name.to_ascii_lowercase();
            n == want_stem
                || n == want_full
                || m.source
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|f| f.eq_ignore_ascii_case(filename))
                    .unwrap_or(false)
        })
        .cloned()
}

/// Builds an engine `SampledTip` from a catalogued tip asset (bitmap decoded).
fn catalog_to_sampled(
    catalog: &mut Catalog,
    id: &AssetId,
    application: BrushApplication,
) -> Option<crita_brush_engine::SampledTip> {
    let meta = catalog.get(id)?;
    let prepared = crate::prepare_tip(meta.id.clone(), meta.name.clone(), &meta.source).ok()?;
    Some(prepared.to_sampled_tip(application))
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
mod tests {
    use super::*;

    /// Builds a `.kpp`: a grayscale PNG with a `tEXt` chunk keyword "preset".
    fn kpp_png(xml: &str) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[128u8; 64]).unwrap();
        }
        out
    }

    const PRESET: &str = r#"<Preset name="Ink Brush" paintopid="paintbrush">
        <Opacity>0.8</Opacity>
        <Flow>0.6</Flow>
        <Spacing>10</Spacing>
        <PaintingMode>Wash</PaintingMode>
        <Eraser>false</Eraser>
        <ColorMixMode>spectral</ColorMixMode>
        <Size isChecked="true" useCurve="true" curveMode="0" strength="1.0" curve="0,0;1,1">
            <Pressure isActive="true" curve="0,0;1,1"/>
        </Size>
        <Texture isEnabled="true" textureName="paper.pat">
            <strength>0.4</strength>
            <scale>0.5</scale>
        </Texture>
        <MaskedBrush/>
        <ColorSource>2</ColorSource>
    </Preset>"#;

    #[test]
    fn header_extracts_paintop_id() {
        let h = read_kpp_header(Path::new("x.kpp"), &kpp_png(PRESET)).unwrap();
        assert_eq!(h.paintop_id.as_deref(), Some("paintbrush"));
        // A preset without paintopid yields None (no panic).
        let h2 =
            read_kpp_header(Path::new("x.kpp"), &kpp_png("<Preset name=\"N\"></Preset>")).unwrap();
        assert_eq!(h2.paintop_id, None);
    }

    #[test]
    fn missing_antialias_edges_defaults_off() {
        // Krita writes `antialiasEdges` only when ON; a MaskGenerator without it
        // (e.g. the Opaque Brush) must yield `antialias = false`, NOT inherit
        // `BrushTip::default()`'s true.
        let no_aa = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03" angle="0.174533"><MaskGenerator type="rect" ratio="0.5" diameter="50" spikes="2" hfade="0.89" vfade="0.89"/></Brush>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(no_aa, &mut cat, Some("Opaque")).unwrap();
        assert!(!p.tip.antialias, "ausência de antialiasEdges = OFF");

        let aa = r#"<Preset paintopid="paintbrush" name="Eraser">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="circle" diameter="50" ratio="1" spikes="2" hfade="1" vfade="1" antialiasEdges="1"/></Brush>]]></param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(aa, &mut cat, Some("Eraser")).unwrap();
        assert!(p2.tip.antialias, "antialiasEdges=1 = ON");
    }

    #[test]
    fn brush_angle_is_read_as_radians_not_degrees() {
        // Krita's `<Brush angle>` is in RADIANS: 0.174533 rad = 10°, 1.5708 = 90°.
        // The parser must store it as-is (previously it did `.to_radians()`, a
        // second conversion that collapsed 10° to ~0.18° — the Opaque Brush bug).
        let xml = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03" angle="0.174533"><MaskGenerator type="rect" ratio="0.5" diameter="50" spikes="2" hfade="0.89" vfade="0.89"/></Brush>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("Opaque")).unwrap();
        assert!(
            (p.tip.angle.to_degrees() - 10.0).abs() < 0.05,
            "angle = 10°, veio {:.2}°",
            p.tip.angle.to_degrees()
        );
    }

    #[test]
    fn pressure_size_false_turns_size_dynamics_off() {
        // Krita's `PressureSize` is the on/off flag. The default params enable
        // Size dynamics, so a preset with `PressureSize=false` (like the Opaque
        // Brush) must end with Size OFF and no sensors — matching Krita.
        let xml = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="PressureSize" type="string"><![CDATA[false]]></param>
            <param name="SizeUseCurve" type="string"><![CDATA[true]]></param>
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03"><MaskGenerator type="rect" ratio="0.5" diameter="50" spikes="2" hfade="0.89" vfade="0.89"/></Brush>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("Opaque")).unwrap();
        assert!(!p.size_option.is_checked, "PressureSize=false desliga Size");
        assert!(
            p.size_option.sensors.is_empty(),
            "sem sensoriamento de pressão"
        );

        // `PressureSize=true` keeps it on, with a single (deduped) Pressure sensor.
        let xml2 = r#"<Preset paintopid="paintbrush" name="Pencil">
            <param name="PressureSize" type="string"><![CDATA[true]]></param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(xml2, &mut cat, Some("Pencil")).unwrap();
        assert!(p2.size_option.is_checked);
        assert_eq!(
            p2.size_option
                .sensors
                .iter()
                .filter(|s| s.id == crita_brush_engine::SensorId::Pressure)
                .count(),
            1,
            "um único sensor de pressão (deduplicado)"
        );
    }

    #[test]
    fn pressure_size_false_survives_residual_sensor_flags() {
        // A residual `<Sensor>` flag (e.g. `DrawingAngleSize="1"`) must NOT
        // re-enable Size when `PressureSize="false"`: Krita's `PressureSize`
        // is the master switch. Regression for the re-assert-OFF ordering.
        let xml = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="PressureSize" type="string"><![CDATA[false]]></param>
            <param name="DrawingAngleSize" type="string"><![CDATA[true]]></param>
            <param name="SizeUseCurve" type="string"><![CDATA[true]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("Opaque")).unwrap();
        assert!(
            !p.size_option.is_checked,
            "PressureSize=false vence o sensor residual DrawingAngleSize=1"
        );
        assert!(
            p.size_option.sensors.is_empty(),
            "sem sensores quando PressureSize=false"
        );
    }

    #[test]
    fn softrect_and_gaussrect_derive_shape_and_mask_type() {
        // `type="softrect"` sem `maskType` → Rectangle + Soft.
        let soft = r#"<Preset paintopid="paintbrush" name="S"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="softrect" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(soft, &mut cat, Some("S")).unwrap();
        assert_eq!(p.tip.shape, TipShape::Rectangle);
        assert_eq!(p.tip.mask_type, MaskType::Soft);

        // `type="gaussrect"` sem `maskType` → Rectangle + Gaussian.
        let gauss = r#"<Preset paintopid="paintbrush" name="G"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="gaussrect" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
        let (g, _) = map_preset_xml(gauss, &mut cat, Some("G")).unwrap();
        assert_eq!(g.tip.shape, TipShape::Rectangle);
        assert_eq!(g.tip.mask_type, MaskType::Gaussian);

        // `id="gaussrect"` (sem type/shape/maskType) → Rectangle + Gaussian.
        let by_id = r#"<Preset paintopid="paintbrush" name="I"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator id="gaussrect" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
        let (i, _) = map_preset_xml(by_id, &mut cat, Some("I")).unwrap();
        assert_eq!(i.tip.shape, TipShape::Rectangle);
        assert_eq!(i.tip.mask_type, MaskType::Gaussian);

        // `type="rect"` com `maskType="gaussian"` → o explicito vence.
        let explicit = r#"<Preset paintopid="paintbrush" name="E"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="rect" maskType="gaussian" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
        let (e, _) = map_preset_xml(explicit, &mut cat, Some("E")).unwrap();
        assert_eq!(e.tip.shape, TipShape::Rectangle);
        assert_eq!(e.tip.mask_type, MaskType::Gaussian);
    }

    #[test]
    fn auto_brush_imports_density_and_randomness() {
        // SK2-03-like: `density="0.7"` on the `<Brush>` (not the MaskGenerator),
        // `randomness="0"`.
        let xml = r#"<Preset paintopid="paintbrush" name="SK2-03">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush BrushVersion="2" type="auto_brush" useAutoSpacing="1" autoSpacingCoeff="0.63" angle="1.5708" randomness="0.3" spacing="0.1" density="0.7"><MaskGenerator vfade="0.5" type="circle" ratio="0.32" antialiasEdges="1" spikes="2" id="default" hfade="0.5" diameter="100"/></Brush>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("SK2-03")).unwrap();
        assert!((p.tip.density - 0.7).abs() < 1e-6, "density 0.7");
        assert!((p.tip.randomness - 0.3).abs() < 1e-6, "randomness 0.3");
        assert!((p.size - 100.0).abs() < 1e-6, "diameter 100");
    }

    #[test]
    fn pressure_spacing_toggles_spacing_option() {
        // `PressureSpacing=true` enables spacing_option; `=false` keeps it off
        // even with a residual sensor flag.
        let on = r#"<Preset paintopid="paintbrush" name="S">
            <param name="PressureSpacing" type="bool">true</param>
            <param name="SpacingUseCurve" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(on, &mut cat, Some("S")).unwrap();
        assert!(p.spacing_option.is_checked, "PressureSpacing=true liga");

        let off = r#"<Preset paintopid="paintbrush" name="S">
            <param name="PressureSpacing" type="bool">false</param>
            <param name="DrawingAngleSpacing" type="bool">true</param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(off, &mut cat, Some("S")).unwrap();
        assert!(!p2.spacing_option.is_checked, "PressureSpacing=false vence");
        assert!(p2.spacing_option.sensors.is_empty());
    }

    #[test]
    fn texture_offset_and_max_offset_are_distinct() {
        // SK2-03: OffsetX/Y are the slider values; MaximumOffsetX/Y the spread.
        let xml = r#"<Preset paintopid="paintbrush" name="SK2-03">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/OffsetX" type="float">35</param>
            <param name="Texture/Pattern/OffsetY" type="float">121</param>
            <param name="Texture/Pattern/MaximumOffsetX" type="float">256</param>
            <param name="Texture/Pattern/MaximumOffsetY" type="float">256</param>
            <param name="Texture/Pattern/isRandomOffsetX" type="bool">true</param>
            <param name="Texture/Pattern/isRandomOffsetY" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("SK2-03")).unwrap();
        assert_eq!(p.texture.offset, (35.0, 121.0));
        assert_eq!(p.texture.max_offset, (256.0, 256.0));
        assert!(p.texture.random_offset_x && p.texture.random_offset_y);
        assert!(!rep.unsupported_fields.iter().any(|f| f == "Texture offset"));
    }

    #[test]
    fn legacy_mirror_sharpness_tags_are_not_reported_unsupported() {
        // `Mirror`/`Sharpness` are mapped now; a legacy `<Mirror/>`/`<Sharpness/>`
        // tag must not produce a false positive.
        let xml = r#"<Preset paintopid="paintbrush" name="X">
            <param name="SharpnessValue" type="float">0.5</param>
            <param name="SharpnessUseCurve" type="bool">true</param>
            <Mirror/>
            <Sharpness/>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (_, rep) = map_preset_xml(xml, &mut cat, Some("X")).unwrap();
        assert!(!rep.unsupported_fields.iter().any(|f| f == "Mirror"));
        assert!(!rep.unsupported_fields.iter().any(|f| f == "Sharpness"));
    }

    #[test]
    fn mirror_curve_without_pressure_mirror_is_imported() {
        // A Mirror curve/sensor but NO explicit `PressureMirror`: import the
        // dynamics (sensor active).
        let xml = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MirrorUseCurve" type="bool">true</param>
            <param name="DrawingAngleMirror" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("M")).unwrap();
        assert!(
            !p.mirror_option.option.sensors.is_empty(),
            "sensor importado"
        );

        // `PressureMirror=false` stays off and clears sensors.
        let xml2 = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MirrorUseCurve" type="bool">true</param>
            <param name="DrawingAngleMirror" type="bool">true</param>
            <param name="PressureMirror" type="bool">false</param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(xml2, &mut cat, Some("M")).unwrap();
        assert!(!p2.mirror_option.option.is_checked);
        assert!(p2.mirror_option.option.sensors.is_empty());
    }

    #[test]
    fn use_auto_spacing_is_read_from_its_own_attribute() {
        // `useAutoSpacing="0"` must NOT enable auto spacing (the old bug read
        // `spacing != 0`), and the coefficient comes from `autoSpacingCoeff`.
        let xml = r#"<Preset paintopid="paintbrush" name="Basic">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1" useAutoSpacing="0" autoSpacingCoeff="1"><MaskGenerator type="circle" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("Basic")).unwrap();
        assert!(
            !p.tip.auto_spacing,
            "useAutoSpacing=0 não liga auto spacing"
        );
        assert!((p.spacing - 0.1).abs() < 1e-6);
        assert!((p.tip.auto_spacing_coeff - 1.0).abs() < 1e-6);

        // `useAutoSpacing="1"` enables it, with the real coefficient (0.8 here,
        // NOT the spacing 0.1 — the old bug put spacing in the coeff).
        let xml2 = r#"<Preset paintopid="paintbrush" name="Auto">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1" useAutoSpacing="1" autoSpacingCoeff="0.8"><MaskGenerator type="circle" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(xml2, &mut cat, Some("Auto")).unwrap();
        assert!(p2.tip.auto_spacing, "useAutoSpacing=1 liga auto spacing");
        assert!(
            (p2.tip.auto_spacing_coeff - 0.8).abs() < 1e-6,
            "coeff = autoSpacingCoeff"
        );
    }

    #[test]
    fn rect_mask_generator_is_a_rectangle() {
        // Real Krita `.kpp` use `type="rect"` (not "rectangle"), and the
        // soft/gauss rect variants too — all must map to a Rectangle tip.
        for ty in ["rect", "rectangle", "softrect", "gaussrect"] {
            let xml = format!(
                r#"<Preset paintopid="paintbrush" name="R"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="{ty}" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#
            );
            let mut cat = Catalog::default();
            let (p, _) = map_preset_xml(&xml, &mut cat, Some("R")).unwrap();
            assert_eq!(
                p.tip.shape,
                TipShape::Rectangle,
                "type=\"{ty}\" -> Rectangle"
            );
        }
    }

    #[test]
    fn composite_op_param_maps_to_brush_mode() {
        let xml = r#"<Preset paintopid="paintbrush" name="M">
            <param name="CompositeOp" type="string">multiply</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (params, report) = map_preset_xml(xml, &mut cat, Some("M")).unwrap();
        assert_eq!(
            params.composite_op,
            crita_brush_engine::BrushCompositeOp::Multiply
        );
        assert!(
            !report
                .unsupported_fields
                .iter()
                .any(|f| f.contains("CompositeOp")),
            "CompositeOp não pode ir para unsupported: {:?}",
            report.unsupported_fields
        );
        assert!(report
            .mapped_fields
            .iter()
            .any(|f| f.starts_with("composite_op")));
        // An unknown id reports unsupported instead.
        let xml2 = r#"<Preset paintopid="paintbrush" name="U">
            <param name="CompositeOp" type="string">not_a_mode</param>
        </Preset>"#;
        let (_, rep2) = map_preset_xml(xml2, &mut cat, Some("U")).unwrap();
        assert!(rep2
            .unsupported_fields
            .iter()
            .any(|f| f.contains("CompositeOp (not_a_mode)")));
    }

    #[test]
    fn paintop_helpers_display_and_engine_match() {
        assert!(is_pixel_paintop("defaultbrush"));
        assert!(is_pixel_paintop("KisBrushOp"));
        assert!(!is_pixel_paintop("colorsmudge"));
        assert_eq!(paintop_display_name("defaultbrush"), "Pixel Engine");
        assert_eq!(paintop_display_name("deformbrush"), "Deform");
        assert_eq!(paintop_display_name("colorsmudge"), "Color Smudge");
        assert_eq!(paintop_display_name("unknownx"), "unknownx");
        // Pixel engine accepts None + pixel ids, rejects other engines.
        assert!(paintop_matches_engine(None, "defaultbrush"));
        assert!(paintop_matches_engine(Some("paintbrush"), "defaultbrush"));
        assert!(!paintop_matches_engine(Some("deformbrush"), "defaultbrush"));
        assert!(!paintop_matches_engine(Some("filter"), "defaultbrush"));
        assert!(!paintop_matches_engine(Some("colorsmudge"), "defaultbrush"));
        // A non-pixel engine accepts only its own id.
        assert!(paintop_matches_engine(Some("colorsmudge"), "colorsmudge"));
        assert!(!paintop_matches_engine(Some("paintbrush"), "colorsmudge"));
    }

    #[test]
    fn header_reads_dims_and_preset_chunk_presence() {
        let png = kpp_png(PRESET);
        let h = read_kpp_header(Path::new("x.kpp"), &png).unwrap();
        assert_eq!((h.width, h.height), (8, 8));
        assert!(h.has_preset_chunk);
    }

    #[test]
    fn reads_preset_xml_and_name() {
        let png = kpp_png(PRESET);
        let p = read_kpp_bytes(&png).unwrap();
        assert_eq!(p.name, "Ink Brush");
        assert!(p.xml.contains("paintbrush"));
    }

    #[test]
    fn maps_pixel_fields_and_reports_unsupported() {
        let png = kpp_png(PRESET);
        let preset = read_kpp_bytes(&png).unwrap();
        let mut cat = Catalog::default();
        let (params, report) = map_preset_xml(&preset.xml, &mut cat, Some("Ink Brush")).unwrap();
        assert_eq!(report.preset_name, "Ink Brush");
        assert_eq!(report.paintop_id, "paintbrush");
        assert!((params.opacity - 0.8).abs() < 1e-6);
        assert!((params.flow_option.strength - 0.6).abs() < 1e-6);
        assert!((params.spacing - 0.10).abs() < 1e-6);
        assert_eq!(params.color_dynamics.painting_mode, PaintingMode::Wash);
        assert_eq!(params.color_mix_mode, ColorMixMode::Spectral);
        assert!(params.size_option.is_checked);
        assert!(!params.size_option.sensors.is_empty());
        assert!(params.texture.enabled);
        assert!((params.texture.strength - 0.4).abs() < 1e-6);
        assert!((params.texture.scale - 0.5).abs() < 1e-6);
        // No paper.pat in the (empty) catalog → a warning, texture not resolved.
        assert!(report.warnings.iter().any(|w| w.contains("paper.pat")));
        // Unsupported dynamics are reported.
        assert!(report.unsupported_fields.iter().any(|f| f == "MaskedBrush"));
        assert!(report.unsupported_fields.iter().any(|f| f == "ColorSource"));
        assert!(report
            .mapped_fields
            .iter()
            .any(|f| f.starts_with("opacity")));
    }

    #[test]
    fn malformed_or_missing_preset_is_error() {
        // A PNG without a preset chunk.
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 4, 4);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[0u8; 16]).unwrap();
        }
        assert!(matches!(read_kpp_bytes(&out), Err(KppError::NoPreset(_))));

        // Bad XML in the preset chunk.
        let png = kpp_png("<Preset><unclosed>");
        let p = read_kpp_bytes(&png).unwrap();
        let mut cat = Catalog::default();
        assert!(matches!(
            map_preset_xml(&p.xml, &mut cat, None),
            Err(KppError::BadXml(_))
        ));
    }

    #[test]
    fn auto_tip_maps_inline_attributes() {
        let xml = r#"<Preset name="A" paintopid="paintbrush">
            <brush_definition ratio="0.5" angle="0.785398" spikes="6" hfade="0.8" vfade="0.7" antialias="true" shape="rectangle"/>
            <Opacity>1.0</Opacity>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _r) = map_preset_xml(xml, &mut cat, None).unwrap();
        assert_eq!(p.brush_type, BrushType::Auto);
        assert!((p.tip.ratio - 0.5).abs() < 1e-6);
        // Krita angle is radians (0.785398 rad = 45°); stored as-is.
        assert!((p.tip.angle - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
        assert_eq!(p.tip.spikes, 6);
        assert_eq!(p.tip.shape, TipShape::Rectangle);
        assert!(p.tip.antialias);
    }

    #[test]
    fn predefined_tip_resolves_from_catalog_by_name() {
        // Catalog a tip named "ink" from a temp dir, then reference it.
        let mut dir = std::env::temp_dir();
        dir.push(format!("crita_kpp_tip_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tips = dir.join("tips");
        std::fs::create_dir_all(&tips).unwrap();
        let gbr = crate::format::tests::gbr_bytes(4, 4, 1, 25, &[80u8; 16]);
        std::fs::write(tips.join("ink.gbr"), gbr).unwrap();
        let (mut cat, _) = Catalog::scan(&dir);

        let xml = r#"<Preset name="P" paintopid="paintbrush">
            <brush_definition type="gbr" filename="ink.gbr"/>
        </Preset>"#;
        let (p, report) = map_preset_xml(xml, &mut cat, None).unwrap();
        assert_eq!(p.brush_type, BrushType::Predefined);
        assert_eq!(p.sampled.bitmap.width, 4);
        assert!(report.warnings.is_empty(), "resolveu o tip: {report:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A real Krita 5.x `.kpp` XML: `<param name=…>` shape with an escaped
    /// inner `brush_definition` XML carrying a `<MaskGenerator>`.
    const REAL_PRESET: &str = r#"<Preset paintopid="paintbrush" name="Wet Ink">
        <param name="OpacityValue" type="float">204</param>
        <param name="FlowValue" type="float">0.75</param>
        <param name="PaintOpAction" type="int">2</param>
        <param name="PressureSize" type="bool">true</param>
        <param name="CurveSize" type="string">0,0;1,1</param>
        <param name="SizeUseCurve" type="bool">true</param>
        <param name="SizeCurveMode" type="int">0</param>
        <param name="SizeStrength" type="float">1.0</param>
        <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.15" angle="0.523599"><MaskGenerator type="circle" diameter="40" ratio="0.5" spikes="4" hfade="0.9" vfade="0.8" antialiasEdges="1"/></Brush>]]></param>
        <param name="Texture/Pattern/Enabled" type="bool">true</param>
        <param name="Texture/Pattern/PatternFileName" type="string">paper.pat</param>
        <param name="Texture/Pattern/Strength" type="float">0.4</param>
        <param name="Texture/Pattern/Scale" type="float">0.98</param>
        <param name="Texture/Pattern/TexturingMode" type="int">12</param>
        <param name="Texture/Pattern/SoftTexturing" type="bool">true</param>
        <param name="Texture/Pattern/Brightness" type="float">-0.25</param>
        <param name="Texture/Pattern/Contrast" type="float">1.03</param>
        <param name="Texture/Pattern/NeutralPoint" type="float">0.4</param>
        <param name="Texture/Pattern/CutoffPolicy" type="int">2</param>
        <param name="Texture/Pattern/CutoffLeft" type="int">91</param>
        <param name="Texture/Pattern/CutoffRight" type="int">255</param>
        <param name="Texture/Pattern/OffsetX" type="float">3</param>
        <param name="Texture/Pattern/OffsetY" type="float">4</param>
        <param name="Texture/Pattern/MaximumOffsetX" type="float">256</param>
        <param name="Texture/Pattern/MaximumOffsetY" type="float">128</param>
        <param name="Texture/Pattern/isRandomOffsetX" type="bool">true</param>
        <param name="Texture/Pattern/isRandomOffsetY" type="bool">false</param>
        <param name="Texture/Pattern/Invert" type="bool">true</param>
        <param name="Texture/Pattern/AutoInvertForEraser" type="bool">true</param>
        <param name="smoothingType" type="int">3</param>
        <param name="smoothnessDistanceMax" type="float">80</param>
        <param name="tailAggressiveness" type="float">0.3</param>
        <param name="airbrushEnabled" type="bool">true</param>
        <param name="airbrushRate" type="float">15</param>
        <param name="MaskedBrush" type="string">x</param>
    </Preset>"#;

    #[test]
    fn texture_strength_option_maps_without_double_multiply() {
        // Krita 5 `Texture/Strength/*`: base slider = `Texture/Strength/Value`;
        // the curve option carries sensors/curve/useSameCurve/curveMode with its
        // OWN strength pinned to 1.0 (so `texture.strength * dynamic` does not
        // multiply 0.92 by itself).
        let xml = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Strength/Value" type="float">0.92</param>
            <param name="Texture/Strength/UseCurve" type="bool">true</param>
            <param name="Texture/Strength/UseSameCurve" type="bool">false</param>
            <param name="Texture/Strength/curveMode" type="int">2</param>
            <param name="Texture/Strength/Sensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"> <curve>0,0.5;1,0.5;</curve> </params> ]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("T")).unwrap();
        assert!((p.texture.strength - 0.92).abs() < 1e-6, "base slider 0.92");
        assert!(p.texture_option.is_checked, "Strength curva presente");
        assert_eq!(p.texture_option.strength, 1.0, "sem dupla multiplicação");
        assert_eq!(p.texture_option.strength_min, 0.0);
        assert_eq!(p.texture_option.strength_max, 1.0);
        assert!(!p.texture_option.use_same_curve, "UseSameCurve=false");
        assert_eq!(p.texture_option.sensors.len(), 1, "um sensor (pressure)");
        assert!((p.texture_option.common_curve.value(0.5) - 0.5).abs() < 0.1);
    }

    #[test]
    fn masked_brush_maps_real_krita_keys() {
        // Real Krita 5 Masked Brush (SK2-02-like): Brush Tip off, Rotation +
        // Scatter on, Size/Ratio/Mirror off; Size follows the master; dodge.
        let xml = r#"<Preset paintopid="paintbrush" name="SK2">
            <param name="MaskingBrush/Enabled" type="bool">false</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[dodge]]></param>
            <param name="MaskingBrush/UseMasterSize" type="bool">true</param>
            <param name="MaskingBrush/MasterSizeCoeff" type="float">0.306</param>
            <param name="MaskingBrush/Preset/PressureSize" type="bool">false</param>
            <param name="MaskingBrush/Preset/PressureRatio" type="bool">false</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureMirror" type="bool">false</param>
            <param name="MaskingBrush/Preset/RotationUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/OpacityUseCurve" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("SK2")).unwrap();
        let mb = &p.masked_brush;
        assert!(!mb.enabled, "Brush Tip OFF");
        assert_eq!(
            mb.composite_op,
            crita_brush_engine::MaskingCompositeOp::ColorDodge
        );
        assert!(mb.use_master_size);
        assert!((mb.master_size_ratio - 0.306).abs() < 1e-6);
        // Only Rotation + Scatter checked; Size/Ratio/Mirror OFF.
        assert!(!mb.size_option.is_checked, "Size OFF");
        assert!(!mb.ratio_option.is_checked, "Ratio OFF");
        assert!(mb.rotation_option.is_checked, "Rotation ON");
        assert!(mb.scatter_option.is_checked, "Scatter ON");
        assert!(!mb.mirror_option.option.is_checked, "Mirror OFF");
        // Opacity "not checkable": always active, use_curve honored.
        assert!(mb.opacity_option.is_checked);
        assert!(mb.opacity_option.use_curve);
        assert!(!rep.unsupported_fields.iter().any(|f| f == "MaskedBrush"));
    }

    #[test]
    fn sensors_from_blob_textual_fallback_does_not_steal_next_curve() {
        // Malformed XML (unclosed `<params` with an invalid attribute value) so
        // the roxmltree pass fails and the textual fallback runs: the first
        // sensor has NO curve and must not take the second sensor's curve.
        let broken = r#"<params id="fuzzy"></params><params id="pressure" x=%><curve>0,0;0.1,1;1,1;</curve></params>"#;
        let parsed = sensors_from_blob(broken);
        assert_eq!(parsed.len(), 2, "dois sensores: {parsed:?}");
        assert_eq!(parsed[0].0, SensorId::FuzzyPerDab);
        assert!(
            parsed[0].1.is_none(),
            "fuzzy sem <curve> fica None: {:?}",
            parsed[0].1
        );
        assert_eq!(parsed[1].0, SensorId::Pressure);
        let curve = parsed[1].1.as_ref().expect("pressure tem a própria curva");
        assert!(
            (curve.value(0.1) - 1.0).abs() < 0.05,
            "curva do pressure value(0.1)≈1 ({})",
            curve.value(0.1)
        );
    }

    #[test]
    fn sensors_from_blob_parses_childsensor_is_active() {
        // real Krita 5 `sensorslist` shape uses `<ChildSensor>` (SK2-06). The
        // XML path must accept it AND preserve `is_active="false"` (which the
        // textual fallback used to force to `true`).
        let blob = r#"<!DOCTYPE params><params id="sensorslist">
            <ChildSensor id="pressure" is_active="false"><curve>0,0;1,1;</curve></ChildSensor>
            <ChildSensor id="declination" is_active="true"><curve>0,1;1,0;</curve></ChildSensor>
        </params>"#;
        let parsed = sensors_from_blob(blob);
        assert_eq!(parsed.len(), 2, "{parsed:?}");
        assert_eq!(parsed[0].0, SensorId::Pressure);
        assert!(!parsed[0].2, "pressure is_active=false preservado");
        assert_eq!(parsed[1].0, SensorId::TiltElevation);
        assert!(parsed[1].2, "declination is_active=true");
    }

    #[test]
    fn sensors_from_blob_childsensor_textual_fallback_scopes_curves() {
        // Broken XML → textual fallback with `<ChildSensor>` siblings: the first
        // (fuzzy) has no curve and must not steal pressure's curve; is_active
        // flags are also preserved in the fallback.
        let broken = r#"<ChildSensor id="fuzzy"></ChildSensor><ChildSensor id="pressure" x=%><curve>0,0;0.1,1;1,1;</curve></ChildSensor>"#;
        let parsed = sensors_from_blob(broken);
        assert_eq!(parsed.len(), 2, "{parsed:?}");
        assert_eq!(parsed[0].0, SensorId::FuzzyPerDab);
        assert!(parsed[0].1.is_none(), "fuzzy sem curva: {:?}", parsed[0].1);
        assert_eq!(parsed[1].0, SensorId::Pressure);
        let c = parsed[1].1.as_ref().expect("pressure tem curva");
        assert!((c.value(0.1) - 1.0).abs() < 0.05);

        // is_active=false in the textual fallback.
        let broken2 =
            r#"<ChildSensor id='pressure' is_active='0' x=%><curve>0,0;1,1;</curve></ChildSensor>"#;
        let p2 = sensors_from_blob(broken2);
        assert_eq!(p2.len(), 1);
        assert!(!p2[0].2, "is_active=0 no fallback textual");
    }

    #[test]
    fn common_curve_promotion_prefers_active_sensor() {
        // No `commonCurve`, UseSameCurve=true: the promoted curve must come from
        // the ACTIVE sensor (fuzzy), not the inactive one (pressure, listed first).
        let xml = r#"<Preset paintopid="paintbrush" name="C">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterSensor" type="string"><![CDATA[<!DOCTYPE params><params id="sensorslist">
                <params id="pressure" is_active="false"><curve>0,1;1,0;</curve></params>
                <params id="fuzzy" is_active="true"><curve>0,0;0.2,1;1,1;</curve></params>
            </params>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("C")).unwrap();
        let sc = &p.masked_brush.scatter_option;
        assert!(sc.use_same_curve);
        // fuzzy curve: value(0.2) ≈ 1 and value(0.0) ≈ 0; the pressure curve
        // value(0.0) would be 1 — so the two are distinguishable.
        assert!(
            (sc.common_curve.value(0.0) - 0.0).abs() < 0.05,
            "curva promovida é a do sensor ativo (value(0)≈0, veio {})",
            sc.common_curve.value(0.0)
        );
        assert!(
            (sc.common_curve.value(0.2) - 1.0).abs() < 0.05,
            "curva do fuzzy value(0.2)≈1 ({})",
            sc.common_curve.value(0.2)
        );
    }

    #[test]
    fn masked_rotation_fuzzy_only_does_not_activate_pressure() {
        // SK2-03-like: Rotation on, driven by a `fuzzy` sensor blob. In Krita 5
        // `PressureRotation` is the master switch (isChecked), NOT a Pressure
        // sensor — only FuzzyPerDab must be active.
        let xml = r#"<Preset paintopid="paintbrush" name="SK2-03">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationValue" type="float">1</param>
            <param name="MaskingBrush/Preset/RotationUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("SK2-03")).unwrap();
        let rot = &p.masked_brush.rotation_option;
        assert!(rot.is_checked, "PressureRotation=true → Rotation ON");
        assert!((rot.strength - 1.0).abs() < 1e-6, "strength = 1.0");
        assert!(
            rot.sensors
                .iter()
                .any(|s| s.id == SensorId::FuzzyPerDab && s.is_active),
            "FuzzyPerDab ativo"
        );
        assert!(
            !rot.sensors.iter().any(|s| s.id == SensorId::Pressure),
            "PressureRotation NÃO vira sensor Pressure: {:?}",
            rot.sensors.iter().map(|s| s.id).collect::<Vec<_>>()
        );
        assert_eq!(rot.sensors.len(), 1, "apenas um sensor: {:?}", rot.sensors);
        assert!(rot.use_same_curve);
        assert!(
            (rot.common_curve.value(0.5) - 0.5).abs() < 0.05,
            "curva comum importada (identidade vinda do blob)"
        );
    }

    #[test]
    fn masked_scatter_preserves_curve_and_500_percent_range() {
        // Scatter 33 %, Strength range 0..500 %, curve with a steep start. Test
        // both curve channels: `ScattercommonCurve` and a `ScatterSensor` blob.
        let common_curve = r#"<Preset paintopid="paintbrush" name="S">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/ScatterUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScattercommonCurve" type="string"><![CDATA[0,0;0.1,1;1,1;]]></param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">true</param>
        </Preset>"#;
        let sensor_curve = r#"<Preset paintopid="paintbrush" name="S">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/ScatterUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"><curve>0,0;0.1,1;1,1;</curve></params>]]></param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">true</param>
        </Preset>"#;
        for xml in [common_curve, sensor_curve] {
            let mut cat = Catalog::default();
            let (p, _) = map_preset_xml(xml, &mut cat, Some("S")).unwrap();
            let sc = &p.masked_brush.scatter_option;
            assert!(sc.is_checked, "Scatter ON");
            assert!(
                (sc.strength - 0.33).abs() < 1e-6,
                "strength 0.33 ({})",
                sc.strength
            );
            assert_eq!(sc.strength_max, 5.0, "range 0..500 % preservado");
            assert!(
                p.masked_brush.scatter_x && p.masked_brush.scatter_y,
                "eixos X/Y"
            );
            assert!(sc.use_same_curve);
            assert!(
                (sc.common_curve.value(0.1) - 1.0).abs() < 0.05,
                "curva comum: value(0.1)≈1 ({})",
                sc.common_curve.value(0.1)
            );
            assert!(
                (sc.common_curve.value(0.0) - 0.0).abs() < 0.05,
                "curva comum: value(0)≈0 ({})",
                sc.common_curve.value(0.0)
            );
            assert_eq!(sc.sensors.len(), 1, "um sensor: {:?}", sc.sensors);
            assert_eq!(sc.sensors[0].id, SensorId::Pressure);
            assert!(sc.sensors[0].is_active);
        }
    }

    #[test]
    fn sensor_blob_parses_krita_ids_and_sensorslist() {
        // A `sensorslist` blob with the real Krita ids, single quotes, per-sensor
        // curves and whitespace inside the curves.
        let blob = r#"<!DOCTYPE params><params id="sensorslist">
            <params id="fuzzy"><curve> 0, 0; 0.5, 1; 1, 1; </curve></params>
            <params id='fuzzystroke'><curve>0,0;1,1;</curve></params>
            <params id="ascension"><curve>0,0;1,0.5;</curve></params>
            <params id="declination"><curve>0,0;1,1;</curve></params>
            <params id="pressure" is_active="false"><curve>0,1;1,0;</curve></params>
        </params>"#;
        let parsed = sensors_from_blob(blob);
        let ids: Vec<SensorId> = parsed.iter().map(|(id, _, _)| *id).collect();
        assert_eq!(
            ids,
            vec![
                SensorId::FuzzyPerDab,
                SensorId::FuzzyPerStroke,
                SensorId::TiltDirection,
                SensorId::TiltElevation,
                SensorId::Pressure,
            ]
        );
        assert!((parsed[0].1.as_ref().unwrap().value(0.5) - 1.0).abs() < 0.05);
        assert!(!parsed[4].2, "is_active=false respeitado");
        assert!((parsed[4].1.as_ref().unwrap().value(0.0) - 1.0).abs() < 0.05);

        // Single-sensor blob.
        let one = sensors_from_blob(r#"<params id="fuzzy"><curve>0,0;1,1;</curve></params>"#);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].0, SensorId::FuzzyPerDab);
        assert_eq!(
            sensor_id_from_blob(r#"<params id='declination'/>"#),
            Some(SensorId::TiltElevation),
            "wrapper lê aspas simples"
        );

        // Legacy aliases.
        assert_eq!(map_sensor_id("fuzzyperdab"), Some(SensorId::FuzzyPerDab));
        assert_eq!(map_sensor_id("fuzzydab"), Some(SensorId::FuzzyPerDab));
        assert_eq!(
            map_sensor_id("fuzzyperstroke"),
            Some(SensorId::FuzzyPerStroke)
        );
        assert_eq!(
            map_sensor_id("tiltdirection"),
            Some(SensorId::TiltDirection)
        );
        assert_eq!(
            map_sensor_id("tiltelevation"),
            Some(SensorId::TiltElevation)
        );

        // Textual fallback when the XML is malformed.
        let broken = r#"<params id=fuzzy><curve>0,0;1,1;</curve>"#;
        let fb = sensors_from_blob(broken);
        assert!(fb.is_empty(), "id sem aspas não é lido: {fb:?}");
    }

    #[test]
    fn masked_mirror_maps_curve_sensors_and_axes() {
        let on = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureMirror" type="bool">true</param>
            <param name="MaskingBrush/Preset/MirrorSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
            <param name="MaskingBrush/Preset/HorizontalMirrorEnabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/VerticalMirrorEnabled" type="bool">false</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(on, &mut cat, Some("M")).unwrap();
        let mir = &p.masked_brush.mirror_option;
        assert!(mir.option.is_checked, "PressureMirror=true");
        assert!(mir
            .option
            .sensors
            .iter()
            .any(|s| s.id == SensorId::FuzzyPerDab));
        assert!(!mir
            .option
            .sensors
            .iter()
            .any(|s| s.id == SensorId::Pressure));
        assert!(mir.enable_horizontal);
        assert!(!mir.enable_vertical);

        // PressureMirror=false clears the sensors.
        let off = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureMirror" type="bool">false</param>
            <param name="MaskingBrush/Preset/MirrorSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(off, &mut cat, Some("M")).unwrap();
        assert!(!p2.masked_brush.mirror_option.option.is_checked);
        assert!(p2.masked_brush.mirror_option.option.sensors.is_empty());
    }

    #[test]
    fn legacy_pressure_size_without_sensor_blob_still_works() {
        // Old presets only carry `PressureSize=true` (no SizeSensor blob): the
        // legacy fallback must still activate the Pressure sensor/curve.
        let xml = r#"<Preset paintopid="paintbrush" name="Legacy">
            <param name="PressureSize" type="bool">true</param>
            <param name="SizeValue" type="float">1.0</param>
            <param name="SizeUseCurve" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("Legacy")).unwrap();
        assert!(p.size_option.is_checked, "Size ON");
        assert!(
            p.size_option
                .sensors
                .iter()
                .any(|s| s.id == SensorId::Pressure && s.is_active),
            "Pressure ativo via fallback legado (sem SizeSensor): {:?}",
            p.size_option
                .sensors
                .iter()
                .map(|s| s.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(p.size_option.sensors.len(), 1);

        // And with a SizeSensor blob, PressureSize must NOT add Pressure.
        let modern = r#"<Preset paintopid="paintbrush" name="Modern">
            <param name="PressureSize" type="bool">true</param>
            <param name="SizeSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(modern, &mut cat, Some("Modern")).unwrap();
        assert_eq!(p2.size_option.sensors.len(), 1);
        assert_eq!(p2.size_option.sensors[0].id, SensorId::FuzzyPerDab);
    }

    #[test]
    fn kpp_roundtrip_loads_masked_brush_from_png_chunk() {
        // Full `.kpp` (PNG with the `preset` text chunk) → read_kpp_bytes →
        // map_preset_xml: the Masked Brush fields must survive the load path.
        let xml = r#"<Preset paintopid="paintbrush" name="SK2-03 Masked">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03"><MaskGenerator type="circle" diameter="60" ratio="1" spikes="2" hfade="1" vfade="1" antialiasEdges="1"/></Brush>]]></param>
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[multiply]]></param>
            <param name="MaskingBrush/Preset/PressureSize" type="bool">false</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationValue" type="float">1</param>
            <param name="MaskingBrush/Preset/RotationUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScattercommonCurve" type="string"><![CDATA[0,0;0.1,1;1,1;]]></param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">false</param>
        </Preset>"#;
        let bytes = kpp_png(xml);
        let KppPreset { xml: loaded, name } = read_kpp_bytes(&bytes).unwrap();
        assert_eq!(name, "SK2-03 Masked");
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(&loaded, &mut cat, Some("SK2-03 Masked")).unwrap();
        let mb = &p.masked_brush;
        assert!(mb.enabled);
        assert_eq!(
            mb.composite_op,
            crita_brush_engine::MaskingCompositeOp::Multiply
        );
        assert!(!mb.size_option.is_checked);
        assert!(mb.rotation_option.is_checked);
        assert_eq!(mb.rotation_option.sensors.len(), 1);
        assert_eq!(mb.rotation_option.sensors[0].id, SensorId::FuzzyPerDab);
        assert!(mb.scatter_option.is_checked);
        assert!((mb.scatter_option.strength - 0.33).abs() < 1e-6);
        assert_eq!(mb.scatter_option.strength_max, 5.0);
        assert!(mb.scatter_option.use_same_curve, "UseSameCurve=true");
        assert!(mb.scatter_x);
        assert!(!mb.scatter_y);
    }

    #[test]
    fn sk2_06_imports_ratio_sensors_texture_and_masked_brush() {
        // Verbatim-reduced "c) SK2-06 Sketch Grainy Shader TILT": the visible
        // params of the real .kpp (brush_definition diameter 200, ratio 1,
        // spikes 2, angle 4.71239; tilt/thinning driven by Ratio sensors;
        // TexturingMode=1 == SUBTRACT). Imports must match field-for-field.
        let xml = r#"<Preset name="c) SK2-06 Sketch Grainy Shader TILT " paintopid="paintbrush">
            <param name="brush_definition" type="string"><![CDATA[<Brush spacing="0.1" autoSpacingCoeff="0.39" BrushVersion="2" useAutoSpacing="1" density="1" type="auto_brush" randomness="0" angle="4.71239"> <MaskGenerator antialiasEdges="1" vfade="0.5" diameter="200" spikes="2" ratio="1" type="circle" hfade="0.5" id="default"/> </Brush>]]></param>
            <param name="OpacityValue" type="float">1</param>
            <param name="FlowValue" type="float">1</param>
            <param name="PaintOpAction" type="int">2</param>
            <param name="PressureSize" type="bool">true</param>
            <param name="SizeSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="pressure"> <curve>0,0;0.236181,0.251256;0.351759,0.58794;0.939698,0.98995;0.959799,0.944724;1,0.221106;</curve> </ChildSensor> <ChildSensor id="declination"> <curve>0,1;0.261307,0.879397;0.427136,0.356784;0.698492,0.145728;</curve> </ChildSensor> </params>]]></param>
            <param name="SizeUseCurve" type="bool">true</param>
            <param name="SizeUseSameCurve" type="bool">false</param>
            <param name="PressureRatio" type="bool">true</param>
            <param name="RatioSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="RatiocommonCurve" type="string"><![CDATA[0,1;0.231156,0.889448;0.457287,0.452261;1,0.236181;]]></param>
            <param name="RatioUseCurve" type="bool">true</param>
            <param name="RatioUseSameCurve" type="bool">true</param>
            <param name="PressureRotation" type="bool">true</param>
            <param name="RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="fuzzystroke"> <curve>0,0.462312;1,0.532663;</curve> </ChildSensor> <ChildSensor id="ascension"/> </params>]]></param>
            <param name="RotationUseCurve" type="bool">true</param>
            <param name="RotationUseSameCurve" type="bool">false</param>
            <param name="SpacingValue" type="float">1</param>
            <param name="Spacing/Isotropic" type="bool">false</param>
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string"><![CDATA[Graphite_RealGrain_01.png]]></param>
            <param name="Texture/Pattern/TexturingMode" type="int">1</param>
            <param name="Texture/Pattern/Scale" type="float">1</param>
            <param name="Texture/Pattern/Brightness" type="float">0</param>
            <param name="Texture/Pattern/Contrast" type="float">1.53</param>
            <param name="Texture/Pattern/NeutralPoint" type="float">0.41</param>
            <param name="Texture/Pattern/CutoffPolicy" type="int">0</param>
            <param name="Texture/Pattern/CutoffLeft" type="int">0</param>
            <param name="Texture/Pattern/CutoffRight" type="int">254</param>
            <param name="Texture/Pattern/SoftTexturing" type="bool">false</param>
            <param name="Texture/Pattern/Invert" type="bool">false</param>
            <param name="Texture/Strength/Value" type="float">1</param>
            <param name="Texture/Strength/UseCurve" type="bool">true</param>
            <param name="Texture/Strength/UseSameCurve" type="bool">false</param>
            <param name="Texture/Strength/curveMode" type="int">1</param>
            <param name="Texture/Strength/Sensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="pressure"> <curve>0,0;0.306533,0.20603;0.834171,0.814071;1,1;</curve> </ChildSensor> <ChildSensor id="declination"> <curve>0,0;0.437186,0.115578;1,0.502513;</curve> </ChildSensor> </params>]]></param>
            <param name="MaskingBrush/Enabled" type="bool">false</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[dodge]]></param>
            <param name="MaskingBrush/UseMasterSize" type="bool">true</param>
            <param name="MaskingBrush/MasterSizeCoeff" type="float">0.15881492</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"/> ]]></param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("SK2-06")).unwrap();

        // Tip: 200 px circle, ratio 1.0, spikes 2, angle 270° (4.71239 rad),
        // anisotropic spacing (Spacing/Isotropic=false).
        assert!((p.size - 200.0).abs() < 1e-3, "size {}", p.size);
        assert!(
            (p.tip.ratio - 1.0).abs() < 1e-6,
            "tip.ratio {}",
            p.tip.ratio
        );
        assert_eq!(p.tip.spikes, 2);
        assert!(
            (p.tip.angle - 4.71239).abs() < 1e-4,
            "angle {}",
            p.tip.angle
        );
        assert!(p.tip.auto_spacing, "useAutoSpacing=1");
        assert!((p.tip.auto_spacing_coeff - 0.39).abs() < 1e-6);

        // Size dynamics: pressure + declination (tilt), UseSameCurve=false so
        // each sensor keeps its own curve.
        assert!(p.size_option.is_checked, "Size ON");
        assert!(!p.size_option.use_same_curve);
        let size_ids: Vec<_> = p.size_option.sensors.iter().map(|s| s.id).collect();
        assert!(
            size_ids.contains(&SensorId::Pressure),
            "Size pressure: {size_ids:?}"
        );
        assert!(
            size_ids.contains(&SensorId::TiltElevation),
            "Size declination: {size_ids:?}"
        );

        // Ratio: pressure sensor + its own common curve (the tilt-driven thinning).
        assert!(p.ratio_option.is_checked, "Ratio ON");
        assert!(p.ratio_option.use_same_curve);
        assert_eq!(p.ratio_option.sensors.len(), 1);
        assert_eq!(p.ratio_option.sensors[0].id, SensorId::Pressure);
        assert!(
            (p.ratio_option.common_curve.value(0.0) - 1.0).abs() < 0.02,
            "Ratio curve(0)≈1 ({})",
            p.ratio_option.common_curve.value(0.0)
        );
        assert!(
            (p.ratio_option.common_curve.value(1.0) - 0.236181).abs() < 0.05,
            "Ratio curve(1)≈0.236 ({})",
            p.ratio_option.common_curve.value(1.0)
        );

        // Rotation: fuzzystroke + ascension (tilt direction).
        assert!(p.rotation_option.is_checked, "Rotation ON");
        let rot_ids: Vec<_> = p.rotation_option.sensors.iter().map(|s| s.id).collect();
        assert!(
            rot_ids.contains(&SensorId::FuzzyPerStroke),
            "Rotation fuzzystroke: {rot_ids:?}"
        );
        assert!(
            rot_ids.contains(&SensorId::TiltDirection),
            "Rotation ascension: {rot_ids:?}"
        );

        // Texture: SUBTRACT (index 1), scale 1, contrast 1.53, neutral 0.41,
        // cutoff right 254, disabled cutoff, pattern name kept.
        assert!(p.texture.enabled);
        assert_eq!(
            p.texture.mode,
            crita_brush_engine::TexturingMode::Subtract,
            "TexturingMode=1 == SUBTRACT"
        );
        assert!((p.texture.scale - 1.0).abs() < 1e-6);
        assert!((p.texture.contrast - 1.53).abs() < 1e-6);
        assert!((p.texture.neutral_point - 0.41).abs() < 1e-6);
        assert_eq!(
            p.texture.cutoff_policy,
            crita_brush_engine::CutoffPolicy::Disabled
        );
        assert_eq!(p.texture.cutoff_left, 0);
        assert_eq!(p.texture.cutoff_right, 254);
        assert!(!p.texture.invert);
        // The pattern name is reported (not silently dropped): with an empty
        // catalog the texture cannot resolve, so it warns about the file.
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains("Graphite_RealGrain_01.png")),
            "texture pattern name reported: {:?}",
            rep.warnings
        );
        // Texture Strength dynamics: pressure + declination, own curves.
        assert!(p.texture_option.is_checked, "Texture Strength ON");
        let tex_ids: Vec<_> = p.texture_option.sensors.iter().map(|s| s.id).collect();
        assert!(
            tex_ids.contains(&SensorId::Pressure),
            "tex strength pressure: {tex_ids:?}"
        );
        assert!(
            tex_ids.contains(&SensorId::TiltElevation),
            "tex strength declination: {tex_ids:?}"
        );
        // SUBTRACT is modeled, so it is NOT reported unsupported.
        assert!(
            !rep.unsupported_fields
                .iter()
                .any(|f| f.contains("TexturingMode")),
            "SUBTRACT suportado: {:?}",
            rep.unsupported_fields
        );

        // Masked Brush: disabled, dodge, rotation(fuzzy) + scatter 0.33, both axes.
        let mb = &p.masked_brush;
        assert!(!mb.enabled, "Masked Brush OFF");
        assert_eq!(
            mb.composite_op,
            crita_brush_engine::MaskingCompositeOp::ColorDodge
        );
        assert!(mb.use_master_size);
        assert!(
            (mb.master_size_ratio - 0.158_814_92).abs() < 1e-5,
            "master coeff {}",
            mb.master_size_ratio
        );
        assert!(mb.rotation_option.is_checked);
        assert!(mb
            .rotation_option
            .sensors
            .iter()
            .any(|s| s.id == SensorId::FuzzyPerDab));
        assert!(mb.scatter_option.is_checked);
        assert!((mb.scatter_option.strength - 0.33).abs() < 1e-6);
        assert!(mb.scatter_x && mb.scatter_y);

        // Contract: this reduced-SK2-06 fixture has NO key left silently
        // unmapped. (The full preset's only unmapped-adjacent keys are the
        // unported color dynamics, which are explicitly reported instead.)
        assert!(
            rep.unmapped_keys.is_empty(),
            "chaves silenciosamente ignoradas: {:?}",
            rep.unmapped_keys
        );
    }

    #[test]
    fn texture_subtract_mode_carves_grain_into_the_dab() {
        // SK2-06 uses TexturingMode=1 (SUBTRACT) with a high-contrast grain map:
        // the dark texels carve coverage out of the dab (reducing the average
        // coverage of the footprint), while the light texels leave it intact.
        // A neutral texture (strength 0) must leave the dab untouched. This
        // proves the importer+motor route the real SUBTRACT mode into the dab
        // (the old index mapping misread 1 as SUBTRACT already, but 2/3 were
        // wrongly Darken/Lighten; here we pin the actual coverage effect).
        use crita_brush_engine::{
            Image, PixelBrush, PixelBrushParams, Rgba, Texture, TexturePattern, TexturingMode,
        };

        // Mean alpha over the dab footprint (pixels the PLAIN dab covers).
        let mean_footprint = |strength: f32, footprint: &[(usize, usize)]| -> f32 {
            let tex = Texture {
                enabled: true,
                mode: TexturingMode::Subtract,
                strength,
                scale: 1.0,
                contrast: 1.53,
                neutral_point: 0.5,
                pattern: TexturePattern::Checker,
                ..Texture::default()
            };
            let mut p = PixelBrushParams {
                size: 24.0,
                opacity: 1.0,
                color: Rgba::BLACK,
                texture: tex,
                ..Default::default()
            };
            p.tip.auto_spacing = false;
            let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
            let brush = PixelBrush::new(p);
            brush.dab(&mut img, 40.0, 40.0, 1.0);
            let mut sum = 0.0;
            for &(x, y) in footprint {
                sum += img.data[y * img.width + x].a;
            }
            sum / footprint.len() as f32
        };

        // Footprint = pixels the plain (strength 0) dab actually covers.
        let tex0 = Texture {
            enabled: true,
            mode: TexturingMode::Subtract,
            strength: 0.0,
            ..Texture::default()
        };
        let mut p0 = PixelBrushParams {
            size: 24.0,
            opacity: 1.0,
            color: Rgba::BLACK,
            texture: tex0,
            ..Default::default()
        };
        p0.tip.auto_spacing = false;
        let mut plain = Image::new(80, 80, Rgba::TRANSPARENT);
        let b0 = PixelBrush::new(p0);
        b0.dab(&mut plain, 40.0, 40.0, 1.0);
        let mut footprint = Vec::new();
        for y in 0..80 {
            for x in 0..80 {
                // Solid interior only (excludes the AA edge).
                if plain.data[y * 80 + x].a > 0.98 {
                    footprint.push((x, y));
                }
            }
        }
        assert!(
            footprint.len() > 150,
            "footprint cobriu o dab: {}",
            footprint.len()
        );

        let carved = mean_footprint(1.0, &footprint);
        let neutral = mean_footprint(0.0, &footprint);
        assert!(
            carved < neutral - 0.15,
            "SUBTRACT + alto contraste cava o grão (média caiu: {carved} vs {neutral})"
        );
        assert!(
            (neutral - 1.0).abs() < 1e-3,
            "strength 0 mantém o dab intacto (média ~1: {neutral})"
        );
    }

    #[test]
    fn opacity_option_strength_stays_one_with_pressure_opacity() {
        // OpacityValue=0.5 + PressureOpacity=true: the base lives in `p.opacity`
        // only; the curve option stays a pure 0..1 multiplier (strength 1.0), so
        // the base is never applied twice.
        let xml = r#"<Preset paintopid="paintbrush" name="O">
            <param name="OpacityValue" type="float">0.5</param>
            <param name="PressureOpacity" type="bool">true</param>
            <param name="OpacityUseCurve" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("O")).unwrap();
        assert!((p.opacity - 0.5).abs() < 1e-6, "opacity {}", p.opacity);
        assert_eq!(p.opacity_option.strength, 1.0, "strength pinned to 1.0");
        assert_eq!(p.opacity_option.strength_min, 0.0);
        assert_eq!(p.opacity_option.strength_max, 1.0);
    }

    #[test]
    fn flow_value_0_255_stays_normalized() {
        // FlowValue=128 (0..255) must normalize to ~128/255, never overwrite
        // `flow_option.strength` with a value > 1.0.
        let xml = r#"<Preset paintopid="paintbrush" name="F">
            <param name="FlowValue" type="float">128</param>
            <param name="PressureFlow" type="bool">true</param>
            <param name="FlowUseCurve" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("F")).unwrap();
        assert!(
            (p.flow_option.strength - 128.0 / 255.0).abs() < 1e-6,
            "flow strength {} (esperado {})",
            p.flow_option.strength,
            128.0 / 255.0
        );
        assert!(p.flow_option.strength <= 1.0);
    }

    #[test]
    fn scatter_strength_max_stays_5_on_primary_and_masked() {
        // Even with a low ScatterValue the range must stay 0..500 % on both the
        // primary and the masked brush.
        let xml = r#"<Preset paintopid="paintbrush" name="S">
            <param name="PressureScatter" type="bool">true</param>
            <param name="ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("S")).unwrap();
        assert_eq!(p.scatter_option.strength_max, 5.0);
        assert_eq!(p.masked_brush.scatter_option.strength_max, 5.0);
        assert!((p.scatter_option.strength - 0.33).abs() < 1e-6);
    }

    #[test]
    fn single_letter_typos_are_not_swallowed_by_known_groups() {
        // Keys starting with lowercase h/s/v were silently absorbed by the old
        // 1-letter KNOWN_GROUPS prefixes; they must now surface as unmapped.
        let xml = r#"<Preset paintopid="paintbrush" name="Typos">
            <param name="hardness_typo" type="float">1</param>
            <param name="scatter_typo" type="float">1</param>
            <param name="version_typo" type="int">1</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (_, rep) = map_preset_xml(xml, &mut cat, Some("Typos")).unwrap();
        for k in ["hardness_typo", "scatter_typo", "version_typo"] {
            assert!(
                rep.unmapped_keys.iter().any(|u| u == k),
                "{k} deveria estar em unmapped_keys: {:?}",
                rep.unmapped_keys
            );
        }
        // The legitimate HSV color-dynamics family keys are recognized (exact,
        // not via a 1-letter prefix), and a bare `h`/`s`/`v` typo is gone from
        // recognition (so it would surface too).
        let ok = r#"<Preset paintopid="paintbrush" name="Ok">
            <param name="hValue" type="float">1</param>
            <param name="vSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="Pressureh" type="bool">false</param>
            <param name="paintop" type="string"><![CDATA[paintbrush]]></param>
        </Preset>"#;
        let (_, rep2) = map_preset_xml(ok, &mut cat, Some("Ok")).unwrap();
        assert!(rep2.unmapped_keys.is_empty(), "{:?}", rep2.unmapped_keys);
    }

    #[test]
    fn consumed_key_sharing_a_known_prefix_is_not_unsupported() {
        // `ColorSource/Type` is consumed (mapped) while `ColorSource` itself is
        // an unported feature group. The consumed key must not turn into an
        // unsupported/ unmapped entry.
        let xml = r#"<Preset paintopid="paintbrush" name="C">
            <param name="ColorSource/Type" type="string"><![CDATA[plain]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (_, rep) = map_preset_xml(xml, &mut cat, Some("C")).unwrap();
        assert!(
            !rep.unmapped_keys.iter().any(|k| k == "ColorSource/Type"),
            "chave consumida em unmapped: {:?}",
            rep.unmapped_keys
        );
    }

    #[test]
    fn predefined_size_is_scale_times_natural_tip_diameter() {
        // Real-world bug: a predefined `.gbr` brush imported at ~9 px because the
        // size used the DEFAULT 24 instead of the tip's natural width × scale.
        // Create a 40x20 grayscale `.gbr`, index it, and import a preset that
        // references it with scale=0.5 → size must be 40*0.5 = 20 (width), not
        // 24*0.5 = 12.
        let dir = std::env::temp_dir().join("crita_scale_predef_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tip_path = dir.join("chisel.gbr");
        let px: Vec<u8> = (0..(40 * 20)).map(|i| (i % 256) as u8).collect();
        let gbr = crate::format::tests::gbr_bytes(40, 20, 1, 10, &px);
        std::fs::write(&tip_path, &gbr).unwrap();

        let mut cat = Catalog::default();
        cat.index_single_file(&tip_path, Some(crate::AssetKind::BrushTip), &[])
            .unwrap();

        let xml = r#"<Preset paintopid="paintbrush" name="Predef">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="chisel.gbr" scale="0.5" spacing="0.1"/>]]></param>
        </Preset>"#;
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("Predef")).unwrap();
        assert!(
            rep.warnings.is_empty(),
            "tip should resolve: {:?}",
            rep.warnings
        );
        assert_eq!(p.brush_type, BrushType::Predefined);
        assert_eq!(
            (p.sampled.bitmap.width, p.sampled.bitmap.height),
            (40, 20),
            "tip decoded at natural size"
        );
        assert!(
            (p.size - 20.0).abs() < 0.01,
            "size = width × scale = 20, got {}",
            p.size
        );

        // Missing tip: warning emitted and size falls back (no panic, no 1x1
        // natural scale producing 0).
        let miss = r#"<Preset paintopid="paintbrush" name="Miss">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="nope.gbr" scale="0.5"/>]]></param>
        </Preset>"#;
        let (pm, rm) = map_preset_xml(miss, &mut cat, Some("Miss")).unwrap();
        assert!(rm.warnings.iter().any(|w| w.contains("not found")));
        assert!(pm.size >= 1.0, "fallback size sane: {}", pm.size);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pressure_texture_strength_switch_is_mapped() {
        // `PressureTexture/Strength/` is the Texture Strength master switch in
        // real presets; it must be honoured and recognized (not unmapped).
        let on = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
            <param name="PressureTexture/Strength/" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(on, &mut cat, Some("T")).unwrap();
        assert!(p.texture_option.is_checked, "switch ON → texture option ON");
        assert!(!rep
            .unmapped_keys
            .iter()
            .any(|k| k.starts_with("PressureTexture")));

        let off = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
            <param name="PressureTexture/Strength/" type="bool">false</param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(off, &mut cat, Some("T")).unwrap();
        assert!(
            !p2.texture_option.is_checked,
            "switch OFF → texture option OFF"
        );

        // OFF with a RESIDUAL active sensor: `map_curve_option_params_into`
        // would set `is_checked = true` from the sensor, so the switch must be
        // re-imposed after it (clearing the sensors too).
        let off_sensor = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
            <param name="PressureTexture/Strength/" type="bool">false</param>
            <param name="Texture/Strength/Sensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
        let (p3, _) = map_preset_xml(off_sensor, &mut cat, Some("T")).unwrap();
        assert!(
            !p3.texture_option.is_checked,
            "switch OFF vence o sensor residual"
        );
        assert!(
            p3.texture_option.sensors.is_empty(),
            "sensores limpos quando OFF: {:?}",
            p3.texture_option.sensors
        );
    }

    #[test]
    fn texturing_mode_unsupported_modes_are_reported() {
        let one = |idx: i32| {
            let xml = format!(
                r#"<Preset paintopid="paintbrush" name="M">
                    <param name="Texture/Pattern/Enabled" type="bool">true</param>
                    <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
                    <param name="Texture/Pattern/TexturingMode" type="int">{idx}</param>
                </Preset>"#
            );
            let mut cat = Catalog::default();
            let (p, rep) = map_preset_xml(&xml, &mut cat, Some("M")).unwrap();
            (p.texture.mode, rep)
        };
        // Unmodeled modes are reported (ColorDodge=6, Lightness=2).
        for (idx, label) in [(6, "Color Dodge"), (2, "Lightness Map")] {
            let (mode, rep) = one(idx);
            assert!(!mode.is_supported(), "idx {idx} deve ser não suportado");
            assert!(
                rep.unsupported_fields
                    .iter()
                    .any(|f| f.contains("TexturingMode") && f.contains(label)),
                "idx {idx} ({label}) não reportado: {:?}",
                rep.unsupported_fields
            );
        }
        // Modeled modes are NOT reported (Subtract=1, Multiply=0).
        for idx in [1, 0] {
            let (mode, rep) = one(idx);
            assert!(mode.is_supported(), "idx {idx} deve ser suportado");
            assert!(
                !rep.unsupported_fields
                    .iter()
                    .any(|f| f.contains("TexturingMode")),
                "idx {idx} não deveria ser reportado: {:?}",
                rep.unsupported_fields
            );
        }
    }

    #[test]
    fn spacing_isotropic_is_imported_and_consumed() {
        let iso = r#"<Preset paintopid="paintbrush" name="I">
            <param name="SpacingValue" type="float">1</param>
            <param name="Spacing/Isotropic" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(iso, &mut cat, Some("I")).unwrap();
        assert!(p.isotropic_spacing, "Spacing/Isotropic=true importado");
        assert!(
            !rep.unmapped_keys.iter().any(|k| k == "Spacing/Isotropic"),
            "chave consumida: {:?}",
            rep.unmapped_keys
        );

        let aniso = r#"<Preset paintopid="paintbrush" name="A">
            <param name="Spacing/Isotropic" type="bool">false</param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(aniso, &mut cat, Some("A")).unwrap();
        assert!(!p2.isotropic_spacing, "Isotropic=false → anisotrópico");
        assert!(
            !PixelBrushParams::default().isotropic_spacing,
            "default off"
        );

        // Masked brush spacing isotropy.
        let m = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/Spacing/Isotropic" type="bool">true</param>
        </Preset>"#;
        let (pm, _) = map_preset_xml(m, &mut cat, Some("M")).unwrap();
        assert!(pm.masked_brush.isotropic_spacing);
    }

    #[test]
    fn masked_flow_master_switch_is_consumed() {
        // `MaskingBrush/Preset/PressureFlow` gates the masked Flow curve option;
        // it must be consumed (not left unmapped) and honoured.
        let xml = r#"<Preset paintopid="paintbrush" name="MF">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureFlow" type="bool">false</param>
            <param name="MaskingBrush/Preset/FlowValue" type="float">0.5</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("MF")).unwrap();
        assert!(
            !p.masked_brush.flow_option.use_curve,
            "switch off → no curve"
        );
        assert!(
            !rep.unmapped_keys.iter().any(|k| k.contains("PressureFlow")),
            "{:?}",
            rep.unmapped_keys
        );
    }

    #[test]
    fn hsv_dynamics_off_and_on_are_mapped_not_reported() {
        // Krita `KisHSVOption`: h/s/v + Pressureh/Pressures/Pressurev, mapped
        // into color_dynamics.hsv/sat/val. OFF => options disabled, no HSV
        // unsupported entry, no unmapped keys.
        let off = r#"<Preset paintopid="paintbrush" name="Off">
            <param name="Pressureh" type="bool">false</param>
            <param name="Pressures" type="bool">false</param>
            <param name="Pressurev" type="bool">false</param>
            <param name="hValue" type="float">1</param>
            <param name="sSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="vUseCurve" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(off, &mut cat, Some("Off")).unwrap();
        assert!(
            rep.unmapped_keys.is_empty(),
            "off unmapped: {:?}",
            rep.unmapped_keys
        );
        assert!(
            !rep.unsupported_fields
                .iter()
                .any(|f| f.contains("Hue/Saturation/Value")),
            "off não reporta HSV: {:?}",
            rep.unsupported_fields
        );
        assert!(!p.color_dynamics.hsv.is_checked, "hsv OFF");
        assert!(
            !p.color_dynamics.sat.is_checked,
            "sat OFF (residual sSensor ignorado)"
        );
        assert!(!p.color_dynamics.val.is_checked, "val OFF");
        assert!(p.color_dynamics.hsv.sensors.is_empty());

        // ON with an hSensor blob => hsv checked + sensor loaded, NOT reported.
        let on = r#"<Preset paintopid="paintbrush" name="On">
            <param name="Pressureh" type="bool">true</param>
            <param name="hSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
        let (p2, rep2) = map_preset_xml(on, &mut cat, Some("On")).unwrap();
        assert!(p2.color_dynamics.hsv.is_checked, "hsv ON");
        assert_eq!(p2.color_dynamics.hsv.sensors.len(), 1, "hSensor carregado");
        assert_eq!(p2.color_dynamics.hsv.sensors[0].id, SensorId::Pressure);
        assert!(
            !rep2
                .unsupported_fields
                .iter()
                .any(|f| f.contains("Hue/Saturation/Value")),
            "ON não reporta HSV (mapeado): {:?}",
            rep2.unsupported_fields
        );
        assert!(!rep2
            .unmapped_keys
            .iter()
            .any(|k| k == "Pressureh" || k == "hSensor"));
    }

    #[test]
    fn darken_and_mix_are_mapped_with_master_switch() {
        // ON: Darken/Mix checked + sensors loaded; not reported.
        let on = r#"<Preset paintopid="paintbrush" name="DM">
            <param name="PressureDarken" type="bool">true</param>
            <param name="DarkenSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="PressureMix" type="bool">true</param>
            <param name="MixValue" type="float">0.5</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(on, &mut cat, Some("DM")).unwrap();
        assert!(p.color_dynamics.darken.is_checked);
        assert!(p.color_dynamics.mix.is_checked);
        assert!(!p.color_dynamics.darken.sensors.is_empty());
        assert!(
            !rep.unsupported_fields
                .iter()
                .any(|f| f.contains("Darken") || f.contains("Mix")),
            "mapeados não reportados: {:?}",
            rep.unsupported_fields
        );
        assert!(rep.unmapped_keys.is_empty(), "{:?}", rep.unmapped_keys);

        // OFF with a residual sensor: master switch re-imposes OFF (clears).
        let off = r#"<Preset paintopid="paintbrush" name="DM">
            <param name="PressureDarken" type="bool">false</param>
            <param name="DarkenSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="PressureMix" type="bool">false</param>
        </Preset>"#;
        let (p2, _) = map_preset_xml(off, &mut cat, Some("DM")).unwrap();
        assert!(
            !p2.color_dynamics.darken.is_checked,
            "Darken OFF vence sensor"
        );
        assert!(
            p2.color_dynamics.darken.sensors.is_empty(),
            "sensores limpos"
        );
        assert!(!p2.color_dynamics.mix.is_checked, "Mix OFF");
    }

    #[test]
    fn color_dynamics_value_range_is_0_1() {
        // Krita 5 writes Darken/Mix/h/s/v `Value` in 0..1 (real-preset scan:
        // Darken/Mix = 1.0; h/s/v within 0.18..1.0). Lock that these import
        // verbatim (no unexpected normalization) so a future 0..255 regression
        // would surface here.
        let xml = r#"<Preset paintopid="paintbrush" name="CD">
            <param name="PressureDarken" type="bool">true</param>
            <param name="DarkenValue" type="float">1</param>
            <param name="PressureMix" type="bool">true</param>
            <param name="MixValue" type="float">1</param>
            <param name="Pressureh" type="bool">true</param>
            <param name="hValue" type="float">0.18</param>
            <param name="Pressures" type="bool">true</param>
            <param name="sValue" type="float">0.53</param>
            <param name="Pressurev" type="bool">true</param>
            <param name="vValue" type="float">0.48</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("CD")).unwrap();
        let cd = &p.color_dynamics;
        assert!((cd.darken.strength - 1.0).abs() < 1e-6);
        assert!((cd.mix.strength - 1.0).abs() < 1e-6);
        assert!(
            (cd.hsv.strength - 0.18).abs() < 1e-6,
            "hValue {}",
            cd.hsv.strength
        );
        assert!(
            (cd.sat.strength - 0.53).abs() < 1e-6,
            "sValue {}",
            cd.sat.strength
        );
        assert!(
            (cd.val.strength - 0.48).abs() < 1e-6,
            "vValue {}",
            cd.val.strength
        );
        // All within 0..1 (no 0..100 / 0..255 leak).
        for (name, o) in [
            ("darken", &cd.darken),
            ("mix", &cd.mix),
            ("hsv", &cd.hsv),
            ("sat", &cd.sat),
            ("val", &cd.val),
        ] {
            assert!(
                (0.0..=1.0).contains(&o.strength),
                "{name} strength {} fora de 0..1",
                o.strength
            );
        }
    }

    #[test]
    fn rate_and_lightness_strength_stay_reported() {
        // Not ported: Rate + LightnessStrength remain explicitly reported.
        let xml = r#"<Preset paintopid="paintbrush" name="RL">
            <param name="PressureRate" type="bool">true</param>
            <param name="RateValue" type="float">1</param>
            <param name="LightnessStrengthValue" type="float">1</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (_, rep) = map_preset_xml(xml, &mut cat, Some("RL")).unwrap();
        assert!(rep
            .unsupported_fields
            .iter()
            .any(|f| f == "Color dynamics: Rate"));
        assert!(rep
            .unsupported_fields
            .iter()
            .any(|f| f == "Color dynamics: Lightness strength"));
    }

    #[test]
    fn airbrush_option_on_and_off_are_mapped_and_consumed() {
        let on = r#"<Preset paintopid="paintbrush" name="AB">
            <param type="internal" name="AirbrushOption/isAirbrushing">true</param>
            <param type="internal" name="AirbrushOption/rate">1000</param>
            <param type="internal" name="PaintOpSettings/ignoreSpacing">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(on, &mut cat, Some("AB")).unwrap();
        assert!(p.airbrush.enabled, "AirbrushOption on → enabled");
        // 1000 ms == 1 dab/s (slow): converted ms -> Hz.
        assert!(
            (p.airbrush.rate - 1.0).abs() < 1e-4,
            "rate 1000 ms → 1.0 Hz, veio {}",
            p.airbrush.rate
        );
        assert!(
            p.airbrush.override_spacing,
            "ignoreSpacing → override_spacing"
        );
        for k in [
            "AirbrushOption/isAirbrushing",
            "AirbrushOption/rate",
            "PaintOpSettings/ignoreSpacing",
        ] {
            assert!(
                !rep.unmapped_keys.iter().any(|u| u == k),
                "{k} em unmapped: {:?}",
                rep.unmapped_keys
            );
        }

        // OFF: enabled false, but rate still consumed (no unmapped noise).
        let off = r#"<Preset paintopid="paintbrush" name="AB">
            <param type="internal" name="AirbrushOption/isAirbrushing">false</param>
            <param type="internal" name="AirbrushOption/rate">154</param>
        </Preset>"#;
        let (p2, rep2) = map_preset_xml(off, &mut cat, Some("AB")).unwrap();
        assert!(!p2.airbrush.enabled, "OFF → disabled");
        assert!(
            (p2.airbrush.rate - 1000.0 / 154.0).abs() < 1e-3,
            "rate 154 ms → ~6.49 Hz (mesmo OFF): {}",
            p2.airbrush.rate
        );
        assert!(rep2.unmapped_keys.is_empty(), "{:?}", rep2.unmapped_keys);
    }

    #[test]
    fn paintopsettings_airbrush_family_is_mapped() {
        let xml = r#"<Preset paintopid="paintbrush" name="PS">
            <param type="internal" name="PaintOpSettings/isAirbrushing">true</param>
            <param type="internal" name="PaintOpSettings/rate">302.3</param>
            <param type="internal" name="PaintOpSettings/ignoreSpacing">false</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("PS")).unwrap();
        assert!(p.airbrush.enabled);
        assert!(
            (p.airbrush.rate - 1000.0 / 302.3).abs() < 1e-2,
            "rate 302.3 ms → ~3.31 Hz, veio {}",
            p.airbrush.rate
        );
        assert!(!p.airbrush.override_spacing);
        assert!(!rep
            .unmapped_keys
            .iter()
            .any(|k| k.starts_with("PaintOpSettings/")));
    }

    #[test]
    fn airbrush_rate_converts_ms_to_hz_and_guards_invalid() {
        let one = |val: &str| {
            let xml = format!(
                r#"<Preset paintopid="paintbrush" name="R">
                    <param type="internal" name="PaintOpSettings/isAirbrushing">true</param>
                    <param type="internal" name="PaintOpSettings/rate">{val}</param>
                </Preset>"#
            );
            let mut cat = Catalog::default();
            let (p, _) = map_preset_xml(&xml, &mut cat, Some("R")).unwrap();
            p.airbrush.rate
        };
        // 100 ms → 10 Hz.
        assert!((one("100") - 10.0).abs() < 1e-4);
        // 1000 ms → 1 Hz.
        assert!((one("1000") - 1.0).abs() < 1e-4);
        // 0 / negative / NaN → clamped at RATE_MIN (never inf/NaN).
        for bad in ["0", "-5", "NaN", "inf"] {
            let r = one(bad);
            assert!(
                r.is_finite() && (r - crita_brush_engine::AIRBRUSH_RATE_MIN).abs() < 1e-4,
                "rate inválido {bad} → {r}"
            );
        }
    }

    #[test]
    fn airbrush_both_families_consumed_without_unmapped() {
        let xml = r#"<Preset paintopid="paintbrush" name="Both">
            <param type="internal" name="AirbrushOption/isAirbrushing">true</param>
            <param type="internal" name="AirbrushOption/rate">100</param>
            <param type="internal" name="PaintOpSettings/isAirbrushing">true</param>
            <param type="internal" name="PaintOpSettings/rate">100</param>
            <param type="internal" name="PaintOpSettings/ignoreSpacing">true</param>
            <param type="internal" name="AirbrushOption/ignoreSpacing">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("Both")).unwrap();
        assert!(p.airbrush.enabled);
        assert!(
            (p.airbrush.rate - 10.0).abs() < 1e-4,
            "rate {}",
            p.airbrush.rate
        );
        assert!(rep.unmapped_keys.is_empty(), "{:?}", rep.unmapped_keys);
    }

    #[test]
    fn legacy_airbrush_rate_stays_hz() {
        let xml = r#"<Preset paintopid="paintbrush" name="Leg">
            <param name="airbrushEnabled" type="bool">true</param>
            <param name="airbrushRate" type="float">15</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("Leg")).unwrap();
        assert!(p.airbrush.enabled);
        assert!(
            (p.airbrush.rate - 15.0).abs() < 1e-4,
            "legado em Hz: {}",
            p.airbrush.rate
        );
    }

    #[test]
    fn scattering_amount_is_recognized_and_does_not_override_scatter_value() {
        // `Scattering/Amount` is internal; `ScatterValue` drives the amount.
        let xml = r#"<Preset paintopid="paintbrush" name="SA">
            <param type="internal" name="ScatterValue">5</param>
            <param type="string" name="Scattering/Amount"><![CDATA[1]]></param>
            <param type="internal" name="Scattering/AxisX">true</param>
            <param type="internal" name="Scattering/AxisY">true</param>
            <param name="PressureScatter" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("SA")).unwrap();
        assert!(
            (p.scatter_option.strength - 5.0).abs() < 1e-6,
            "ScatterValue=5 → strength 5"
        );
        assert_eq!(p.scatter_option.strength_max, 5.0, "ensure_scatter_range");
        assert!(
            !rep.unmapped_keys.iter().any(|k| k == "Scattering/Amount"),
            "{:?}",
            rep.unmapped_keys
        );
    }

    #[test]
    fn unmapped_param_keys_are_reported() {
        // Any `<param>` key that is neither consumed nor recognized must appear
        // in `report.unmapped_keys` (so silently-ignored keys never hide).
        let xml = r#"<Preset paintopid="paintbrush" name="U">
            <param name="OpacityValue" type="float">0.8</param>
            <param name="UnknownKritaKey" type="int">1</param>
            <param name="AnotherTypoKey" type="string">x</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (_, rep) = map_preset_xml(xml, &mut cat, Some("U")).unwrap();
        assert!(
            rep.unmapped_keys.iter().any(|k| k == "UnknownKritaKey"),
            "UnknownKritaKey não reportada: {:?}",
            rep.unmapped_keys
        );
        assert!(rep.unmapped_keys.iter().any(|k| k == "AnotherTypoKey"));
        // A consumed key must NOT be listed.
        assert!(!rep.unmapped_keys.iter().any(|k| k == "OpacityValue"));
    }

    #[test]
    fn sharpness_softness_and_precision_are_mapped() {
        let xml = r#"<Preset paintopid="paintbrush" name="SP">
            <param name="Sharpness/softness" type="int">88</param>
            <param name="KisPrecisionOption/precisionLevel" type="int">3</param>
            <param name="KisPresisionOption/precisionLevel" type="int">3</param>
            <param name="KisPrecisionOption/AutoPrecisionEnabled" type="bool">true</param>
            <param name="KisPresisionOption/AutoPrecisionEnabled" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("SP")).unwrap();
        assert_eq!(p.sharpness_softness, 88);
        assert_eq!(p.precision.level, 3);
        assert!(p.precision.auto);
        // BrushPrecision no longer reported unsupported (mapped).
        assert!(!rep.unsupported_fields.iter().any(|f| f == "BrushPrecision"));
        // BOTH the correct and the typo'd prefixes must be fully consumed. The
        // old `contains("cisionOption")` check was WRONG: neither
        // "KisPrecisionOption" nor "KisPresisionOption" contains "cisionOption"
        // (they contain "cisionOption"/"sisionOption"), so it hid the bug.
        assert!(
            !rep.unmapped_keys
                .iter()
                .any(|k| k.starts_with("KisPrecisionOption") || k.starts_with("KisPresisionOption")),
            "chaves de precisão não consumidas: {:?}",
            rep.unmapped_keys
        );
    }

    #[test]
    fn only_typo_precision_keys_still_populate_precision() {
        // A preset that carries ONLY the typo'd `KisPresisionOption/*` keys must
        // still fill `p.precision` (guards against the copy-paste that read
        // `KisPrecisionOption` for `level_typo`).
        let xml = r#"<Preset paintopid="paintbrush" name="TP">
            <param name="KisPresisionOption/precisionLevel" type="int">4</param>
            <param name="KisPresisionOption/AutoPrecisionEnabled" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(xml, &mut cat, Some("TP")).unwrap();
        assert_eq!(p.precision.level, 4, "level do key com typo");
        assert!(p.precision.auto, "auto do key com typo");
        assert!(
            rep.unmapped_keys.is_empty(),
            "typo keys consumidas: {:?}",
            rep.unmapped_keys
        );
    }

    #[test]
    fn masked_unknown_composite_is_reported() {
        let xml = r#"<Preset paintopid="paintbrush" name="X">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[bogus_mode]]></param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (_, rep) = map_preset_xml(xml, &mut cat, Some("X")).unwrap();
        assert!(rep
            .unsupported_fields
            .iter()
            .any(|f| f.contains("MaskingCompositeOp (bogus_mode)")));
    }

    #[test]
    fn real_krita_param_xml_maps_core_fields() {
        let mut cat = Catalog::default();
        let (p, report) = map_preset_xml(REAL_PRESET, &mut cat, Some("Wet Ink")).unwrap();
        assert_eq!(report.preset_name, "Wet Ink");
        assert_eq!(report.paintop_id, "paintbrush");
        // OpacityValue 204 (0..255) → 0.8.
        assert!((p.opacity - 0.8).abs() < 1e-3, "opacity {}", p.opacity);
        assert!((p.flow_option.strength - 0.75).abs() < 1e-6);
        assert_eq!(p.color_dynamics.painting_mode, PaintingMode::Wash);
        // brush_definition → Auto tip (MaskGenerator).
        assert_eq!(p.brush_type, BrushType::Auto);
        assert!((p.size - 40.0).abs() < 1e-3, "diameter→size: {}", p.size);
        assert!((p.tip.ratio - 0.5).abs() < 1e-6);
        assert_eq!(p.tip.spikes, 4);
        assert!(p.tip.antialias, "antialiasEdges=1");
        assert!(
            (p.tip.angle - std::f32::consts::FRAC_PI_6).abs() < 1e-5,
            "angle em radianos (π/6=30°)"
        );
        // Size dynamics from prefix params.
        assert!(p.size_option.use_curve);
        assert!(!p.size_option.sensors.is_empty(), "PressureSize sensor");
        // Texture params (no paper.pat in empty catalog → warning).
        assert!(p.texture.enabled);
        assert!((p.texture.strength - 0.4).abs() < 1e-6);
        assert!((p.texture.scale - 0.98).abs() < 1e-6);
        // All Texture/Pattern/* options map faithfully. Index 12 == HEIGHT in
        // Krita 5's `KisTextureOptionData::TexturingMode` (6 is COLOR_DODGE).
        assert_eq!(p.texture.mode, crita_brush_engine::TexturingMode::Height);
        assert!(p.texture.soft_texturing);
        assert!((p.texture.brightness - -0.25).abs() < 1e-6);
        assert!((p.texture.contrast - 1.03).abs() < 1e-6);
        assert!((p.texture.neutral_point - 0.4).abs() < 1e-6);
        assert_eq!(
            p.texture.cutoff_policy,
            crita_brush_engine::CutoffPolicy::CutoffPattern
        );
        assert_eq!(p.texture.cutoff_left, 91);
        assert_eq!(p.texture.cutoff_right, 255);
        // `offset` keeps the slider values (OffsetX=3, OffsetY=4); the random
        // spread is `max_offset` (MaximumOffsetX=256, MaximumOffsetY=128).
        assert!((p.texture.offset.0 - 3.0).abs() < 1e-6);
        assert!((p.texture.offset.1 - 4.0).abs() < 1e-6);
        assert!((p.texture.max_offset.0 - 256.0).abs() < 1e-6);
        assert!((p.texture.max_offset.1 - 128.0).abs() < 1e-6);
        assert!(p.texture.random_offset_x);
        assert!(!p.texture.random_offset_y);
        assert!(p.texture.invert);
        assert!(p.texture.auto_invert_for_eraser);
        assert!(report.warnings.iter().any(|w| w.contains("paper.pat")));
        // Stabilization + airbrush.
        assert_eq!(
            p.stabilization.mode,
            crita_brush_engine::StabilizationMode::Stabilizer
        );
        assert!((p.stabilization.smoothness_distance_max - 80.0).abs() < 1e-6);
        assert!(p.airbrush.enabled);
        // `MaskedBrush` is no longer a blanket-unsupported field (Masked Brush is
        // mapped from the real `MaskingBrush/*` keys); the fixture's bogus
        // `name="MaskedBrush"` param carries no data and is correctly not
        // reported. Genuinely unsupported fields are still surfaced.
        assert!(!report.unsupported_fields.iter().any(|f| f == "MaskedBrush"));
        // `OffsetX/Y` is mapped now (into `texture.offset`), not unsupported.
        assert!(!report
            .unsupported_fields
            .iter()
            .any(|f| f == "Texture offset"));
        assert!((p.texture.offset.0 - 3.0).abs() < 1e-6);
    }

    #[test]
    fn real_krita_gbr_brush_definition_resolves_tip() {
        // Catalog a `.gbr` tip named "ink" then reference it via brush_definition.
        let mut dir = std::env::temp_dir();
        dir.push(format!("crita_kpp_gbr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tips = dir.join("tips");
        std::fs::create_dir_all(&tips).unwrap();
        std::fs::write(
            tips.join("ink.gbr"),
            crate::format::tests::gbr_bytes(4, 4, 1, 25, &[80u8; 16]),
        )
        .unwrap();
        let (mut cat, _) = Catalog::scan(&dir);

        let xml = r#"<Preset paintopid="paintbrush" name="Gbr">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="gbr_brush" filename="ink.gbr" spacing="0.2" angle="0.174533" BrushApplication="1"/>]]></param>
            <param name="OpacityValue" type="float">1.0</param>
        </Preset>"#;
        let (p, report) = map_preset_xml(xml, &mut cat, None).unwrap();
        assert_eq!(p.brush_type, BrushType::Predefined);
        assert_eq!(p.sampled.bitmap.width, 4);
        // A grayscale (.gbr) tip is a MASK tip, so even though the preset asked
        // for LightnessMap, the engine coerces it to AlphaMask (its only app).
        assert_eq!(p.sampled.kind, crita_brush_engine::TipKind::Mask);
        assert_eq!(p.sampled.application, BrushApplication::AlphaMask);
        assert!((p.spacing - 0.2).abs() < 1e-6);
        assert!(report.warnings.is_empty(), "{report:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_krita_pressure_opacity_and_eraser() {
        let xml = r#"<Preset paintopid="paintbrush" name="E">
            <param name="PressureOpacity" type="bool">true</param>
            <param name="CurveOpacity" type="string">0,0;1,1</param>
            <param name="OpacityStrength" type="float">1.0</param>
            <param name="EraserMode" type="bool">true</param>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _r) = map_preset_xml(xml, &mut cat, None).unwrap();
        assert!(p.opacity_option.use_curve || !p.opacity_option.sensors.is_empty());
        assert_eq!(p.color_dynamics.painting_mode, PaintingMode::Erase);
    }

    #[test]
    fn thumbnail_from_kpp_keeps_colour() {
        // A colour PNG (RGB) carrying a preset chunk → colour thumbnail.
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 4, 4);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk(
                "preset".to_string(),
                "<Preset paintopid=\"paintbrush\" name=\"C\"/>".to_string(),
            )
            .unwrap();
            let mut w = enc.write_header().unwrap();
            // Solid red 4×4.
            let mut px = Vec::new();
            for _ in 0..16 {
                px.extend_from_slice(&[220, 10, 10]);
            }
            w.write_image_data(&px).unwrap();
        }
        let t = thumbnail_from_kpp_bytes(&out, 8).expect("thumb");
        assert_eq!(t.side, 8);
        // Somewhere in the square the pixel is red (R high, G/B low).
        let mut red_seen = false;
        for p in t.rgba.as_chunks::<4>().0 {
            if p[3] > 0 && p[0] > 150 && p[1] < 60 && p[2] < 60 {
                red_seen = true;
                break;
            }
        }
        assert!(red_seen, "a miniatura preserva a cor do .kpp");
    }

    #[test]
    fn external_doctype_and_xml_prolog_are_handled() {
        // Real Krita exports open the chunk with <!DOCTYPE Preset> (sometimes
        // preceded by an XML declaration).
        let with_doctype = r#"<!DOCTYPE Preset>
<Preset paintopid="paintbrush" name="Doc">
    <param name="OpacityValue" type="float">0.5</param>
</Preset>"#;
        let with_prolog = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE Preset>\n<Preset paintopid=\"paintbrush\" name=\"Pro\">\n  <param name=\"OpacityValue\" type=\"float\">0.25</param>\n</Preset>";

        // read_kpp_bytes fills the name.
        let png = kpp_png(with_doctype);
        let p = read_kpp_bytes(&png).unwrap();
        assert_eq!(p.name, "Doc");
        let png2 = kpp_png(with_prolog);
        let p2 = read_kpp_bytes(&png2).unwrap();
        assert_eq!(p2.name, "Pro");

        // map_preset_xml succeeds for both.
        let mut cat = Catalog::default();
        let (params, _r) = map_preset_xml(with_doctype, &mut cat, None).unwrap();
        assert!((params.opacity - 0.5).abs() < 1e-6);
        let (params2, _r) = map_preset_xml(with_prolog, &mut cat, None).unwrap();
        assert!((params2.opacity - 0.25).abs() < 1e-6);
    }

    #[test]
    fn thumbnail_supports_indexed_and_16bit_png() {
        // Indexed (palette) PNG: a 4×4 red palette entry.
        let mut indexed = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut indexed), 4, 4);
            enc.set_color(png::ColorType::Indexed);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_palette(vec![220, 10, 10]); // one palette colour (RGB)
            enc.add_text_chunk(
                "preset".to_string(),
                "<Preset paintopid=\"paintbrush\" name=\"I\"/>".to_string(),
            )
            .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[0u8; 16]).unwrap();
        }
        let t = thumbnail_from_kpp_bytes(&indexed, 8).expect("indexed thumb");
        assert!(
            t.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0 && p[0] > 150),
            "indexed → cor preservada"
        );

        // 16-bit RGB PNG: solid green.
        let mut deep = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut deep), 4, 4);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Sixteen);
            enc.add_text_chunk(
                "preset".to_string(),
                "<Preset paintopid=\"paintbrush\" name=\"D\"/>".to_string(),
            )
            .unwrap();
            let mut w = enc.write_header().unwrap();
            let mut px = Vec::new();
            for _ in 0..16 {
                // Green pixel at 16-bit (big-endian samples).
                px.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00]);
            }
            w.write_image_data(&px).unwrap();
        }
        let t = thumbnail_from_kpp_bytes(&deep, 8).expect("16-bit thumb");
        assert!(
            t.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0 && p[1] > 150 && p[0] < 60),
            "16-bit → verde preservado"
        );
    }
}
