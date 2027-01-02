use std::collections::HashSet;

use crate::sensors::CurveOption;
use crate::sparse::SparseImage;
use crate::surface::Rgba;

use super::field::radial_falloff;
#[cfg(feature = "parallel")]
use super::resample::resample_rect_inner;
use super::{
    apply_liquify_dab, resample_rect, DisplacementField, LiquifyMode, LiquifyParams,
    ResampleFilter, FIELD_CELL_SIZE, FIELD_TILE_NODES,
};

fn textured_source(w: usize, h: usize) -> SparseImage {
    let mut src = SparseImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let keep = (x / 23 + y / 17) % 5 != 0;
            if !keep {
                continue;
            }
            let a = match (x / 7 + y / 11) % 4 {
                0 => 1.0,
                1 => 0.65,
                2 => 0.3,
                _ => 0.85,
            };
            let r = ((x * 37 + y * 13) % 251) as f32 / 250.0;
            let g = ((x * 11 + y * 41) % 253) as f32 / 252.0;
            let b = ((x * 19 + y * 7) % 247) as f32 / 246.0;
            src.set_pixel(x, y, Rgba { r, g, b, a });
        }
    }
    src
}

#[test]
fn identity_field_is_bit_exact() {
    let src = textured_source(300, 260);
    let field = DisplacementField::new(300, 260);
    for filter in [
        ResampleFilter::Nearest,
        ResampleFilter::Bilinear,
        ResampleFilter::Bicubic,
    ] {
        let mut dst = SparseImage::new(300, 260);
        for y in 0..260 {
            for x in 0..300 {
                dst.set_pixel(x, y, Rgba::rgb(0.9, 0.1, 0.4));
            }
        }
        resample_rect(&src, &field, &mut dst, [0, 0, 300, 260], filter, None);
        assert_eq!(
            dst.to_dense().data,
            src.to_dense().data,
            "{filter:?} identity must be bit-exact"
        );
        assert_eq!(field.tile_count(), 0);
        assert_eq!(field.allocated_bytes(), 0);
    }
}

#[test]
fn push_sign_and_tile_boundary_no_seam() {
    let (w, h) = (300, 160);
    let mut src = SparseImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let c = if (105..=115).contains(&x) && (40..=120).contains(&y) {
                Rgba::WHITE
            } else {
                Rgba::BLACK
            };
            src.set_pixel(x, y, c);
        }
    }
    let before_row: f32 = (80..150).map(|x| src.get(x, 80).r).sum();
    let before_cx: f32 = (80..150).map(|x| x as f32 * src.get(x, 80).r).sum::<f32>() / before_row;

    let mut field = DisplacementField::new(w, h);
    let params = LiquifyParams {
        mode: LiquifyMode::Push,
        size: 80.0,
        strength: 100.0,
        hardness: 20.0,
        ..Default::default()
    };
    let rect = apply_liquify_dab(&mut field, &params, [120.0, 80.0], [20.0, 0.0], 1.0)
        .expect("push dab applies");
    assert!(field.tile_count() >= 2, "dab crosses a field tile boundary");

    let mut dst = SparseImage::new(w, h);
    resample_rect(&src, &field, &mut dst, rect, ResampleFilter::Bilinear, None);
    let after_row: f32 = (80..170).map(|x| dst.get(x, 80).r).sum();
    let after_cx: f32 = (80..170).map(|x| x as f32 * dst.get(x, 80).r).sum::<f32>() / after_row;
    assert!(
        after_cx > before_cx + 5.0,
        "+X push moves the bar right: before {before_cx} after {after_cx}"
    );
    assert!(
        dst.get(110, 80).r < src.get(110, 80).r,
        "source column vacated"
    );

    let mut prev = field.sample(126.0, 80.0);
    for i in 1..=16 {
        let x = 126.0 + i as f32 * 0.5;
        let cur = field.sample(x, 80.0);
        assert!(
            (cur[0] - prev[0]).abs() < 1.5,
            "no field seam jump at x={x}: {prev:?} -> {cur:?}"
        );
        prev = cur;
    }
}

#[test]
fn push_left_and_push_right_follow_screen_perpendicular() {
    for (mode, expect_up) in [
        (LiquifyMode::PushLeft, true),
        (LiquifyMode::PushRight, false),
    ] {
        let mut field = DisplacementField::new(200, 200);
        let params = LiquifyParams {
            mode,
            size: 60.0,
            strength: 100.0,
            ..Default::default()
        };
        apply_liquify_dab(&mut field, &params, [100.0, 100.0], [10.0, 0.0], 1.0).unwrap();
        let d = field.sample(100.0, 100.0);
        assert!(
            d[0].abs() < 1e-4,
            "{mode:?} perpendicular to X delta: {d:?}"
        );
        if expect_up {
            assert!(d[1] < -1.0, "PushLeft goes up (-Y on screen): {d:?}");
        } else {
            assert!(d[1] > 1.0, "PushRight goes down (+Y on screen): {d:?}");
        }
    }
}

#[test]
fn expand_pinch_and_twirl_directions() {
    let center = [104.0f32, 104.0]; // multiple of FIELD_CELL_SIZE
    let cardinals = [
        [104.0, 80.0],  // N
        [104.0, 128.0], // S
        [128.0, 104.0], // E
        [80.0, 104.0],  // W
    ];

    for mode in [
        LiquifyMode::Expand,
        LiquifyMode::Pinch,
        LiquifyMode::TwirlCw,
        LiquifyMode::TwirlCcw,
    ] {
        let mut field = DisplacementField::new(208, 208);
        let params = LiquifyParams {
            mode,
            size: 100.0, // radius 50; points at 24 px sit in the plateau (hardness 60)
            hardness: 60.0,
            strength: 100.0,
            ..Default::default()
        };
        apply_liquify_dab(&mut field, &params, center, [0.0, 0.0], 1.0).unwrap();

        let n = field.sample(cardinals[0][0], cardinals[0][1]);
        let s = field.sample(cardinals[1][0], cardinals[1][1]);
        let e = field.sample(cardinals[2][0], cardinals[2][1]);
        let w = field.sample(cardinals[3][0], cardinals[3][1]);
        match mode {
            LiquifyMode::Expand => {
                assert!(
                    n[1] < -1.0 && s[1] > 1.0 && e[0] > 1.0 && w[0] < -1.0,
                    "Expand radial out: {n:?} {s:?} {e:?} {w:?}"
                );
            }
            LiquifyMode::Pinch => {
                assert!(
                    n[1] > 1.0 && s[1] < -1.0 && e[0] < -1.0 && w[0] > 1.0,
                    "Pinch radial in: {n:?} {s:?} {e:?} {w:?}"
                );
            }
            LiquifyMode::TwirlCw => {
                assert!(n[0] > 1.0, "TwirlCw moves north point to +X: {n:?}");
                assert!(
                    e[1] > 1.0 && s[0] < -1.0 && w[1] < -1.0,
                    "TwirlCw clockwise: {n:?} {s:?} {e:?} {w:?}"
                );
            }
            LiquifyMode::TwirlCcw => {
                assert!(n[0] < -1.0, "TwirlCcw moves north point to -X: {n:?}");
                assert!(
                    e[1] < -1.0 && s[0] > 1.0 && w[1] > 1.0,
                    "TwirlCcw counter-clockwise: {n:?} {s:?} {e:?} {w:?}"
                );
            }
            _ => unreachable!(),
        }
    }
}

fn reconstruct_until_zero(field: &mut DisplacementField, center: [f32; 2]) {
    let params = LiquifyParams {
        mode: LiquifyMode::Reconstruct,
        size: 600.0,
        strength: 100.0,
        hardness: 80.0,
        ..Default::default()
    };
    for _ in 0..100 {
        if field.is_empty() {
            break;
        }
        apply_liquify_dab(field, &params, center, [0.0, 0.0], 1.0);
    }
}

#[test]
fn reconstruct_prunes_tiles_and_restores_bit_exact() {
    let src = textured_source(280, 200);
    let mut field = DisplacementField::new(280, 200);
    let p = LiquifyParams {
        size: 44.0,
        strength: 100.0,
        ..Default::default()
    };
    for (c, d) in [
        ([60.0, 60.0], [22.0, 10.0]),
        ([150.0, 90.0], [-18.0, 20.0]),
        ([240.0, 150.0], [12.0, -20.0]),
    ] {
        apply_liquify_dab(&mut field, &p, c, d, 1.0).unwrap();
    }
    assert!(field.tile_count() > 0);
    assert_eq!(
        field.allocated_bytes(),
        field.tile_count() * 8192,
        "8 KiB per field tile"
    );

    reconstruct_until_zero(&mut field, [140.0, 100.0]);
    assert_eq!(field.tile_count(), 0, "Reconstruct pruned every zero tile");
    assert!(field.is_empty());
    assert_eq!(field.allocated_bytes(), 0);

    for filter in [
        ResampleFilter::Nearest,
        ResampleFilter::Bilinear,
        ResampleFilter::Bicubic,
    ] {
        let mut dst = SparseImage::new(280, 200);
        resample_rect(&src, &field, &mut dst, [0, 0, 280, 200], filter, None);
        assert_eq!(
            dst.to_dense().data,
            src.to_dense().data,
            "{filter:?} restores bit-exact"
        );
    }
}

#[test]
fn smooth_reduces_gradient_without_nan() {
    let mut field = DisplacementField::new(80, 80);
    let p = LiquifyParams {
        mode: LiquifyMode::Push,
        size: 12.0,
        hardness: 95.0,
        strength: 100.0,
        ..Default::default()
    };
    apply_liquify_dab(&mut field, &p, [40.0, 40.0], [30.0, 0.0], 1.0).unwrap();

    let grad_energy = |f: &DisplacementField| -> f32 {
        let mut e = 0.0;
        for gy in 0..20 {
            for gx in 0..20 {
                let a = f.node(gx, gy);
                let b = f.node(gx + 1, gy);
                let c = f.node(gx, gy + 1);
                e += (b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2);
                e += (c[0] - a[0]).powi(2) + (c[1] - a[1]).powi(2);
            }
        }
        e
    };
    let before = grad_energy(&field);
    let ps = LiquifyParams {
        mode: LiquifyMode::Smooth,
        ..p.clone()
    };
    for _ in 0..20 {
        apply_liquify_dab(&mut field, &ps, [40.0, 40.0], [0.0, 0.0], 1.0);
    }
    let after = grad_energy(&field);
    assert!(
        after < before,
        "Smooth reduces gradient energy: {before} -> {after}"
    );
    for gy in 0..20 {
        for gx in 0..20 {
            let n = field.node(gx, gy);
            assert!(
                n[0].is_finite() && n[1].is_finite(),
                "no NaN/Inf in field node"
            );
        }
    }
}

#[test]
fn fifty_small_dabs_no_cumulative_blur_vs_single_source() {
    // Checkerboard of period 2 px: any repeated resampling would blur it to grey.
    let (w, h) = (200, 200);
    let mut src = SparseImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let c = if (x + y) % 2 == 0 {
                Rgba::WHITE
            } else {
                Rgba::BLACK
            };
            src.set_pixel(x, y, c);
        }
    }
    let mut field = DisplacementField::new(w, h);
    let p = LiquifyParams {
        size: 24.0,
        strength: 100.0,
        ..Default::default()
    };
    for i in 0..50 {
        let angle = (i as f32) * 0.37;
        let delta = [angle.cos() * 3.0, angle.sin() * 3.0];
        apply_liquify_dab(&mut field, &p, [100.0, 100.0], delta, 1.0).unwrap();
    }
    assert!(field.tile_count() > 0);

    reconstruct_until_zero(&mut field, [100.0, 100.0]);
    assert!(field.is_empty(), "50 dabs fully reconstructed");

    let mut dst = SparseImage::new(w, h);
    resample_rect(
        &src,
        &field,
        &mut dst,
        [0, 0, w as i32, h as i32],
        ResampleFilter::Bicubic,
        None,
    );
    assert_eq!(
        dst.to_dense().data,
        src.to_dense().data,
        "source sharpness and checkerboard pixels recovered with zero accumulated blur"
    );
}

#[test]
fn only_refer_to_editing_area_clamps_source_lookup() {
    let (w, h) = (128, 64);
    let mut src = SparseImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let c = if x < 32 {
                Rgba::rgb(1.0, 0.0, 0.0)
            } else {
                Rgba::rgb(0.0, 0.0, 1.0)
            };
            src.set_pixel(x, y, c);
        }
    }
    let mut field = DisplacementField::new(w, h);
    let p = LiquifyParams {
        size: 44.0,
        strength: 100.0,
        ..Default::default()
    };
    let rect = apply_liquify_dab(&mut field, &p, [40.0, 32.0], [40.0, 0.0], 1.0).unwrap();

    let mut unclamped = SparseImage::new(w, h);
    resample_rect(
        &src,
        &field,
        &mut unclamped,
        rect,
        ResampleFilter::Bilinear,
        None,
    );
    let leaked = (32..64).any(|x| (0..h).any(|y| unclamped.get(x, y).r > 0.2));
    assert!(
        leaked,
        "without editing bounds the pull reaches the red outside region"
    );

    let mut clamped = SparseImage::new(w, h);
    resample_rect(
        &src,
        &field,
        &mut clamped,
        rect,
        ResampleFilter::Bilinear,
        Some([32, 0, 128, 64]),
    );
    for y in 0..h {
        for x in 32..w {
            let c = clamped.get(x, y);
            assert!(
                c.r.abs() < 1e-6 && (c.b - 1.0).abs() < 1e-6,
                "no outside leak at ({x},{y}): {c:?}"
            );
        }
    }
}

#[test]
fn hardness_controls_falloff_profile() {
    let soft_mid = radial_falloff(0.5, 0.0);
    let hard_mid = radial_falloff(0.5, 100.0);
    assert!(
        (soft_mid - 0.5).abs() < 1e-6,
        "hardness 0 mid falloff ~0.5: {soft_mid}"
    );
    assert!(
        (hard_mid - 1.0).abs() < 1e-6,
        "hardness 100 has plateau at r=0.5: {hard_mid}"
    );

    let soft_rim = radial_falloff(0.99, 0.0);
    let hard_rim = radial_falloff(0.99, 100.0);
    assert!(soft_rim < 0.01, "hardness 0 near edge ~0: {soft_rim}");
    assert!(
        (hard_rim - 1.0).abs() < 1e-6,
        "hardness 100 near edge still high: {hard_rim}"
    );

    assert_eq!(radial_falloff(0.0, 50.0), 1.0);
    assert_eq!(radial_falloff(1.0, 50.0), 0.0);
    assert_eq!(radial_falloff(1.5, 50.0), 0.0);
    assert_eq!(radial_falloff(-0.2, 50.0), 1.0);
}

#[test]
fn nearest_vs_bilinear_vs_bicubic_finite_and_sharp() {
    let palette = [
        Rgba::TRANSPARENT,
        Rgba::rgb(1.0, 0.0, 0.0),
        Rgba::rgb(0.0, 1.0, 0.0),
        Rgba::rgb(0.0, 0.0, 1.0),
    ];
    let (w, h) = (128, 128);
    let mut src = SparseImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            src.set_pixel(x, y, palette[(x / 4 + y / 5) % 4]);
        }
    }
    let mut field = DisplacementField::new(w, h);
    let p = LiquifyParams {
        size: 70.0,
        strength: 100.0,
        ..Default::default()
    };
    apply_liquify_dab(&mut field, &p, [64.0, 64.0], [13.3, 7.7], 1.0).unwrap();

    let mut nearest_dst = SparseImage::new(w, h);
    resample_rect(
        &src,
        &field,
        &mut nearest_dst,
        [0, 0, w as i32, h as i32],
        ResampleFilter::Nearest,
        None,
    );
    for c in nearest_dst.to_dense().data {
        assert!(
            palette.contains(&c),
            "Nearest never invents intermediate colours: {c:?}"
        );
    }

    for filter in [ResampleFilter::Bilinear, ResampleFilter::Bicubic] {
        let mut dst = SparseImage::new(w, h);
        resample_rect(
            &src,
            &field,
            &mut dst,
            [0, 0, w as i32, h as i32],
            filter,
            None,
        );
        let distinct: HashSet<(u32, u32, u32, u32)> = dst
            .to_dense()
            .data
            .iter()
            .map(|c| {
                assert!(c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && c.a.is_finite());
                for ch in [c.r, c.g, c.b, c.a] {
                    assert!(
                        (0.0..=1.0).contains(&ch),
                        "{filter:?} channel out of [0,1]: {c:?}"
                    );
                }
                (c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits())
            })
            .collect();
        assert!(distinct.len() > 4, "{filter:?} keeps image detail");
    }
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_matches_serial_bit_exact() {
    let src = textured_source(420, 340);
    let mut field = DisplacementField::new(420, 340);
    for (mode, c, d) in [
        (LiquifyMode::Push, [130.0, 130.0], [28.0, 12.0]),
        (LiquifyMode::TwirlCw, [255.0, 120.0], [0.0, 0.0]),
        (LiquifyMode::Expand, [250.0, 240.0], [0.0, 0.0]),
    ] {
        let p = LiquifyParams {
            mode,
            size: 90.0,
            strength: 100.0,
            ..Default::default()
        };
        apply_liquify_dab(&mut field, &p, c, d, 1.0).unwrap();
    }

    for filter in [
        ResampleFilter::Nearest,
        ResampleFilter::Bilinear,
        ResampleFilter::Bicubic,
    ] {
        let mut serial = src.clone_cow();
        let mut parallel = src.clone_cow();
        resample_rect_inner(
            &src,
            &field,
            &mut serial,
            [60, 50, 360, 300],
            filter,
            None,
            false,
        );
        resample_rect_inner(
            &src,
            &field,
            &mut parallel,
            [60, 50, 360, 300],
            filter,
            None,
            true,
        );
        assert_eq!(
            serial.to_dense().data,
            parallel.to_dense().data,
            "{filter:?} parallel bit-exact"
        );
    }
}

#[test]
fn params_filters_strength_and_misc_api() {
    let mut p = LiquifyParams::default();
    assert_eq!(p.mode, LiquifyMode::Push);
    assert_eq!(p.size, 80.0);
    assert_eq!(p.strength, 70.0);
    assert_eq!(p.hardness, 50.0);
    assert!(p.anti_aliasing && !p.only_refer_to_editing_area);
    assert_eq!(p.preview_filter(), ResampleFilter::Bilinear);
    assert_eq!(p.commit_filter(), ResampleFilter::Bicubic);
    p.anti_aliasing = false;
    assert_eq!(p.preview_filter(), ResampleFilter::Nearest);
    assert_eq!(p.commit_filter(), ResampleFilter::Nearest);

    assert!(
        !p.strength_option.is_checked,
        "default CurveOption unchecked"
    );
    assert!((p.effective_strength(1.0) - 0.7).abs() < 1e-6);
    assert!((p.effective_strength(0.1) - p.effective_strength(0.9)).abs() < 1e-6);

    p.strength_option = CurveOption::new("LiquifyStrength").with_pressure_default();
    p.strength_option.is_checked = true;
    let e_low = p.effective_strength(0.2);
    assert!((0.0..=1.0).contains(&e_low) && e_low.is_finite());

    assert_eq!(FIELD_TILE_NODES, 32);
    assert_eq!(FIELD_CELL_SIZE, 4);

    let mut field = DisplacementField::new(256, 256);
    assert_eq!(field.node(10_000, 0), [0.0, 0.0]);
    assert!(!field.prune_tile(0, 0));
    assert!(apply_liquify_dab(&mut field, &p, [64.0, 64.0], [0.0, 0.0], 1.0).is_none());
    assert_eq!(field.tile_count(), 0, "zero delta Push allocates nothing");
    assert!(apply_liquify_dab(&mut field, &p, [64.0, 64.0], [5.0, 0.0], 0.0).is_none());
    assert!(apply_liquify_dab(&mut field, &p, [64.0, 64.0], [5.0, 0.0], 1.0).is_some());
    assert_eq!(field.width(), 256);
    assert_eq!(field.height(), 256);
    field.reset_rect(0, 0, 32, 32);
    field.clear();
    assert!(field.is_empty() && field.allocated_bytes() == 0);
}

fn union_rect(acc: &mut Option<[i32; 4]>, next: [i32; 4]) {
    match acc {
        Some(r) => {
            r[0] = r[0].min(next[0]);
            r[1] = r[1].min(next[1]);
            r[2] = r[2].max(next[2]);
            r[3] = r[3].max(next[3]);
        }
        None => *acc = Some(next),
    }
}

#[ignore]
#[test]
fn liquify_a4_bench() {
    use std::hint::black_box;
    use std::time::Instant;

    const W: usize = 2480;
    const H: usize = 3508;
    const PUSH_DABS: usize = 30;
    const SMOOTH_DABS: usize = 10;
    const RECON_DABS: usize = 10;
    const REPS: usize = 5;

    let mut src = SparseImage::new(W, H);
    // Non-empty paint pattern over the whole test region so no affected tile is blank.
    let fill_rect = [640, 960, 1920, 2560];
    let (fw, fh) = (
        (fill_rect[2] - fill_rect[0]) as usize,
        (fill_rect[3] - fill_rect[1]) as usize,
    );
    let mut img = crate::Image::new(fw, fh, Rgba::BLACK);
    for y in 0..fh {
        for x in 0..fw {
            let band = (x / 3 + y / 5) % 7;
            let v = 0.25 + 0.1 * band as f32;
            img.data[y * fw + x] = Rgba::rgb(v, 1.0 - v, 0.5 + 0.05 * band as f32);
        }
    }
    src.write_region(fill_rect[0], fill_rect[1], fill_rect[2], fill_rect[3], &img);

    for size in [80.0f32, 250.0, 600.0] {
        let mut field = DisplacementField::new(W, H);
        let push_params = LiquifyParams {
            mode: LiquifyMode::Push,
            size,
            strength: 70.0,
            ..Default::default()
        };
        let center0 = [1280.0f32, 1792.0]; // tile-aligned crossing point
        let orbit = (size * 0.6).min(220.0);

        let mut bbox_push = None;
        let mut peak_bytes = 0usize;
        let mut peak_tiles = 0usize;
        let t_push = Instant::now();
        for i in 0..PUSH_DABS {
            let t = i as f32 / (PUSH_DABS - 1) as f32;
            let pos = [
                center0[0] + (t - 0.5) * 2.0 * orbit,
                center0[1] + (t * 6.0).sin() * orbit * 0.35,
            ];
            let delta = [size * 0.08, (size * 0.04) * (t * 6.0).cos()];
            if let Some(r) = apply_liquify_dab(&mut field, &push_params, pos, delta, 1.0) {
                union_rect(&mut bbox_push, r);
            }
            peak_bytes = peak_bytes.max(field.allocated_bytes());
            peak_tiles = peak_tiles.max(field.tile_count());
        }
        let push_ms_per_dab = t_push.elapsed().as_secs_f64() * 1000.0 / PUSH_DABS as f64;

        let smooth_params = LiquifyParams {
            mode: LiquifyMode::Smooth,
            ..push_params.clone()
        };
        let t_smooth = Instant::now();
        for j in 0..SMOOTH_DABS {
            let t = j as f32 / (SMOOTH_DABS - 1) as f32;
            let pos = [
                center0[0] + (t - 0.5) * orbit,
                center0[1] + (t * 3.0).sin() * orbit * 0.2,
            ];
            let r = apply_liquify_dab(&mut field, &smooth_params, pos, [0.0, 0.0], 1.0);
            black_box(r);
        }
        let smooth_ms_per_dab = t_smooth.elapsed().as_secs_f64() * 1000.0 / SMOOTH_DABS as f64;

        let push_rect = bbox_push.expect("30 push dabs produce a non-empty bbox");
        let mut dst_preview = src.clone_cow();
        resample_rect(
            &src,
            &field,
            &mut dst_preview,
            push_rect,
            ResampleFilter::Bilinear,
            None,
        );
        black_box(&dst_preview);
        let t_bilinear = Instant::now();
        for _ in 0..REPS {
            resample_rect(
                &src,
                &field,
                &mut dst_preview,
                push_rect,
                ResampleFilter::Bilinear,
                None,
            );
            black_box(&dst_preview);
        }
        let bilinear_ms = t_bilinear.elapsed().as_secs_f64() * 1000.0 / REPS as f64;

        let recon_params = LiquifyParams {
            mode: LiquifyMode::Reconstruct,
            ..push_params.clone()
        };
        let mut bbox_total = bbox_push;
        for j in 0..RECON_DABS {
            let t = j as f32 / (RECON_DABS - 1) as f32;
            let pos = [
                center0[0] + (t - 0.5) * orbit,
                center0[1] + (t * 3.0).sin() * orbit * 0.2,
            ];
            if let Some(r) = apply_liquify_dab(&mut field, &recon_params, pos, [0.0, 0.0], 1.0) {
                union_rect(&mut bbox_total, r);
            }
        }
        let after_bytes = field.allocated_bytes();
        let after_tiles = field.tile_count();

        let commit_rect = bbox_total.expect("trajectory bbox");
        let mut dst_commit = src.clone_cow();
        resample_rect(
            &src,
            &field,
            &mut dst_commit,
            commit_rect,
            ResampleFilter::Bicubic,
            None,
        );
        black_box(&dst_commit);
        let t_bicubic = Instant::now();
        for _ in 0..REPS {
            resample_rect(
                &src,
                &field,
                &mut dst_commit,
                commit_rect,
                ResampleFilter::Bicubic,
                None,
            );
            black_box(&dst_commit);
        }
        let bicubic_ms = t_bicubic.elapsed().as_secs_f64() * 1000.0 / REPS as f64;

        println!("liquify_a4_bench A4 {W}x{H} size={size}");
        println!("  apply_liquify_dab ms/dab: {push_ms_per_dab:.4}");
        println!("  apply_liquify_dab Smooth ms/dab (smooth_ms/dab): {smooth_ms_per_dab:.4}");
        println!(
            "  resample_rect Bilinear (ms sobre a bbox coalescida do traço): {bilinear_ms:.4} (bbox={push_rect:?})"
        );
        println!(
            "  resample_rect Bicubic (ms sobre a bbox coalescida do commit final): {bicubic_ms:.4} (bbox={commit_rect:?})"
        );
        println!(
            "  pico (antes do Reconstruct) field.allocated_bytes()={peak_bytes} field.tile_count()={peak_tiles} | após Reconstruct field.allocated_bytes()={after_bytes} field.tile_count()={after_tiles}"
        );
    }
}

#[test]
fn smooth_strong_kernel_reduces_large_brush_fold_over_15_percent_and_noop_on_empty() {
    let mut empty = DisplacementField::new(200, 200);
    let smooth_p = LiquifyParams {
        mode: LiquifyMode::Smooth,
        size: 80.0,
        strength: 70.0,
        ..Default::default()
    };
    assert_eq!(
        apply_liquify_dab(&mut empty, &smooth_p, [100.0, 100.0], [0.0, 0.0], 1.0),
        None,
        "Smooth on an identity field is a no-op returning None"
    );
    assert_eq!(empty.allocated_bytes(), 0);
    assert_eq!(empty.tile_count(), 0);

    let mut field = DisplacementField::new(200, 200);
    let push_p = LiquifyParams {
        mode: LiquifyMode::Push,
        size: 80.0,
        strength: 80.0,
        hardness: 20.0,
        ..Default::default()
    };
    for (i, d) in [(0.0f32, 16.0f32), (1.0, 12.0), (2.0, 14.0)] {
        apply_liquify_dab(
            &mut field,
            &push_p,
            [96.0 + i * 3.0, 100.0],
            [d, 4.0 * (i - 1.0)],
            1.0,
        )
        .unwrap();
    }

    // Local gradient energy over the Smooth dab's active node region (radius 40 px
    // around [100, 100] plus 2-node halo), excluding untouched far field.
    let energy = |f: &DisplacementField| -> f32 {
        let mut e = 0.0;
        for gy in 13..=28 {
            for gx in 13..=28 {
                let a = f.node(gx, gy);
                let b = f.node(gx + 1, gy);
                let c = f.node(gx, gy + 1);
                e += (b[0] - a[0]).powi(2)
                    + (b[1] - a[1]).powi(2)
                    + (c[0] - a[0]).powi(2)
                    + (c[1] - a[1]).powi(2);
            }
        }
        e
    };
    let before = energy(&field);
    assert!(before > 0.0);
    apply_liquify_dab(&mut field, &smooth_p, [100.0, 100.0], [0.0, 0.0], 1.0).unwrap();
    let after = energy(&field);
    let reduction = (before - after) / before;
    assert!(
        reduction > 0.15,
        "single Smooth dab of strength=70 reduces fold gradient energy by >15%: reduction={reduction:.3} ({before} -> {after})"
    );
    for gy in 0..49 {
        for gx in 0..49 {
            let n = field.node(gx, gy);
            assert!(n[0].is_finite() && n[1].is_finite());
        }
    }
}

#[test]
fn liquify_pressure_modulates_strength_and_size() {
    use crate::sensors::CurveOption;

    // 1) Unchecked options: pressure 0.25 and 1.0 give identical displacement & bbox.
    let mut f_low = DisplacementField::new(256, 256);
    let mut f_high = DisplacementField::new(256, 256);
    let unchecked = LiquifyParams {
        mode: LiquifyMode::Push,
        size: 80.0,
        strength: 70.0,
        ..Default::default()
    };
    assert!(!unchecked.strength_option.is_checked && !unchecked.size_option.is_checked);
    let r_low = apply_liquify_dab(&mut f_low, &unchecked, [128.0, 128.0], [24.0, 6.0], 0.25);
    let r_high = apply_liquify_dab(&mut f_high, &unchecked, [128.0, 128.0], [24.0, 6.0], 1.0);
    assert_eq!(r_low, r_high);
    assert!(r_low.is_some());
    for gy in 16..48 {
        for gx in 16..48 {
            assert_eq!(
                f_low.node(gx, gy),
                f_high.node(gx, gy),
                "node ({gx},{gy}) identical"
            );
        }
    }

    // 2) Strength pressure enabled: pressure 0.25 yields smaller displacement.
    let mut s_low = DisplacementField::new(256, 256);
    let mut s_high = DisplacementField::new(256, 256);
    let strength_dyn = LiquifyParams {
        strength_option: CurveOption::new("LiquifyStrength").with_pressure_default(),
        ..unchecked.clone()
    };
    assert!(strength_dyn.strength_option.is_checked);
    apply_liquify_dab(&mut s_low, &strength_dyn, [128.0, 128.0], [24.0, 6.0], 0.25).unwrap();
    apply_liquify_dab(&mut s_high, &strength_dyn, [128.0, 128.0], [24.0, 6.0], 1.0).unwrap();
    let peak = |f: &DisplacementField| -> f32 {
        let mut m = 0.0f32;
        for gy in 16..48 {
            for gx in 16..48 {
                let n = f.node(gx, gy);
                m = m.max((n[0] * n[0] + n[1] * n[1]).sqrt());
            }
        }
        m
    };
    assert!(
        peak(&s_low) < peak(&s_high),
        "strength pressure: {} < {}",
        peak(&s_low),
        peak(&s_high)
    );

    // 3) Size pressure enabled: pressure 0.25 yields smaller affected area / bbox.
    let mut z_low = DisplacementField::new(256, 256);
    let mut z_high = DisplacementField::new(256, 256);
    let size_dyn = LiquifyParams {
        size_option: CurveOption::new("LiquifySize").with_pressure_default(),
        ..unchecked.clone()
    };
    assert!(size_dyn.size_option.is_checked);
    assert!(size_dyn.effective_size(0.25) < size_dyn.effective_size(1.0));
    let b_low =
        apply_liquify_dab(&mut z_low, &size_dyn, [128.0, 128.0], [24.0, 6.0], 0.25).unwrap();
    let b_high =
        apply_liquify_dab(&mut z_high, &size_dyn, [128.0, 128.0], [24.0, 6.0], 1.0).unwrap();
    let area = |r: [i32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    let count_nonzero = |f: &DisplacementField| -> usize {
        let mut c = 0;
        for gy in 16..48 {
            for gx in 16..48 {
                let n = f.node(gx, gy);
                if n[0] != 0.0 || n[1] != 0.0 {
                    c += 1;
                }
            }
        }
        c
    };
    assert!(
        area(b_low) < area(b_high),
        "bbox area {b_low:?} < {b_high:?}"
    );
    assert!(
        count_nonzero(&z_low) < count_nonzero(&z_high),
        "affected node count {} < {}",
        count_nonzero(&z_low),
        count_nonzero(&z_high)
    );
}

#[test]
fn reconstruct_on_empty_field_is_noop_without_allocation() {
    for new_eng_strength in [30.0f32, 70.0, 100.0] {
        let mut field = DisplacementField::new(512, 512);
        let p = LiquifyParams {
            mode: LiquifyMode::Reconstruct,
            size: 120.0,
            strength: new_eng_strength,
            ..Default::default()
        };
        assert_eq!(
            apply_liquify_dab(&mut field, &p, [250.0, 250.0], [0.0, 0.0], 1.0),
            None
        );
        assert_eq!(field.tile_count(), 0);
        assert_eq!(field.allocated_bytes(), 0);
    }
}

#[test]
fn smooth_windowed_jacobi_matches_full_convolution_reference() {
    use super::field::{radial_falloff, FIELD_CELL_SIZE};

    for center in [[28.0f32, 36.0], [160.0, 170.0]] {
        // Non-uniform seed field from Push dabs so every node differs.
        let mut before = DisplacementField::new(320, 320);
        let push = LiquifyParams {
            mode: LiquifyMode::Push,
            size: 80.0,
            strength: 90.0,
            hardness: 40.0,
            ..Default::default()
        };
        for (dx, dy, ddx, ddy) in [(0.0f32, 0.0f32, 14.0f32, 5.0f32), (8.0, -6.0, -11.0, 9.0)] {
            apply_liquify_dab(
                &mut before,
                &push,
                [center[0] + dx, center[1] + dy],
                [ddx, ddy],
                1.0,
            );
        }
        let mut after = before.clone();

        let size_p = LiquifyParams {
            mode: LiquifyMode::Smooth,
            size: 80.0,
            strength: 70.0,
            hardness: 50.0,
            ..Default::default()
        };
        let radius = (size_p.effective_size(1.0) * 0.5).max(0.5);
        let cell = FIELD_CELL_SIZE as f32;
        let (gw, gh) = before.grid_dims();
        let gx_a = (((center[0] - radius) / cell).floor() as i32 - 1).clamp(0, gw as i32);
        let gx_b = (((center[0] + radius) / cell).ceil() as i32 + 2).clamp(0, gw as i32);
        let gy_a = (((center[1] - radius) / cell).floor() as i32 - 1).clamp(0, gh as i32);
        let gy_b = (((center[1] + radius) / cell).ceil() as i32 + 2).clamp(0, gh as i32);
        let bw = (gx_b - gx_a) as usize;
        let bh = (gy_b - gy_a) as usize;

        // Independent full-window reference: 8 full copy ping-pong separable passes.
        let halo = 18i32;
        let sgx0 = gx_a - halo;
        let sgy0 = gy_a - halo;
        let sw = (gx_b + halo - sgx0) as usize;
        let sh = (gy_b + halo - sgy0) as usize;
        let mut ref_nodes = vec![[0.0f32; 2]; sw * sh];
        before.fill_node_window(sgx0, sgy0, sw, sh, &mut ref_nodes);
        let mut cur = ref_nodes;
        let r = 2usize;
        for _ in 0..8 {
            let mut horiz = cur.clone();
            for y in 0..sh {
                for x in r..sw - r {
                    let i = y * sw + x;
                    let sum = [
                        cur[i - 2][0]
                            + 4.0 * cur[i - 1][0]
                            + 6.0 * cur[i][0]
                            + 4.0 * cur[i + 1][0]
                            + cur[i + 2][0],
                        cur[i - 2][1]
                            + 4.0 * cur[i - 1][1]
                            + 6.0 * cur[i][1]
                            + 4.0 * cur[i + 1][1]
                            + cur[i + 2][1],
                    ];
                    horiz[i] = [sum[0] * 0.0625, sum[1] * 0.0625];
                }
            }
            let mut next = horiz.clone();
            for y in r..sh - r {
                for x in 0..sw {
                    let i = y * sw + x;
                    let sum = [
                        horiz[i - 2 * sw][0]
                            + 4.0 * horiz[i - sw][0]
                            + 6.0 * horiz[i][0]
                            + 4.0 * horiz[i + sw][0]
                            + horiz[i + 2 * sw][0],
                        horiz[i - 2 * sw][1]
                            + 4.0 * horiz[i - sw][1]
                            + 6.0 * horiz[i][1]
                            + 4.0 * horiz[i + sw][1]
                            + horiz[i + 2 * sw][1],
                    ];
                    next[i] = [sum[0] * 0.0625, sum[1] * 0.0625];
                }
            }
            cur = next;
        }

        let dab_ret = apply_liquify_dab(&mut after, &size_p, center, [0.0, 0.0], 1.0);
        assert!(dab_ret.is_some());
        let s_ref = size_p.effective_strength(1.0);
        let mut max_diff = 0.0f32;
        let mut exact_bits = 0usize;
        let mut checked = 0usize;
        for ly in 0..bh {
            for lx in 0..bw {
                let gx = gx_a + lx as i32;
                let gy = gy_a + ly as i32;
                let px = (gx * FIELD_CELL_SIZE as i32) as f32;
                let py = (gy * FIELD_CELL_SIZE as i32) as f32;
                let dist = ((px - center[0]).powi(2) + (py - center[1]).powi(2)).sqrt() / radius;
                let w = radial_falloff(dist, size_p.hardness);
                let old = before.node(gx as usize, gy as usize);
                let got = after.node(gx as usize, gy as usize);
                assert!(got[0].is_finite() && got[1].is_finite());
                if w <= 0.0 {
                    assert_eq!(got, old);
                    continue;
                }
                let si = ((gy - sgy0) as usize) * sw + (gx - sgx0) as usize;
                let sm = cur[si];
                let a = (s_ref * w).clamp(0.0, 1.0);
                let exp = [old[0] + (sm[0] - old[0]) * a, old[1] + (sm[1] - old[1]) * a];
                let d = (got[0] - exp[0]).abs().max((got[1] - exp[1]).abs());
                max_diff = max_diff.max(d);
                if got[0].to_bits() == exp[0].to_bits() && got[1].to_bits() == exp[1].to_bits() {
                    exact_bits += 1;
                }
                checked += 1;
            }
        }
        assert!(checked > 20, "enough interior nodes checked ({checked})");
        assert!(
            max_diff < 1e-6,
            "center={center:?} Smooth windowed vs full reference max_diff={max_diff} (exact bits {exact_bits}/{checked})"
        );
        assert_eq!(
            exact_bits, checked,
            "windowed Jacobi writes identical float sequence on read region"
        );
    }
}
