use crate::app::state::CritaApp;
use crate::canvas::CanvasSource;
use craft::ui::canvas::{PixelRect as CraftPixelRect, RasterSource};
use crita_brush_engine::{
    BrushApplication, BrushType, ColorMixMode, ColorSmudgeBrush, ColorSmudgeParams, GrayTile,
    Image, Rgba, RgbaTile, SampledTip, SmudgeMode, SparseImage, TipKind,
};
use crita_engine::{Document, LayerBlendMode, LayerMeta};
use eframe::{egui, wgpu};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

const W: usize = 2480;
const H: usize = 3508;
const TIMED_DABS: usize = 20;

fn median3_of(mut run_once: impl FnMut() -> f64) -> f64 {
    let _ = run_once();
    let mut v = [run_once(), run_once(), run_once()];
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[1]
}

fn make_headless_app() -> CritaApp {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx);
    let mut app = CritaApp::with_decision(&cc, crate::window::decide());

    let mut doc = Document::new(W, H, 300);
    let blend_modes = [
        LayerBlendMode::Normal,
        LayerBlendMode::Multiply,
        LayerBlendMode::Screen,
        LayerBlendMode::Normal,
        LayerBlendMode::Normal,
    ];
    let opacities = [1.0f32, 0.85, 0.75, 0.9, 0.95];
    let fills = [
        Rgba {
            r: 0.96,
            g: 0.95,
            b: 0.92,
            a: 1.0,
        },
        Rgba {
            r: 0.72,
            g: 0.22,
            b: 0.18,
            a: 0.85,
        },
        Rgba {
            r: 0.16,
            g: 0.42,
            b: 0.78,
            a: 0.65,
        },
        Rgba {
            r: 0.88,
            g: 0.62,
            b: 0.14,
            a: 0.75,
        },
        Rgba {
            r: 0.55,
            g: 0.35,
            b: 0.62,
            a: 0.8,
        },
    ];
    for i in 1..5 {
        let id = doc.allocate_layer_id();
        let meta = LayerMeta {
            id,
            name: format!("Bench Layer {i}"),
            visible: true,
            opacity: opacities[i],
            blend_mode: blend_modes[i],
            locked: false,
        };
        let mut layer = meta.to_layer(W, H);
        fill_layer_varied(&mut layer.image, fills[i], i);
        doc.layers.push(layer);
    }
    doc.layers[0].opacity = opacities[0];
    doc.layers[0].blend_mode = blend_modes[0];
    fill_layer_varied(&mut doc.layers[0].image, fills[0], 0);
    let top_id = doc.layers[4].id;
    doc.active = top_id;
    app.document = doc;
    app.canvas = Some(Image::new(W, H, Rgba::TRANSPARENT));
    app.history.clear();
    app.recompose_display_full();
    app
}

fn fill_layer_varied(img: &mut SparseImage, base: Rgba, seed: usize) {
    let mut dense = Image::new(img.width(), img.height(), Rgba::TRANSPARENT);
    fill_layer_varied_dense(&mut dense, base, seed);
    *img = SparseImage::from_dense(&dense);
}

fn fill_layer_varied_dense(img: &mut Image, base: Rgba, seed: usize) {
    const PIGMENTS: [[f32; 3]; 8] = [
        [0.96, 0.80, 0.04],
        [0.04, 0.16, 0.86],
        [0.88, 0.08, 0.06],
        [0.05, 0.64, 0.24],
        [0.05, 0.72, 0.80],
        [0.78, 0.10, 0.62],
        [0.97, 0.97, 0.97],
        [0.95, 0.42, 0.05],
    ];
    let w = img.width;
    let h = img.height;
    for y in 0..h {
        for x in 0..w {
            let band = (x / 150 + y / 210 + seed * 3) % PIGMENTS.len();
            let c = PIGMENTS[band];
            let jitter = ((y * 31 + x * 17 + seed * 13) % 17) as f32 / 17.0 * 0.1 - 0.05;
            let alpha = (0.75 + 0.25 * ((x / 97 + y / 89) % 2) as f32)
                * (0.85 + 0.03 * seed as f32).min(1.0);
            img.data[y * w + x] = Rgba {
                r: (c[0] + jitter).clamp(0.0, 1.0),
                g: (c[1] - jitter).clamp(0.0, 1.0),
                b: (c[2] + jitter * 0.5).clamp(0.0, 1.0),
                a: if seed == 0 { base.a } else { alpha.min(1.0) },
            };
        }
    }
}

fn bench_sampled(app_kind: BrushApplication, gray_rgb: bool) -> SampledTip {
    let (tw, th) = (128u32, 128u32);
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
            let t = x as f32 / (tw - 1) as f32;
            let r = (0.15 + 0.8 * t) * 255.0;
            let g = (0.25 + 0.45 * (1.0 - t)) * 255.0;
            let b = (0.85 - 0.65 * t) * 255.0;
            let a = alpha_at(x, y) * 255.0;
            if gray_rgb {
                let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) as u8;
                rgba.extend_from_slice(&[lum, lum, lum, a as u8]);
            } else {
                rgba.extend_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
            }
        }
    }
    SampledTip {
        bitmap,
        color_bitmap: Some(RgbaTile {
            width: tw,
            height: th,
            data: Arc::from(rgba),
        }),
        kind: TipKind::Image,
        application: app_kind,
        auto_midpoint: false,
        midpoint: 127,
        ..SampledTip::default()
    }
}

struct EngineCase {
    label: &'static str,
    app_kind: BrushApplication,
    mix: ColorMixMode,
    overlay: bool,
}

fn configure_case(app: &mut CritaApp, case: &EngineCase) {
    let mut cs = ColorSmudgeParams {
        krita_engine: true,
        use_new_engine: true,
        mode: SmudgeMode::Smearing,
        smear_alpha: true,
        smudge_rate: 0.7,
        color_rate: 0.6,
        smudge_radius: 1.0,
        opacity: 1.0,
        color_mix_mode: case.mix,
        overlay_mode: case.overlay,
        color: Rgba::rgb(0.95, 0.42, 0.05),
        ..ColorSmudgeParams::default()
    };
    let mut brush = app.tools.brush.clone();
    brush.size = 240.0;
    brush.opacity = 1.0;
    brush.spacing = 0.25;
    brush.size_option.is_checked = false;
    brush.color_mix_mode = case.mix;
    brush.color = cs.color;
    brush.brush_type = BrushType::Predefined;
    brush.sampled = bench_sampled(
        case.app_kind,
        case.app_kind == BrushApplication::LightnessMap,
    );
    brush.sampled.application = case.app_kind;
    cs.size = brush.size;
    cs.opacity = brush.opacity;
    cs.spacing = brush.spacing;
    app.tools.engine_id = "colorsmudge".to_owned();
    app.tools.set_brush(brush);
    app.tools.colorsmudge = Some(cs);
    app.tools.transparent_erase = false;
    app.tool = crate::app::state::Tool::Brush;
}

struct TimedOverlayProvider {
    inner: Arc<dyn crita_brush_engine::OverlayProjectionProvider>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    sum_ns: Arc<std::sync::atomic::AtomicU64>,
}

impl crita_brush_engine::OverlayProjectionProvider for TimedOverlayProvider {
    fn width(&self) -> usize {
        self.inner.width()
    }
    fn height(&self) -> usize {
        self.inner.height()
    }
    fn render_rect(&self, x0: usize, y0: usize, x1: usize, y1: usize, dst: &mut [Rgba]) {
        use std::sync::atomic::Ordering;
        self.calls.fetch_add(1, Ordering::SeqCst);
        let t0 = Instant::now();
        self.inner.render_rect(x0, y0, x1, y1, dst);
        self.sum_ns
            .fetch_add(t0.elapsed().as_nanos() as u64, Ordering::SeqCst);
    }
}

fn build_timed_overlay_brush(
    app: &CritaApp,
    inner: Arc<dyn crita_brush_engine::OverlayProjectionProvider>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    sum_ns: Arc<std::sync::atomic::AtomicU64>,
) -> ColorSmudgeBrush {
    let phys = app.tools.physical_brush_params(1.0);
    let cs = app.tools.colorsmudge.unwrap_or_default();
    ColorSmudgeBrush::new(cs)
        .with_base(Box::new(phys))
        .with_overlay_provider(Arc::new(TimedOverlayProvider {
            inner,
            calls,
            sum_ns,
        }))
}

fn build_case_brush(app: &mut CritaApp) -> ColorSmudgeBrush {
    let phys = app.tools.physical_brush_params(1.0);
    let cs = app.tools.colorsmudge.unwrap_or_default();
    let mut b = ColorSmudgeBrush::new(cs).with_base(Box::new(phys));
    if cs.overlay_mode {
        if let Some(prov) = app.overlay_projection_provider_for(&app.tools) {
            b = b.with_overlay_provider(prov);
        }
    }
    b
}

struct TimedStroke {
    engine_ms: f64,
    writeback_ms: f64,
    changed: usize,
    bbox: String,
}

fn run_timed_stroke(app: &mut CritaApp, baseline_active: &SparseImage) -> TimedStroke {
    app.document.active_layer_mut().image = baseline_active.clone_cow();
    app.recompose_display_rect(crita_engine::Rect {
        min: [470, 770],
        max: [2820, 3120],
    });
    let mut brush = build_case_brush(app);
    let x0 = 600.0;
    let y0 = 900.0;
    let dx = 110.0;
    let dy = 110.0;
    // Native dense staging buffer, same materialize -> paint -> write_region
    // staging pattern used by `CritaApp::begin_stroke`/`continue_stroke`.
    let mut layer_img = app.document.active_layer().image.to_dense();
    brush.dab(&mut layer_img, x0 - dx, y0 - dy, 1.0);
    let t0 = Instant::now();
    for i in 0..TIMED_DABS {
        let x = x0 + i as f32 * dx;
        let y = y0 + i as f32 * dy;
        brush.dab(&mut layer_img, x, y, 1.0);
    }
    let engine_ms = t0.elapsed().as_secs_f64() * 1000.0;
    black_box(&layer_img.data[0]);
    let t_wb = Instant::now();
    app.document.active_layer_mut().image.write_region(
        0,
        0,
        W as i32 - 1,
        H as i32 - 1,
        &layer_img,
    );
    let writeback_ms = t_wb.elapsed().as_secs_f64() * 1000.0;

    let baseline_dense = baseline_active.to_dense();
    let mut changed = 0usize;
    let (mut x0b, mut y0b, mut x1b, mut y1b) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for y in 700..3250 {
        for x in 400..2900 {
            let i = y * W + x;
            let a = layer_img.data[i];
            let b = baseline_dense.data[i];
            if (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs() > 1e-4 {
                changed += 1;
                x0b = x0b.min(x);
                y0b = y0b.min(y);
                x1b = x1b.max(x);
                y1b = y1b.max(y);
            }
        }
    }
    let bbox = if changed > 0 {
        format!("{}x{}", x1b - x0b + 1, y1b - y0b + 1)
    } else {
        "0x0".to_owned()
    };
    TimedStroke {
        engine_ms,
        writeback_ms,
        changed,
        bbox,
    }
}

fn block_on_fut<F: std::future::Future>(fut: F) -> F::Output {
    struct ThreadWake(std::thread::Thread);
    impl std::task::Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(ThreadWake(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

fn init_bench_gpu() -> Option<(eframe::wgpu::Device, eframe::wgpu::Queue)> {
    use eframe::wgpu;
    let instance = wgpu::Instance::default();
    let adapter = match block_on_fut(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    })) {
        Ok(a) => a,
        Err(_) => return None,
    };
    let desc = wgpu::DeviceDescriptor {
        label: Some("crita-a4-bench-wgpu"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    };
    block_on_fut(adapter.request_device(&desc)).ok()
}

#[test]
#[ignore]
fn a4_pipeline_bench() {
    let mut app = make_headless_app();
    let baseline_active = app.document.active_layer().image.clone_cow();

    println!(
        "=== A4 2480x3508 @300dpi headless pipeline bench (5 layers, warm-up + median of 3) ==="
    );
    println!(
            "Buffer: RGBA f32, {:.1} MiB per layer buffer | blend stack bottom->top: Normal(1.0) Multiply(0.85) Screen(0.75) Normal(0.9) Normal(0.95 active)",
            (W * H * 16) as f64 / (1024.0 * 1024.0)
        );

    let cases = [
        EngineCase {
            label: "CS Mask Smearing Spectral",
            app_kind: BrushApplication::AlphaMask,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        EngineCase {
            label: "CS Mask Smearing Pbm",
            app_kind: BrushApplication::AlphaMask,
            mix: ColorMixMode::Pbm,
            overlay: false,
        },
        EngineCase {
            label: "CS LightnessMap Spectral (Smearing)",
            app_kind: BrushApplication::LightnessMap,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        EngineCase {
            label: "CS Stamp ColorImage Spectral (Smearing)",
            app_kind: BrushApplication::ColorImage,
            mix: ColorMixMode::Spectral,
            overlay: false,
        },
        EngineCase {
            label: "CS Mask Smearing Spectral + OverlayMode ON",
            app_kind: BrushApplication::AlphaMask,
            mix: ColorMixMode::Spectral,
            overlay: true,
        },
    ];

    let fresh_doc = Document::new(W, H, 300);
    let dense_5_bytes = (5 * W * H * 16) as f64 / (1024.0 * 1024.0);
    let mut partial_a4 = SparseImage::new(W, H);
    for ty in (0..H.div_ceil(128)).step_by(3) {
        for tx in (0..W.div_ceil(128)).step_by(3) {
            partial_a4.set_pixel(tx * 128, ty * 128, Rgba::WHITE);
        }
    }
    println!(
            "Sparse RAM: fresh 1-layer A4 doc = {:.2} MiB (allocated {} B) vs 1 dense A4 layer = {:.2} MiB; ~12.5%-tile A4 layer = {:.2} MiB; dense 5-layer stack = {:.2} MiB vs fully-painted bench 5-layer sparse resident = {:.2} MiB (560 full 128x128 boxes/layer incl. edges)",
            fresh_doc.pixel_bytes() as f64 / (1024.0 * 1024.0),
            fresh_doc.pixel_bytes(),
            (W * H * 16) as f64 / (1024.0 * 1024.0),
            partial_a4.allocated_bytes() as f64 / (1024.0 * 1024.0),
            dense_5_bytes,
            app.document.pixel_bytes() as f64 / (1024.0 * 1024.0)
        );

    println!("\n--- 1. engine (one diagonal stroke of {TIMED_DABS} painting dabs, 240px dab, +1 anchor, on active layer, native dense scratch + SparseImage write-back) ---");
    let mut engine_dab_ms: Vec<f64> = Vec::new();
    let mut writeback_ms_all: Vec<f64> = Vec::new();
    for case in &cases {
        configure_case(&mut app, case);
        let _ = run_timed_stroke(&mut app, &baseline_active);
        let mut runs = [0.0f64; 3];
        let mut wb_runs = [0.0f64; 3];
        let mut last_changed = 0usize;
        let mut last_bbox = String::new();
        for r in &mut runs {
            let res = run_timed_stroke(&mut app, &baseline_active);
            *r = res.engine_ms;
            last_changed = res.changed;
            last_bbox = res.bbox;
        }
        for r in &mut wb_runs {
            let res = run_timed_stroke(&mut app, &baseline_active);
            *r = res.writeback_ms;
        }
        runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        wb_runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let total_ms = runs[1];
        let dab_ms = total_ms / TIMED_DABS as f64;
        let wb_ms = wb_runs[1];
        engine_dab_ms.push(dab_ms);
        writeback_ms_all.push(wb_ms);
        if case.overlay {
            let provider_ms = median3_of(|| {
                let t0 = Instant::now();
                let prov = app.overlay_projection_provider_for(&app.tools);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                black_box(prov.is_some());
                ms
            });
            println!(
                    "  {:<44} stroke_total_ms={:7.2}  ms/dab={:6.2}  changed_px={:7}  bbox={}  | provider={:6.4} ms (CoW lazy) | full-A4 write_region={wb_ms:.3} ms",
                    case.label, total_ms, dab_ms, last_changed, last_bbox, provider_ms
                );
        } else {
            println!(
                    "  {:<44} stroke_total_ms={:7.2}  ms/dab={:6.2}  changed_px={:7}  bbox={}  | full-A4 write_region={wb_ms:.3} ms",
                    case.label, total_ms, dab_ms, last_changed, last_bbox
                );
        }
    }

    // Restore canvas mirror to clean multi-layer composite for comp/read benches.
    app.recompose_display_full();

    println!("\n--- 2. comp (recompose_display_rect / recompose_display_full over 5 layers) ---");
    println!("  note: crita-render parallel threshold = 16,384 px (max 8 threads) -> 300x300, 800x400 and full A4 all run parallel bands when parallel feature is on.");
    let comp_300 = median3_of(|| {
        let t0 = Instant::now();
        app.recompose_display_rect(crita_engine::Rect {
            min: [1000, 1500],
            max: [1299, 1799],
        });
        t0.elapsed().as_secs_f64() * 1000.0
    });
    let comp_800x400 = median3_of(|| {
        let t0 = Instant::now();
        app.recompose_display_rect(crita_engine::Rect {
            min: [900, 1400],
            max: [1699, 1799],
        });
        t0.elapsed().as_secs_f64() * 1000.0
    });
    let comp_full = median3_of(|| {
        let t0 = Instant::now();
        app.recompose_display_full();
        t0.elapsed().as_secs_f64() * 1000.0
    });
    println!(
        "  comp dirty 300x300  (single dab)              ms={:7.3}",
        comp_300
    );
    println!(
        "  comp dirty 800x400  (fast stroke)              ms={:7.3}",
        comp_800x400
    );
    println!(
        "  comp full A4 2480x3508 (recompose_display_full) ms={:7.3}",
        comp_full
    );

    println!(
        "\n--- 3. read (CanvasSource::new + RasterSource::read into reusable egui::ColorImage) ---"
    );
    let mut out = egui::ColorImage::default();
    let read_300_f1 = median3_of(|| {
        let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 1);
        let t0 = Instant::now();
        src.read(CraftPixelRect::new(1000, 1500, 1300, 1800), 1, &mut out);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(out.size);
        ms
    });
    println!(
        "  read dirty 300x300 factor=1 prefilter=1   ms={:7.3}  out={}x{}",
        read_300_f1, out.size[0], out.size[1]
    );

    let read_300_f2 = median3_of(|| {
        let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 2);
        let t0 = Instant::now();
        src.read(CraftPixelRect::new(1000, 1500, 1300, 1800), 2, &mut out);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(out.size);
        ms
    });
    println!(
        "  read dirty 300x300 factor=2 prefilter=2   ms={:7.3}  out={}x{}",
        read_300_f2, out.size[0], out.size[1]
    );

    let read_800_f4 = median3_of(|| {
        let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 4);
        let t0 = Instant::now();
        src.read(CraftPixelRect::new(900, 1400, 1700, 1800), 4, &mut out);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(out.size);
        ms
    });
    println!(
        "  read dirty 800x400 factor=4 prefilter=4   ms={:7.3}  out={}x{}",
        read_800_f4, out.size[0], out.size[1]
    );

    let read_300_f4 = median3_of(|| {
        let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 4);
        let t0 = Instant::now();
        src.read(CraftPixelRect::new(1000, 1500, 1300, 1800), 4, &mut out);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(out.size);
        ms
    });
    println!("  read dirty 300x300 factor=4 prefilter=4   ms={:7.3}  out={}x{} (extra row for dab budget)", read_300_f4, out.size[0], out.size[1]);

    let read_full_f4 = median3_of(|| {
        let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 4);
        let t0 = Instant::now();
        src.read(CraftPixelRect::new(0, 0, W as i32, H as i32), 4, &mut out);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(out.size);
        ms
    });
    println!(
        "  read full A4 2480x3508 factor=4 prefilter=4 ms={:7.3}  out={}x{}",
        read_full_f4, out.size[0], out.size[1]
    );

    let read_full_f2 = median3_of(|| {
        let src = CanvasSource::new(app.canvas_ref(), &app.canvas_damage, 2);
        let t0 = Instant::now();
        src.read(CraftPixelRect::new(0, 0, W as i32, H as i32), 2, &mut out);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(out.size);
        ms
    });
    println!(
        "  read full A4 2480x3508 factor=2 prefilter=2 ms={:7.3}  out={}x{}",
        read_full_f2, out.size[0], out.size[1]
    );

    println!("\n--- 4. DuplicateLayer & GPU wgpu sparse upload (SparseImage-backed Document) ---");
    let top_id = app.document.layers[4].id;
    let cow_ms = median3_of(|| {
        let t0 = Instant::now();
        let dup = app
            .document
            .layer(top_id)
            .unwrap()
            .duplicated_with(crita_engine::LayerId(999_999), "dup".into());
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(dup.image.tile_count());
        ms
    });
    let cmd_ms = median3_of(|| {
        let before_n = app.document.layers.len();
        let t0 = Instant::now();
        app.dispatch(crate::app::commands::AppCommand::DuplicateLayer(top_id));
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let dup_id = app.document.active;
        if app.document.layers.len() != before_n + 1 {
            panic!("DuplicateLayer did not add a layer");
        }
        app.document.layers.retain(|l| l.id != dup_id);
        app.document.active = top_id;
        ms
    });
    println!("  DuplicateLayer CoW (duplicated_with only, 0 memcpy) ms = {cow_ms:.4}");
    println!("  DuplicateLayer AppCommand (incl. full display recompose)  ms = {cmd_ms:.3}");

    // BandScratch staging RAM vs full-canvas dense staging (ADR-0029 Phase 2.5).
    {
        use crita_brush_engine::BandScratch;
        let dense_layer_mib =
            (W * H * std::mem::size_of::<crita_brush_engine::Rgba>()) as f64 / (1024.0 * 1024.0);
        let lidx_idx = 4usize;
        let mut band = BandScratch::new(W, H);
        let r = (120.0f32).ceil() as i32 + 5;
        band.prepare(&mut app.document.layers[lidx_idx].image, 1000 - r, 1000 + r);
        let dab_band_mib = band.allocated_bytes() as f64 / (1024.0 * 1024.0);
        let mut peak_bytes = band.allocated_bytes();
        let mut y = 100i32;
        while y < H as i32 - 100 {
            band.prepare(&mut app.document.layers[lidx_idx].image, y - r, y + r);
            peak_bytes = peak_bytes.max(band.allocated_bytes());
            y += 32;
        }
        let diag_peak_mib = peak_bytes as f64 / (1024.0 * 1024.0);
        println!(
                "  BandScratch RAM (240px dab band)                = {dab_band_mib:.2} MiB vs dense A4 {dense_layer_mib:.2} MiB"
            );
        println!(
                "  BandScratch RAM (A4 diagonal stroke peak)       = {diag_peak_mib:.2} MiB vs dense A4 {dense_layer_mib:.2} MiB"
            );
    }

    // Full-dirty vs single-128px-tile dirty GPU upload timing on SparseImage layers.
    if let Some((device, queue)) = init_bench_gpu() {
        use crita_render_wgpu::{GpuLayerCompositor, LayerPixels, LayerUpload};
        let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        fn mk_uploads(doc: &Document) -> Vec<LayerUpload<'_>> {
            doc.layers
                .iter()
                .map(|l| LayerUpload {
                    id: l.id.0,
                    image: LayerPixels::Sparse(&l.image),
                })
                .collect()
        }
        let t0 = Instant::now();
        {
            let uploads = mk_uploads(&app.document);
            for l in &app.document.layers {
                comp.mark_layer_dirty(l.id.0, crita_render::PixelRect::of_size(W, H));
            }
            comp.upload_dirty_tiles(&device, &queue, &uploads);
        }
        let first_full_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let full_upload_ms = median3_of(|| {
            let t0 = Instant::now();
            {
                let uploads = mk_uploads(&app.document);
                for l in &app.document.layers {
                    comp.mark_layer_dirty(l.id.0, crita_render::PixelRect::of_size(W, H));
                }
                comp.upload_dirty_tiles(&device, &queue, &uploads);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            ms
        });
        let small_upload_ms = median3_of(|| {
            let t0 = Instant::now();
            {
                let uploads = mk_uploads(&app.document);
                comp.mark_layer_dirty(
                    app.document.layers[4].id.0,
                    crita_render::PixelRect::new(1000, 1000, 1128, 1128),
                );
                comp.upload_dirty_tiles(&device, &queue, &uploads);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            ms
        });
        println!("  wgpu first full sparse upload (5 layers)        ms = {first_full_ms:.3}");
        println!("  wgpu warm full sparse upload (5 layers, incl. queue) ms = {full_upload_ms:.3}");
        println!("  wgpu small dirty rect (128x128) upload         ms = {small_upload_ms:.4} (tiles_uploaded={})", comp.last_upload_stats().tiles_uploaded);
    } else {
        println!("  wgpu upload: adapter/device unavailable in this environment, skipped");
    }

    // Separate OverlayMode cold (new tiles along the diagonal) vs warm
    // (tiles already resident from a warm-up inside the same footprint).
    configure_case(&mut app, &cases[4]);
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    let overlay_provider_ms = median3_of(|| {
        let t0 = Instant::now();
        let prov = app.overlay_projection_provider_for(&app.tools);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(prov.is_some());
        ms
    });
    let mut ov_cold_tiles = 0usize;
    let mut ov_cold_render_cpu_ms = 0.0f64;
    let ov_cold_dab_ms = median3_of(|| {
        let mut layer_img = app.document.active_layer().image.to_dense();
        let inner = app.overlay_projection_provider_for(&app.tools).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let sum_ns = Arc::new(AtomicU64::new(0));
        let mut brush =
            build_timed_overlay_brush(&app, inner, Arc::clone(&calls), Arc::clone(&sum_ns));
        brush.dab(&mut layer_img, 600.0 - 110.0, 900.0 - 110.0, 1.0);
        let t0 = Instant::now();
        for i in 0..TIMED_DABS {
            let x = 600.0 + i as f32 * 110.0;
            let y = 900.0 + i as f32 * 110.0;
            brush.dab(&mut layer_img, x, y, 1.0);
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        ov_cold_tiles = calls.load(Ordering::SeqCst);
        ov_cold_render_cpu_ms = sum_ns.load(Ordering::SeqCst) as f64 / 1e6;
        black_box(&layer_img.data[0]);
        ms / TIMED_DABS as f64
    });

    let mut ov_warm_tiles = usize::MAX;
    let ov_warm_dab_ms = median3_of(|| {
        let mut layer_img = app.document.active_layer().image.to_dense();
        let inner = app.overlay_projection_provider_for(&app.tools).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let sum_ns = Arc::new(AtomicU64::new(0));
        let mut brush =
            build_timed_overlay_brush(&app, inner, Arc::clone(&calls), Arc::clone(&sum_ns));
        let wx = 600.0f32;
        let wy = 900.0f32;
        let last = (TIMED_DABS - 1) as f32 * 2.0;
        // Warm up covering the whole [start..end] footprint (ends + middle).
        for &(px, py) in &[
            (wx, wy),
            (wx + last, wy + last),
            (wx + last * 0.5, wy + last * 0.5),
        ] {
            brush.dab(&mut layer_img, px, py, 1.0);
        }
        calls.store(0, Ordering::SeqCst);
        sum_ns.store(0, Ordering::SeqCst);
        let t0 = Instant::now();
        for i in 0..TIMED_DABS {
            let x = wx + i as f32 * 2.0;
            let y = wy + i as f32 * 2.0;
            brush.dab(&mut layer_img, x, y, 1.0);
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        ov_warm_tiles = calls.load(Ordering::SeqCst);
        assert_eq!(
            ov_warm_tiles, 0,
            "warm OverlayMode run must render zero new tiles"
        );
        black_box(&layer_img.data[0]);
        ms / TIMED_DABS as f64
    });
    let par_note = if cfg!(feature = "parallel") {
        "CPU-sum across rayon threads"
    } else {
        "wall=cpu serial"
    };
    println!(
            "  OverlayMode cold (dx=110,dy=110 new tiles)   : engine={ov_cold_dab_ms:.3} ms/dab, provider={overlay_provider_ms:.4} ms, tiles_rendered={ov_cold_tiles}, render_rect cpu={ov_cold_render_cpu_ms:.2} ms ({par_note})"
        );
    println!(
            "  OverlayMode warm (dx=2,dy=2 resident tiles) : engine={ov_warm_dab_ms:.3} ms/dab, tiles_rendered={ov_warm_tiles}, render_rect cpu=0.00 ms"
        );

    println!("\n=== Frame budget summary (60 fps frame budget = 16.60 ms) ===");
    let b_paint = engine_dab_ms[0] + comp_300 + read_300_f4;
    println!(
            "  Paint 1 dab (engine Mask Spectral {:.3} + comp 300x300 {:.3} + read 300x300 f=4 {:.3}) = {:.3} ms ({:.1}% of 16.6 ms)",
            engine_dab_ms[0], comp_300, read_300_f4, b_paint, b_paint / 16.6 * 100.0
        );
    let b_ov_warm = overlay_provider_ms + ov_warm_dab_ms + comp_300 + read_300_f4;
    println!(
            "  Paint 1 dab w/ OverlayMode (warm resident tiles) = {:.3} ms ({:.1}% of 16.6 ms) [provider {:.4} + engine {:.3} + comp {:.3} + read {:.3}]",
            b_ov_warm, b_ov_warm / 16.6 * 100.0, overlay_provider_ms, ov_warm_dab_ms, comp_300, read_300_f4
        );
    let b_ov_cold = overlay_provider_ms + ov_cold_dab_ms + comp_300 + read_300_f4;
    println!(
            "  Paint 1 dab w/ OverlayMode (cold new tiles) = {:.3} ms ({:.1}% of 16.6 ms) [provider {:.4} + engine {:.3} + comp {:.3} + read {:.3}]",
            b_ov_cold, b_ov_cold / 16.6 * 100.0, overlay_provider_ms, ov_cold_dab_ms, comp_300, read_300_f4
        );
    println!(
        "  OverlayMode lazy materialization wall-clock delta (cold - warm engine) = {:.3} ms/dab",
        ov_cold_dab_ms - ov_warm_dab_ms
    );
    let b_toggle = comp_full + read_full_f4;
    println!(
            "  Layer opacity/blend toggle (comp full {:.3} + read full factor=4 {:.3}) = {:.3} ms ({:.1}% of 16.6 ms)",
            comp_full, read_full_f4, b_toggle, b_toggle / 16.6 * 100.0
        );
    println!("=== end a4_pipeline_bench ===");
}
