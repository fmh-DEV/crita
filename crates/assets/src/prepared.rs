//! Decoding a bitmap file into a `PreparedBrushTip` — the ready-to-paint form.

use std::path::Path;

use crita_brush_engine::{BrushApplication, GrayTile, SampledTip, TipKind};

use crate::AssetId;

/// Why a bitmap tip could not be prepared. Never a panic; callers fall back to
/// skipping the asset (scan) or to `None` (lazy load).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// The file could not be read (missing/permission).
    Read(String),
    /// The PNG could not be decoded (corrupt/unsupported).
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

/// A decoded, prepared brush tip: the grayscale coverage bitmap plus the
/// metadata the UI needs. This is the boundary to the engine — the engine only
/// ever sees the immutable `GrayTile` inside a `SampledTip`, never this type.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedBrushTip {
    pub id: AssetId,
    pub name: String,
    /// The decoded coverage bitmap (luminance × alpha), shared via `Arc`.
    pub bitmap: GrayTile,
    /// Whether the source carried colour (IMAGE) or was grayscale (MASK).
    pub kind: TipKind,
    /// Mean luminance (0..=1), precomputed so the auto Neutral point is O(1)
    /// per dab once this tip becomes a `SampledTip`.
    pub auto_midpoint: f32,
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
            kind: self.kind,
            application,
            auto_midpoint: true,
            auto_midpoint_value: self.auto_midpoint,
            ..SampledTip::default()
        };
        // Coerce the application to what the tip supports (Krita clamps it).
        tip.application = tip.effective_application();
        tip
    }
}

/// Decodes a PNG file into a `PreparedBrushTip`, mapping colour to coverage.
///
/// Luminance × alpha becomes the coverage (`AlphaMask` semantics); a coloured
/// source is flagged `TipKind::Image` so it can use Color image / Lightness /
/// Gradient map, while a pure grayscale/aligned-alpha source is `TipKind::Mask`.
pub fn prepare_from_png(
    id: AssetId,
    name: String,
    path: &Path,
) -> Result<PreparedBrushTip, PrepareError> {
    let bytes = std::fs::read(path).map_err(|e| PrepareError::Read(e.to_string()))?;
    prepare_from_png_bytes(id, name, &bytes)
}

/// Same as [`prepare_from_png`] but from in-memory bytes (tests, bundles later).
pub fn prepare_from_png_bytes(
    id: AssetId,
    name: String,
    bytes: &[u8],
) -> Result<PreparedBrushTip, PrepareError> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| PrepareError::Decode(e.to_string()))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| PrepareError::Decode(e.to_string()))?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 {
        return Err(PrepareError::Empty);
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return Err(PrepareError::Decode("unsupported colour type".into())),
    };
    let is_color = matches!(info.color_type, png::ColorType::Rgb | png::ColorType::Rgba);
    let mut data = Vec::with_capacity((w * h) as usize);
    let mut lum_sum: u64 = 0;
    for i in 0..(w * h) as usize {
        let px = &buf[i * channels..i * channels + channels];
        let (lum, alpha) = match channels {
            1 => (px[0], 255),
            2 => (px[0], px[1]),
            3 => (
                ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8,
                255,
            ),
            _ => (
                ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8,
                px[3],
            ),
        };
        let cov = ((u16::from(lum) * u16::from(alpha)) / 255) as u8;
        lum_sum += u64::from(cov);
        data.push(cov);
    }
    let mean = lum_sum as f32 / ((w * h) as f32 * 255.0);
    let bitmap = GrayTile::from_u8(w, h, data);
    Ok(PreparedBrushTip {
        id,
        name,
        bitmap,
        kind: if is_color {
            TipKind::Image
        } else {
            TipKind::Mask
        },
        auto_midpoint: mean.clamp(0.0, 1.0),
    })
}
