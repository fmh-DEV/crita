#[cfg(test)]
mod lightness_strategy_tests {
    use super::*;
    use crate::paintops::{ColorSmudgeBrush, PaintOp};
    use crate::pen::PenSample;
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Stabilization;
    use std::sync::Arc;

    fn make_lightness_brush(
        gray_u8: u8,
        pt: f32,
        pt_mode: PaintThicknessMode,
        paint_op_app: BrushApplication,
    ) -> ColorSmudgeBrush {
        let mut bytes = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 {
            bytes.extend_from_slice(&[gray_u8, gray_u8, gray_u8, 255]);
        }
        let rgba = RgbaTile {
            width: 16,
            height: 16,
            data: Arc::from(bytes),
        };
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 1.0),
            color_bitmap: Some(rgba),
            kind: TipKind::Image,
            application: paint_op_app,
            auto_midpoint: false,
            midpoint: 127,
            brightness: 0.0,
            contrast: 0.0,
            ..SampledTip::default()
        };
        let base = crate::paintops::PixelBrushParams {
            size: 32.0,
            spacing: 0.2,
            opacity: 1.0,
            color: Rgba::rgb(0.8, 0.2, 0.2),
            brush_type: BrushType::Predefined,
            sampled,
            stabilization: Stabilization::off(),
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode: SmudgeMode::Smearing,
            smear_alpha: true,
            smudge_rate: 0.5,
            color_rate: 0.8,
            opacity: 1.0,
            paint_thickness: pt,
            paint_thickness_mode: pt_mode,
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    fn run_stroke(brush: &mut ColorSmudgeBrush, pts: &[(f32, f32)]) -> crate::Image {
        let mut img = crate::Image::new(200, 120, Rgba::rgb(0.4, 0.5, 0.6));
        for &(x, y) in pts {
            brush.line_to(
                &mut img,
                &PenSample {
                    pos: (x, y),
                    pressure: 1.0,
                    ..PenSample::mouse(x, y)
                },
            );
        }
        img
    }

    #[test]
    fn neutral_gray_modulation_preserves_hsl_lightness() {
        let src = Rgba::rgb(0.8, 0.2, 0.2);
        let l0 = crate::color::get_lightness_hsl([src.r, src.g, src.b]);
        // Exact 0.5 heightmap gray is exact identity.
        let out_half = modulate_lightness_by_gray(src, 0.5, 1.0, 1.0);
        assert!(
            (crate::color::get_lightness_hsl([out_half.r, out_half.g, out_half.b]) - l0).abs()
                < 1e-5
        );
        // 127/255 ≈ 0.498 is within 0.01 lightness of identity.
        let out_127 = modulate_lightness_by_gray(src, 127.0 / 255.0, 1.0, 1.0);
        assert!(
            (crate::color::get_lightness_hsl([out_127.r, out_127.g, out_127.b]) - l0).abs() < 0.01
        );
    }

    #[test]
    fn high_and_low_gray_tips_brighten_and_darken_stroke() {
        let pts = [(50.0, 60.0), (70.0, 60.0), (90.0, 60.0), (110.0, 60.0)];
        let mut hi = make_lightness_brush(
            250,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let mut lo = make_lightness_brush(
            5,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let hi_img = run_stroke(&mut hi, &pts);
        let lo_img = run_stroke(&mut lo, &pts);
        // Sample stroke interior away from edge and outside initial dab anchor.
        let hi_px = hi_img.get(95, 60);
        let lo_px = lo_img.get(95, 60);
        let hi_l = crate::color::get_lightness_hsl([hi_px.r, hi_px.g, hi_px.b]);
        let lo_l = crate::color::get_lightness_hsl([lo_px.r, lo_px.g, lo_px.b]);
        assert!(
            hi_l > lo_l + 0.05,
            "light heightmap should brighten vs dark: hi_l={hi_l} lo_l={lo_l}"
        );
    }

    #[test]
    fn paint_thickness_modes_and_values_affect_overlay_adjustment_and_output() {
        // Exact formula checks (KisColorSmudgeStrategyLightness.cpp:165-169):
        assert_eq!(
            overlay_heightmap_opacity(PaintThicknessMode::Overwrite, 0.5, 0.25, 1.0),
            1.0
        );
        let want_lerp = (0.5 - 0.01) + (1.0 - (0.5 - 0.01)) * 0.25;
        assert!(
            (overlay_heightmap_opacity(PaintThicknessMode::Overlay, 0.5, 0.25, 1.0)
                - want_lerp as f32)
                .abs()
                < 1e-5
        );

        let pts = [(40.0, 60.0), (65.0, 60.0), (90.0, 60.0), (115.0, 60.0)];
        let mut ov_full = make_lightness_brush(
            230,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let mut ov_thin = make_lightness_brush(
            230,
            0.25,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        let mut ow_full = make_lightness_brush(
            230,
            1.0,
            PaintThicknessMode::Overwrite,
            BrushApplication::LightnessMap,
        );
        let a = run_stroke(&mut ov_full, &pts).get(95, 60);
        let b = run_stroke(&mut ov_thin, &pts).get(95, 60);
        let c = run_stroke(&mut ow_full, &pts).get(95, 60);
        assert!(
            (a.r - b.r).abs() + (a.g - b.g).abs() > 1e-3,
            "Overlay pt 0.25 differs from 1.0"
        );
        assert!(
            (a.r - c.r).abs() + (a.g - c.g).abs() > 1e-4 || (b.r - c.r).abs() > 1e-4,
            "mode changes output"
        );
    }

    #[test]
    fn alpha_mask_never_allocates_heightmap_buffer() {
        let mut brush = make_lightness_brush(
            128,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::AlphaMask,
        );
        assert_eq!(brush.heightmap_buffer_len(), 0);
        run_stroke(&mut brush, &[(40.0, 50.0), (80.0, 50.0), (120.0, 50.0)]);
        assert_eq!(
            brush.heightmap_buffer_len(),
            0,
            "AlphaMask never allocates heightmap"
        );

        let mut lbrush = make_lightness_brush(
            220,
            1.0,
            PaintThicknessMode::Overlay,
            BrushApplication::LightnessMap,
        );
        run_stroke(&mut lbrush, &[(40.0, 50.0), (80.0, 50.0)]);
        assert!(
            lbrush.heightmap_buffer_len() > 0,
            "Lightness allocates lazy heightmap"
        );
        lbrush.reset_stroke();
        assert_eq!(
            lbrush.heightmap_buffer_len(),
            0,
            "reset_stroke clears lazy buffers"
        );
    }

    #[test]
    fn lightness_clipped_edge_dabs_do_not_panic_and_modify_canvas() {
        for start in [
            (3.0, 4.0),
            (-10.0, -5.0),
            (195.0, 2.0),
            (192.0, 115.0),
            (205.0, 125.0),
        ] {
            let mut brush = make_lightness_brush(
                240,
                0.6,
                PaintThicknessMode::Overlay,
                BrushApplication::LightnessMap,
            );
            let img = run_stroke(
                &mut brush,
                &[
                    start,
                    (start.0 + 12.0, start.1 + 3.0),
                    (start.0 + 24.0, start.1 + 5.0),
                ],
            );
            assert!(img.data.iter().any(|p| (p.r - 0.4).abs() > 1e-4
                || (p.g - 0.5).abs() > 1e-4
                || (p.b - 0.6).abs() > 1e-4));
        }
    }
}

#[cfg(test)]
mod sparse_lightness_tests {
    use super::super::super::ColorSmudgeBrush;
    use super::*;
    use crate::tip::{BrushApplication, GrayTile, RgbaTile, SampledTip, TipKind};
    use crate::Image;
    use crate::Stabilization;
    use std::sync::Arc;

    fn sparse_test_brush(
        size: f32,
        mode: SmudgeMode,
        color_rate: f32,
        smudge_rate: f32,
        smudge_radius: f32,
    ) -> ColorSmudgeBrush {
        let mut bytes = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..16u32 {
                // Soft radial gray with slight variation around 0.5.
                let dx = x as f32 - 7.5;
                let dy = y as f32 - 7.5;
                let d = (dx * dx + dy * dy).sqrt() / 8.0;
                let g = ((0.45 + 0.25 * (1.0 - d)) * 255.0).clamp(0.0, 255.0) as u8;
                bytes.extend_from_slice(&[g, g, g, 255]);
            }
        }
        let rgba = RgbaTile {
            width: 16,
            height: 16,
            data: Arc::from(bytes),
        };
        let sampled = SampledTip {
            bitmap: GrayTile::from_fn(16, 16, |_, _| 1.0),
            color_bitmap: Some(rgba),
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            auto_midpoint: false,
            midpoint: 127,
            ..SampledTip::default()
        };
        let base = crate::paintops::PixelBrushParams {
            size,
            spacing: 0.2,
            opacity: 1.0,
            color: Rgba::rgb(0.85, 0.25, 0.15),
            brush_type: BrushType::Predefined,
            sampled,
            stabilization: Stabilization::off(),
            ..crate::paintops::PixelBrushParams::default()
        };
        let params = ColorSmudgeParams {
            krita_engine: true,
            use_new_engine: true,
            mode,
            smear_alpha: true,
            smudge_rate,
            color_rate,
            smudge_radius,
            opacity: 1.0,
            ..ColorSmudgeParams::default()
        };
        ColorSmudgeBrush::new(params).with_base(Box::new(base))
    }

    #[test]
    fn sparse_heightmap_uses_few_tiles_on_huge_canvas_and_frees_on_reset() {
        let mut brush = sparse_test_brush(60.0, SmudgeMode::Smearing, 0.8, 0.5, 0.4);
        let mut img = Image::new(2048, 2048, Rgba::rgb(0.5, 0.5, 0.5));
        brush.dab(&mut img, 64.0, 64.0, 1.0);
        brush.dab(&mut img, 65.0, 64.0, 1.0);
        let alloc = brush.heightmap_buffer_len();
        assert!(alloc > 0, "Lightness allocated some sparse tiles");
        assert!(
            alloc <= 4 * 128 * 128,
            "60px dab on 2048x2048 must touch at most ~4 tiles, got {alloc} px allocated"
        );
        assert!(alloc < 2048 * 2048 / 32, "not full canvas");
        crate::paintops::PaintOp::reset_stroke(&mut brush);
        assert_eq!(
            brush.heightmap_buffer_len(),
            0,
            "reset_stroke drops all tile boxes"
        );
    }

    #[test]
    fn dulling_lightness_on_sparse_surface_populates_blow_rect_and_paints() {
        let mut brush = sparse_test_brush(80.0, SmudgeMode::Dulling, 0.3, 0.7, 1.0);
        let mut img = Image::new(300, 300, Rgba::rgb(0.2, 0.4, 0.9));
        // Pre-existing paint patch inside source blow area.
        for y in 100..200 {
            for x in 100..200 {
                img.data[y * 300 + x] = Rgba::rgb(0.9, 0.8, 0.1);
            }
        }
        let before = img.data.clone();
        brush.dab(&mut img, 150.0, 150.0, 1.0);
        brush.dab(&mut img, 165.0, 152.0, 1.0);
        brush.dab(&mut img, 180.0, 154.0, 1.0);
        let changed = img
            .data
            .iter()
            .zip(&before)
            .filter(|(a, b)| {
                (a.r.to_bits(), a.g.to_bits(), a.b.to_bits(), a.a.to_bits())
                    != (b.r.to_bits(), b.g.to_bits(), b.b.to_bits(), b.a.to_bits())
            })
            .count();
        assert!(
            changed > 0,
            "Dulling Lightness changed pixels on sparse surface"
        );
        assert!(brush.heightmap_buffer_len() > 0);
        assert!(
            brush.heightmap_buffer_len() <= 4 * 128 * 128,
            "sparse heightmap (<= 4 tiles), not dense canvas"
        );
    }

    #[test]
    fn untouched_bbox_corners_with_zero_heightmap_and_eff_stay_bit_exact() {
        let mut brush = sparse_test_brush(60.0, SmudgeMode::Smearing, 0.8, 0.5, 0.4);
        let sentinel = Rgba {
            r: 0.312_5,
            g: 0.723_4,
            b: 0.441_1,
            a: 0.638_8,
        };
        let mut img = Image::new(200, 200, sentinel);
        let before = img.data.clone();
        brush.dab(&mut img, 80.0, 80.0, 1.0);
        brush.dab(&mut img, 100.0, 80.0, 1.0);
        // With Overlay pt=1 and mask coverage m, every pixel with hp.a == 0 AND
        // outside active tip must have been skipped and kept bit-identical.
        let mut checked_zero = 0usize;
        for y in 0..200 {
            for x in 0..200 {
                let hp_a = brush.state.heightmap_buf.get(x, y).a;
                if hp_a <= f32::EPSILON {
                    checked_zero += 1;
                    let got = img.data[y * 200 + x];
                    let want = before[y * 200 + x];
                    // A pixel can be modified by color_only blit only where eff > 0;
                    // untouched corners (far outside tip circle) must match exactly.
                    if !(30..=170).contains(&x) || !(30..=130).contains(&y) {
                        assert_eq!(
                            (
                                got.r.to_bits(),
                                got.g.to_bits(),
                                got.b.to_bits(),
                                got.a.to_bits()
                            ),
                            (
                                want.r.to_bits(),
                                want.g.to_bits(),
                                want.b.to_bits(),
                                want.a.to_bits()
                            ),
                            "untouched corner ({x},{y}) changed"
                        );
                    }
                }
            }
        }
        assert!(checked_zero > 0);
    }
}

#[cfg(test)]
mod lightness_gih_selection_tests {
    use super::lightness_krita_gih_frame;
    use crate::sensors::{SensorInput, StrokeMetrics};
    use crate::tip::{GihHose, GihMode, GrayTile, SampledTip};
    use crate::PenSample;

    fn sensor_input(pressure: f32, angle: f64) -> SensorInput {
        let mut m = StrokeMetrics::new(0);
        let s = PenSample {
            pos: (10.0, 10.0),
            pressure,
            ..PenSample::mouse(10.0, 10.0)
        };
        let mut inp: SensorInput = m.register_dab(&s);
        inp.drawing_angle = angle;
        inp
    }

    #[test]
    fn angular_and_pressure_cells_match_krita_select_pre_without_extra_rng() {
        // memileo 01 hose: rank0:18 angular, rank1:5 random, rank2:3 pressure.
        let sampled = SampledTip {
            frames: std::sync::Arc::from(vec![GrayTile::dot(); 269]),
            hose: Some(GihHose {
                modes: [GihMode::Angular, GihMode::Random, GihMode::Pressure],
                ranks: [18, 5, 3],
                dim: 3,
                counter: 0,
            }),
            ..SampledTip::default()
        };
        assert!(sampled.has_multiple_frames());

        // Pre-chosen cells (c0=0, c1=3 random draw, c2=0) -> flat = 0*15 + 3*3 + 0 = 9.
        let chosen = 9;
        let inp = sensor_input(1.0, 0.0);
        let got = lightness_krita_gih_frame(&sampled, chosen, &inp);
        // Krita selectPre: Angular angle = 0 + M_PI_2 + M_PI_4 = 3*PI/4 -> 3/8*18 = 6.75 -> 6;
        // Pressure p=1.0 rank=3 -> int(1.0*(3-1)+0.5) = 2; Random cell c1=3 preserved:
        // flat = 6*(5*3) + 3*3 + 2 = 90 + 9 + 2 = 101.
        assert_eq!(got, 101);

        // Non-horizontal direction exercises drawingAngle offset: angle = -3*PI/4 -> +3*PI/4 = 0 -> cell 0.
        let inp_neg = sensor_input(0.2, -std::f64::consts::PI * 0.75);
        // Chosen with c0=8, c1=2, c2=1 -> flat = 8*15 + 2*3 + 1 = 127.
        let chosen2 = 8 * 15 + 2 * 3 + 1;
        // Expected: Angular angle = 0 -> c0=0; Random c1=2 preserved; Pressure p=0.2 rank=3 -> int(0.4+0.5)=0.
        let want2 = 2 * 3;
        assert_eq!(
            lightness_krita_gih_frame(&sampled, chosen2, &inp_neg),
            want2
        );
    }

    #[test]
    fn non_hose_tip_keeps_chosen_frame() {
        let sampled = SampledTip {
            frames: std::sync::Arc::from(vec![GrayTile::dot(); 3]),
            hose: None,
            ..SampledTip::default()
        };
        let inp = sensor_input(0.5, 0.0);
        assert_eq!(lightness_krita_gih_frame(&sampled, 2, &inp), 2);
    }
}
