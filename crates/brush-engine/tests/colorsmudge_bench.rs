//! Headless ColorSmudge hotpath benchmark (KM/Spectral, PBM, OverlayMode + micro mix).
//!
//! Run with:
//! `cargo test -p crita-brush-engine --release --test colorsmudge_bench -- --ignored --nocapture`
//! `cargo test -p crita-brush-engine --release --features parallel --test colorsmudge_bench -- --ignored --nocapture`
//!
//! The numbers ARE the point: each scenario paints onto a pre-painted 1024x1024
//! multi-pigment stripe canvas (warm-up + median of 3 runs) and prints `ms`,
//! `dabs` (painted dabs, excluding Krita's first `m_firstRun` anchor call),
//! `ms/100dabs`, `px/dab` (painted-bbox area / dabs, as in `pixel_bench.rs`) and
//! `bbox`. Stripes use distinct pigments so `STABLE_MIX_EPS` and PBM `NEAR_EPS`
//! never short-circuit to linear lerp. Measure first — nothing here optimizes
//! anything. Ignored by default so CI stays fast.

use crita_brush_engine::color::pbm::pbm_mix;
use crita_brush_engine::color::spectral::{spectral_mix, SpectralColor};
use crita_brush_engine::{
    BrushApplication, BrushType, ColorGradient, ColorMixMode, ColorSmudgeBrush, ColorSmudgeParams,
    GrayTile, Image, Rgba, RgbaTile, SampledTip, SmudgeMode, TipKind,
};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

const CANVAS: usize = 1024;

struct Measure {
    ms: f64,
    dabs: u32,
    bbox: (usize, usize),
}

impl Measure {
    fn ms_per_100dabs(&self) -> f64 {
        if self.dabs == 0 {
            0.0
        } else {
            self.ms / (self.dabs as f64) * 100.0
        }
    }

    fn px_per_dab(&self) -> f64 {
        if self.dabs == 0 {
            0.0
        } else {
            (self.bbox.0 * self.bbox.1) as f64 / self.dabs as f64
        }
    }

    fn print(&self, name: &str) {
        println!(
            "  {name:<34} ms={:>8.2}  dabs={:>5}  ms/100dabs={:>7.2}  px/dab≈{:>9.0}  bbox={}x{}",
            self.ms,
            self.dabs,
            self.ms_per_100dabs(),
            self.px_per_dab(),
            self.bbox.0,
            self.bbox.1
        );
    }
}

/// Pre-painted multi-pigment stripe canvas: 7 high-contrast pigments in vertical
/// bands (yellow, blue, red, green, cyan, magenta, white) plus dark ink gaps.
fn make_canvas_template() -> Image {
    const PIGMENTS: [[f32; 3]; 7] = [
        [0.96, 0.80, 0.04], // yellow
        [0.04, 0.16, 0.86], // blue
        [0.88, 0.08, 0.06], // red
        [0.05, 0.64, 0.24], // green
        [0.05, 0.72, 0.80], // cyan
        [0.78, 0.10, 0.62], // magenta
        [0.97, 0.97, 0.97], // white
    ];
    let band_w = (CANVAS / PIGMENTS.len()).max(1);
    let mut img = Image::new(CANVAS, CANVAS, Rgba::rgb(0.05, 0.05, 0.06));
    for y in 0..CANVAS {
        for x in 0..CANVAS {
            // Fine secondary variation inside each band keeps adjacent pixels
            // from becoming trivially identical under Spectral/PBM early-exit.
            let b = (x / band_w).min(PIGMENTS.len() - 1);
            let c = PIGMENTS[b];
            let jitter = ((y * 31 + x * 17) % 13) as f32 / 13.0 * 0.08 - 0.04;
            img.data[y * CANVAS + x] = Rgba {
                r: (c[0] + jitter).clamp(0.0, 1.0),
                g: (c[1] - jitter).clamp(0.0, 1.0),
                b: (c[2] + jitter * 0.5).clamp(0.0, 1.0),
                a: 1.0,
            };
        }
    }
    img
}

/// Precomputed dab positions along a diagonal crossing all pigment bands with
/// step = `dab_px * step_frac`. Index 0 is the `m_firstRun` anchor (does not paint).
fn dab_positions(dab_px: f32, step_frac: f32) -> Vec<(f32, f32)> {
    let (x0, y0) = (128.0f32, 180.0f32);
    let (x1, y1) = (896.0f32, 820.0f32);
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    let step = (dab_px * step_frac).max(2.0);
    let n = (len / step).round().max(8.0) as usize;
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            (x0 + dx * t, y0 + dy * t)
        })
        .collect()
}

fn changed_bbox(img: &Image, template: &Image) -> (usize, usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    let mut any = false;
    for y in 0..img.height {
        for x in 0..img.width {
            let i = y * img.width + x;
            let a = img.data[i];
            let b = template.data[i];
            if (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs() > 1e-4 {
                any = true;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if any {
        (x1 - x0 + 1, y1 - y0 + 1)
    } else {
        (0, 0)
    }
}

struct Scenario {
    label: String,
    app: BrushApplication,
    new_engine: bool,
    mode: SmudgeMode,
    dab_px: f32,
    mix: ColorMixMode,
    overlay: bool,
}

fn build_brush(sc: &Scenario, overlay_source: Option<Image>) -> ColorSmudgeBrush {
    // Valid soft-edged circular alpha/coverage bitmap (128x128 native).
    let tw = 128u32;
    let th = 128u32;
    let cx = (tw as f32 - 1.0) * 0.5;
    let cy = (th as f32 - 1.0) * 0.5;
    let rad = tw.min(th) as f32 * 0.5;
    let alpha_at = |x: u32, y: u32| {
        let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt() / rad;
        (1.0 - (d * 1.05 - 0.85).max(0.0) / 0.25).clamp(0.0, 1.0)
    };
    let bitmap = GrayTile::from_fn(tw, th, alpha_at);
    let mut rgba = Vec::with_capacity((tw * th * 4) as usize);
    for y in 0..th {
        for x in 0..tw {
            // Varied RGBA across tip (works for ColorImage stamp AND GradientMap qGray).
            let t = x as f32 / (tw - 1) as f32;
            let r = (0.15 + 0.8 * t) * 255.0;
            let g = (0.25 + 0.45 * (1.0 - t)) * 255.0;
            let b = (0.85 - 0.65 * t) * 255.0;
            let a = alpha_at(x, y) * 255.0;
            rgba.extend_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
        }
    }
    let color_bitmap = RgbaTile {
        width: tw,
        height: th,
        data: Arc::from(rgba),
    };
    let sampled = SampledTip {
        bitmap,
        color_bitmap: Some(color_bitmap),
        kind: TipKind::Image,
        application: sc.app,
        auto_midpoint: false,
        midpoint: 127,
        ..SampledTip::default()
    };
    let base = crita_brush_engine::PixelBrushParams {
        size: sc.dab_px,
        spacing: 0.15,
        opacity: 1.0,
        color: Rgba::rgb(0.95, 0.42, 0.05),
        brush_type: BrushType::Predefined,
        sampled,
        color_mix_mode: sc.mix,
        gradient: if sc.app == BrushApplication::GradientMap {
            Some(ColorGradient::two_stop(
                Rgba::rgb(0.98, 0.85, 0.05),
                Rgba::rgb(0.05, 0.15, 0.85),
            ))
        } else {
            None
        },
        ..crita_brush_engine::PixelBrushParams::default()
    };
    let params = ColorSmudgeParams {
        krita_engine: true,
        size: sc.dab_px,
        opacity: 1.0,
        spacing: 0.15,
        color: Rgba::rgb(0.95, 0.42, 0.05),
        mode: sc.mode,
        use_new_engine: sc.new_engine,
        smear_alpha: true,
        smudge_rate: 0.7,
        max_smudge_rate: 0.7,
        color_rate: 0.6,
        smudge_radius: 1.0,
        color_mix_mode: sc.mix,
        overlay_mode: sc.overlay,
        ..ColorSmudgeParams::default()
    };
    let mut b = ColorSmudgeBrush::new(params).with_base(Box::new(base));
    if sc.overlay {
        if let Some(proj) = overlay_source {
            b = b.with_overlay_source(proj);
        }
    }
    b
}

fn paint_run(
    sc: &Scenario,
    template: &Image,
    positions: &[(f32, f32)],
) -> (f64, u32, (usize, usize)) {
    let mut img = Image {
        width: template.width,
        height: template.height,
        data: template.data.clone(),
    };
    let overlay_source = if sc.overlay {
        Some(Image {
            width: template.width,
            height: template.height,
            data: template.data.clone(),
        })
    } else {
        None
    };
    let mut brush = build_brush(sc, overlay_source);
    let t0 = Instant::now();
    for &(x, y) in positions {
        brush.dab(&mut img, x, y, 1.0);
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let dabs = (positions.len().saturating_sub(1)) as u32;
    (ms, dabs, changed_bbox(&img, template))
}

fn bench_scenario(sc: &Scenario, template: &Image, runs: usize) -> Measure {
    let positions = dab_positions(sc.dab_px, 0.15);
    let _ = paint_run(sc, template, &positions); // warm-up
    let mut ms = Vec::with_capacity(runs);
    let (mut dabs, mut bbox) = (0u32, (0usize, 0usize));
    for _ in 0..runs {
        let (m, d, b) = paint_run(sc, template, &positions);
        ms.push(m);
        dabs = d;
        bbox = b;
    }
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Measure {
        ms: ms[ms.len() / 2],
        dabs,
        bbox,
    }
}

#[inline(never)]
fn linear_lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn micro_ns_per_call(mut f: impl FnMut() -> [f32; 3]) -> f64 {
    const N: usize = 500_000;
    for _ in 0..50_000 {
        black_box(f());
    }
    let mut times = Vec::with_capacity(3);
    for _ in 0..3 {
        let t0 = Instant::now();
        for _ in 0..N {
            black_box(f());
        }
        times.push(t0.elapsed().as_nanos() as f64 / N as f64);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    times[1]
}

#[test]
#[ignore]
fn colorsmudge_bench() {
    println!(
        "=== ColorSmudge hotpath bench (pre-painted canvas {CANVAS}x{CANVAS}, median of 3) ==="
    );
    let runs = 3;
    let template = make_canvas_template();
    let use_new = true;
    let use_legacy = false;

    let scenarios = [
        // 1. Mask Smearing at 60px and 240px across None/Pbm/Spectral.
        Scenario {
            label: "1 mask_smear_60 None".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 60.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "1 mask_smear_60 Pbm".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 60.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "1 mask_smear_60 Spectral".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 60.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        Scenario {
            label: "1 mask_smear_240 None".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "1 mask_smear_240 Pbm".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "1 mask_smear_240 Spectral".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        // 2. MaskLegacy Smearing and Dulling at 240px (smudge_radius = 1.0).
        Scenario {
            label: "2 maskLegacy_smear_240 None".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_legacy,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "2 maskLegacy_smear_240 Pbm".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_legacy,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "2 maskLegacy_smear_240 Spectral".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_legacy,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        Scenario {
            label: "2 maskLegacy_dull_240 None".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_legacy,
            mode: SmudgeMode::Dulling,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "2 maskLegacy_dull_240 Pbm".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_legacy,
            mode: SmudgeMode::Dulling,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "2 maskLegacy_dull_240 Spectral".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_legacy,
            mode: SmudgeMode::Dulling,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        // 3. Mask NewEngine Dulling at 240px (smudge_radius = 1.0).
        Scenario {
            label: "3 mask_dull_240 None".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Dulling,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "3 mask_dull_240 Pbm".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Dulling,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "3 mask_dull_240 Spectral".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Dulling,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        // 4. LightnessMap (valid grayscale alpha + gray RGB bitmap), dab 240px.
        Scenario {
            label: "4 lightnessMap_240 None".into(),
            app: BrushApplication::LightnessMap,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "4 lightnessMap_240 Pbm".into(),
            app: BrushApplication::LightnessMap,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "4 lightnessMap_240 Spectral".into(),
            app: BrushApplication::LightnessMap,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        // 5. Stamp ColorImage and GradientMap, dab 240px.
        Scenario {
            label: "5 stamp_colorImage_240 None".into(),
            app: BrushApplication::ColorImage,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "5 stamp_colorImage_240 Pbm".into(),
            app: BrushApplication::ColorImage,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "5 stamp_colorImage_240 Spectral".into(),
            app: BrushApplication::ColorImage,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        Scenario {
            label: "5 stamp_gradientMap_240 None".into(),
            app: BrushApplication::GradientMap,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::None,
            overlay: false,
        },
        Scenario {
            label: "5 stamp_gradientMap_240 Pbm".into(),
            app: BrushApplication::GradientMap,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        Scenario {
            label: "5 stamp_gradientMap_240 Spectral".into(),
            app: BrushApplication::GradientMap,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        // 6. Mask 240px Smearing Spectral: OverlayMode off vs on (dab time only;
        //    snapshot clone time printed separately below).
        Scenario {
            label: "6 mask_240_spectral_ov_off".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        Scenario {
            label: "6 mask_240_spectral_ov_on".into(),
            app: BrushApplication::AlphaMask,
            new_engine: use_new,
            mode: SmudgeMode::Smearing,
            dab_px: 240.0,
            mix: ColorMixMode::Spectral,
            overlay: true,
        },
    ];

    for sc in &scenarios {
        bench_scenario(sc, &template, runs).print(&sc.label);
    }

    // Snapshot clone cost (once per stroke start, NOT per dab) — measured outside
    // the dab loop, median of 20 clones of the 1024x1024 canvas Vec<Rgba>.
    let mut clone_ms = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let cloned = black_box(template.data.clone());
        clone_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        drop(black_box(cloned));
    }
    clone_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "  note: overlay projection data.clone() median = {:.3} ms (once per stroke start, not in dab times above)",
        clone_ms[clone_ms.len() / 2]
    );

    println!(
        "=== ColorMix micro-bench ({} iterations, warm-up + median of 3, ns/call) ===",
        500_000usize
    );
    let yellow = [0.96f32, 0.80, 0.04];
    let blue = [0.04f32, 0.16, 0.86];
    let t = 0.5f32;
    let pre_src = SpectralColor::from_srgb(blue);

    let rows = [
        (
            "spectral_mix (cold, uncached)",
            micro_ns_per_call(|| spectral_mix(black_box(yellow), black_box(blue), black_box(t))),
        ),
        (
            "SpectralColor::from_srgb + mix_dst (per call)",
            micro_ns_per_call(|| {
                let sp = SpectralColor::from_srgb(black_box(blue));
                sp.mix_dst(black_box(yellow), black_box(t))
            }),
        ),
        (
            "SpectralColor::mix_dst (src precomputed)",
            micro_ns_per_call(|| pre_src.mix_dst(black_box(yellow), black_box(t))),
        ),
        (
            "pbm_mix (yellow + blue)",
            micro_ns_per_call(|| pbm_mix(black_box(yellow), black_box(blue), black_box(t))),
        ),
        (
            "linear lerp baseline",
            micro_ns_per_call(|| linear_lerp(black_box(yellow), black_box(blue), black_box(t))),
        ),
    ];
    for (name, ns) in rows {
        println!("  {name:<44} {:>9.1} ns/call", ns);
    }

    println!("=== end ===");
}
