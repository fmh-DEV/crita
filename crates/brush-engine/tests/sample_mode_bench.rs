//! A/B bench: auto-mix canvas colour collection, RegionMean vs Grid.
//! Run with: `cargo test -p crita-brush-engine --release --test sample_mode_bench -- --ignored --nocapture`
//!
//! Paints a reference multi-colour canvas, then, for the SAME parameters
//! (sample radius, size, spacing), measures the time spent in sampling+mix
//! for each mode and checks both converge to nearly the same colour. Ignored
//! by default so CI stays fast; the numbers are the point.

use crita_brush_engine::{Image, Rgba, SampleMode, Surface};
use std::time::Instant;

fn build_canvas() -> Image {
    // 2048x1280 canvas with two-color checker regions + a soft blob, so the
    // mean vs grid can differ if sampling is biased.
    let (w, h) = (2048usize, 1280usize);
    let mut img = Image::new(w, h, Rgba::TRANSPARENT);
    for y in 0..h {
        for x in 0..w {
            let c = if (x / 64 + y / 64) % 2 == 0 {
                Rgba::rgb(0.10, 0.35, 0.80)
            } else {
                Rgba::rgb(0.90, 0.75, 0.10)
            };
            img.set_pixel(x, y, c);
        }
    }
    img
}

fn sample_points(radius: f32) -> Vec<(f32, f32)> {
    // A short stroke of ~120 dab centres crossing colour boundaries.
    (0..120)
        .map(|i| {
            let t = i as f32 / 119.0;
            (400.0 + t * 1200.0, 640.0 + (t * 6.0).sin() * 300.0 + radius)
        })
        .collect()
}

fn run(mode: SampleMode, radius: f32) -> (f64, Rgba) {
    let img = build_canvas();
    let pts = sample_points(radius);
    // Warm up.
    for (x, y) in pts.iter().take(8) {
        let _ = img.sampled_color_mode(*x, *y, radius, mode);
    }
    let mut rsum = [0.0f64; 3];
    let mut n = 0u32;
    let t0 = Instant::now();
    for (x, y) in &pts {
        if let Some(c) = img.sampled_color_mode(*x, *y, radius, mode) {
            rsum[0] += c.r as f64;
            rsum[1] += c.g as f64;
            rsum[2] += c.b as f64;
            n += 1;
        }
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let avg = if n > 0 {
        Rgba::rgb(
            (rsum[0] / n as f64) as f32,
            (rsum[1] / n as f64) as f32,
            (rsum[2] / n as f64) as f32,
        )
    } else {
        Rgba::TRANSPARENT
    };
    (ms, avg)
}

#[test]
#[ignore = "timing bench; run with --ignored --nocapture"]
fn bench_region_vs_grid() {
    for radius in [8.0f32, 24.0, 48.0] {
        let (ms_region, c_region) = run(SampleMode::RegionMean, radius);
        let (ms_grid4, c_grid4) = run(SampleMode::Grid(4), radius);
        let (ms_grid8, c_grid8) = run(SampleMode::Grid(8), radius);
        let d =
            |a: Rgba, b: Rgba| ((a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs()) / 3.0;
        println!(
            "radius={radius:5.1}: RegionMean {ms_region:7.3}ms  Grid(4) {ms_grid4:7.3}ms  Grid(8) {ms_grid8:7.3}ms | \
             colour d(grid4)={:.4} d(grid8)={:.4}",
            d(c_region, c_grid4),
            d(c_region, c_grid8),
        );
        // Correctness: both modes converge on the same colour (no sampling bias).
        assert!(
            d(c_region, c_grid8) < 0.06,
            "grid8 diverge da média: {}",
            d(c_region, c_grid8)
        );
    }
}

/// Non-ignored correctness check (fast): Grid converges to RegionMean on a
/// uniform canvas, and both return None on empty canvas (no ink → no mix).
#[test]
fn grid_matches_region_mean_on_uniform_canvas() {
    let mut img = Image::new(128, 128, Rgba::TRANSPARENT);
    for y in 0..128 {
        for x in 0..128 {
            img.set_pixel(x, y, Rgba::rgb(0.2, 0.6, 0.4));
        }
    }
    let r = 16.0;
    let region = img
        .sampled_color_mode(64.0, 64.0, r, SampleMode::RegionMean)
        .unwrap();
    for n in [3u32, 4, 8] {
        let g = img
            .sampled_color_mode(64.0, 64.0, r, SampleMode::Grid(n))
            .unwrap();
        assert!(
            (region.r - g.r).abs() < 0.02,
            "n={n} r {} vs {}",
            region.r,
            g.r
        );
        assert!((region.g - g.g).abs() < 0.02);
        assert!((region.b - g.b).abs() < 0.02);
    }
    // Empty canvas: no ink, auto-mix must not pick a colour.
    let empty = Image::new(64, 64, Rgba::TRANSPARENT);
    assert!(empty
        .sampled_color_mode(32.0, 32.0, 8.0, SampleMode::RegionMean)
        .is_none());
    assert!(empty
        .sampled_color_mode(32.0, 32.0, 8.0, SampleMode::Grid(8))
        .is_none());
}
