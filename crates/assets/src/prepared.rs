//! Decoding a bitmap file into a `PreparedBrushTip` / `PreparedTexture` — the
//! ready-to-paint form. Formats are handled by [`crate::format`] (`.gbr`,
//! `.gih`, `.pat`, `.png`); this module turns the decoded coverage into the
//! engine's `GrayTile`.

use std::path::Path;

use crita_brush_engine::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};

use crate::format::{self, DecodedImage};
use crate::AssetId;

/// Why a bitmap could not be prepared. Never a panic; callers fall back to
/// skipping the asset (scan) or to `None` (lazy load).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// The file could not be read (missing/permission).
    Read(String),
    /// The file failed to parse/decode (corrupt/unsupported).
    Decode(String),
    /// The image has no pixels.
    Empty,
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrepareError::Read(e) => write!(f, "read error: {e}"),
            PrepareError::Decode(e) => write!(f, "decode error: {e}"),
            PrepareError::Empty => write!(f, "empty image"),
        }
    }
}

impl std::error::Error for PrepareError {}

impl From<format::FormatError> for PrepareError {
    fn from(e: format::FormatError) -> Self {
        PrepareError::Decode(e.to_string())
    }
}

/// A decoded, prepared brush tip: the grayscale coverage bitmap plus the
/// metadata the UI needs. This is the boundary to the engine — the engine only
/// ever sees the immutable `GrayTile` inside a `SampledTip`, never this type.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedBrushTip {
    pub id: AssetId,
    pub name: String,
    /// The decoded coverage bitmap (luminance × alpha), shared via `Arc`.
    pub bitmap: GrayTile,
    /// Straight RGBA bitmap for colour tips (`ColorImage`/`LightnessMap`);
    /// `None` for monochrome/alpha-only tips.
    pub color_bitmap: Option<RgbaTile>,
    /// Whether the source carried colour (IMAGE) or was grayscale (MASK).
    pub kind: TipKind,
    /// Mean luminance (0..=1), precomputed so the auto Neutral point is O(1)
    /// per dab once this tip becomes a `SampledTip`.
    pub auto_midpoint: f32,
    /// Suggested spacing (fraction of the diameter) from the source header, if
    /// any; the UI may seed the Spacing field from it (never applied silently).
    pub suggested_spacing: Option<f32>,
    /// Extra `.gih` frames beyond frame 0 (multi-frame image hose); empty for a
    /// single-frame tip. Shared via `Arc`.
    pub frames: std::sync::Arc<[GrayTile]>,
    /// Optional straight RGBA frames parallel to `frames` (empty when no frame
    /// carries colour).
    pub color_frames: std::sync::Arc<[Option<RgbaTile>]>,
    /// Image-hose selection (mirrors the `.gih` header); `None` if single-frame.
    pub hose: Option<crita_brush_engine::GihHose>,
}

impl PreparedBrushTip {
    pub fn width(&self) -> u32 {
        self.bitmap.width
    }

    pub fn height(&self) -> u32 {
        self.bitmap.height
    }

    /// Builds the engine-facing `SampledTip` for the chosen application. The
    /// `GrayTile` is cloned by `Arc` (a pointer copy), so the hot path never
    /// reallocates the bitmap per dab. `auto_midpoint_value` is primed here.
    pub fn to_sampled_tip(&self, application: BrushApplication) -> SampledTip {
        let mut tip = SampledTip {
            bitmap: self.bitmap.clone(),
            color_bitmap: self.color_bitmap.clone(),
            kind: self.kind,
            application,
            auto_midpoint: true,
            auto_midpoint_value: self.auto_midpoint,
            frames: self.frames.clone(),
            color_frames: self.color_frames.clone(),
            hose: self.hose,
            ..SampledTip::default()
        };
        // Coerce the application to what the tip supports (Krita clamps it).
        tip.application = tip.effective_application();
        tip
    }
}

/// A decoded, prepared texture/pattern tile: a grayscale coverage bitmap the
/// engine modulates the dab by (tiled). Shared via `Arc`.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedTexture {
    pub id: AssetId,
    pub name: String,
    pub bitmap: GrayTile,
    /// Whether the source carried real colour (kept for future colour textures).
    pub is_color: bool,
}

impl PreparedTexture {
    pub fn width(&self) -> u32 {
        self.bitmap.width
    }

    pub fn height(&self) -> u32 {
        self.bitmap.height
    }
}

/// Builds a `PreparedBrushTip` from an already-decoded image.
fn tip_from_decoded(
    id: AssetId,
    name: String,
    img: DecodedImage,
) -> Result<PreparedBrushTip, PrepareError> {
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 || img.coverage.is_empty() {
        return Err(PrepareError::Empty);
    }
    let mean = mean_luma(&img.coverage);
    let bitmap = GrayTile::from_u8(w, h, img.coverage);
    let color_bitmap = img.rgba.map(|d| RgbaTile::from_u8(w, h, d));
    Ok(PreparedBrushTip {
        id,
        name,
        bitmap,
        color_bitmap,
        kind: if img.is_color {
            TipKind::Image
        } else {
            TipKind::Mask
        },
        auto_midpoint: mean,
        suggested_spacing: img.spacing,
        frames: std::sync::Arc::from(Vec::new()),
        color_frames: std::sync::Arc::from(Vec::new()),
        hose: None,
    })
}

/// Maps the assets `GihSelectMode` to the engine's dependency-free `GihMode`.
fn map_gih_mode(m: format::GihSelectMode) -> crita_brush_engine::GihMode {
    use crita_brush_engine::GihMode as G;
    match m {
        format::GihSelectMode::Incremental => G::Incremental,
        format::GihSelectMode::Random => G::Random,
        format::GihSelectMode::Angular => G::Angular,
        format::GihSelectMode::Pressure => G::Pressure,
        format::GihSelectMode::TiltX => G::TiltX,
        format::GihSelectMode::TiltY => G::TiltY,
        format::GihSelectMode::Constant => G::Constant,
        format::GihSelectMode::Unknown => G::Constant,
    }
}

/// Builds a `PreparedTexture` from an already-decoded image.
fn texture_from_decoded(
    id: AssetId,
    name: String,
    img: DecodedImage,
) -> Result<PreparedTexture, PrepareError> {
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 || img.coverage.is_empty() {
        return Err(PrepareError::Empty);
    }
    let bitmap = GrayTile::from_u8(w, h, img.coverage);
    Ok(PreparedTexture {
        id,
        name,
        bitmap,
        is_color: img.is_color,
    })
}

fn mean_luma(data: &[u8]) -> f32 {
    if data.is_empty() {
        return 0.5;
    }
    let sum: u64 = data.iter().map(|&b| u64::from(b)).sum();
    (sum as f32 / (data.len() as f32 * 255.0)).clamp(0.0, 1.0)
}

/// Decodes a brush-tip file (any supported format) into a `PreparedBrushTip`.
pub fn prepare_tip(
    id: AssetId,
    name: String,
    path: &Path,
) -> Result<PreparedBrushTip, PrepareError> {
    let bytes = std::fs::read(path).map_err(|e| PrepareError::Read(e.to_string()))?;
    prepare_tip_bytes(id, name, path, &bytes)
}

/// Same as [`prepare_tip`] but from in-memory bytes (tests, bundles later).
pub fn prepare_tip_bytes(
    id: AssetId,
    name: String,
    path: &Path,
    bytes: &[u8],
) -> Result<PreparedBrushTip, PrepareError> {
    let img = format::decode_for_tip(path, bytes)?;
    let mut tip = tip_from_decoded(id, name, img)?;
    // Multi-frame `.gih`: decode every cell and the selection ranks so the
    // engine can pick a frame per dab. Frame 0 stays in `bitmap`.
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gih"))
        .unwrap_or(false)
    {
        if let Ok(all) = format::decode_gih_all(bytes) {
            if all.frames.len() > 1 {
                let mut extra: Vec<GrayTile> = Vec::with_capacity(all.frames.len() - 1);
                let mut extra_color: Vec<Option<RgbaTile>> =
                    Vec::with_capacity(all.frames.len() - 1);
                for f in all.frames.into_iter().skip(1) {
                    if f.width == 0 || f.height == 0 {
                        // A malformed cell would break dab sampling; skip it
                        // (the hose still works with the remaining frames).
                        continue;
                    }
                    let (fw, fh) = (f.width, f.height);
                    extra_color.push(f.rgba.map(|d| RgbaTile::from_u8(fw, fh, d)));
                    extra.push(GrayTile::from_u8(fw, fh, f.coverage));
                }
                if !extra.is_empty() {
                    let ranks = &all.header.ranks;
                    // Per-rank modes (rank 0 = outermost dimension).
                    let mut modes = [crita_brush_engine::GihMode::Constant; 3];
                    let mut arr = [1u32, 1, 1];
                    if ranks.is_empty() {
                        modes[0] = crita_brush_engine::GihMode::Incremental;
                        arr[0] = all.header.ncells.max(1);
                    }
                    for (i, r) in ranks.iter().take(3).enumerate() {
                        modes[i] = map_gih_mode(r.mode);
                        arr[i] = r.count.max(1);
                    }
                    tip.hose = Some(crita_brush_engine::GihHose {
                        modes,
                        ranks: arr,
                        dim: all.header.dim,
                        counter: 0,
                    });
                    tip.frames = std::sync::Arc::from(extra);
                    if extra_color.iter().any(|o| o.is_some()) {
                        tip.color_frames = std::sync::Arc::from(extra_color);
                    }
                }
            }
        }
    }
    Ok(tip)
}

/// Decodes a texture/pattern file into a `PreparedTexture`.
pub fn prepare_texture(
    id: AssetId,
    name: String,
    path: &Path,
) -> Result<PreparedTexture, PrepareError> {
    let bytes = std::fs::read(path).map_err(|e| PrepareError::Read(e.to_string()))?;
    prepare_texture_bytes(id, name, path, &bytes)
}

/// Same as [`prepare_texture`] but from in-memory bytes.
pub fn prepare_texture_bytes(
    id: AssetId,
    name: String,
    path: &Path,
    bytes: &[u8],
) -> Result<PreparedTexture, PrepareError> {
    let img = format::decode_for_texture(path, bytes)?;
    texture_from_decoded(id, name, img)
}

// ---- Backwards-compatible PNG helpers ---------------------------------------

/// Decodes a PNG file into a `PreparedBrushTip` (kept for existing callers).
pub fn prepare_from_png(
    id: AssetId,
    name: String,
    path: &Path,
) -> Result<PreparedBrushTip, PrepareError> {
    prepare_tip(id, name, path)
}

/// Same as [`prepare_from_png`] but from in-memory bytes.
pub fn prepare_from_png_bytes(
    id: AssetId,
    name: String,
    bytes: &[u8],
) -> Result<PreparedBrushTip, PrepareError> {
    prepare_tip_bytes(id, name, Path::new("inline.png"), bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_gray(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().unwrap();
            wr.write_image_data(data).unwrap();
        }
        out
    }

    #[test]
    fn png_becomes_mask_tip_with_mean() {
        // Opaque grayscale (no alpha) is treated as black-on-white ink → inverted
        // coverage: 255-lum = [255, 155, 55, 0].
        let bytes = png_gray(2, 2, &[0, 100, 200, 255]);
        let tip = prepare_tip_bytes(
            AssetId::from_raw("t"),
            "t".into(),
            Path::new("t.png"),
            &bytes,
        )
        .unwrap();
        assert_eq!((tip.width(), tip.height()), (2, 2));
        assert_eq!(tip.kind, TipKind::Mask);
        assert!(tip.suggested_spacing.is_none());
        let mean = (255.0 + 155.0 + 55.0 + 0.0) / (4.0 * 255.0);
        assert!(
            (tip.auto_midpoint - mean).abs() < 1e-5,
            "mean {}",
            tip.auto_midpoint
        );
    }

    #[test]
    fn gbr_becomes_tip_with_suggested_spacing() {
        // A 2×2 brush: gray(2) bpp=1 spacing 40%.
        let bytes = crate::format::tests::gbr_bytes(2, 2, 1, 40, &[10, 20, 30, 40]);
        let tip = prepare_tip_bytes(
            AssetId::from_raw("g"),
            "g".into(),
            Path::new("g.gbr"),
            &bytes,
        )
        .unwrap();
        assert_eq!((tip.width(), tip.height()), (2, 2));
        assert_eq!(tip.suggested_spacing, Some(0.4));
        assert!((tip.bitmap.get(1, 1) * 255.0).round() as u8 == 40);
    }

    #[test]
    fn pat_becomes_texture() {
        let bytes = crate::format::tests::pat_bytes(2, 2, 1, &[1, 2, 3, 4]);
        let tex = prepare_texture_bytes(
            AssetId::from_raw("p"),
            "p".into(),
            Path::new("p.pat"),
            &bytes,
        )
        .unwrap();
        assert_eq!((tex.width(), tex.height()), (2, 2));
        assert!((tex.bitmap.get(0, 1) * 255.0).round() as u8 == 3); // (0,1) → second row, first col = 3
    }

    #[test]
    fn corrupt_png_is_error_not_panic() {
        assert!(prepare_tip_bytes(
            AssetId::from_raw("x"),
            "x".into(),
            Path::new("x.png"),
            b"garbage"
        )
        .is_err());
    }
}
