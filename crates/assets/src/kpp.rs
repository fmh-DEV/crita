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
    Airbrush, BrushApplication, BrushTip, BrushType, ColorMixMode, CubicCurve, CurveMode,
    CurveOption, MaskType, PaintingMode, PixelBrushParams, PrecisionMode, SensorData, SensorId,
    Stabilization, TexturePattern, TipShape,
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
    let has = find_preset_text(info).is_some();
    Ok(KppHeader {
        width: info.width,
        height: info.height,
        has_preset_chunk: has,
    })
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
pub fn map_preset_xml(
    xml: &str,
    catalog: &mut Catalog,
    name_hint: Option<&str>,
) -> Result<(PixelBrushParams, KppImportReport), KppError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| KppError::BadXml(e.to_string()))?;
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

    // Helper: first element text by tag name.
    let text_of = |tag: &str| -> Option<String> {
        doc.descendants()
            .find(|n| n.tag_name().name() == tag)
            .and_then(|n| n.text())
            .map(|s| s.trim().to_owned())
    };
    let bool_of = |tag: &str| -> Option<bool> {
        text_of(tag).map(|t| t.eq_ignore_ascii_case("true") || t == "1")
    };
    let f32_of = |tag: &str| -> Option<f32> { text_of(tag).and_then(|t| t.parse().ok()) };

    let is_pixel = PAINTBRUSH_IDS
        .iter()
        .any(|id| id.eq_ignore_ascii_case(&paintop_id));

    // ---- brush definition (tip) ------------------------------------------
    if let Some(def) = doc
        .descendants()
        .find(|n| n.tag_name().name() == "brush_definition")
    {
        let def_text = def.text().map(|s| s.trim()).unwrap_or("");
        // Predefined tips carry a filename attribute (type="gbr" filename="x").
        let def_type = def.attribute("type").unwrap_or("");
        let filename = def.attribute("filename").unwrap_or("");
        if !filename.is_empty() || matches!(def_type, "gbr" | "gih" | "png") {
            if let Some((sampled, name)) = resolve_tip(catalog, filename) {
                p.sampled = sampled;
                p.brush_type = BrushType::Predefined;
                report.mapped_fields.push(format!("tip: {def_type} {name}"));
            } else {
                report
                    .warnings
                    .push(format!("tip '{filename}' not found in catalog"));
            }
        } else {
            // Auto brush: inline attributes on the empty brush_definition tag.
            map_auto_tip(def, &mut p.tip);
            p.brush_type = BrushType::Auto;
            report.mapped_fields.push("tip: Auto".to_owned());
        }
        let _ = def_text;
    }

    // ---- painting ---------------------------------------------------------
    if let Some(v) = f32_of("Opacity") {
        p.opacity = v.clamp(0.0, 1.0);
        report.mapped_fields.push("opacity".to_owned());
    }
    if let Some(v) = f32_of("Flow") {
        p.flow_option.strength = f64::from(v.clamp(0.0, 1.0));
        report.mapped_fields.push("flow".to_owned());
    }
    if let Some(mode) = text_of("PaintingMode") {
        p.color_dynamics.painting_mode = match mode.to_ascii_lowercase().as_str() {
            "wash" => PaintingMode::Wash,
            _ => PaintingMode::BuildUp,
        };
        report.mapped_fields.push(format!("painting_mode: {mode}"));
    }
    if let Some(spacing) = f32_of("Spacing") {
        p.spacing = (spacing / 100.0).clamp(0.01, 5.0);
        report.mapped_fields.push("spacing".to_owned());
    }
    if let Some(opt) = doc.descendants().find(|n| n.tag_name().name() == "Size") {
        apply_curve_option(opt, &mut p.size_option, "Size");
        report.mapped_fields.push("size dynamics".to_owned());
    }

    // ---- texture ----------------------------------------------------------
    if let Some(tex) = doc.descendants().find(|n| n.tag_name().name() == "Texture") {
        let enabled = tex
            .attribute("isEnabled")
            .map(|v| v == "true")
            .unwrap_or(false);
        let filename = tex.attribute("textureName").unwrap_or("");
        p.texture.enabled = enabled;
        if enabled {
            p.texture.strength = f32_of("strength").unwrap_or(1.0).clamp(0.0, 1.0);
            p.texture.scale = f32_of("scale").unwrap_or(16.0).max(1.0);
            if let Some(bitmap) = resolve_texture(catalog, filename) {
                p.texture.bitmap = Some(bitmap);
                report.mapped_fields.push(format!("texture: {filename}"));
            } else if !filename.is_empty() {
                report
                    .warnings
                    .push(format!("texture '{filename}' not found"));
            } else {
                p.texture.pattern = TexturePattern::Checker;
            }
        }
    }

    // ---- eraser / color mix ----------------------------------------------
    if bool_of("Eraser").unwrap_or(false) {
        p.color_dynamics.painting_mode = PaintingMode::Erase;
        report.mapped_fields.push("eraser".to_owned());
    }
    if let Some(v) = text_of("ColorMixMode") {
        p.color_mix_mode = match v.to_ascii_lowercase().as_str() {
            "spectral" => ColorMixMode::Spectral,
            "pbm" | "pigment" => ColorMixMode::Pbm,
            _ => ColorMixMode::None,
        };
        report.mapped_fields.push(format!("color_mix: {v}"));
    }

    // ---- stabilization ----------------------------------------------------
    if doc
        .descendants()
        .any(|n| n.tag_name().name() == "Stabilizer")
    {
        p.stabilization = map_stabilization(&doc);
        report.mapped_fields.push("stabilizer".to_owned());
    }

    // ---- report unsupported dynamics present but not mapped --------------
    for name in [
        "MaskedBrush",
        "ColorSource",
        "CompositeOp",
        "Smudge",
        "ColorRate",
        "SmudgeLength",
        "Mirror",
        "Sharpness",
        "Airbrush",
        "Rate",
        "BrushPrecision",
    ] {
        if doc.descendants().any(|n| n.tag_name().name() == name) {
            report.unsupported_fields.push(name.to_owned());
        }
    }
    if !is_pixel {
        report
            .unsupported_fields
            .push(format!("paintop '{paintop_id}' (non-pixel)"));
    }

    // Keep the engine default precision (subpixel level 5, no auto).
    p.precision = PrecisionMode::default();
    if let Some(rate) = f32_of("Rate") {
        p.airbrush = Airbrush {
            enabled: true,
            rate: rate.clamp(
                crita_brush_engine::AIRBRUSH_RATE_MIN,
                crita_brush_engine::AIRBRUSH_RATE_MAX,
            ),
            ..p.airbrush
        };
        report.mapped_fields.push("airbrush rate".to_owned());
    }

    Ok((p, report))
}

/// Maps an `Auto` brush's inline attributes (`<brush_definition …>`) to `BrushTip`.
fn map_auto_tip(def: roxmltree::Node<'_, '_>, tip: &mut BrushTip) {
    let a = |k: &str| def.attribute(k);
    if let Some(v) = a("diameter").and_then(|s| s.parse::<f32>().ok()) {
        // diameter is in px; the tip is sized by the brush Size elsewhere, but
        // keep ratio/spikes from the generator.
        let _ = v;
    }
    if let Some(v) = a("ratio").and_then(|s| s.parse::<f32>().ok()) {
        tip.ratio = v.clamp(0.01, 1.0);
    }
    if let Some(v) = a("angle").and_then(|s| s.parse::<f32>().ok()) {
        tip.angle = v.to_radians();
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
    // Shape: "circle" | "rectangle", mask type gaussian/soft.
    if let Some(shape) = a("shape") {
        tip.shape = if shape.eq_ignore_ascii_case("rectangle") {
            TipShape::Rectangle
        } else {
            TipShape::Circle
        };
    }
    if let Some(mask) = a("maskType") {
        tip.mask_type = match mask.to_ascii_lowercase().as_str() {
            "gaussian" => MaskType::Gaussian,
            "soft" => MaskType::Soft,
            _ => MaskType::Default,
        };
    }
}

/// Applies a `<Size>`/`<Opacity>`… curve-option element to a `CurveOption`.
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
    // Active sensors → SensorData.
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
            if let Some(l) = child
                .attribute("length")
                .and_then(|s| s.parse::<i32>().ok())
            {
                sd.length = l;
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

/// Resolves a tip referenced by name/filename through the catalog, returning the
/// engine-ready `SampledTip` (bitmap + application defaults) and the name.
fn resolve_tip(
    catalog: &mut Catalog,
    filename: &str,
) -> Option<(crita_brush_engine::SampledTip, String)> {
    let meta = find_asset_by_name(catalog, filename, |k| k.is_tip())?;
    let id = meta.id.clone();
    let name = meta.name.clone();
    let sampled = catalog_to_sampled(catalog, &id, BrushApplication::AlphaMask)?;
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
    let doc = roxmltree::Document::parse(xml).ok()?;
    doc.root_element().attribute("name").map(str::to_owned)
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
            <scale>24</scale>
        </Texture>
        <MaskedBrush/>
        <ColorSource>2</ColorSource>
    </Preset>"#;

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
        assert!((params.texture.scale - 24.0).abs() < 1e-6);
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
            <brush_definition ratio="0.5" angle="45" spikes="6" hfade="0.8" vfade="0.7" antialias="true" shape="rectangle"/>
            <Opacity>1.0</Opacity>
        </Preset>"#;
        let mut cat = Catalog::default();
        let (p, _r) = map_preset_xml(xml, &mut cat, None).unwrap();
        assert_eq!(p.brush_type, BrushType::Auto);
        assert!((p.tip.ratio - 0.5).abs() < 1e-6);
        assert!((p.tip.angle - 45f32.to_radians()).abs() < 1e-5);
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
}
