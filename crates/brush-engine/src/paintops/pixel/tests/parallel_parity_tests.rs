use crate::mask::{AutoBrushMask, PARALLEL_PIXEL_THRESHOLD};
use crate::paintops::pixel::dab::{
    paint_buildup_fast, paint_generic_loop, DabBounds, DabContext, MaskCtx, SegColorBlend, TexCtx,
    TipColorCtx,
};
use crate::paintops::pixel::dynamics::dynamics;
use crate::paintops::pixel::masked::MaskingBuffer;
use crate::paintops::pixel::params::{apply_precision, PixelBrushParams, SourceMode};
use crate::sensors::StrokeMetrics;
use crate::surface::{Image, Rgba, Surface};
use crate::tip::{BrushType, GrayTile};
use crate::PenSample;

struct SerialSurface(Image);

impl Surface for SerialSurface {
    fn width(&self) -> usize {
        self.0.width
    }
    fn height(&self) -> usize {
        self.0.height
    }
    fn get(&self, x: usize, y: usize) -> Rgba {
        self.0.data[y * self.0.width + x]
    }
    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        self.0.data[y * self.0.width + x] = c;
    }
    fn row(&self, y: usize) -> Option<&[Rgba]> {
        Some(&self.0.data[y * self.0.width..(y + 1) * self.0.width])
    }
    fn row_mut(&mut self, y: usize) -> Option<&mut [Rgba]> {
        Some(&mut self.0.data[y * self.0.width..(y + 1) * self.0.width])
    }
    // `rows` and `rows_mut` intentionally default to `None`.
}

fn clone_img(src: &Image) -> Image {
    let mut c = Image::new(src.width, src.height, Rgba::TRANSPARENT);
    c.data.copy_from_slice(&src.data);
    c
}

fn noisy_base() -> Image {
    let mut img = Image::new(512, 512, Rgba::TRANSPARENT);
    for y in 0..512 {
        for x in 0..512 {
            let v = ((x * 31 + y * 17 + (x ^ y)) % 255) as f32 / 255.0;
            img.data[y * 512 + x] = Rgba {
                r: v,
                g: 1.0 - v * 0.7,
                b: (v * 0.3 + 0.4),
                a: 1.0,
            };
        }
    }
    img
}

fn bounds_for(
    cx: f32,
    cy: f32,
    radius: f32,
    params: &PixelBrushParams,
    dyn_: &crate::paintops::pixel::dynamics::DabDynamics,
    mw: i32,
    mh: i32,
) -> DabBounds {
    let (hx, hy, _, _) = crate::mask::dab_grid_bounds(radius, &dyn_.geometry, params.tip.spikes);
    let pt_x = cx - hx;
    let pt_y = cy - hy;
    let left_f = pt_x.floor();
    let top_f = pt_y.floor();
    let raw_sub = [pt_x - left_f, pt_y - top_f];
    let sub = apply_precision(raw_sub, dyn_.precision);
    let left = (left_f + sub[0].floor()) as i32;
    let top = (top_f + sub[1].floor()) as i32;
    let subpixel = [sub[0].fract(), sub[1].fract()];
    let mx0 = (0 - left).max(0);
    let my0 = (0 - top).max(0);
    let mx1 = ((512 - left).min(mw)).max(mx0);
    let my1 = ((512 - top).min(mh)).max(my0);
    DabBounds {
        radius,
        subpixel,
        left,
        top,
        mx0,
        my0,
        mx1,
        my1,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_ctx<'a>(
    params: &'a PixelBrushParams,
    dyn_: &'a crate::paintops::pixel::dynamics::DabDynamics,
    mask: &'a AutoBrushMask,
    b: DabBounds,
    masked_buf: Option<&'a MaskingBuffer>,
    plain_cov: bool,
) -> DabContext<'a> {
    let tex_active = params.texture.enabled && params.texture.strength > 0.0;
    let per_pixel_source = matches!(
        dyn_.source_mode,
        SourceMode::TotalRandom | SourceMode::Pattern | SourceMode::LockedPattern
    );
    DabContext {
        params,
        dyn_,
        mask,
        bounds: b,
        opacity: params.opacity * dyn_.opacity,
        flow: dyn_.flow.clamp(0.0, 1.0),
        average_opacity: 0.8,
        wash_mode: false,
        erase: false,
        dither: false,
        per_pixel_source,
        src: Rgba::rgb(0.25, 0.6, 0.85),
        seg: SegColorBlend {
            enabled: false,
            color_prev: Rgba::rgb(0.25, 0.6, 0.85),
            h_prev: 0.0,
            h_cur: 0.0,
            seg_start: (0.0, 0.0),
            seg_dir: (1.0, 0.0),
            seg_len: 100.0,
        },
        mask_ctx: MaskCtx {
            masked: &params.masked_brush,
            mask_buffer: masked_buf,
            masked_in_coverage: masked_buf.is_some() && params.masked_brush.is_active(),
            mask_opacity: 1.0,
            wash_krita_mask: false,
            plain_cov: plain_cov
                && !tex_active
                && !(masked_buf.is_some() && params.masked_brush.is_active()),
        },
        tex: TexCtx {
            texture: &params.texture,
            active: tex_active,
            strength: params.texture.strength,
            bitmap_row: tex_active && params.texture.bitmap.as_ref().is_some_and(|t| t.is_valid()),
            lightness: false,
            gradient: false,
            offset: (0.0, 0.0),
        },
        tip_color: TipColorCtx {
            color_tile: None,
            color_image: false,
            gradient_map: false,
            colored: false,
            lightness_strength: 1.0,
        },
    }
}

fn assert_bits_eq(par: &Image, ser: &SerialSurface, label: &str) {
    for (i, (a, b)) in par.data.iter().zip(ser.0.data.iter()).enumerate() {
        assert!(
            a.r.to_bits() == b.r.to_bits()
                && a.g.to_bits() == b.g.to_bits()
                && a.b.to_bits() == b.b.to_bits()
                && a.a.to_bits() == b.a.to_bits(),
            "{label} pixel {i} differs: {a:?} vs {b:?}"
        );
    }
}

fn build_mask(
    params: &PixelBrushParams,
    dyn_: &crate::paintops::pixel::dynamics::DabDynamics,
    radius: f32,
    sub: [f32; 2],
) -> AutoBrushMask {
    AutoBrushMask::with_tip_into(
        &mut Vec::new(),
        radius,
        &dyn_.geometry,
        &params.tip,
        dyn_.tip_seed,
        sub,
    )
}

#[test]
fn buildup_fast_parallel_matches_serial_bit_exact_texture_masked_and_clipped() {
    let positions = [
        (0.0f32, 0.0f32),
        (-12.0, 30.0),
        (512.0, 300.0),
        (300.0, 512.0),
        (256.0, 256.0),
    ];
    for variant in 0..3 {
        let mut p = PixelBrushParams {
            size: 240.0,
            opacity: 0.9,
            brush_type: BrushType::Auto,
            ..PixelBrushParams::default()
        };
        let mut mask_buf_store: Option<MaskingBuffer> = None;
        if variant == 1 || variant == 2 {
            p.texture.enabled = true;
            p.texture.bitmap = Some(GrayTile::from_fn(128, 128, |x, y| {
                ((x * 13 + y * 7) % 255) as f32 / 255.0
            }));
            p.texture.strength = 0.75;
            p.sharpness_option.is_checked = true;
            p.sharpness_option.strength = 0.5;
        }
        if variant == 2 {
            p.masked_brush.enabled = true;
            let mut mb = MaskingBuffer::default();
            for y in 0..512i32 {
                for x in (0..512i32).step_by(3) {
                    mb.accumulate(x, y, 0.6);
                }
            }
            mask_buf_store = Some(mb);
        }
        let mut m = StrokeMetrics::new(11);
        let inp = m.register_dab(&PenSample::mouse(256.0, 256.0));
        let dyn_ = dynamics(&p, &inp, &mut m);
        let radius = (p.size * dyn_.size * 0.5).max(0.5);
        let mask = build_mask(&p, &dyn_, radius, [0.0, 0.0]);
        let masked_ref = mask_buf_store.as_ref().filter(|_| variant == 2);

        for noisy in [false, true] {
            let base = if noisy {
                noisy_base()
            } else {
                Image::new(512, 512, Rgba::rgb(0.5, 0.5, 0.5))
            };
            let mut par = clone_img(&base);
            let mut ser = SerialSurface(clone_img(&base));
            let mut checked_par = false;
            for &(cx, cy) in &positions {
                let b = bounds_for(
                    cx,
                    cy,
                    radius,
                    &p,
                    &dyn_,
                    mask.width as i32,
                    mask.height as i32,
                );
                let area = ((b.mx1 - b.mx0).max(0) as usize) * ((b.my1 - b.my0).max(0) as usize);
                if area >= PARALLEL_PIXEL_THRESHOLD {
                    checked_par = true;
                }
                let ctx = make_ctx(&p, &dyn_, &mask, b, masked_ref, true);
                paint_buildup_fast(&ctx, &mut par, None, None, None);
                let ctx2 = make_ctx(&p, &dyn_, &mask, b, masked_ref, true);
                paint_buildup_fast(&ctx2, &mut ser, None, None, None);
            }
            assert!(
                checked_par,
                "at least one dab above PARALLEL_PIXEL_THRESHOLD"
            );
            assert_bits_eq(
                &par,
                &ser,
                &format!("buildup variant={variant} noisy={noisy}"),
            );
        }
    }
}

#[test]
fn generic_loop_parallel_matches_serial_bit_exact_pattern_masked_and_clipped() {
    let positions = [
        (0.0f32, 0.0f32),
        (-8.0, 20.0),
        (512.0, 400.0),
        (200.0, 512.0),
        (256.0, 256.0),
    ];
    for variant in 0..3 {
        let mut p = PixelBrushParams {
            size: 240.0,
            opacity: 0.95,
            brush_type: BrushType::Auto,
            ..PixelBrushParams::default()
        };
        let mut mask_buf_store: Option<MaskingBuffer> = None;
        if variant == 0 || variant == 2 {
            p.color_dynamics.source_mode = SourceMode::Pattern;
        }
        if variant == 1 || variant == 2 {
            p.texture.enabled = true;
            p.texture.bitmap = Some(GrayTile::from_fn(128, 128, |x, y| {
                ((x * 17 + y * 5) % 255) as f32 / 255.0
            }));
            p.texture.strength = 0.8;
        }
        if variant == 2 {
            p.masked_brush.enabled = true;
            let mut mb = MaskingBuffer::default();
            for y in (0..512i32).step_by(2) {
                for x in (0..512i32).step_by(2) {
                    mb.accumulate(x, y, 0.5);
                }
            }
            mask_buf_store = Some(mb);
        }
        let mut m = StrokeMetrics::new(19);
        let inp = m.register_dab(&PenSample::mouse(256.0, 256.0));
        let dyn_ = dynamics(&p, &inp, &mut m);
        let radius = (p.size * dyn_.size * 0.5).max(0.5);
        let mask = build_mask(&p, &dyn_, radius, [0.0, 0.0]);
        let masked_ref = mask_buf_store.as_ref();

        for noisy in [false, true] {
            let base = if noisy {
                noisy_base()
            } else {
                Image::new(512, 512, Rgba::rgb(0.6, 0.4, 0.3))
            };
            let mut par = clone_img(&base);
            let mut ser = SerialSurface(clone_img(&base));
            for &(cx, cy) in &positions {
                let b = bounds_for(
                    cx,
                    cy,
                    radius,
                    &p,
                    &dyn_,
                    mask.width as i32,
                    mask.height as i32,
                );
                let ctx = make_ctx(&p, &dyn_, &mask, b, masked_ref, false);
                paint_generic_loop(&ctx, &mut par, None);
                let ctx2 = make_ctx(&p, &dyn_, &mask, b, masked_ref, false);
                paint_generic_loop(&ctx2, &mut ser, None);
            }
            assert_bits_eq(
                &par,
                &ser,
                &format!("generic variant={variant} noisy={noisy}"),
            );
        }
    }
}
