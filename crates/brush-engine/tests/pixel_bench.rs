//! Headless hotpath benchmark for `PixelBrush` (zero-dependency).
//!
//! Run with:
//! `cargo test -p crita-brush-engine --release --test pixel_bench -- --ignored --nocapture`
//!
//! The numbers ARE the point: each scenario paints onto a 1024x1024 canvas
//! (warm-up + median of 3 runs) and prints `ms`, `dabs`, `ms/100dabs` and an
//! estimated `px/dab`, so we can find the worst bottlenecks BEFORE optimizing
//! anything. Ignored by default so CI stays fast.

use crita_brush_engine::{
    Airbrush, GrayTile, Image, MaskedBrush, MaskingCompositeOp, PaintOp, PaintingMode, PenSample,
    PixelBrush, PixelBrushParams, Rgba, Texture, TexturePattern, TexturingMode,
};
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
            "  {name:<28} ms={:>8.2}  dabs={:>5}  ms/100dabs={:>7.2}  px/dab≈{:>9.0}  bbox={}x{}",
            self.ms,
            self.dabs,
            self.ms_per_100dabs(),
            self.px_per_dab(),
            self.bbox.0,
            self.bbox.1
        );
    }
}

fn diagonal(len: f32, samples: usize) -> Vec<PenSample> {
    (0..=samples)
        .map(|i| {
            let t = i as f32 / samples as f32;
            let mut s = PenSample::mouse(256.0 + t * len, 256.0 + t * len);
            s.time_ms = i as f64 * 4.0;
            s
        })
        .collect()
}

fn painted_bbox(img: &Image) -> (usize, usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    let mut any = false;
    for y in 0..img.height {
        for x in 0..img.width {
            if img.data[y * img.width + x].a > 1e-4 {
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

fn paint_stroke(params: PixelBrushParams, samples: &[PenSample]) -> (f64, u32, (usize, usize)) {
    let mut img = Image::new(CANVAS, CANVAS, Rgba::TRANSPARENT);
    let mut brush = PixelBrush::new(params);
    let t0 = Instant::now();
    for s in samples {
        brush.line_to(&mut img, s);
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    (ms, brush.dab_count(), painted_bbox(&img))
}

fn bench(params_fn: impl Fn() -> PixelBrushParams, samples: &[PenSample], runs: usize) -> Measure {
    let _ = paint_stroke(params_fn(), samples); // warm-up
    let mut ms = Vec::with_capacity(runs);
    let (mut dabs, mut bbox) = (0u32, (0usize, 0usize));
    for _ in 0..runs {
        let (m, d, b) = paint_stroke(params_fn(), samples);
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

fn base_params() -> PixelBrushParams {
    PixelBrushParams {
        size: 40.0,
        color: Rgba::rgb(0.1, 0.1, 0.12),
        ..Default::default()
    }
}

fn round_solid_200() -> PixelBrushParams {
    let mut p = base_params();
    p.size = 200.0;
    p.tip.ratio = 1.0;
    p.tip.auto_spacing = true;
    p.tip.spikes = 2;
    p
}

fn thin_tilt_ratio_02(isotropic: bool) -> PixelBrushParams {
    use crita_brush_engine::{CubicCurve, CurveOption, SensorData, SensorId};
    let mut p = base_params();
    p.size = 200.0;
    p.tip.ratio = 1.0;
    p.tip.auto_spacing = true;
    p.tip.spikes = 2;
    p.isotropic_spacing = isotropic;
    let mut ratio = CurveOption::new("Ratio");
    ratio.is_checked = true;
    ratio.use_curve = true;
    ratio.use_same_curve = true;
    ratio.common_curve = CubicCurve::from_string("0,0.2;1,0.2;");
    ratio.strength = 1.0;
    ratio.strength_max = 1.0;
    let mut pressure = SensorData::new(SensorId::Pressure);
    pressure.is_active = true;
    ratio.sensors = vec![pressure];
    p.ratio_option = ratio;
    p
}

fn textured_subtract_wash() -> PixelBrushParams {
    // A real 256x256 bitmap (like a Krita grain map) so the row sampler
    // (`sample_texture_bitmap_row`) is on the hot path, not a procedural pattern.
    let bitmap = GrayTile::from_fn(256, 256, |x, y| {
        // Deterministic grain (checkerish hash), stable across runs.
        let h: u32 = x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663);
        ((h >> 13) & 0xff) as f32 / 255.0
    });
    let mut p = base_params();
    p.size = 200.0;
    p.color_dynamics.painting_mode = PaintingMode::Wash;
    p.texture = Texture {
        enabled: true,
        mode: TexturingMode::Subtract,
        strength: 1.0,
        scale: 1.0,
        contrast: 1.53,
        neutral_point: 0.5,
        pattern: TexturePattern::Noise,
        bitmap: Some(bitmap),
        ..Texture::default()
    };
    p
}

fn masked_brush_aniso() -> PixelBrushParams {
    use crita_brush_engine::{CurveOption, SensorData, SensorId};
    let mut p = base_params();
    p.size = 160.0;
    let mut mb = MaskedBrush {
        enabled: true,
        composite_op: MaskingCompositeOp::Multiply,
        size: 120.0,
        spacing: 0.1,
        opacity: 1.0,
        ..MaskedBrush::default()
    };
    mb.tip.ratio = 0.25;
    mb.tip.auto_spacing = false;
    mb.isotropic_spacing = false;
    let mut sc = CurveOption::new("maskscatter");
    sc.is_checked = true;
    sc.use_curve = false;
    sc.strength = 0.33;
    sc.strength_max = 5.0;
    mb.scatter_option = sc;
    mb.scatter_x = true;
    mb.scatter_y = true;
    let mut rot = CurveOption::new("maskrotation");
    rot.is_checked = true;
    rot.use_curve = false;
    rot.strength = 1.0;
    let mut fuzzy = SensorData::new(SensorId::FuzzyPerDab);
    fuzzy.is_active = true;
    rot.sensors = vec![fuzzy];
    mb.rotation_option = rot;
    p.masked_brush = mb;
    p
}

fn airbrush_params(rate_hz: f32) -> PixelBrushParams {
    let mut p = base_params();
    p.size = 60.0;
    p.airbrush = Airbrush {
        enabled: true,
        rate: rate_hz,
        override_spacing: true,
        ..Airbrush::default()
    };
    p
}

fn airbrush_tick_run(rate_hz: f32) -> Measure {
    // Simulate 1 s as 63 ticks of 16 ms (dt_s = 0.016).
    let mut img = Image::new(CANVAS, CANVAS, Rgba::TRANSPARENT);
    let mut brush = PixelBrush::new(airbrush_params(rate_hz));
    brush.line_to(&mut img, &PenSample::mouse(512.0, 512.0));
    // warm-up tick
    let _ = brush.airbrush_tick(&mut img, 0.016);

    let mut img = Image::new(CANVAS, CANVAS, Rgba::TRANSPARENT);
    let mut brush = PixelBrush::new(airbrush_params(rate_hz));
    brush.line_to(&mut img, &PenSample::mouse(512.0, 512.0));
    let t0 = Instant::now();
    let mut dabs = 0u32;
    for _ in 0..63 {
        dabs += brush.airbrush_tick(&mut img, 0.016).0;
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    Measure {
        ms,
        dabs,
        bbox: painted_bbox(&img),
    }
}

#[test]
#[ignore]
fn pixel_bench() {
    println!("=== PixelBrush hotpath bench (canvas {CANVAS}x{CANVAS}, median of 3) ===");
    let runs = 3;
    let stroke = diagonal(600.0, 200);

    bench(round_solid_200, &stroke, runs).print("1 round_solid_200");
    bench(|| thin_tilt_ratio_02(false), &stroke, runs).print("2 thin_tilt_ratio_02 aniso");
    bench(|| thin_tilt_ratio_02(true), &stroke, runs).print("2 thin_tilt_ratio_02 iso");
    bench(textured_subtract_wash, &stroke, runs).print("3 textured_subtract_wash");
    bench(masked_brush_aniso, &stroke, runs).print("4 masked_brush_aniso");
    airbrush_tick_run(1.0).print("5 airbrush_1hz");
    airbrush_tick_run(100.0).print("5 airbrush_100hz");

    println!("=== end ===");
}
