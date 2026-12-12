//! Brush-tip previews and the built-in procedural tip catalogue: thumbnail
//! rendering for the Auto gallery and for sampled (Predefined/Text) bitmaps,
//! the built-in tip generators, image import and text rasterisation.

use crita_brush_engine::{
    AutoBrushMask, BrushApplication, BrushTip, DabGeometry, GrayTile, SampledTip,
};
use eframe::egui;

use crate::i18n::t;

/// The label for a brush application (Krita: Alpha mask / Color image).
pub(crate) fn brush_kind_label(app: BrushApplication) -> String {
    match app {
        BrushApplication::AlphaMask => t("Alpha mask"),
        BrushApplication::ColorImage => t("Color image"),
        BrushApplication::LightnessMap => t("Lightness map"),
        BrushApplication::GradientMap => t("Gradient map"),
    }
}

/// Preview of a sampled (bitmap) tip: the bitmap scaled to a square, with the
/// brush-mode adjustments applied and drawn over transparency.
pub(crate) fn gray_tile_preview(bitmap: &GrayTile, tip: &SampledTip) -> egui::ColorImage {
    const SIDE: usize = 192;
    let mut pixels = vec![egui::Color32::TRANSPARENT; SIDE * SIDE];
    if !bitmap.is_valid() {
        return egui::ColorImage::new([SIDE, SIDE], pixels);
    }
    // Fit the bitmap into a centred square, keeping aspect.
    let bw = bitmap.width as f32;
    let bh = bitmap.height as f32;
    let scale = SIDE as f32 / bw.max(bh);
    let dw = (bw * scale).round().max(1.0);
    let dh = (bh * scale).round().max(1.0);
    let ox = (SIDE as f32 - dw) * 0.5;
    let oy = (SIDE as f32 - dh) * 0.5;
    for py in 0..SIDE {
        for px in 0..SIDE {
            let u = (px as f32 - ox) / dw;
            let v = (py as f32 - oy) / dh;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let cov = bitmap.get(
                ((u * bw) as u32).min(bitmap.width.saturating_sub(1)),
                ((v * bh) as u32).min(bitmap.height.saturating_sub(1)),
            );
            let a = (tip.adjust(cov).clamp(0.0, 1.0) * 255.0).round() as u8;
            if a > 0 {
                pixels[py * SIDE + px] = egui::Color32::from_rgba_unmultiplied(0, 0, 0, a);
            }
        }
    }
    egui::ColorImage::new([SIDE, SIDE], pixels)
}

type TipBuilder = fn() -> GrayTile;

/// Built-in procedural brush tips for the Predefined gallery (name, builder).
/// Mirrors the Krita idea of a gallery of bitmap tips; these are generated
/// deterministically so the app ships without external `.gbr` assets.
pub(crate) fn builtin_tips() -> Vec<(&'static str, TipBuilder)> {
    vec![
        ("Round", || GrayTile::from_fn(64, 64, disc(31.0, 1.0))),
        ("Soft", || GrayTile::from_fn(64, 64, disc(31.0, 0.3))),
        ("Chalk", || GrayTile::from_fn(64, 64, chalk())),
        ("Splatter", || GrayTile::from_fn(64, 64, splatter())),
        ("Dots", || GrayTile::from_fn(64, 64, dots())),
        ("Square", || {
            GrayTile::from_fn(64, 64, |x, y| {
                let d = ((x as f32 + 0.5 - 32.0).abs()).max((y as f32 + 0.5 - 32.0).abs());
                if d <= 30.0 {
                    1.0
                } else {
                    0.0
                }
            })
        }),
    ]
}

/// A soft disc: 1 inside `r*inner`, fading to 0 at `r`.
fn disc(r: f32, inner: f32) -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - 32.0, y as f32 + 0.5 - 32.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d <= r * inner {
            1.0
        } else if d <= r {
            (r - d) / (r * (1.0 - inner)).max(1e-3)
        } else {
            0.0
        }
    }
}

/// Deterministic hash noise in 0..1 for the procedural tips.
fn hash01(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x
        .wrapping_mul(374761393)
        .wrapping_add(y.wrapping_mul(668265263))
        .wrapping_add(seed);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

fn chalk() -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - 32.0, y as f32 + 0.5 - 32.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d > 30.0 {
            0.0
        } else {
            // Grainy interior: noise thresholded by distance falloff.
            let n = hash01(x / 2, y / 2, 7);
            let edge = 1.0 - (d / 30.0).powi(2);
            if n < edge * 0.9 {
                (0.6 + 0.4 * n).clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
    }
}

fn splatter() -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - 32.0, y as f32 + 0.5 - 32.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d > 31.0 {
            return 0.0;
        }
        // Sparse droplets: a few random blobs.
        let n = hash01(x / 3, y / 3, 11);
        if n > 0.72 {
            1.0
        } else {
            0.0
        }
    }
}

fn dots() -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        // A grid of small round dots.
        let cell = 12.0;
        let (cx, cy) = (x as f32 % cell - cell * 0.5, y as f32 % cell - cell * 0.5);
        let d = (cx * cx + cy * cy).sqrt();
        if d <= 3.0 {
            1.0
        } else {
            0.0
        }
    }
}

/// Loads a PNG file from `path` as a grayscale tip (luminance → coverage).
/// Returns `None` if the file can't be read or isn't a supported image.
pub(crate) fn load_image_as_tip(path: &str) -> Option<GrayTile> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 {
        return None;
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    let mut data = Vec::with_capacity((w * h) as usize);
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
        // Alpha-0 pixels (transparent) become empty; otherwise use luminance.
        data.push(((u16::from(lum) * u16::from(alpha)) / 255) as u8);
    }
    Some(GrayTile::from_u8(w, h, data))
}

/// Rasterises `text` to a grayscale tip using a system font via `fontdue`.
/// `px` is the target cap height in tip pixels. Returns `None` if no font is
/// found or the text is blank.
pub(crate) fn rasterize_text(text: &str, px: f32) -> Option<GrayTile> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let font = load_system_font()?;
    let font = fontdue::Font::from_bytes(font, fontdue::FontSettings::default()).ok()?;
    let size = px.max(1.0);
    // First pass: measure the layout.
    let mut width = 0.0f32;
    let mut height = 0.0f32;
    for ch in text.chars() {
        let (m, _) = font.rasterize(ch, size);
        width += m.advance_width;
        height = height.max(m.height as f32);
    }
    let w = width.ceil().max(1.0) as u32;
    let h = height.ceil().max(1.0) as u32;
    let mut data = vec![0u8; (w * h) as usize];
    let mut pen_x = 0.0f32;
    for ch in text.chars() {
        let (m, bitmap) = font.rasterize(ch, size);
        let gx = pen_x.round() as i32 + m.xmin;
        for row in 0..m.height {
            for col in 0..m.width {
                let cov = bitmap[row * m.width + col];
                if cov == 0 {
                    continue;
                }
                let x = gx + col as i32;
                let y = row as i32;
                if x >= 0 && (x as u32) < w && (y as u32) < h {
                    let idx = (y as u32 * w + x as u32) as usize;
                    data[idx] = data[idx].max(cov);
                }
            }
        }
        pen_x += m.advance_width;
    }
    Some(GrayTile::from_u8(w, h, data))
}

/// Finds a system font file to rasterise the Text tab. Tries a few well-known
/// paths per OS; the first that reads wins.
fn load_system_font() -> Option<Vec<u8>> {
    const CANDIDATES: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/System/Library/Fonts/SFNS.ttf",
        "/Library/Fonts/Arial.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    CANDIDATES.iter().find_map(|p| std::fs::read(p).ok())
}

pub(crate) fn brush_tip_preview(tip: &BrushTip) -> egui::ColorImage {
    const RADIUS: f32 = 96.0;
    let geom = DabGeometry {
        ratio: tip.ratio,
        rotation: tip.angle,
        softness: 1.0,
        mirror_h: false,
        mirror_v: false,
        // The tip thumbnail is logical (1 px ≈ 1 point), like the preview strip.
        device_scale: 1.0,
    };
    let mask = AutoBrushMask::with_tip(RADIUS, &geom, tip, 0, [0.0, 0.0]);
    // Canvas of CONSTANT side, based only on the base diameter (never on the
    // rotated AABB): rotating the tip grows its bounding box, but must not
    // rescale the shape. A fixed side keeps 1 mask texel = 1 preview pixel for
    // every Angle, and the square image is shown without distortion by the
    // square thumbnail. `sqrt(2)` covers the worst case (square tip at 45°).
    let side = (2.0 * RADIUS * std::f32::consts::SQRT_2).ceil() as usize + 2;
    let ox = side.saturating_sub(mask.width) / 2;
    let oy = side.saturating_sub(mask.height) / 2;
    let mut pixels = vec![egui::Color32::TRANSPARENT; side * side];
    for y in 0..mask.height {
        for x in 0..mask.width {
            let a = (mask.at(x, y).clamp(0.0, 1.0) * 255.0).round() as u8;
            if a > 0 {
                pixels[(oy + y) * side + (ox + x)] =
                    egui::Color32::from_rgba_unmultiplied(0, 0, 0, a);
            }
        }
    }
    egui::ColorImage::new([side, side], pixels)
}
