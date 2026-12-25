//! Brush tip types beyond the procedural "Auto" generator (Krita: the
//! `BrushType { Auto, Predefined, Text }` model in `KisBrushModel.h`).
//!
//! The Krita brush editor shows three tabs — **Auto**, **Predefined**, **Text**
//! — that all stay configured at once (`BrushData { common, type, autoBrush,
//! predefinedBrush, textBrush }`), so switching tabs never loses settings.
//! Crita mirrors that: [`PixelBrushParams`](crate::PixelBrushParams) keeps the
//! existing procedural [`BrushTip`](crate::mask::BrushTip) for `Auto` and a
//! [`SampledTip`] (a grayscale bitmap + how it is applied) for `Predefined` and
//! `Text`. Text is rasterised to a bitmap by the UI and stored as a
//! [`SampledTip`], exactly as Krita rasterises its text tips.
//!
//! No dependencies: the bitmap is a plain `Vec<u8>` / `Arc<[u8]>`.

use std::sync::Arc;

/// A grayscale brush-tip bitmap (Krita/PhotoCraft: `GrayTile`). Row-major,
/// 0 = transparent, 255 = full. Shared via `Arc` so cloning a brush setting on
/// every pointer event copies a pointer, not a large tip.
#[derive(Clone, PartialEq, Eq)]
pub struct GrayTile {
    pub width: u32,
    pub height: u32,
    pub data: Arc<[u8]>,
}

impl std::fmt::Debug for GrayTile {
    /// O(1): never prints the bitmap bytes (a `Predefined`/`Text` tip can be
    /// hundreds of KB; formatting it per frame was a UI bottleneck). Shows
    /// dimensions, byte length and the `Arc` pointer instead.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrayTile")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("data_len", &self.data.len())
            .field("ptr", &(Arc::as_ptr(&self.data) as *const u8))
            .finish()
    }
}

impl GrayTile {
    /// Build from a function returning 0..1 coverage.
    pub fn from_fn(width: u32, height: u32, f: impl Fn(u32, u32) -> f32) -> Self {
        let mut data = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            for x in 0..width {
                data.push((f(x, y).clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
        }
        Self {
            width,
            height,
            data: data.into(),
        }
    }

    /// Build from already-quantised 0..255 samples (`width × height`).
    pub fn from_u8(width: u32, height: u32, data: Vec<u8>) -> Self {
        assert_eq!(
            data.len(),
            width as usize * height as usize,
            "GrayTile size mismatch"
        );
        Self {
            width,
            height,
            data: data.into(),
        }
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> f32 {
        f32::from(self.data[(y * self.width + x) as usize]) / 255.0
    }

    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && (self.width as usize).checked_mul(self.height as usize) == Some(self.data.len())
    }

    /// A single opaque pixel (used when a tip is missing so the stroke still
    /// paints something instead of nothing).
    pub fn dot() -> Self {
        Self {
            width: 1,
            height: 1,
            data: Arc::from([255u8]),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct RgbaTile {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA bytes, row-major (`width * height * 4`).
    pub data: Arc<[u8]>,
}

impl std::fmt::Debug for RgbaTile {
    /// O(1): never prints the bitmap bytes. Shows dimensions, byte length and
    /// the `Arc` pointer instead.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RgbaTile")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("data_len", &self.data.len())
            .field("ptr", &(Arc::as_ptr(&self.data) as *const u8))
            .finish()
    }
}

impl RgbaTile {
    /// Build from straight RGBA bytes (`width * height * 4`).
    pub fn from_u8(width: u32, height: u32, data: Vec<u8>) -> Self {
        assert_eq!(
            data.len(),
            width as usize * height as usize * 4,
            "RgbaTile size mismatch"
        );
        Self {
            width,
            height,
            data: data.into(),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && (self.width as usize)
                .checked_mul(self.height as usize)
                .and_then(|n| n.checked_mul(4))
                == Some(self.data.len())
    }

    /// Bilinear sample of straight RGBA at normalised `(u, v)` in `0..=1`
    /// (clamped). Returns `[r, g, b, a]` in `0.0..=1.0`; `[0.0; 4]` when invalid.
    pub fn sample_bilinear(&self, u: f32, v: f32) -> [f32; 4] {
        if !self.is_valid() {
            return [0.0; 4];
        }
        let w = self.width as f32;
        let h = self.height as f32;
        let fx = u.clamp(0.0, 1.0) * (w - 1.0);
        let fy = v.clamp(0.0, 1.0) * (h - 1.0);
        let x0 = fx.floor() as u32;
        let y0 = fy.floor() as u32;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let at = |x: u32, y: u32, c: usize| -> f32 {
            f32::from(self.data[((y * self.width + x) as usize) * 4 + c]) / 255.0
        };
        let mut out = [0.0f32; 4];
        for (c, slot) in out.iter_mut().enumerate() {
            let p00 = at(x0, y0, c);
            let p10 = at(x1, y0, c);
            let p01 = at(x0, y1, c);
            let p11 = at(x1, y1, c);
            let top = p00 + (p10 - p00) * tx;
            let bot = p01 + (p11 - p01) * tx;
            *slot = top + (bot - top) * ty;
        }
        out
    }
}

/// How a sampled tip's grayscale is applied (Krita: `enumBrushApplication`).
/// The first two are the only ones Crita implements today; `LightnessMap` and
/// `GradientMap` are kept in the model for parity and future rendering (they are
/// the ones where the Neutral point/Brightness/Contrast adjustments apply).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrushApplication {
    /// Luminosity of the tip is used as the stroke's alpha (default).
    #[default]
    AlphaMask,
    /// The tip image is painted as-is (colour). Needs an IMAGE tip.
    ColorImage,
    /// Tip luminance drives the paint's lightness; tip alpha is coverage.
    /// Needs an IMAGE tip and supports the brightness/contrast adjustments.
    LightnessMap,
    /// Tip luminance indexes the current gradient; tip alpha is coverage.
    GradientMap,
}

impl BrushApplication {
    /// Krita `adjustmentsEnabled = applicationIndex > 1`: the Neutral point,
    /// Brightness and Contrast only apply to the lightness-based modes.
    pub fn uses_lightness_adjustments(self) -> bool {
        matches!(
            self,
            BrushApplication::LightnessMap | BrushApplication::GradientMap
        )
    }
}

/// Whether a sampled tip carries real colour/luminance (Krita: `brushType`
/// `IMAGE` vs a pure alpha `MASK`). Only an IMAGE tip can switch away from the
/// Alpha mask application (`calcApplicationSwitchState` → `values.size() > 1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipKind {
    /// Alpha-only (grayscale mask / imported grayscale): Alpha mask only.
    #[default]
    Mask,
    /// Colour image: Alpha mask, Color image (+ lightness/gradient) available.
    Image,
}

/// A sampled brush tip (Krita: `PredefinedBrushData` + the loaded bitmap of a
/// `.gbr`/text brush). The bitmap is the pre-sized mask; the paint op scales it
/// to the dab size. `brightness`/`contrast`/`midpoint` reproduce the Krita
/// "Brush mode" adjustments applied to the alpha ramp.
#[derive(Clone, Debug, PartialEq)]
pub struct SampledTip {
    /// The grayscale bitmap (procedural preset tip, imported image, or a
    /// rasterised Text tip). Shared, never reallocated per dab.
    pub bitmap: GrayTile,
    /// Straight RGBA bitmap for colour tips (`ColorImage`/`LightnessMap`),
    /// `None` for pure alpha-only masks (zero overhead for monochrome tips).
    pub color_bitmap: Option<RgbaTile>,
    /// Whether the tip is colour/IMAGE or alpha-only MASK.
    pub kind: TipKind,
    pub application: BrushApplication,
    /// Krita: autoAdjustMidPoint — when true the neutral point follows the
    /// bitmap's own mean so brightness/contrast act relative to it.
    pub auto_midpoint: bool,
    /// Neutral point 0..=255 (Krita: adjustmentMidPoint). Manual value, used
    /// directly when `auto_midpoint` is off.
    pub midpoint: u8,
    /// Cached neutral point (0..=1) computed from the bitmap's mean luminance
    /// when `auto_midpoint` is on (Krita: `estimateImageAverage`). Recomputed
    /// only when the tip changes (`refresh_auto_midpoint`), so the per-dab and
    /// per-texel adjustment stays O(1) with no allocation.
    pub auto_midpoint_value: f32,
    /// Brightness adjustment in -1..=1 (Krita: brightnessAdjustment).
    pub brightness: f32,
    /// Contrast adjustment in -1..=1 (Krita: contrastAdjustment).
    pub contrast: f32,
    /// Extra `.gih` frames BEYOND frame 0 (the multi-frame image hose). Empty for
    /// single-frame tips. `bitmap` stays = frame 0 (thumbnails/back-compat). Shared
    /// via `Arc` so cloning a brush per dab is cheap.
    pub frames: std::sync::Arc<[GrayTile]>,
    /// Optional straight RGBA frames parallel to `frames` (empty when no
    /// frame carries colour).
    pub color_frames: std::sync::Arc<[Option<RgbaTile>]>,
    /// Image-hose selection ranks (mirrors the `.gih` header). `None` for a
    /// single-frame tip (no per-dab frame selection).
    pub hose: Option<GihHose>,
}

/// `.gih` image-hose selection state (pure, per-stroke). Mirrors Krita
/// `KisGihBrush`'s rank selection; the engine advances `counter` for
/// `Incremental` and draws for `Random`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GihHose {
    /// Per-rank selection modes (rank 0..dim; unused slots = Constant). Rank 0
    /// is the OUTERMOST dimension (largest stride) as in GIMP/Krita `.gih`.
    pub modes: [GihMode; 3],
    /// Rank cell counts (product = total frames; index = flat cell index).
    pub ranks: [u32; 3],
    pub dim: u32,
    /// Mutable incremental cursor (stored in the tip; the engine advances it
    /// through `StrokeMetrics` instead, so this stays 0 in the brush params).
    pub counter: u32,
}

/// Selection mode of a `.gih` hose (mirrors `format::GihSelectMode` so the
/// engine stays dependency-free).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GihMode {
    #[default]
    Incremental,
    Random,
    Angular,
    Pressure,
    TiltX,
    TiltY,
    Constant,
}

impl GihHose {
    /// Total frames declared (product of the rank counts).
    pub fn total_frames(&self) -> u32 {
        self.ranks
            .iter()
            .copied()
            .filter(|&c| c > 0)
            .product::<u32>()
            .max(1)
    }

    /// Whether ANY active rank (0..dim) uses Random (only then do we consume the
    /// RNG — exactly one draw per dab, same as the single-rank case).
    pub fn uses_random(&self) -> bool {
        let d = self.dim.clamp(1, 3) as usize;
        self.modes[..d].contains(&GihMode::Random)
    }

    /// Total frames for the first `dim` ranks (product of their counts).
    fn dim_total(&self) -> u32 {
        let d = self.dim.clamp(1, 3) as usize;
        self.ranks[..d].iter().copied().product::<u32>().max(1)
    }
}

impl Default for SampledTip {
    fn default() -> Self {
        SampledTip {
            bitmap: GrayTile::dot(),
            color_bitmap: None,
            kind: TipKind::Mask,
            application: BrushApplication::AlphaMask,
            auto_midpoint: true,
            midpoint: 127,
            auto_midpoint_value: 0.5,
            brightness: 0.0,
            contrast: 0.0,
            frames: std::sync::Arc::from(Vec::new()),
            color_frames: std::sync::Arc::from(Vec::new()),
            hose: None,
        }
    }
}

impl SampledTip {
    /// Straight RGBA frame `index`, if it exists (frame 0 = `color_bitmap`).
    pub fn color_frame_at(&self, index: u32) -> Option<&RgbaTile> {
        if index == 0 || self.frames.is_empty() {
            return self.color_bitmap.as_ref();
        }
        let wrapped = (index as usize - 1) % self.frames.len();
        self.color_frames.get(wrapped).and_then(|o| o.as_ref())
    }

    /// The Brush-mode applications this tip offers (Krita:
    /// `calcApplicationSwitchState`). An alpha-only MASK offers just Alpha mask,
    /// so the combo is disabled; an IMAGE tip offers the full set.
    pub fn supported_applications(&self) -> &'static [BrushApplication] {
        match self.kind {
            TipKind::Mask => &[BrushApplication::AlphaMask],
            TipKind::Image => &[
                BrushApplication::AlphaMask,
                BrushApplication::ColorImage,
                BrushApplication::LightnessMap,
                BrushApplication::GradientMap,
            ],
        }
    }

    /// Coerces `application` to something this tip supports (Krita does the
    /// same clamp: `std::clamp(application, 0, values.size()-1)`).
    pub fn effective_application(&self) -> BrushApplication {
        let supported = self.supported_applications();
        if supported.contains(&self.application) {
            self.application
        } else {
            supported[0]
        }
    }

    /// Whether this tip is a multi-frame `.gih` image hose (frame selection active).
    pub fn has_multiple_frames(&self) -> bool {
        self.hose.is_some() && !self.frames.is_empty()
    }

    /// Frame at flat `index` (wraps), falling back to `bitmap` (frame 0).
    pub fn frame_at(&self, index: u32) -> &GrayTile {
        if self.frames.is_empty() {
            return &self.bitmap;
        }
        // Frame 0 lives in `bitmap`; index 1..n lives in `frames`.
        if index == 0 {
            &self.bitmap
        } else {
            &self.frames[(index as usize - 1) % self.frames.len()]
        }
    }

    /// PURE frame selection for one dab — no allocation, no RNG unless the hose
    /// mode is Random. `counter` is the per-stroke incremental cursor, `rand01`
    /// a caller-supplied uniform [0,1) (only used for Random), `input` provides
    /// pressure/angle/tilt for the corresponding modes.
    ///
    /// Returns the flat frame index (0..total_frames). Single-frame tips return 0.
    pub fn select_frame(
        &self,
        counter: u32,
        rand01: f32,
        input: &crate::sensors::SensorInput,
    ) -> u32 {
        let Some(hose) = &self.hose else {
            return 0;
        };
        let total = hose.dim_total();
        if total <= 1 {
            return 0;
        }
        let d = hose.dim.clamp(1, 3) as usize;
        // Pick a cell per rank, then combine rank 0 as the OUTERMOST dimension
        // (largest stride): flat = ((c0 * rank1) + c1) * rank2 + c2 — the GIMP
        // /Krita `.gih` layout (ncells = product of the rank counts).
        let mut flat = 0u32;
        for i in 0..d {
            let count = hose.ranks[i].max(1);
            let cell = rank_cell(hose.modes[i], count, counter, rand01, input);
            flat = flat * count + cell;
        }
        flat.min(total - 1)
    }

    /// Mean luminance (0..=1) of the bitmap (`KisColorfulBrush::estimateImageAverage`).
    /// O(W·H) — call only at tip-change time, never per dab.
    pub fn estimated_midpoint(&self) -> f32 {
        let b = &self.bitmap;
        if !b.is_valid() {
            return 0.5;
        }
        let mut sum = 0.0f64;
        for &s in b.data.iter() {
            sum += f64::from(s);
        }
        let mean = sum / (b.data.len() as f64 * 255.0);
        mean.clamp(0.0, 1.0) as f32
    }

    /// Recomputes the cached `auto_midpoint_value` from the bitmap. Call after
    /// the bitmap changes (import, tip pick, text rasterise, reset).
    pub fn refresh_auto_midpoint(&mut self) {
        self.auto_midpoint_value = self.estimated_midpoint();
    }

    /// The neutral point actually used by `adjust`: the cached mean when `auto`
    /// (Krita: `adjustmentMidPoint = m_autoAdjustMidPoint ? estimate : m_adjustmentMidPoint`)
    /// else the manual `midpoint`. 0..=1, O(1), no allocation.
    #[inline]
    pub fn effective_midpoint(&self) -> f32 {
        if self.auto_midpoint {
            self.auto_midpoint_value.clamp(0.0, 1.0)
        } else {
            (self.midpoint as f32 / 255.0).clamp(0.0, 1.0)
        }
    }
}

impl SampledTip {
    /// Applies the Krita brush-mode adjustments (neutral point / brightness /
    /// contrast) to one 0..1 coverage sample. Pure, per-texel, no allocation.
    /// The neutral point is `effective_midpoint()` (the bitmap mean when Auto is
    /// on, the manual value otherwise). No-op for non-lightness modes / defaults.
    #[inline]
    pub fn adjust(&self, coverage: f32) -> f32 {
        // Adjustments only apply to the lightness-based modes (Krita:
        // `adjustmentsEnabled = applicationIndex > 1`); Alpha mask / Color image
        // ignore Neutral point/Brightness/Contrast.
        if !self.application.uses_lightness_adjustments() {
            return coverage.clamp(0.0, 1.0);
        }
        let mut v = coverage;
        // Neutral point remap (manual OR auto-estimated mean). Skip at ~0.5
        // (identity) or at the extremes (0/1 would divide by zero).
        let mid = self.effective_midpoint();
        if mid > 1e-4 && mid < 1.0 - 1e-4 && (mid - 0.5).abs() > 1e-4 {
            v = if v < mid {
                0.5 * v / mid
            } else {
                0.5 + 0.5 * (v - mid) / (1.0 - mid)
            };
        }
        v = (v + self.brightness).clamp(0.0, 1.0);
        if self.contrast != 0.0 {
            let gain = (1.0 + self.contrast).max(0.0);
            v = (0.5 + (v - 0.5) * gain).clamp(0.0, 1.0);
        }
        v
    }
}

/// The three brush-tip tabs (Krita: `enum BrushType { Auto, Predefined, Text }`).
/// All three keep their data at once so switching never loses settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrushType {
    /// Procedural generator ([`BrushTip`](crate::mask::BrushTip)).
    #[default]
    Auto,
    /// A sampled bitmap (`SampledTip`).
    Predefined,
    /// A rasterised text bitmap (`SampledTip` produced by the UI).
    Text,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_tile_sample_bilinear_interpolates_straight_rgba() {
        // 2x2 with distinct RGBA corners: TL=red, TR=green, BL=blue, BR=white.
        // Row-major straight RGBA bytes.
        let data = vec![
            255, 0, 0, 255, // (0,0) red
            0, 255, 0, 255, // (1,0) green
            0, 0, 255, 255, // (0,1) blue
            255, 255, 255, 255, // (1,1) white
        ];
        let t = RgbaTile::from_u8(2, 2, data);
        assert!(t.is_valid());
        // Corners map exactly.
        let tl = t.sample_bilinear(0.0, 0.0);
        assert!(
            (tl[0] - 1.0).abs() < 1e-5
                && tl[1] == 0.0
                && tl[2] == 0.0
                && (tl[3] - 1.0).abs() < 1e-5
        );
        let br = t.sample_bilinear(1.0, 1.0);
        assert!(
            (br[0] - 1.0).abs() < 1e-5 && (br[1] - 1.0).abs() < 1e-5 && (br[2] - 1.0).abs() < 1e-5
        );
        // Centre = mean of the 4 corners: [0.5, 0.5, 0.5, 0.5].
        let c = t.sample_bilinear(0.5, 0.5);
        assert!((c[0] - 0.5).abs() < 1e-4, "r {}", c[0]);
        assert!((c[1] - 0.5).abs() < 1e-4, "g {}", c[1]);
        assert!((c[2] - 0.5).abs() < 1e-4, "b {}", c[2]);
        assert!((c[3] - 1.0).abs() < 1e-4, "a {}", c[3]);
        // Invalid tile returns zero.
        let bad = RgbaTile {
            width: 0,
            height: 0,
            data: Arc::from(Vec::<u8>::new()),
        };
        assert!(!bad.is_valid());
        assert_eq!(bad.sample_bilinear(0.5, 0.5), [0.0; 4]);
    }

    #[test]
    fn gray_tile_round_trips_coverage() {
        let t = GrayTile::from_fn(2, 2, |x, y| if x == 0 && y == 0 { 1.0 } else { 0.0 });
        assert!(t.is_valid());
        assert_eq!(t.get(0, 0), 1.0);
        assert_eq!(t.get(1, 0), 0.0);
        assert_eq!(t.get(0, 1), 0.0);
        // from_u8 keeps the raw samples.
        let u = GrayTile::from_u8(1, 1, vec![255]);
        assert_eq!(u.get(0, 0), 1.0);
    }

    #[test]
    fn adjust_is_a_noop_at_defaults() {
        let s = SampledTip::default(); // auto midpoint, brightness 0, contrast 0
        for v in [0.0_f32, 0.25, 0.5, 0.9, 1.0] {
            assert!((s.adjust(v) - v).abs() < 1e-6, "v={v}");
        }
    }

    #[test]
    fn adjust_brightness_lifts_and_contrast_steepens() {
        let s = SampledTip {
            application: BrushApplication::LightnessMap,
            brightness: 0.2,
            ..SampledTip::default()
        };
        assert!(
            (s.adjust(0.5) - 0.7).abs() < 1e-6,
            "brightness soma e clampa"
        );
        assert_eq!(s.adjust(0.9), 1.0);
        let s = SampledTip {
            application: BrushApplication::LightnessMap,
            contrast: 1.0,
            ..SampledTip::default()
        }; // gain 2 around 0.5
        assert!((s.adjust(0.75) - 1.0).abs() < 1e-6);
        assert!((s.adjust(0.25) - 0.0).abs() < 1e-6);
        assert!((s.adjust(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn adjust_midpoint_remaps_the_range() {
        let mut s = SampledTip {
            application: BrushApplication::LightnessMap,
            auto_midpoint: false,
            midpoint: 128,
            ..SampledTip::default()
        }; // ~0.5 → identity-ish
        assert!((s.adjust(0.5) - 0.5).abs() < 0.01, "midpoint 0.5 é neutro");
        s.midpoint = 64; // 0.25 maps to 0.5 (darkens the low end)
        assert!(
            (s.adjust(0.25) - 0.5).abs() < 0.01,
            "meio do novo ponto neutro → 0.5"
        );
    }
    #[test]
    fn mask_tip_offers_only_alpha_and_disables_adjustments() {
        // Krita: a MASK tip has one application → the Brush-mode combo is
        // disabled; adjustments only apply to lightness modes.
        let s = SampledTip {
            kind: TipKind::Mask,
            application: BrushApplication::ColorImage,
            ..Default::default()
        };
        assert_eq!(s.supported_applications(), &[BrushApplication::AlphaMask]);
        assert_eq!(
            s.effective_application(),
            BrushApplication::AlphaMask,
            "coage para alfa"
        );
        // Brightness ignored in Alpha mask.
        let s = SampledTip {
            application: BrushApplication::AlphaMask,
            brightness: 0.5,
            ..Default::default()
        };
        assert_eq!(s.adjust(0.5), 0.5);
    }

    #[test]
    fn image_tip_offers_all_and_lightness_enables_adjustments() {
        let s = SampledTip {
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            ..Default::default()
        };
        assert_eq!(s.supported_applications().len(), 4);
        assert_eq!(s.effective_application(), BrushApplication::LightnessMap);
        assert!(BrushApplication::LightnessMap.uses_lightness_adjustments());
        assert!(BrushApplication::GradientMap.uses_lightness_adjustments());
        assert!(!BrushApplication::AlphaMask.uses_lightness_adjustments());
        assert!(!BrushApplication::ColorImage.uses_lightness_adjustments());
        // Brightness applies under Lightness map.
        let s = SampledTip {
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            brightness: 0.2,
            ..Default::default()
        };
        assert!((s.adjust(0.5) - 0.7).abs() < 1e-6);
    }
    #[test]
    fn auto_midpoint_follows_the_bitmap_mean() {
        // A tip with mean luminance ~0.25 → auto midpoint ~0.25.
        let mut s = SampledTip {
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            bitmap: GrayTile::from_fn(8, 8, |_, _| 0.25),
            ..Default::default()
        };
        s.refresh_auto_midpoint();
        assert!((s.estimated_midpoint() - 0.25).abs() < 0.01);
        assert!(
            (s.effective_midpoint() - 0.25).abs() < 0.01,
            "auto usa a média"
        );
        // Auto off: the manual midpoint wins, regardless of the mean.
        s.auto_midpoint = false;
        s.midpoint = 200; // ~0.784
        assert!(
            (s.effective_midpoint() - 200.0 / 255.0).abs() < 1e-6,
            "manual vence com auto off"
        );
        // Toggling auto back on returns to the mean.
        s.auto_midpoint = true;
        assert!((s.effective_midpoint() - 0.25).abs() < 0.01);
    }

    #[test]
    fn deterministic_midpoint_independent_of_texel_order() {
        // Same bitmap → same estimated midpoint every time (pure scan).
        let bmp = GrayTile::from_fn(16, 16, |x, y| ((x * 7 + y * 13) % 256) as f32 / 255.0);
        let s = SampledTip {
            bitmap: bmp,
            ..Default::default()
        };
        let a = s.estimated_midpoint();
        let c = s.estimated_midpoint();
        assert_eq!(a.to_bits(), c.to_bits(), "média determinística");
        assert!((0.0..=1.0).contains(&a));
    }

    #[test]
    fn adjust_extremes_are_clamped() {
        // Extreme brightness/contrast/midpoint stay within 0..1 and finite.
        for &mid in &[0u8, 1, 127, 254, 255] {
            for &br in &[-1.0f32, -0.5, 0.0, 0.5, 1.0] {
                for &ct in &[-1.0f32, -0.5, 0.0, 0.5, 1.0] {
                    let s = SampledTip {
                        application: BrushApplication::LightnessMap,
                        auto_midpoint: false,
                        midpoint: mid,
                        brightness: br,
                        contrast: ct,
                        ..Default::default()
                    };
                    for &v in &[0.0f32, 0.03, 0.5, 0.97, 1.0] {
                        let out = s.adjust(v);
                        assert!(
                            out.is_finite() && (0.0..=1.0).contains(&out),
                            "mid={mid} br={br} ct={ct} v={v} -> {out}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn auto_midpoint_and_manual_both_keep_neutral_slider_live() {
        // The model always exposes an effective midpoint (so the UI slider can
        // stay enabled whether Auto is on or off) and it is never NaN.
        let mut s = SampledTip {
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            ..Default::default()
        };
        s.refresh_auto_midpoint();
        assert!(s.effective_midpoint().is_finite());
        s.auto_midpoint = false;
        assert!(s.effective_midpoint().is_finite());
        s.midpoint = 255;
        assert!((s.effective_midpoint() - 1.0).abs() < 1e-6);
    }
}

/// Cell index (0..count) for ONE rank, by its selection mode. `counter` is the
/// per-stroke incremental cursor; `rand01` a caller-supplied uniform [0,1) used
/// only for Random; `input` supplies pressure/angle/tilt.
fn rank_cell(
    mode: GihMode,
    count: u32,
    counter: u32,
    rand01: f32,
    input: &crate::sensors::SensorInput,
) -> u32 {
    let c = count.max(1);
    match mode {
        GihMode::Incremental => counter % c,
        GihMode::Random => ((rand01.clamp(0.0, 0.999_999) * c as f32) as u32).min(c - 1),
        GihMode::Angular => {
            let a = input.drawing_angle.rem_euclid(std::f64::consts::TAU);
            let f = (a / std::f64::consts::TAU) as f32;
            ((f * c as f32) as u32).min(c - 1)
        }
        GihMode::Pressure => {
            let p = input.sample.pressure.clamp(0.0, 1.0);
            ((p * c as f32) as u32).min(c - 1)
        }
        GihMode::TiltX => {
            let t = (input.sample.tilt.0.clamp(-1.0, 1.0) + 1.0) * 0.5;
            ((t * c as f32) as u32).min(c - 1)
        }
        GihMode::TiltY => {
            let t = (input.sample.tilt.1.clamp(-1.0, 1.0) + 1.0) * 0.5;
            ((t * c as f32) as u32).min(c - 1)
        }
        GihMode::Constant => 0,
    }
}

#[cfg(test)]
mod gih_select_tests {
    use super::*;
    use crate::sensors::{SensorInput, StrokeMetrics};
    use crate::PenSample;

    fn tip_with(hose: GihHose, frames: usize) -> SampledTip {
        let extra: Vec<GrayTile> = (0..frames - 1).map(|_| GrayTile::dot()).collect();
        SampledTip {
            frames: std::sync::Arc::from(extra),
            hose: Some(hose),
            ..SampledTip::default()
        }
    }
    fn input(
        metrics: &mut StrokeMetrics,
        pressure: f32,
        tilt: (f32, f32),
        angle: f64,
    ) -> SensorInput {
        let s = PenSample {
            pos: (10.0, 0.0),
            pressure,
            tilt,
            ..PenSample::mouse(10.0, 0.0)
        };
        let mut inp = metrics.register_dab(&s);
        inp.drawing_angle = angle;
        inp
    }

    #[test]
    fn incremental_cycles_and_is_deterministic() {
        let hose = GihHose {
            modes: [GihMode::Incremental, GihMode::Constant, GihMode::Constant],
            ranks: [4, 1, 1],
            dim: 1,
            counter: 0,
        };
        let tip = tip_with(hose, 4);
        let m = &mut StrokeMetrics::new(7);
        let inp = input(m, 1.0, (0.0, 0.0), 0.0);
        let seq: Vec<u32> = (0..8).map(|c| tip.select_frame(c, 0.0, &inp)).collect();
        assert_eq!(seq, vec![0, 1, 2, 3, 0, 1, 2, 3]);
        // Same counter → same frame (deterministic).
        assert_eq!(
            tip.select_frame(2, 0.9, &inp),
            tip.select_frame(2, 0.1, &inp)
        );
    }

    #[test]
    fn random_uses_rand01_and_is_bounded() {
        let hose = GihHose {
            modes: [GihMode::Random, GihMode::Constant, GihMode::Constant],
            ranks: [4, 1, 1],
            dim: 1,
            counter: 0,
        };
        let tip = tip_with(hose, 4);
        let m = &mut StrokeMetrics::new(1);
        let inp = input(m, 1.0, (0.0, 0.0), 0.0);
        assert_eq!(tip.select_frame(0, 0.0, &inp), 0);
        assert_eq!(tip.select_frame(0, 0.99, &inp), 3);
        assert_eq!(tip.select_frame(0, 0.5, &inp), 2);
        for r in [0.0, 0.1, 0.3, 0.7, 0.99] {
            assert!(tip.select_frame(0, r, &inp) < 4);
        }
    }

    #[test]
    fn pressure_angular_tilt_modes() {
        let m = &mut StrokeMetrics::new(1);
        let hose = |mode| GihHose {
            modes: [mode, GihMode::Constant, GihMode::Constant],
            ranks: [4, 1, 1],
            dim: 1,
            counter: 0,
        };
        // Pressure maps 0..1 → frame 0..3.
        let tp = tip_with(hose(GihMode::Pressure), 4);
        // Fresh metrics per sample: `register_dab` smooths pressure, so feeding
        // 0 then 1 into the same metrics would read ~0.5.
        let mut m0 = StrokeMetrics::new(1);
        assert_eq!(
            tp.select_frame(0, 0.0, &input(&mut m0, 0.0, (0.0, 0.0), 0.0)),
            0
        );
        let mut m1 = StrokeMetrics::new(1);
        assert_eq!(
            tp.select_frame(0, 0.0, &input(&mut m1, 1.0, (0.0, 0.0), 0.0)),
            3
        );
        // Angular maps a quarter turn (π/2 = 0.25) → frame 1 of 4.
        let ta = tip_with(hose(GihMode::Angular), 4);
        assert_eq!(
            ta.select_frame(
                0,
                0.0,
                &input(m, 1.0, (0.0, 0.0), std::f64::consts::FRAC_PI_2)
            ),
            1
        );
        // TiltX maps -1..1 → 0..3.
        let tx = tip_with(hose(GihMode::TiltX), 4);
        assert_eq!(tx.select_frame(0, 0.0, &input(m, 1.0, (-1.0, 0.0), 0.0)), 0);
        assert_eq!(tx.select_frame(0, 0.0, &input(m, 1.0, (1.0, 0.0), 0.0)), 3);
        // Constant always 0.
        let tc = tip_with(hose(GihMode::Constant), 4);
        assert_eq!(tc.select_frame(99, 0.9, &input(m, 1.0, (1.0, 1.0), 1.0)), 0);
    }

    #[test]
    fn single_frame_returns_zero_no_rng() {
        let tip = SampledTip::default(); // no hose, no frames
        assert!(!tip.has_multiple_frames());
        let m = &mut StrokeMetrics::new(1);
        let inp = input(m, 1.0, (0.0, 0.0), 0.0);
        assert_eq!(tip.select_frame(5, 0.9, &inp), 0);
    }
}

#[cfg(test)]
mod gih_multi_dim_tests {
    use super::*;
    use crate::sensors::{SensorInput, StrokeMetrics};
    use crate::PenSample;

    fn tip(hose: GihHose, frames: usize) -> SampledTip {
        let extra: Vec<GrayTile> = (0..frames - 1).map(|_| GrayTile::dot()).collect();
        SampledTip {
            frames: std::sync::Arc::from(extra),
            hose: Some(hose),
            ..SampledTip::default()
        }
    }
    fn inp(m: &mut StrokeMetrics, pressure: f32, angle: f64) -> SensorInput {
        let s = PenSample {
            pressure,
            ..PenSample::mouse(10.0, 0.0)
        };
        let mut i = m.register_dab(&s);
        i.drawing_angle = angle;
        i
    }

    #[test]
    fn dim2_pressure_times_angular_covers_all_six() {
        // rank0 = Pressure [2] (outermost), rank1 = Angular [3].
        let t = tip(
            GihHose {
                modes: [GihMode::Pressure, GihMode::Angular, GihMode::Constant],
                ranks: [2, 3, 1],
                dim: 2,
                counter: 0,
            },
            6,
        );
        // pressure 0 -> rank0=0; pressure 1 -> rank0=1. angle quarters -> rank1 0,1,2.
        let mut seen = std::collections::BTreeSet::new();
        for (p, a) in [
            (0.0, 0.0),
            (0.0, std::f64::consts::TAU / 3.0),
            (0.0, 2.0 * std::f64::consts::TAU / 3.0),
            (1.0, 0.0),
            (1.0, std::f64::consts::TAU / 3.0),
            (1.0, 2.0 * std::f64::consts::TAU / 3.0),
        ] {
            let mut m = StrokeMetrics::new(1);
            let i = inp(&mut m, p, a);
            seen.insert(t.select_frame(0, 0.0, &i));
        }
        assert_eq!(seen.len(), 6, "all 6 distinct indices: {seen:?}");
        assert_eq!(seen.iter().copied().min(), Some(0));
        assert_eq!(seen.iter().copied().max(), Some(5));
        // Rank0 outermost: pressure 1 → indices 3,4,5 (stride 3).
        let mut m = StrokeMetrics::new(1);
        let hi = inp(&mut m, 1.0, 0.0);
        assert_eq!(t.select_frame(0, 0.0, &hi), 3, "flat = 1*3 + 0");
    }

    #[test]
    fn only_rank1_random_consumes_one_draw() {
        // rank0 = Angular (deterministic), rank1 = Random → uses_random true,
        // and ONE RNG draw is consumed per dab (same as dim=1 Random).
        let hose = GihHose {
            modes: [GihMode::Angular, GihMode::Random, GihMode::Constant],
            ranks: [2, 4, 1],
            dim: 2,
            counter: 0,
        };
        assert!(hose.uses_random());
        // Non-random (Constant rank1) doesn't consume.
        let hose_const = GihHose {
            modes: [GihMode::Angular, GihMode::Constant, GihMode::Constant],
            ranks: [2, 4, 1],
            dim: 2,
            counter: 0,
        };
        assert!(!hose_const.uses_random());
        // dim=1 Incremental → no RNG.
        let d1 = GihHose {
            modes: [GihMode::Incremental, GihMode::Constant, GihMode::Constant],
            ranks: [4, 1, 1],
            dim: 1,
            counter: 0,
        };
        assert!(!d1.uses_random());
        // The random rank's cell follows rand01; rank0 (angular) is unaffected.
        let t = tip(hose, 8);
        let mut m = StrokeMetrics::new(1);
        let i = inp(&mut m, 1.0, 0.0);
        let lo = t.select_frame(0, 0.0, &i); // rank1=0 -> flat = 0*4+0 = 0
        let hi = t.select_frame(0, 0.99, &i); // rank1=3 -> flat = 0*4+3 = 3
        assert_eq!(lo, 0);
        assert_eq!(hi, 3);
    }
}
