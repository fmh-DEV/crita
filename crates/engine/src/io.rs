//! `.crita` v1 document persistence (ADR-0028 §5).
//!
//! ZIP archive containing `manifest.json` + non-empty 128-px tiles as raw
//! little-endian `f32` RGBA (16 bytes/pixel, deflate-compressed). Stores
//! document pixels and layer metadata only — never UI brush drafts. Reads are
//! hardened against malformed/hostile archives (size caps, whitelisted tile
//! names, exact decompressed byte lengths, no untrusted `by_name` reads).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crita_brush_engine::{Rgba, SparseImage, SPARSE_TILE_SIZE};
use serde::{Deserialize, Serialize};

use crate::document::{Document, Layer, LayerBlendMode};
use crate::tile_patch::TILE;
use crate::LayerId;

const FORMAT_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_DIMENSION: u32 = 32_768;
const MAX_PIXELS: u64 = 64_000_000;
const MAX_LAYERS: usize = 1_024;
const BYTES_PER_PX: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentIoError {
    Io(String),
    BadFormat(String),
}

impl std::fmt::Display for DocumentIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DocumentIoError::Io(e) => write!(f, "document I/O error: {e}"),
            DocumentIoError::BadFormat(e) => write!(f, "invalid .crita document: {e}"),
        }
    }
}

impl std::error::Error for DocumentIoError {}

pub struct LoadedDocument {
    pub document: Document,
    pub foreground: Rgba,
    pub background: Rgba,
}

#[derive(Serialize)]
struct ManifestOut {
    format_version: u32,
    width: u32,
    height: u32,
    dpi: u32,
    foreground: [f32; 4],
    background: [f32; 4],
    active_layer: u64,
    paper: Option<[f32; 4]>,
    layers: Vec<LayerMetaOut>,
}

#[derive(Serialize)]
struct LayerMetaOut {
    id: u64,
    name: String,
    visible: bool,
    opacity: f32,
    blend_mode: &'static str,
    locked: bool,
    tiles_non_empty_count: usize,
}

#[derive(Deserialize)]
struct ManifestIn {
    format_version: u32,
    width: u32,
    height: u32,
    dpi: u32,
    foreground: [f32; 4],
    background: [f32; 4],
    active_layer: u64,
    #[serde(default = "default_paper")]
    paper: Option<[f32; 4]>,
    layers: Vec<LayerMetaIn>,
}

#[derive(Deserialize)]
struct LayerMetaIn {
    id: u64,
    name: String,
    visible: bool,
    opacity: f32,
    blend_mode: BlendIn,
    #[serde(default)]
    locked: bool,
    tiles_non_empty_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BlendIn {
    Normal,
    Erase,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    #[serde(rename = "dodge")]
    ColorDodge,
    Burn,
    #[serde(rename = "add")]
    Addition,
    Divide,
    Color,
    Luminosity,
    Hue,
    Saturation,
    #[serde(rename = "soft_light_svg")]
    SoftLightSvg,
    #[serde(rename = "linear_burn")]
    LinearBurn,
    #[serde(rename = "linear_dodge")]
    LinearDodge,
    #[serde(rename = "hard_light")]
    HardLight,
    Subtract,
    Difference,
    Exclusion,
    Parallel,
}

fn default_paper() -> Option<[f32; 4]> {
    Some([1.0, 1.0, 1.0, 1.0])
}

fn rgba_arr(c: Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

fn arr_rgba(a: [f32; 4]) -> Result<Rgba, DocumentIoError> {
    if a.iter().any(|v| !v.is_finite()) {
        return Err(DocumentIoError::BadFormat(
            "non-finite colour channel".into(),
        ));
    }
    Ok(Rgba {
        r: a[0],
        g: a[1],
        b: a[2],
        a: a[3],
    })
}

fn tile_geometry(
    tx: usize,
    ty: usize,
    tw: usize,
    th: usize,
    w: usize,
    h: usize,
) -> Option<(usize, usize, usize, usize)> {
    if tx >= tw || ty >= th {
        return None;
    }
    let ts = TILE as usize;
    let x0 = tx.checked_mul(ts)?;
    let y0 = ty.checked_mul(ts)?;
    if x0 >= w || y0 >= h {
        return None;
    }
    let cols = (x0 + ts).min(w) - x0;
    let rows = (y0 + ts).min(h) - y0;
    Some((x0, y0, cols, rows))
}

fn tile_is_non_empty(img: &SparseImage, tx: usize, ty: usize) -> bool {
    img.tile(tx as u32, ty as u32).is_some_and(|t| {
        t.iter()
            .any(|p| p.r != 0.0 || p.g != 0.0 || p.b != 0.0 || p.a != 0.0)
    })
}

fn encode_tile(img: &SparseImage, tx: usize, ty: usize) -> Vec<u8> {
    let ts = TILE as usize;
    debug_assert_eq!(ts, SPARSE_TILE_SIZE);
    let x0 = tx * ts;
    let y0 = ty * ts;
    let cols = (x0 + ts).min(img.width()) - x0;
    let rows = (y0 + ts).min(img.height()) - y0;
    let mut out = Vec::with_capacity(cols * rows * BYTES_PER_PX);
    let mut row_buf = [Rgba::TRANSPARENT; SPARSE_TILE_SIZE];
    for y in y0..y0 + rows {
        img.read_row(y, x0, x0 + cols, &mut row_buf);
        for p in &row_buf[..cols] {
            out.extend_from_slice(&p.r.to_le_bytes());
            out.extend_from_slice(&p.g.to_le_bytes());
            out.extend_from_slice(&p.b.to_le_bytes());
            out.extend_from_slice(&p.a.to_le_bytes());
        }
    }
    out
}

/// Saves `doc` atomically (write `path` + `.tmp`, then rename) with current colours.
/// Saves `doc` atomically (write `path` + `.tmp`, then rename) with current colours.
pub fn save_document(
    path: &Path,
    doc: &Document,
    foreground: Rgba,
    background: Rgba,
) -> Result<(), DocumentIoError> {
    let w = doc.width;
    let h = doc.height;
    let tw = w.div_ceil(TILE as usize);
    let th = h.div_ceil(TILE as usize);
    let mut meta_out = Vec::with_capacity(doc.layers.len());
    for layer in &doc.layers {
        let mut count = 0usize;
        for ty in 0..th {
            for tx in 0..tw {
                if tile_is_non_empty(&layer.image, tx, ty) {
                    count += 1;
                }
            }
        }
        meta_out.push(LayerMetaOut {
            id: layer.id.0,
            name: layer.name.clone(),
            visible: layer.visible,
            opacity: layer.opacity,
            blend_mode: layer.blend_mode.as_str(),
            locked: layer.locked,
            tiles_non_empty_count: count,
        });
    }
    let manifest = ManifestOut {
        format_version: FORMAT_VERSION,
        width: w as u32,
        height: h as u32,
        dpi: doc.dpi,
        foreground: rgba_arr(foreground),
        background: rgba_arr(background),
        active_layer: doc.active.0,
        paper: doc.paper.map(rgba_arr),
        layers: meta_out,
    };
    let manifest_json = serde_json::to_vec(&manifest)
        .map_err(|e| DocumentIoError::Io(format!("manifest serialize: {e}")))?;

    let tmp_path = tmp_sibling_path(path);
    let result = write_zip_streamed(&tmp_path, &manifest_json, doc);
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        DocumentIoError::Io(format!(
            "rename {} -> {}: {e}",
            tmp_path.display(),
            path.display()
        ))
    })
}

fn tmp_sibling_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn write_zip_streamed(
    tmp_path: &Path,
    manifest_json: &[u8],
    doc: &Document,
) -> Result<(), DocumentIoError> {
    let file = File::create(tmp_path)
        .map_err(|e| DocumentIoError::Io(format!("create {}: {e}", tmp_path.display())))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("manifest.json", opts)
        .map_err(|e| DocumentIoError::Io(e.to_string()))?;
    zip.write_all(manifest_json)
        .map_err(|e| DocumentIoError::Io(e.to_string()))?;

    // Encode and write one tile at a time (peak extra RAM is a single tile
    // payload, not a full uncompressed copy of all layers).
    let tw = doc.width.div_ceil(TILE as usize);
    let th = doc.height.div_ceil(TILE as usize);
    for layer in &doc.layers {
        for ty in 0..th {
            for tx in 0..tw {
                if tile_is_non_empty(&layer.image, tx, ty) {
                    let name = format!("tiles/{}/{tx}_{ty}.bin", layer.id.0);
                    zip.start_file(&name, opts)
                        .map_err(|e| DocumentIoError::Io(e.to_string()))?;
                    let payload = encode_tile(&layer.image, tx, ty);
                    zip.write_all(&payload)
                        .map_err(|e| DocumentIoError::Io(e.to_string()))?;
                }
            }
        }
    }
    let mut finished = zip
        .finish()
        .map_err(|e| DocumentIoError::Io(e.to_string()))?;
    finished
        .flush()
        .map_err(|e| DocumentIoError::Io(e.to_string()))?;
    Ok(())
}

pub fn load_document(path: &Path) -> Result<LoadedDocument, DocumentIoError> {
    let file = File::open(path).map_err(|e| DocumentIoError::Io(e.to_string()))?;
    read_zip_from_reader(file)
}

fn parse_canonical_tile_name(name: &str) -> Option<(u64, usize, usize)> {
    let rest = name.strip_prefix("tiles/")?.strip_suffix(".bin")?;
    let (lid_s, coords) = rest.split_once('/')?;
    let (tx_s, ty_s) = coords.split_once('_')?;
    let lid: u64 = lid_s.parse().ok()?;
    let tx: usize = tx_s.parse().ok()?;
    let ty: usize = ty_s.parse().ok()?;
    if format!("tiles/{lid}/{tx}_{ty}.bin") != name {
        return None;
    }
    Some((lid, tx, ty))
}

pub(crate) fn read_zip_from_reader<R: Read + std::io::Seek>(
    reader: R,
) -> Result<LoadedDocument, DocumentIoError> {
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|e| DocumentIoError::BadFormat(format!("zip archive: {e}")))?;
    if archive.is_empty() {
        return Err(DocumentIoError::BadFormat("empty archive".into()));
    }
    // Pass 1 borrows `&str` names only (zero String/HashMap allocation):
    // reject unsafe names and locate `manifest.json` before parsing manifest.
    let mut manifest_idx: Option<usize> = None;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| DocumentIoError::BadFormat(format!("zip header {i}: {e}")))?;
        let name = entry.name();
        if name.contains('\\') || name.starts_with('/') || name.split('/').any(|seg| seg == "..") {
            return Err(DocumentIoError::BadFormat(format!(
                "unsafe entry name '{name}'"
            )));
        }
        if name == "manifest.json" && manifest_idx.replace(i).is_some() {
            return Err(DocumentIoError::BadFormat("duplicate manifest.json".into()));
        }
    }
    let manifest_idx =
        manifest_idx.ok_or_else(|| DocumentIoError::BadFormat("missing manifest.json".into()))?;

    let manifest_bytes = {
        let mut e = archive
            .by_index(manifest_idx)
            .map_err(|e| DocumentIoError::BadFormat(e.to_string()))?;
        let mut buf = Vec::new();
        e.by_ref()
            .take((MAX_MANIFEST_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| DocumentIoError::BadFormat(format!("manifest read: {e}")))?;
        buf
    };
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(DocumentIoError::BadFormat(
            "manifest exceeds 16 MiB cap".into(),
        ));
    }
    let manifest: ManifestIn = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| DocumentIoError::BadFormat(format!("manifest JSON: {e}")))?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(DocumentIoError::BadFormat(format!(
            "unsupported format_version {}",
            manifest.format_version
        )));
    }
    if manifest.width < 1
        || manifest.height < 1
        || manifest.width > MAX_DIMENSION
        || manifest.height > MAX_DIMENSION
    {
        return Err(DocumentIoError::BadFormat(
            "width/height out of 1..=32768".into(),
        ));
    }
    let w = manifest.width as usize;
    let h = manifest.height as usize;
    let total_px = u64::from(manifest.width)
        .checked_mul(u64::from(manifest.height))
        .ok_or_else(|| DocumentIoError::BadFormat("pixel count overflow".into()))?;
    if total_px > MAX_PIXELS {
        return Err(DocumentIoError::BadFormat(
            "document exceeds 64 MP cap".into(),
        ));
    }
    if manifest.dpi < 1 || manifest.dpi > 2400 {
        return Err(DocumentIoError::BadFormat("dpi out of 1..=2400".into()));
    }
    if manifest.layers.is_empty() || manifest.layers.len() > MAX_LAYERS {
        return Err(DocumentIoError::BadFormat(
            "layers.len() must be 1..=1024".into(),
        ));
    }

    let ts = TILE as usize;
    let tw = w.div_ceil(ts);
    let th = h.div_ceil(ts);
    let mut expected_total_tiles = 0usize;
    let mut seen_ids = HashSet::with_capacity(manifest.layers.len());
    for l in &manifest.layers {
        if !seen_ids.insert(l.id) {
            return Err(DocumentIoError::BadFormat(format!(
                "duplicate layer id {}",
                l.id
            )));
        }
        if !l.opacity.is_finite() || !(0.0..=1.0).contains(&l.opacity) {
            return Err(DocumentIoError::BadFormat(
                "layer opacity outside 0..=1".into(),
            ));
        }
        if l.name.len() > crate::document::MAX_LAYER_NAME_BYTES {
            return Err(DocumentIoError::BadFormat("layer name too long".into()));
        }
        let layer_max_tiles = tw
            .checked_mul(th)
            .ok_or_else(|| DocumentIoError::BadFormat("tile grid overflow".into()))?;
        if l.tiles_non_empty_count > layer_max_tiles {
            return Err(DocumentIoError::BadFormat(
                "tiles_non_empty_count exceeds grid".into(),
            ));
        }
        expected_total_tiles = expected_total_tiles
            .checked_add(l.tiles_non_empty_count)
            .ok_or_else(|| DocumentIoError::BadFormat("tile count overflow".into()))?;
    }
    let active_layer = LayerId(manifest.active_layer);
    if !seen_ids.contains(&manifest.active_layer) {
        return Err(DocumentIoError::BadFormat(
            "active_layer is not a saved layer id".into(),
        ));
    }
    if archive.len() != expected_total_tiles + 1 {
        return Err(DocumentIoError::BadFormat(format!(
            "entry count {} != 1 + expected non-empty tiles {expected_total_tiles}",
            archive.len()
        )));
    }
    const MAX_TOTAL_TILES: usize = 262_144;
    if expected_total_tiles > MAX_TOTAL_TILES {
        return Err(DocumentIoError::BadFormat(format!(
            "declared tile count {expected_total_tiles} exceeds cap {MAX_TOTAL_TILES}"
        )));
    }
    // archive.len() already validated above BEFORE allocating any map/Strings.
    let mut by_name: HashMap<String, usize> = HashMap::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| DocumentIoError::BadFormat(format!("zip header {i}: {e}")))?;
        let name = entry.name();
        if by_name.insert(name.to_owned(), i).is_some() {
            return Err(DocumentIoError::BadFormat(format!(
                "duplicate entry '{name}'"
            )));
        }
        if name != "manifest.json" {
            let Some((lid, tx, ty)) = parse_canonical_tile_name(name) else {
                return Err(DocumentIoError::BadFormat(format!(
                    "non-canonical tile entry '{name}'"
                )));
            };
            if !seen_ids.contains(&lid) || tx >= tw || ty >= th {
                return Err(DocumentIoError::BadFormat(format!(
                    "unreferenced or out-of-range tile entry '{name}'"
                )));
            }
        }
    }

    // Decode each layer's declared entries by whitelisted path -> header index.
    let mut layers: Vec<Layer> = Vec::with_capacity(manifest.layers.len());
    for m in &manifest.layers {
        let blend = match m.blend_mode {
            BlendIn::Normal => LayerBlendMode::Normal,
            BlendIn::Erase => LayerBlendMode::Erase,
            BlendIn::Multiply => LayerBlendMode::Multiply,
            BlendIn::Screen => LayerBlendMode::Screen,
            BlendIn::Overlay => LayerBlendMode::Overlay,
            BlendIn::Darken => LayerBlendMode::Darken,
            BlendIn::Lighten => LayerBlendMode::Lighten,
            BlendIn::ColorDodge => LayerBlendMode::ColorDodge,
            BlendIn::Burn => LayerBlendMode::Burn,
            BlendIn::Addition => LayerBlendMode::Addition,
            BlendIn::Divide => LayerBlendMode::Divide,
            BlendIn::Color => LayerBlendMode::Color,
            BlendIn::Luminosity => LayerBlendMode::Luminosity,
            BlendIn::Hue => LayerBlendMode::Hue,
            BlendIn::Saturation => LayerBlendMode::Saturation,
            BlendIn::SoftLightSvg => LayerBlendMode::SoftLightSvg,
            BlendIn::LinearBurn => LayerBlendMode::LinearBurn,
            BlendIn::LinearDodge => LayerBlendMode::LinearDodge,
            BlendIn::HardLight => LayerBlendMode::HardLight,
            BlendIn::Subtract => LayerBlendMode::Subtract,
            BlendIn::Difference => LayerBlendMode::Difference,
            BlendIn::Exclusion => LayerBlendMode::Exclusion,
            BlendIn::Parallel => LayerBlendMode::Parallel,
        };
        let mut img = SparseImage::new(w, h);
        let mut found = 0usize;
        for ty in 0..th {
            for tx in 0..tw {
                let name = format!("tiles/{}/{tx}_{ty}.bin", m.id);
                let Some(&idx) = by_name.get(&name) else {
                    continue;
                };
                let (_, _, cols, rows) = tile_geometry(tx, ty, tw, th, w, h)
                    .ok_or_else(|| DocumentIoError::BadFormat("tile out of grid".into()))?;
                let expected_bytes = cols
                    .checked_mul(rows)
                    .and_then(|n| n.checked_mul(BYTES_PER_PX))
                    .ok_or_else(|| DocumentIoError::BadFormat("tile byte size overflow".into()))?;
                let data = {
                    let mut e = archive
                        .by_index(idx)
                        .map_err(|e| DocumentIoError::BadFormat(format!("tile {name}: {e}")))?;
                    let mut buf = Vec::new();
                    e.by_ref()
                        .take((expected_bytes + 1) as u64)
                        .read_to_end(&mut buf)
                        .map_err(|e| {
                            DocumentIoError::BadFormat(format!("tile decompress {name}: {e}"))
                        })?;
                    buf
                };
                if data.len() != expected_bytes {
                    return Err(DocumentIoError::BadFormat(format!(
                        "tile {name} inflated to {} bytes, expected {expected_bytes}",
                        data.len()
                    )));
                }
                let mut tile_px = Vec::with_capacity(cols * rows);
                for r in 0..rows {
                    let src_row = r * cols * BYTES_PER_PX;
                    for c in 0..cols {
                        let o = src_row + c * BYTES_PER_PX;
                        let ch = |k: usize| {
                            f32::from_le_bytes([
                                data[o + k],
                                data[o + k + 1],
                                data[o + k + 2],
                                data[o + k + 3],
                            ])
                        };
                        let (r_, g_, b_, a_) = (ch(0), ch(4), ch(8), ch(12));
                        if !r_.is_finite() || !g_.is_finite() || !b_.is_finite() || !a_.is_finite()
                        {
                            return Err(DocumentIoError::BadFormat(format!(
                                "non-finite pixel in tile {name}"
                            )));
                        }
                        tile_px.push(Rgba {
                            r: r_,
                            g: g_,
                            b: b_,
                            a: a_,
                        });
                    }
                }
                img.write_tile_patch(tx as u32, ty as u32, cols, rows, &tile_px);
                found += 1;
            }
        }
        if found != m.tiles_non_empty_count {
            return Err(DocumentIoError::BadFormat(format!(
                "layer {} declares {} non-empty tiles but {} found",
                m.id, m.tiles_non_empty_count, found
            )));
        }
        layers.push(Layer {
            id: LayerId(m.id),
            name: m.name.clone(),
            visible: m.visible,
            opacity: m.opacity,
            blend_mode: blend,
            locked: m.locked,
            image: img,
        });
    }

    let mut document = Document::from_loaded_parts(w, h, manifest.dpi, layers, active_layer)
        .map_err(DocumentIoError::BadFormat)?;
    document.paper = match manifest.paper {
        Some(arr) => Some(arr_rgba(arr)?),
        None => None,
    };
    Ok(LoadedDocument {
        document,
        foreground: arr_rgba(manifest.foreground)?,
        background: arr_rgba(manifest.background)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::Image;

    fn tmp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "crita_io_{}_{}_{}.crita",
            tag,
            std::process::id(),
            line!()
        ))
    }

    fn sample_doc() -> (Document, Rgba, Rgba) {
        let mut doc = Document::new(300, 200, 300);
        let a = doc.active;
        let b = LayerId(5);
        // Fill bottom with deterministic fractional f32 values.
        let dw = doc.width;
        let mut base_img = Image::new(dw, doc.height, Rgba::TRANSPARENT);
        for y in 0..doc.height {
            for x in 0..dw {
                let v = ((x * 13 + y * 29) % 251) as f32 / 255.0;
                base_img.data[y * dw + x] = Rgba {
                    r: v,
                    g: (v * 0.7 + 0.13).fract(),
                    b: (1.0 - v) * 0.6,
                    a: 0.25 + 0.75 * v,
                };
            }
        }
        doc.active_layer_mut().image = SparseImage::from_dense(&base_img);
        doc.layers.push(Layer {
            locked: false,
            id: b,
            name: "Mid Multiply".into(),
            visible: true,
            opacity: 0.42,
            blend_mode: LayerBlendMode::Multiply,
            image: SparseImage::new(doc.width, doc.height),
        });
        let mut top_img = Image::new(doc.width, doc.height, Rgba::TRANSPARENT);
        // Non-empty tile only in corner (x ~ 285..300, y ~ 180..200 -> edge tile).
        for y in 185..198 {
            for x in 285..298 {
                top_img.data[y * doc.width + x] = Rgba {
                    r: 0.123_456,
                    g: 0.9,
                    b: -0.0,
                    a: 1.0,
                };
            }
        }
        doc.layers.push(Layer {
            locked: false,
            id: LayerId(9),
            name: "Hidden Top".into(),
            visible: false,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: SparseImage::from_dense(&top_img),
        });
        doc.active = a;
        doc.next_layer_id = 10;
        let fg = Rgba {
            r: 0.1,
            g: 0.2,
            b: 0.3,
            a: 1.0,
        };
        let bg = Rgba {
            r: 0.9,
            g: 0.8,
            b: 0.7,
            a: 1.0,
        };
        (doc, fg, bg)
    }

    #[test]
    fn round_trip_multi_layer_is_bit_exact_and_composite_identical() {
        let path = tmp_path("roundtrip");
        let (doc, fg, bg) = sample_doc();
        save_document(&path, &doc, fg, bg).unwrap();
        let loaded = load_document(&path).unwrap();
        assert_eq!(loaded.document.width, 300);
        assert_eq!(loaded.document.height, 200);
        assert_eq!(loaded.document.dpi, 300);
        assert_eq!(loaded.document.active, doc.active);
        assert_eq!(loaded.document.layers.len(), 3);
        assert_eq!(loaded.foreground, fg);
        assert_eq!(loaded.background, bg);
        for (a, b) in doc.layers.iter().zip(&loaded.document.layers) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.name, b.name);
            assert_eq!(a.visible, b.visible);
            assert_eq!(a.opacity.to_bits(), b.opacity.to_bits());
            assert_eq!(a.blend_mode, b.blend_mode);
            let da = a.image.to_dense();
            let db = b.image.to_dense();
            assert_eq!(da.data.len(), db.data.len());
            for (pa, pb) in da.data.iter().zip(&db.data) {
                assert_eq!(pa.r.to_bits(), pb.r.to_bits());
                assert_eq!(pa.g.to_bits(), pb.g.to_bits());
                assert_eq!(pa.b.to_bits(), pb.b.to_bits());
                assert_eq!(pa.a.to_bits(), pb.a.to_bits());
            }
        }
        // Composite-identical using crita-render layer compositor.
        fn views<'a>(d: &'a Document) -> Vec<crita_render::LayerViewSrc<'a>> {
            d.layers
                .iter()
                .map(|l| crita_render::LayerViewSrc {
                    image: crita_render::LayerSource::Sparse(&l.image),
                    opacity: l.opacity,
                    visible: l.visible,
                    blend: match l.blend_mode {
                        LayerBlendMode::Normal => crita_render::LayerBlend::Normal,
                        LayerBlendMode::Erase => crita_render::LayerBlend::Erase,
                        LayerBlendMode::Multiply => crita_render::LayerBlend::Multiply,
                        LayerBlendMode::Screen => crita_render::LayerBlend::Screen,
                        LayerBlendMode::Overlay => crita_render::LayerBlend::Overlay,
                        LayerBlendMode::Darken => crita_render::LayerBlend::Darken,
                        LayerBlendMode::Lighten => crita_render::LayerBlend::Lighten,
                        LayerBlendMode::ColorDodge => crita_render::LayerBlend::ColorDodge,
                        LayerBlendMode::Burn => crita_render::LayerBlend::Burn,
                        LayerBlendMode::Addition => crita_render::LayerBlend::Addition,
                        LayerBlendMode::Divide => crita_render::LayerBlend::Divide,
                        LayerBlendMode::Color => crita_render::LayerBlend::Color,
                        LayerBlendMode::Luminosity => crita_render::LayerBlend::Luminosity,
                        LayerBlendMode::Hue => crita_render::LayerBlend::Hue,
                        LayerBlendMode::Saturation => crita_render::LayerBlend::Saturation,
                        LayerBlendMode::SoftLightSvg => crita_render::LayerBlend::SoftLightSvg,
                        LayerBlendMode::LinearBurn => crita_render::LayerBlend::LinearBurn,
                        LayerBlendMode::LinearDodge => crita_render::LayerBlend::LinearDodge,
                        LayerBlendMode::HardLight => crita_render::LayerBlend::HardLight,
                        LayerBlendMode::Subtract => crita_render::LayerBlend::Subtract,
                        LayerBlendMode::Difference => crita_render::LayerBlend::Difference,
                        LayerBlendMode::Exclusion => crita_render::LayerBlend::Exclusion,
                        LayerBlendMode::Parallel => crita_render::LayerBlend::Parallel,
                    },
                })
                .collect()
        }
        let comp_a = crita_render::composite_layers_src(&views(&doc), doc.width, doc.height);
        let comp_b = crita_render::composite_layers_src(
            &views(&loaded.document),
            loaded.document.width,
            loaded.document.height,
        );
        assert_eq!(comp_a.data, comp_b.data);

        // Overwrite atomically with a different doc and verify no .tmp left behind.
        let (mut doc2, _, _) = sample_doc();
        doc2.layers.pop();
        save_document(&path, &doc2, fg, bg).unwrap();
        assert_eq!(load_document(&path).unwrap().document.layers.len(), 2);
        assert!(!tmp_sibling_path(&path).exists());
    }

    #[test]
    fn all_23_blend_modes_round_trip_in_v1_manifest() {
        let path = tmp_path("blend_modes");
        let mut doc = Document::new(32, 24, 300);
        let base_id = doc.active;
        doc.layer_mut(base_id).unwrap().image =
            SparseImage::from_dense(&Image::new(32, 24, Rgba::rgb(0.4, 0.5, 0.6)));
        let modes = LayerBlendMode::ALL;
        for &mode in &modes[1..] {
            let id = doc.allocate_layer_id();
            doc.layers.push(Layer {
                locked: false,
                id,
                name: format!("Blend {}", mode.as_str()),
                visible: true,
                opacity: 0.8,
                blend_mode: mode,
                image: SparseImage::from_dense(&Image::new(32, 24, Rgba::rgb(0.2, 0.7, 0.3))),
            });
        }
        save_document(&path, &doc, Rgba::TRANSPARENT, Rgba::rgb(1.0, 1.0, 1.0)).unwrap();
        let loaded = load_document(&path).unwrap();
        assert_eq!(loaded.document.layers.len(), LayerBlendMode::ALL.len());
        for (orig, got) in doc.layers.iter().zip(&loaded.document.layers) {
            assert_eq!(orig.blend_mode, got.blend_mode);
        }
        assert_eq!(LayerBlendMode::Normal.as_str(), "normal");
        assert_eq!(LayerBlendMode::Multiply.as_str(), "multiply");
        assert_eq!(LayerBlendMode::Screen.as_str(), "screen");
        assert_eq!(LayerBlendMode::Overlay.as_str(), "overlay");
        assert_eq!(LayerBlendMode::Darken.as_str(), "darken");
        assert_eq!(LayerBlendMode::Lighten.as_str(), "lighten");
        for mode in LayerBlendMode::ALL {
            let json = serde_json::to_value(mode.as_str()).unwrap();
            let back: BlendIn = serde_json::from_value(json).unwrap();
            let back_mode = match back {
                BlendIn::Normal => LayerBlendMode::Normal,
                BlendIn::Erase => LayerBlendMode::Erase,
                BlendIn::Multiply => LayerBlendMode::Multiply,
                BlendIn::Screen => LayerBlendMode::Screen,
                BlendIn::Overlay => LayerBlendMode::Overlay,
                BlendIn::Darken => LayerBlendMode::Darken,
                BlendIn::Lighten => LayerBlendMode::Lighten,
                BlendIn::ColorDodge => LayerBlendMode::ColorDodge,
                BlendIn::Burn => LayerBlendMode::Burn,
                BlendIn::Addition => LayerBlendMode::Addition,
                BlendIn::Divide => LayerBlendMode::Divide,
                BlendIn::Color => LayerBlendMode::Color,
                BlendIn::Luminosity => LayerBlendMode::Luminosity,
                BlendIn::Hue => LayerBlendMode::Hue,
                BlendIn::Saturation => LayerBlendMode::Saturation,
                BlendIn::SoftLightSvg => LayerBlendMode::SoftLightSvg,
                BlendIn::LinearBurn => LayerBlendMode::LinearBurn,
                BlendIn::LinearDodge => LayerBlendMode::LinearDodge,
                BlendIn::HardLight => LayerBlendMode::HardLight,
                BlendIn::Subtract => LayerBlendMode::Subtract,
                BlendIn::Difference => LayerBlendMode::Difference,
                BlendIn::Exclusion => LayerBlendMode::Exclusion,
                BlendIn::Parallel => LayerBlendMode::Parallel,
            };
            assert_eq!(
                back_mode,
                mode,
                "token {} round-trips through BlendIn",
                mode.as_str()
            );
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupt_truncated_and_hostile_archives_error_cleanly() {
        let dir = std::env::temp_dir();
        let bad1 = dir.join(format!("crita_bad_{}_notzip.crita", std::process::id()));
        fs::write(&bad1, b"not a zip").unwrap();
        assert!(load_document(&bad1).is_err());

        // Truncated real zip.
        let path = tmp_path("trunc");
        let (doc, fg, bg) = sample_doc();
        save_document(&path, &doc, fg, bg).unwrap();
        let bytes = fs::read(&path).unwrap();
        let trunc = dir.join(format!("crita_trunc_{}.crita", std::process::id()));
        fs::write(&trunc, &bytes[..bytes.len() / 2]).unwrap();
        assert!(load_document(&trunc).is_err());

        // Path traversal entry in otherwise minimal zip.
        let trav = dir.join(format!("crita_trav_{}.crita", std::process::id()));
        {
            let f = File::create(&trav).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default();
            z.start_file("manifest.json", opts).unwrap();
            let m = r#"{"format_version":1,"width":16,"height":16,"dpi":300,"foreground":[1,1,1,1],"background":[1,1,1,1],"active_layer":1,"layers":[{"id":1,"name":"L","visible":true,"opacity":1,"blend_mode":"normal","tiles_non_empty_count":0}]}"#;
            z.write_all(m.as_bytes()).unwrap();
            z.start_file("../evil.bin", opts).unwrap();
            z.write_all(b"bad").unwrap();
            z.finish().unwrap();
        }
        assert!(load_document(&trav).is_err());

        // Inflating tile bomb (payload larger than expected tile size) rejected without OOM.
        let bomb = dir.join(format!("crita_bomb_{}.crita", std::process::id()));
        {
            let f = File::create(&bomb).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("manifest.json", opts).unwrap();
            let m = r#"{"format_version":1,"width":16,"height":16,"dpi":300,"foreground":[1,1,1,1],"background":[1,1,1,1],"active_layer":1,"layers":[{"id":1,"name":"L","visible":true,"opacity":1,"blend_mode":"normal","tiles_non_empty_count":1}]}"#;
            z.write_all(m.as_bytes()).unwrap();
            z.start_file("tiles/1/0_0.bin", opts).unwrap();
            z.write_all(&vec![0u8; 2 * 1024 * 1024]).unwrap(); // expands to 2 MB, expected 16*16*16=4096 B
            z.finish().unwrap();
        }
        assert!(load_document(&bomb).is_err());

        // Non-canonical tile path rejected cleanly after count validation.
        let noncanon = dir.join(format!("crita_noncanon_{}.crita", std::process::id()));
        {
            let f = File::create(&noncanon).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default();
            z.start_file("manifest.json", opts).unwrap();
            z.write_all(b"{\"format_version\":1,\"width\":16,\"height\":16,\"dpi\":300,\"foreground\":[1,1,1,1],\"background\":[1,1,1,1],\"active_layer\":1,\"layers\":[{\"id\":1,\"name\":\"L\",\"visible\":true,\"opacity\":1,\"blend_mode\":\"normal\",\"tiles_non_empty_count\":1}]}").unwrap();
            z.start_file("tiles/1/00_0.bin", opts).unwrap();
            z.write_all(&[0u8; 4096]).unwrap();
            z.finish().unwrap();
        }
        assert!(load_document(&noncanon).is_err());

        for p in [bad1, trunc, path, trav, bomb, noncanon] {
            let _ = fs::remove_file(p);
        }
    }

    #[test]
    fn locked_flag_round_trips_and_defaults_false_without_manifest_field() {
        let path = tmp_path("locked_roundtrip");
        let (mut doc, fg, bg) = sample_doc();
        let lid = doc.active;
        doc.layer_mut(lid).unwrap().locked = true;
        save_document(&path, &doc, fg, bg).unwrap();
        let loaded = load_document(&path).unwrap();
        assert!(loaded.document.layer(lid).unwrap().locked);
        assert!(!loaded.document.layers[1].locked);
        let _ = fs::remove_file(&path);

        // Legacy v1 manifest without "locked" field still parses (serde default).
        let legacy = tmp_path("legacy_no_locked");
        {
            let f = File::create(&legacy).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default();
            z.start_file("manifest.json", opts).unwrap();
            z.write_all(b"{\"format_version\":1,\"width\":16,\"height\":16,\"dpi\":300,\"foreground\":[1,1,1,1],\"background\":[1,1,1,1],\"active_layer\":1,\"layers\":[{\"id\":1,\"name\":\"L\",\"visible\":true,\"opacity\":1,\"blend_mode\":\"normal\",\"tiles_non_empty_count\":0}]}").unwrap();
            z.finish().unwrap();
        }
        let loaded_legacy = load_document(&legacy).unwrap();
        assert!(!loaded_legacy.document.layer(LayerId(1)).unwrap().locked);
        let _ = fs::remove_file(&legacy);
    }

    #[test]
    fn paper_roundtrip_white_tint_transparent_and_legacy_manifest() {
        let dir = std::env::temp_dir().join(format!("crita_paper_io_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        // Default Document::new has white paper.
        let (mut doc, fg, bg) = sample_doc();
        assert_eq!(doc.paper, Some(Rgba::WHITE));

        for (tag, paper) in [
            ("white", Some(Rgba::WHITE)),
            (
                "tint",
                Some(Rgba {
                    r: 0.95,
                    g: 0.85,
                    b: 0.75,
                    a: 1.0,
                }),
            ),
            ("transparent", None),
        ] {
            doc.paper = paper;
            let path = dir.join(format!("{tag}.crita"));
            save_document(&path, &doc, fg, bg).unwrap();
            let loaded = load_document(&path).unwrap();
            let got = loaded.document.paper;
            match (got, paper) {
                (Some(g), Some(p)) => {
                    assert_eq!(
                        (g.r.to_bits(), g.g.to_bits(), g.b.to_bits(), g.a.to_bits()),
                        (p.r.to_bits(), p.g.to_bits(), p.b.to_bits(), p.a.to_bits())
                    );
                }
                (None, None) => {}
                other => panic!("paper mismatch: {other:?} vs {paper:?}"),
            }
            let _ = fs::remove_file(&path);
        }

        // Legacy manifest (missing `paper` key) -> default Some(WHITE); explicit null -> None.
        for (tag, omit_paper, raw_paper, expected) in [
            ("legacy", true, serde_json::Value::Null, Some(Rgba::WHITE)),
            ("explicit_null", false, serde_json::Value::Null, None),
        ] {
            let mut manifest = serde_json::json!({
                "format_version": 1,
                "width": 4,
                "height": 4,
                "dpi": 300,
                "foreground": [0.1, 0.2, 0.3, 1.0],
                "background": [1.0, 1.0, 1.0, 1.0],
                "active_layer": 1,
                "layers": [{
                    "id": 1, "name": "L", "visible": true, "opacity": 1.0,
                    "blend_mode": "normal", "tiles_non_empty_count": 0
                }]
            });
            if !omit_paper {
                manifest["paper"] = raw_paper;
            }
            let bytes = serde_json::to_vec(&manifest).unwrap();
            let path = dir.join(format!("{tag}.crita"));
            {
                let f = File::create(&path).unwrap();
                let mut z = zip::ZipWriter::new(f);
                let opts = zip::write::FileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                z.start_file("manifest.json", opts).unwrap();
                std::io::Write::write_all(&mut z, &bytes).unwrap();
                z.finish().unwrap();
            }
            let loaded = load_document(&path).unwrap();
            assert_eq!(loaded.document.paper, expected, "case {tag}");
            let _ = fs::remove_file(&path);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
