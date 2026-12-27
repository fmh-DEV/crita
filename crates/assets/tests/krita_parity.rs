//! Automated side-by-side parity harness vs. Krita 5 (no new dependencies).
//!
//! Run the comparison with:
//! `KRITA_PARITY_DIR=tests/krita_parity cargo test -p crita-assets --release --test krita_parity -- --ignored --nocapture`
//!
//! It reads `<$KRITA_PARITY_DIR>/manifest.json` (see `tests/krita_parity/README.md`),
//! renders every case with the Crita `PixelBrush`, writes
//! `<$KRITA_PARITY_DIR>/out/<id>_crita.png`, and — when a Krita reference PNG is
//! present — a `[Krita | Crita | Diff]` side-by-side plus numeric metrics, then
//! a `report.json` sorted by worst error.
//!
//! The pure helpers (manifest parsing, metrics, side-by-side composition) are
//! covered by normal `cargo test -p crita-assets` unit tests below.

use crita_assets::{import_kpp_typed, Catalog, ImportedPreset};
use crita_brush_engine::{ColorSmudgeBrush, Image, PaintOp, PenSample, PixelBrush, Rgba, Surface};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

// ---------------------------------------------------------------------------
// Manifest contract
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub canvas_width: u32,
    pub canvas_height: u32,
    /// Background as `[r, g, b]` (0..255).
    pub background_rgb: [u8; 3],
    /// Foreground / stroke colour as `[r, g, b]` (0..255).
    pub fg_rgb: [u8; 3],
    #[serde(default)]
    pub cases: Vec<Case>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Case {
    pub id: String,
    pub kpp_path: String,
    #[serde(default)]
    pub deterministic: bool,
    #[serde(default)]
    pub reference_png: Option<String>,
    #[serde(default)]
    pub stroke: Vec<StrokeSample>,
    /// Optional initial ink rectangles painted before the stroke (smudge parity).
    #[serde(default)]
    pub init_regions: Vec<InitRegion>,
    #[serde(default)]
    pub thresholds: Thresholds,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Thresholds {
    pub max_mae: Option<f64>,
    pub max_mean_alpha_delta: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct InitRegion {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgb: [u8; 3],
}

#[derive(Clone, Debug, Deserialize)]
pub struct StrokeSample {
    pub x: f32,
    pub y: f32,
    #[serde(default = "one")]
    pub pressure: f32,
    #[serde(default)]
    pub xtilt: f32,
    #[serde(default)]
    pub ytilt: f32,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default)]
    pub time_ms: f64,
    /// Optional: simulate the airbrush holding still (extra timed ticks).
    #[serde(default)]
    pub is_hold: bool,
}

fn one() -> f32 {
    1.0
}

impl StrokeSample {
    fn to_pen(&self) -> PenSample {
        PenSample {
            pos: (self.x, self.y),
            pressure: self.pressure,
            tilt: (self.xtilt, self.ytilt),
            rotation: self.rotation,
            time_ms: self.time_ms,
            ..PenSample::mouse(self.x, self.y)
        }
    }
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

pub struct Metrics {
    pub mae_rgb: f64,
    pub pct_diff_over_5: f64,
    pub mean_coverage_krita: f64,
    pub mean_coverage_crita: f64,
    pub std_inside_krita: f64,
    pub std_inside_crita: f64,
    pub bbox_delta_px: u32,
}

impl Metrics {
    fn mean_alpha_delta(&self) -> f64 {
        (self.mean_coverage_krita - self.mean_coverage_crita).abs()
    }
}

/// `rgb` pixels as `[u8; 3]` row-major.
fn coverage(pixels: &[[u8; 3]], bg: [u8; 3]) -> Vec<f32> {
    // "Coverage" = how far the pixel darkened away from the background, 0..1
    // (mean of the normalized per-channel distance). Robust to colour changes.
    pixels
        .iter()
        .map(|p| {
            let d = (0..3)
                .map(|c| (f64::from(bg[c]) - f64::from(p[c])).abs() / 255.0)
                .sum::<f64>()
                / 3.0;
            d as f32
        })
        .collect()
}

fn stats(v: &[f32]) -> (f64, f64) {
    // Returns (mean, std) over the values EXCEEDING a small threshold (inside
    // the painted mask); 0 when none.
    let inside: Vec<f64> = v
        .iter()
        .filter(|&&a| a > 0.02)
        .map(|&a| f64::from(a))
        .collect();
    if inside.is_empty() {
        return (0.0, 0.0);
    }
    let n = inside.len() as f64;
    let mean = inside.iter().sum::<f64>() / n;
    let var = inside.iter().map(|a| (a - mean).powi(2)).sum::<f64>() / n;
    (mean, var.sqrt())
}

fn bbox(cov: &[f32], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    let mut any = false;
    for y in 0..h {
        for x in 0..w {
            if cov[y * w + x] > 0.02 {
                any = true;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    any.then_some((x0, y0, x1, y1))
}

pub fn compute_metrics(
    krita: &[[u8; 3]],
    crita: &[[u8; 3]],
    w: usize,
    h: usize,
    bg: [u8; 3],
) -> Metrics {
    debug_assert_eq!(krita.len(), crita.len());
    let n = krita.len().max(1) as f64;
    // MAE over RGB (normalized 0..1).
    let mut sum = 0.0f64;
    let mut over5 = 0usize;
    for (a, b) in krita.iter().zip(crita.iter()) {
        let mut e = 0.0f64;
        for c in 0..3 {
            let d = (f64::from(a[c]) - f64::from(b[c])).abs();
            e += d / 255.0;
        }
        sum += e / 3.0;
        if e / 3.0 > 5.0 / 255.0 {
            over5 += 1;
        }
    }
    let mae_rgb = sum / n;
    let pct_diff_over_5 = over5 as f64 / n * 100.0;

    let ck = coverage(krita, bg);
    let cc = coverage(crita, bg);
    let (_, std_k) = stats(&ck);
    let (_, std_c) = stats(&cc);
    // mean coverage over the whole canvas (how much the stroke darkened it).
    let mean_cov = |v: &[f32]| v.iter().map(|&a| f64::from(a)).sum::<f64>() / n;

    let bbox_delta_px = match (bbox(&ck, w, h), bbox(&cc, w, h)) {
        (Some(a), Some(b)) => {
            // Max corner difference across x0,y0,x1,y1.
            [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)]
                .iter()
                .map(|(p, q)| p.abs_diff(*q) as u32)
                .max()
                .unwrap_or(0)
        }
        (None, None) => 0,
        _ => w.max(h) as u32,
    };

    Metrics {
        mae_rgb,
        pct_diff_over_5,
        mean_coverage_krita: mean_cov(&ck),
        mean_coverage_crita: mean_cov(&cc),
        std_inside_krita: std_k,
        std_inside_crita: std_c,
        bbox_delta_px,
    }
}

/// Composes a horizontal `[left | mid | right]` PNG (3 panels of `w x h`).
fn compose_three(w: usize, h: usize, panels: [&[[u8; 3]]; 3]) -> (usize, usize, Vec<u8>) {
    let pw = w * 3;
    let mut out = vec![0u8; pw * h * 3];
    for (pi, panel) in panels.iter().enumerate() {
        for y in 0..h {
            for x in 0..w {
                let src = panel[y * w + x];
                let dx = pi * w + x;
                let o = (y * pw + dx) * 3;
                out[o] = src[0];
                out[o + 1] = src[1];
                out[o + 2] = src[2];
            }
        }
    }
    (pw, h, out)
}

/// Amplified absolute-difference heatmap (red = large error).
fn diff_heatmap(a: &[[u8; 3]], b: &[[u8; 3]], gain: f64) -> Vec<[u8; 3]> {
    a.iter()
        .zip(b.iter())
        .map(|(p, q)| {
            let e = (0..3)
                .map(|c| (f64::from(p[c]) - f64::from(q[c])).abs())
                .sum::<f64>()
                / 3.0;
            let v = (e * gain).clamp(0.0, 255.0) as u8;
            // Black→red ramp: R = v, G/B = 0.
            [v, 0, 0]
        })
        .collect()
}

// ---------------------------------------------------------------------------
// PNG IO (png crate, already a dependency of crita-assets)
// ---------------------------------------------------------------------------

fn save_rgb_png(path: &Path, w: usize, h: usize, rgb: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(file, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header()?;
    wr.write_image_data(rgb)?;
    Ok(())
}

fn load_rgb_png(path: &Path) -> Result<(usize, usize, Vec<[u8; 3]>), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let dec = png::Decoder::new(file);
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width as usize, info.height as usize);
    let mut px = Vec::with_capacity(w * h);
    match info.color_type {
        png::ColorType::Rgb => {
            for i in 0..w * h {
                px.push([buf[i * 3], buf[i * 3 + 1], buf[i * 3 + 2]]);
            }
        }
        png::ColorType::Rgba => {
            for i in 0..w * h {
                // Krita exports on a background, so alpha is opaque.
                px.push([buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in &buf[..w * h] {
                px.push([g, g, g]);
            }
        }
        other => return Err(format!("unsupported PNG color type {other:?}")),
    }
    Ok((w, h, px))
}

fn to_rgb_bytes(px: &[[u8; 3]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(px.len() * 3);
    for p in px {
        out.extend_from_slice(p);
    }
    out
}

fn render_crita(img: &Image) -> Vec<[u8; 3]> {
    // Composite the RGBA stroke onto white.
    img.data
        .iter()
        .map(|c| {
            let a = f64::from(c.a.clamp(0.0, 1.0));
            let ch = |v: f32| (f64::from(v.clamp(0.0, 1.0)) * a + 1.0 * (1.0 - a)) * 255.0;
            [
                ch(c.r).round().clamp(0.0, 255.0) as u8,
                ch(c.g).round().clamp(0.0, 255.0) as u8,
                ch(c.b).round().clamp(0.0, 255.0) as u8,
            ]
        })
        .collect()
}

fn catalog_from_env() -> Catalog {
    match std::env::var("KRITA_ASSETS_DIR") {
        Ok(dir) if !dir.is_empty() => {
            let (cat, _) = Catalog::scan(Path::new(&dir));
            cat
        }
        _ => {
            eprintln!(
                "WARNING: KRITA_ASSETS_DIR is unset — presets needing external tips/textures \
                 will fall back and fail the strict check (set KRITA_ASSETS_DIR to Krita's \
                 resource directory)."
            );
            Catalog::default()
        }
    }
}

/// Paints the manifest's `init_regions` (opaque initial ink rectangles) into
/// `img`, clipped to the canvas.
fn paint_init_regions(img: &mut Image, regions: &[InitRegion]) {
    let (w, h) = (img.width(), img.height());
    for reg in regions {
        let x0 = (reg.x as usize).min(w);
        let y0 = (reg.y as usize).min(h);
        let x1 = reg.x.saturating_add(reg.w).min(w as u32) as usize;
        let y1 = reg.y.saturating_add(reg.h).min(h as u32) as usize;
        let c = Rgba::rgb(
            f32::from(reg.rgb[0]) / 255.0,
            f32::from(reg.rgb[1]) / 255.0,
            f32::from(reg.rgb[2]) / 255.0,
        );
        for py in y0..y1 {
            for px in x0..x1 {
                img.set_pixel(px, py, c);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Runner (ignored; needs KRITA_PARITY_DIR + files on disk)
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
struct CaseReport {
    id: String,
    status: String,
    deterministic: bool,
    elapsed_ms: f64,
    dabs: u32,
    mae_rgb: Option<f64>,
    pct_diff_over_5: Option<f64>,
    mean_coverage_krita: Option<f64>,
    mean_coverage_crita: Option<f64>,
    /// covC / covK (relative ink). >2 or <0.5 means the stroke paints very
    /// differently even when MAE looks small (white bg dominates MAE).
    cov_ratio: Option<f64>,
    std_inside_krita: Option<f64>,
    std_inside_crita: Option<f64>,
    bbox_delta_px: Option<u32>,
    unmapped_keys: Vec<String>,
    unsupported_fields: Vec<String>,
    warnings: Vec<String>,
}

#[test]
#[ignore]
fn krita_parity() {
    let dir = std::env::var("KRITA_PARITY_DIR").expect("set KRITA_PARITY_DIR=tests/krita_parity");
    let dir = PathBuf::from(dir);
    let manifest_txt = std::fs::read_to_string(dir.join("manifest.json"))
        .expect("read manifest.json in KRITA_PARITY_DIR");
    let manifest: Manifest = serde_json::from_str(&manifest_txt).expect("parse manifest.json");
    let out_dir = dir.join("out");
    let mut catalog = catalog_from_env();

    let (w, h) = (
        manifest.canvas_width as usize,
        manifest.canvas_height as usize,
    );
    let mut reports: Vec<CaseReport> = Vec::new();

    for case in &manifest.cases {
        let kpp = dir.join(&case.kpp_path);
        let (preset, rep) = match import_kpp_typed(&kpp, &mut catalog) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[{}] import error: {e}", case.id);
                reports.push(CaseReport {
                    id: case.id.clone(),
                    status: "import_error".into(),
                    deterministic: case.deterministic,
                    elapsed_ms: 0.0,
                    dabs: 0,
                    mae_rgb: None,
                    pct_diff_over_5: None,
                    mean_coverage_krita: None,
                    mean_coverage_crita: None,
                    cov_ratio: None,
                    std_inside_krita: None,
                    std_inside_crita: None,
                    bbox_delta_px: None,
                    unmapped_keys: vec![],
                    unsupported_fields: vec![],
                    warnings: vec![e.to_string()],
                });
                continue;
            }
        };

        // Apply the manifest colours (and match Krita bridge's opaque
        // background layer in tools/krita_plugin/crita_parity_krita.py:87).
        let fg = manifest.fg_rgb;
        let bg = manifest.background_rgb;
        let bg_rgba = Rgba::rgb(
            f32::from(bg[0]) / 255.0,
            f32::from(bg[1]) / 255.0,
            f32::from(bg[2]) / 255.0,
        );
        let mut img = Image::new(w, h, bg_rgba);
        paint_init_regions(&mut img, &case.init_regions);
        let fg_rgba = Rgba::rgb(
            f32::from(fg[0]) / 255.0,
            f32::from(fg[1]) / 255.0,
            f32::from(fg[2]) / 255.0,
        );
        let t0 = Instant::now();
        let dabs = match preset {
            ImportedPreset::Pixel(params)
            | ImportedPreset::Unsupported {
                fallback: params, ..
            } => {
                let mut params = *params;
                params.color = fg_rgba;
                params.background = bg_rgba;
                let mut brush = PixelBrush::new(params);
                for s in &case.stroke {
                    let pen = s.to_pen();
                    brush.line_to(&mut img, &pen);
                    if s.is_hold {
                        // Hold still for 1 s in 16 ms ticks (airbrush).
                        for _ in 0..63 {
                            brush.airbrush_tick(&mut img, 0.016);
                        }
                    }
                }
                brush.dab_count()
            }
            ImportedPreset::ColorSmudge {
                mut params,
                curves,
                base,
            } => {
                params.color = fg_rgba;
                let mut brush = ColorSmudgeBrush::new(params)
                    .with_base(base)
                    .with_curves(curves);
                for s in &case.stroke {
                    brush.line_to(&mut img, &s.to_pen());
                }
                case.stroke.len() as u32
            }
        };
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let crita_px = render_crita(&img);

        let crita_path = out_dir.join(format!("{}_crita.png", case.id));
        let _ = save_rgb_png(&crita_path, w, h, &to_rgb_bytes(&crita_px));

        let mut mae_rgb = None;
        let mut pct_diff_over_5 = None;
        let mut mean_coverage_krita = None;
        let mut mean_coverage_crita = None;
        let mut cov_ratio: Option<f64> = None;
        let mut std_inside_krita = None;
        let mut std_inside_crita = None;
        let mut bbox_delta_px = None;
        let mut status = "no_reference".to_string();

        if let Some(ref rel) = case.reference_png {
            let ref_path = dir.join(rel);
            if ref_path.exists() {
                match load_rgb_png(&ref_path) {
                    Ok((rw, rh, krita_px)) if rw == w && rh == h => {
                        let m =
                            compute_metrics(&krita_px, &crita_px, w, h, manifest.background_rgb);
                        // Side-by-side [Krita | Crita | Diff(x4)].
                        let diff = diff_heatmap(&krita_px, &crita_px, 4.0);
                        let (pw, ph, rgb) = compose_three(w, h, [&krita_px, &crita_px, &diff]);
                        let _ = save_rgb_png(
                            &out_dir.join(format!("{}_side_by_side.png", case.id)),
                            pw,
                            ph,
                            &rgb,
                        );
                        let max_mae = case.thresholds.max_mae;
                        let max_cov = case.thresholds.max_mean_alpha_delta;
                        // Relative coverage is the honest metric: a 10x under/over
                        // painted stroke keeps MAE small (white bg dominates) but
                        // cov_ratio exposes it. Flag as fail when covK is meaningful
                        // (>0.002) and the ratio is outside a sane band.
                        let ratio = if m.mean_coverage_krita > 0.002 {
                            Some(m.mean_coverage_crita / m.mean_coverage_krita)
                        } else {
                            None
                        };
                        let ratio_bad = ratio.is_some_and(|r| r > 2.0 || r < 0.5);
                        let pass = max_mae.map(|t| m.mae_rgb <= t).unwrap_or(true)
                            && max_cov.map(|t| m.mean_alpha_delta() <= t).unwrap_or(true)
                            && !ratio_bad;
                        status = if pass { "pass".into() } else { "fail".into() };
                        mae_rgb = Some(m.mae_rgb);
                        pct_diff_over_5 = Some(m.pct_diff_over_5);
                        mean_coverage_krita = Some(m.mean_coverage_krita);
                        mean_coverage_crita = Some(m.mean_coverage_crita);
                        cov_ratio = Some(ratio.unwrap_or(f64::NAN));
                        std_inside_krita = Some(m.std_inside_krita);
                        std_inside_crita = Some(m.std_inside_crita);
                        bbox_delta_px = Some(m.bbox_delta_px);
                    }
                    Ok(_) => status = "size_mismatch".into(),
                    Err(e) => status = format!("ref_error: {e}"),
                }
            }
        }

        reports.push(CaseReport {
            id: case.id.clone(),
            status,
            deterministic: case.deterministic,
            elapsed_ms,
            dabs,
            mae_rgb,
            pct_diff_over_5,
            mean_coverage_krita,
            mean_coverage_crita,
            cov_ratio,
            std_inside_krita,
            std_inside_crita,
            bbox_delta_px,
            unmapped_keys: rep.unmapped_keys.clone(),
            unsupported_fields: rep.unsupported_fields.clone(),
            warnings: rep.warnings.clone(),
        });
    }

    // Report sorted by worst error (mae desc, then coverage delta), slowest last.
    reports.sort_by(|a, b| {
        let key = |r: &CaseReport| {
            r.mae_rgb.unwrap_or(0.0)
                + (r.mean_coverage_krita.unwrap_or(0.0) - r.mean_coverage_crita.unwrap_or(0.0))
                    .abs()
        };
        key(b)
            .partial_cmp(&key(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let _ = save_json(&out_dir.join("report.json"), &reports);

    println!(
        "\n{:<26} {:<14} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>8} {:>4} {:>4}",
        "id", "status", "mae", "covK", "covC", "ratio", "stdK", "stdC", "ms", "unm", "uns"
    );
    for r in &reports {
        let f = |v: Option<f64>| v.map(|x| format!("{x:.3}")).unwrap_or_else(|| "-".into());
        println!(
            "{:<26} {:<14} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>8.1} {:>4} {:>4}",
            r.id,
            r.status,
            f(r.mae_rgb),
            f(r.mean_coverage_krita),
            f(r.mean_coverage_crita),
            r.cov_ratio
                .map(|x| format!("{x:.2}x"))
                .unwrap_or_else(|| "-".into()),
            f(r.std_inside_krita),
            f(r.std_inside_crita),
            r.elapsed_ms,
            r.unmapped_keys.len(),
            r.unsupported_fields.len()
        );
    }
    if let Some(slowest) = reports
        .iter()
        .max_by(|a, b| a.elapsed_ms.partial_cmp(&b.elapsed_ms).unwrap())
    {
        println!(
            "\nslowest: {} ({:.1} ms, {} dabs)",
            slowest.id, slowest.elapsed_ms, slowest.dabs
        );
    }
    println!("report: {}", out_dir.join("report.json").display());

    if std::env::var("KRITA_PARITY_ALLOW_FAIL").ok().as_deref() != Some("1") {
        let failed: Vec<String> = reports
            .iter()
            .filter(|r| r.status != "pass")
            .map(|r| format!("{} ({})", r.id, r.status))
            .collect();
        let missing_tips: Vec<&str> = reports
            .iter()
            .filter(|r| {
                r.warnings
                    .iter()
                    .any(|w| w.contains("not found in catalog"))
            })
            .map(|r| r.id.as_str())
            .collect();
        assert!(
            failed.is_empty() && missing_tips.is_empty(),
            "Krita parity gate failed: {} non-pass cases [{}]; {} cases with missing catalog tips [{}]. \
             Set KRITA_ASSETS_DIR to Krita's resource dir; for exploratory runs use KRITA_PARITY_ALLOW_FAIL=1.",
            failed.len(),
            failed.join(", "),
            missing_tips.len(),
            missing_tips.join(", ")
        );
    }
}

fn save_json<T: serde::Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(v).unwrap())
}

// ---------------------------------------------------------------------------
// Unit tests for the pure helpers (run in normal `cargo test -p crita-assets`)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "canvas_width": 64,
        "canvas_height": 48,
        "background_rgb": [255, 255, 255],
        "fg_rgb": [20, 20, 26],
        "cases": [
            {
                "id": "demo",
                "kpp_path": "presets/demo.kpp",
                "deterministic": true,
                "reference_png": "ref/demo.png",
                "stroke": [
                    {"x": 8, "y": 8, "pressure": 1.0},
                    {"x": 56, "y": 40, "pressure": 0.5, "xtilt": 0.2, "ytilt": -0.1, "time_ms": 40}
                ],
                "thresholds": {"max_mae": 0.05, "max_mean_alpha_delta": 0.02}
            }
        ]
    }"#;

    #[test]
    fn manifest_parses_contract() {
        let m: Manifest = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(m.canvas_width, 64);
        assert_eq!(m.canvas_height, 48);
        assert_eq!(m.background_rgb, [255, 255, 255]);
        assert_eq!(m.cases.len(), 1);
        let c = &m.cases[0];
        assert_eq!(c.id, "demo");
        assert!(c.deterministic);
        assert_eq!(c.stroke.len(), 2);
        assert_eq!(c.stroke[1].xtilt, 0.2);
        assert_eq!(c.stroke[1].time_ms, 40.0);
        assert_eq!(c.thresholds.max_mae, Some(0.05));
    }

    #[test]
    fn manifest_parses_optional_init_regions() {
        // Absent → empty (the 52 existing cases stay unchanged).
        let m: Manifest = serde_json::from_str(SAMPLE).unwrap();
        assert!(m.cases[0].init_regions.is_empty());

        // Present → parsed verbatim.
        let with_regions = r#"{
            "canvas_width": 64,
            "canvas_height": 48,
            "background_rgb": [255, 255, 255],
            "fg_rgb": [20, 20, 26],
            "cases": [
                {
                    "id": "smudge",
                    "kpp_path": "presets/smudge.kpp",
                    "init_regions": [{"x": 0, "y": 0, "w": 256, "h": 512, "rgb": [220, 40, 40]}],
                    "stroke": [{"x": 8, "y": 8}]
                }
            ]
        }"#;
        let m2: Manifest = serde_json::from_str(with_regions).unwrap();
        assert_eq!(
            m2.cases[0].init_regions,
            vec![InitRegion {
                x: 0,
                y: 0,
                w: 256,
                h: 512,
                rgb: [220, 40, 40],
            }]
        );
    }

    #[test]
    fn metrics_identical_is_zero_error() {
        let w = 8;
        let h = 8;
        let bg = [255, 255, 255];
        let mut px = vec![bg; w * h];
        // Paint a small block dark.
        for y in 2..5 {
            for x in 2..5 {
                px[y * w + x] = [30, 30, 30];
            }
        }
        let m = compute_metrics(&px, &px, w, h, bg);
        assert!(m.mae_rgb < 1e-9, "mae {}", m.mae_rgb);
        assert_eq!(m.pct_diff_over_5, 0.0);
        assert!(m.bbox_delta_px == 0);
        assert_eq!(m.mean_coverage_krita, m.mean_coverage_crita);
    }

    #[test]
    fn metrics_detect_coverage_and_std_diff() {
        let w = 16;
        let h = 16;
        let bg = [255, 255, 255];
        let mut krita = vec![bg; w * h];
        // Krita: a textured (varying) dark block.
        for y in 4..12 {
            for x in 4..12 {
                let v = if (x + y) % 2 == 0 { 20 } else { 120 };
                krita[y * w + x] = [v, v, v];
            }
        }
        // Crita: a FLAT block (same mean-ish but no texture) → same box, lower std.
        let mut crita = vec![bg; w * h];
        for y in 4..12 {
            for x in 4..12 {
                crita[y * w + x] = [70, 70, 70];
            }
        }
        let m = compute_metrics(&krita, &crita, w, h, bg);
        assert!(m.mae_rgb > 0.0);
        assert!(
            m.std_inside_krita > m.std_inside_crita,
            "textura detectada: stdK {} vs stdC {}",
            m.std_inside_krita,
            m.std_inside_crita
        );
        assert_eq!(m.bbox_delta_px, 0, "mesma caixa");

        // Bounding-box shift is caught.
        let mut shifted = crita.clone();
        shifted.rotate_left(1);
        let m2 = compute_metrics(&krita, &shifted, w, h, bg);
        assert!(m2.bbox_delta_px > 0 || m2.mae_rgb > 0.0);
    }

    #[test]
    fn compose_three_panels_and_heatmap() {
        let (w, h) = (2, 2);
        let a = vec![[255u8, 255, 255]; w * h];
        let b = vec![[0u8, 0, 0]; w * h];
        let diff = diff_heatmap(&a, &b, 4.0);
        let (pw, ph, rgb) = compose_three(w, h, [&a, &b, &diff]);
        assert_eq!((pw, ph), (6, 2));
        assert_eq!(rgb.len(), pw * ph * 3);
        // Left panel white, middle black, right red-ish (large error).
        assert_eq!(&rgb[0..3], &[255, 255, 255]);
        let mid = w * 3; // first pixel of middle panel (row 0, panel 1)
        assert_eq!(&rgb[mid..mid + 3], &[0, 0, 0]);
        let right = 2 * w * 3; // first pixel of right panel (row 0)
        assert!(rgb[right] > 100, "heatmap vermelho amplificado");
    }

    #[test]
    fn png_roundtrip_rgb() {
        let dir = std::env::temp_dir().join("crita_parity_test_png");
        let path = dir.join("t.png");
        let px = vec![[10u8, 20, 30], [40, 50, 60], [70, 80, 90], [100, 110, 120]];
        let bytes: Vec<u8> = px.iter().flat_map(|p| p.to_vec()).collect();
        save_rgb_png(&path, 2, 2, &bytes).unwrap();
        let (w, h, got) = load_rgb_png(&path).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(got, px);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
