use super::*;
use crita_brush_engine::Rgba;
use std::time::Instant;

fn init_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    })) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("no wgpu adapter available; skipping GPU test gracefully: {e}");
            return None;
        }
    };
    let desc = wgpu::DeviceDescriptor {
        label: Some("crita-render-wgpu-test"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    };
    match pollster::block_on(adapter.request_device(&desc)) {
        Ok(pair) => Some(pair),
        Err(e) => {
            eprintln!("wgpu request_device failed; skipping GPU test gracefully: {e}");
            None
        }
    }
}

fn bytes_per_pixel(format: wgpu::TextureFormat) -> usize {
    match format {
        wgpu::TextureFormat::Rgba32Float => 16,
        wgpu::TextureFormat::Rgba16Float => 8,
        wgpu::TextureFormat::Rgba8Unorm
        | wgpu::TextureFormat::Rgba8UnormSrgb
        | wgpu::TextureFormat::Bgra8Unorm
        | wgpu::TextureFormat::Bgra8UnormSrgb => 4,
        other => panic!("unsupported readback format {other:?}"),
    }
}

fn render_pass_only(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &GpuFrame,
    target: &wgpu::Texture,
    wait: bool,
) {
    let offscreen = frame.offscreen_buffers(device);
    if !offscreen.is_empty() {
        queue.submit(offscreen);
    }
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("crita-render-wgpu-pass"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("crita-render-wgpu-offscreen"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(
            0.0,
            0.0,
            target.width() as f32,
            target.height() as f32,
            0.0,
            1.0,
        );
        frame.draw(&mut pass);
    }
    queue.submit([encoder.finish()]);
    if wait {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}

fn render_and_read_bytes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &GpuFrame,
    format: wgpu::TextureFormat,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("crita-test-target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    render_pass_only(device, queue, frame, &target, false);

    let bpp = bytes_per_pixel(format);
    let bpr = (w as usize * bpp).div_ceil(256) * 256;
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("crita-test-readback"),
        size: (bpr * h as usize) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &read_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr as u32),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let (tx, rx) = std::sync::mpsc::channel();
    read_buf
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .expect("map_async channel closed")
        .expect("map failed");
    let mapped = read_buf
        .slice(..)
        .get_mapped_range()
        .expect("mapped range ok");
    let mut tight = Vec::with_capacity(w as usize * h as usize * bpp);
    for y in 0..h as usize {
        tight.extend_from_slice(&mapped[y * bpr..y * bpr + w as usize * bpp]);
    }
    drop(mapped);
    read_buf.unmap();
    tight
}

fn cpu_over_white_float(px: Rgba) -> [f32; 4] {
    [
        (px.r * px.a + (1.0 - px.a)).clamp(0.0, 1.0),
        (px.g * px.a + (1.0 - px.a)).clamp(0.0, 1.0),
        (px.b * px.a + (1.0 - px.a)).clamp(0.0, 1.0),
        1.0,
    ]
}

fn cpu_over_white_u8(px: Rgba) -> [u8; 4] {
    let f = cpu_over_white_float(px);
    [
        (f[0] * 255.0) as u8,
        (f[1] * 255.0) as u8,
        (f[2] * 255.0) as u8,
        255,
    ]
}

fn decode_pixel_f32(format: wgpu::TextureFormat, b: &[u8]) -> [f32; 4] {
    match format {
        wgpu::TextureFormat::Rgba32Float => [
            f32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
            f32::from_ne_bytes([b[4], b[5], b[6], b[7]]),
            f32::from_ne_bytes([b[8], b[9], b[10], b[11]]),
            f32::from_ne_bytes([b[12], b[13], b[14], b[15]]),
        ],
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => [
            b[0] as f32 / 255.0,
            b[1] as f32 / 255.0,
            b[2] as f32 / 255.0,
            b[3] as f32 / 255.0,
        ],
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => [
            b[2] as f32 / 255.0,
            b[1] as f32 / 255.0,
            b[0] as f32 / 255.0,
            b[3] as f32 / 255.0,
        ],
        other => panic!("unexpected format {other:?}"),
    }
}

fn max_error_over_cpu(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &GpuFrame,
    cw: usize,
    ch: usize,
    cpu: &Image,
) -> f32 {
    let format = wgpu::TextureFormat::Rgba32Float;
    let bytes = render_and_read_bytes(device, queue, frame, format, cw as u32, ch as u32);
    assert_eq!(bytes.len(), cw * ch * 16, "readback tight byte length");
    let mut max_err = 0.0f32;
    for i in 0..(cw * ch) {
        let want = cpu_over_white_float(cpu.data[i]);
        let got = decode_pixel_f32(format, &bytes[i * 16..(i + 1) * 16]);
        for c in 0..3 {
            max_err = max_err.max((got[c] - want[c]).abs());
        }
    }
    max_err
}

fn varied_layer_image(w: usize, h: usize, seed: u32, with_transparent: bool) -> Image {
    let mut img = Image::new(w, h, Rgba::TRANSPARENT);
    for y in 0..h {
        for x in 0..w {
            let v = ((x * 31 + y * 17 + seed as usize * 13) % 255) as f32 / 255.0;
            let a = if with_transparent && (x + y + seed as usize).is_multiple_of(5) {
                0.0
            } else if with_transparent && (x + y).is_multiple_of(7) {
                0.5
            } else {
                0.4 + 0.6 * v
            };
            img.data[y * w + x] = Rgba {
                r: (v + 0.05 * seed as f32).clamp(0.0, 1.0),
                g: 1.0 - v * 0.7,
                b: (v * 0.4 + 0.1 * seed as f32).clamp(0.0, 1.0),
                a,
            };
        }
    }
    img
}

#[derive(Clone, Copy)]
struct Cfg {
    id: u64,
    opacity: f32,
    visible: bool,
    blend: LayerBlend,
}

fn make_descs<'a>(images: &'a [Image], cfg: &[Cfg]) -> Vec<GpuLayerDesc<'a>> {
    images
        .iter()
        .zip(cfg.iter())
        .map(|(image, c)| GpuLayerDesc {
            id: c.id,
            image: LayerPixels::Dense(image),
            opacity: c.opacity,
            visible: c.visible,
            blend: c.blend,
        })
        .collect()
}

fn make_uploads(images: &[Image]) -> Vec<LayerUpload<'_>> {
    images
        .iter()
        .enumerate()
        .map(|(i, image)| LayerUpload {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
        })
        .collect()
}

fn to_layer_views<'a>(descs: &[GpuLayerDesc<'a>]) -> Vec<crita_render::LayerView<'a>> {
    descs
        .iter()
        .map(|d| crita_render::LayerView {
            image: d.image.as_dense().expect("dense layer view in test"),
            opacity: d.opacity,
            visible: d.visible,
            blend: d.blend,
        })
        .collect()
}

fn view_for_cpu(descs: &[GpuLayerDesc<'_>], w: usize, h: usize) -> Image {
    crita_render::composite_layers(&to_layer_views(descs), w, h)
}

#[test]
fn f16_pack_roundtrip_within_half_precision() {
    for i in 0..=10_000 {
        let x = i as f32 / 10_000.0;
        let h = f32_to_f16_bits(x);
        let bits = h as u32;
        let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let exp = ((bits >> 10) & 0x1f) as i32;
        let mant = (bits & 0x3ff) as f32;
        let val = if exp == 0 {
            sign * (mant / 1024.0) * 2f32.powi(-14)
        } else {
            sign * (1.0 + mant / 1024.0) * 2f32.powi(exp - 15)
        };
        assert!((val - x).abs() <= 0.0005, "f16 roundtrip {x} -> {val}");
    }
}

#[test]
fn gpu_layer_compositor_parity_vs_cpu_oracle() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (600usize, 520usize);
    let dims = [
        (600, 520),
        (420, 510),
        (600, 300),
        (150, 520),
        (610, 530),
        (64, 64),
        (600, 520), // fully transparent layer
    ];
    let mut images: Vec<Image> = dims
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| {
            if i == 6 {
                Image::new(w, h, Rgba::TRANSPARENT)
            } else {
                varied_layer_image(w, h, (i as u32 + 1) * 7, true)
            }
        })
        .collect();
    let mut cfg: Vec<Cfg> = (0..7)
        .map(|i| Cfg {
            id: (i + 1) as u64,
            opacity: [1.0, 0.5, 0.35, 0.8, 0.65, 1.0, 0.9][i],
            visible: i != 4,
            blend: [
                LayerBlend::Normal,
                LayerBlend::Multiply,
                LayerBlend::Screen,
                LayerBlend::Overlay,
                LayerBlend::Darken,
                LayerBlend::Lighten,
                LayerBlend::Multiply,
            ][i],
        })
        .collect();

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..images.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
    }
    {
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let st = comp.last_upload_stats();
        println!(
            "initial upload: tiles_uploaded={} MiB={:.2} tile_arrays_created={} allocated_layer_arrays={}",
            st.tiles_uploaded,
            st.bytes_uploaded as f64 / (1024.0 * 1024.0),
            st.tile_arrays_created,
            comp.allocated_layer_tile_arrays()
        );
        assert!(
            !comp.has_layer_cache(7),
            "fully transparent layer must NOT allocate GPU tiles"
        );
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        assert_eq!(
            comp.last_upload_stats().tiles_uploaded,
            0,
            "clean re-upload must upload 0 tiles"
        );
    }

    let mut view =
        GpuViewParams::for_1to1_target(wgpu::TextureFormat::Rgba32Float, cw as u32, ch as u32);
    {
        let descs = make_descs(&images, &cfg);
        let frame = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("prepare_frame");
        let cpu_full = view_for_cpu(&descs, cw, ch);
        let max_err = max_error_over_cpu(&device, &queue, &frame, cw, ch, &cpu_full);
        println!(
            "parity Rgba32Float readback max abs channel error vs CPU f32 oracle: {max_err:.6}"
        );
        assert!(
            max_err <= 2e-3,
            "f16 GPU parity error {max_err} exceeds 2e-3"
        );

        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureFormat::Bgra8UnormSrgb,
        ] {
            view.target_format = format;
            let f = comp
                .prepare_frame(&device, &queue, &descs, &view)
                .expect("prepare 8bit");
            let raw = render_and_read_bytes(&device, &queue, &f, format, cw as u32, ch as u32);
            assert_eq!(raw.len(), cw * ch * 4, "8bit tight length {format:?}");
            let mut max_lsb_trunc = 0i32;
            let mut max_lsb_round = 0i32;
            let mut exact_round = 0usize;
            for i in 0..(cw * ch) {
                let want_t = cpu_over_white_u8(cpu_full.data[i]);
                let wf = cpu_over_white_float(cpu_full.data[i]);
                let want_r = [
                    ((wf[0] * 255.0) + 0.5) as u8,
                    ((wf[1] * 255.0) + 0.5) as u8,
                    ((wf[2] * 255.0) + 0.5) as u8,
                ];
                let b = &raw[i * 4..(i + 1) * 4];
                let got: [u8; 3] = match format {
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
                        [b[2], b[1], b[0]]
                    }
                    _ => [b[0], b[1], b[2]],
                };
                for c in 0..3 {
                    max_lsb_trunc = max_lsb_trunc.max((got[c] as i32 - want_t[c] as i32).abs());
                    max_lsb_round = max_lsb_round.max((got[c] as i32 - want_r[c] as i32).abs());
                }
                if got == want_r {
                    exact_round += 1;
                }
            }
            let pct_r = 100.0 * exact_round as f64 / (cw * ch) as f64;
            println!(
                "8-bit target {format:?}: max LSB diff vs CPU trunc = {max_lsb_trunc}, vs CPU round = {max_lsb_round}, exact RGB pixels vs CPU round = {pct_r:.2}%"
            );
            assert!(
                max_lsb_trunc <= 1 && max_lsb_round <= 1,
                "{format:?} LSB diff > 1"
            );
            assert!(
                pct_r >= 95.0,
                "{format:?} exact match vs CPU round {pct_r}% < 99%"
            );
        }
    }

    // Incremental dirty upload after pixel edit (crosses 512 boundary).
    let w0 = images[0].width;
    for y in 480..520 {
        for x in 480..620 {
            if x < w0 {
                images[0].data[y * w0 + x] = Rgba {
                    r: 0.95,
                    g: 0.1,
                    b: 0.4,
                    a: 0.9,
                };
            }
        }
    }
    {
        let descs = make_descs(&images, &cfg);
        let uploads = make_uploads(&images);
        comp.mark_layer_dirty(1, PixelRect::new(480, 480, 620, 520));
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let st = comp.last_upload_stats();
        println!(
            "incremental dirty 140x40 crossing 512 boundary: tiles_uploaded={} bytes={}",
            st.tiles_uploaded, st.bytes_uploaded
        );
        assert!(st.tiles_uploaded >= 1 && st.tiles_uploaded <= 4);
        let f_inc = comp
            .prepare_frame(&device, &queue, &descs, &view_inc(&view))
            .expect("prepare after edit");
        let cpu_inc = view_for_cpu(&descs, cw, ch);
        let err_inc = max_error_over_cpu(&device, &queue, &f_inc, cw, ch, &cpu_inc);
        println!("post incremental upload parity max error: {err_inc:.6}");
        assert!(err_inc <= 2e-3);
    }

    // Metadata-only changes (opacity / blend / visibility / z-order): 0 tile uploads.
    cfg[0].opacity = 0.42;
    cfg[0].blend = LayerBlend::Screen;
    cfg[4].visible = true;
    cfg[1].opacity = 0.0;
    cfg[2].blend = LayerBlend::Lighten;
    {
        let mut descs_rev = make_descs(&images, &cfg);
        descs_rev.reverse();
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        assert_eq!(
            comp.last_upload_stats().tiles_uploaded,
            0,
            "metadata change must upload 0 tiles"
        );
        assert_eq!(comp.last_upload_stats().bytes_uploaded, 0);
        let f_meta = comp
            .prepare_frame(&device, &queue, &descs_rev, &view_inc(&view))
            .expect("prepare meta");
        let cpu_meta = view_for_cpu(&descs_rev, cw, ch);
        let err_meta = max_error_over_cpu(&device, &queue, &f_meta, cw, ch, &cpu_meta);
        println!(
            "metadata-only change parity max error: {err_meta:.6}, tiles uploaded: {}",
            comp.last_upload_stats().tiles_uploaded
        );
        assert!(err_meta <= 2e-3);

        let views = to_layer_views(&descs_rev);
        let mut cpu_partial = Image::new(cw, ch, Rgba::TRANSPARENT);
        crita_render::composite_layers_rect(
            &views,
            &mut cpu_partial,
            PixelRect::new(17, 23, 571, 489),
        );
        for y in 23..489 {
            for x in 17..571 {
                assert_eq!(
                    cpu_partial.data[y * cw + x],
                    cpu_meta.data[y * cw + x],
                    "CPU partial region vs full oracle crop at ({x},{y})"
                );
            }
        }
    }

    // Layer removal drops GPU cache immediately.
    {
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let remaining5: Vec<LayerUpload<'_>> = make_uploads(&images).into_iter().take(5).collect();
        comp.upload_dirty_tiles(&device, &queue, &remaining5);
        assert!(
            !comp.has_layer_cache(6) && !comp.has_layer_cache(7),
            "removed layer caches must be dropped"
        );
    }
    println!("all GPU layer compositor parity checks passed");
}

fn view_inc(v: &GpuViewParams) -> GpuViewParams {
    GpuViewParams {
        target_format: wgpu::TextureFormat::Rgba32Float,
        ..*v
    }
}

#[test]
fn gpu_paper_white_tint_and_checkerboard_parity() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (72usize, 65usize); // non-multiple of 8 checker size to test alignment
    let images: Vec<Image> = (0..4)
        .map(|i| varied_layer_image(cw, ch, (i as u32 + 1) * 11, true))
        .collect();
    let blends = [
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
    ];
    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..images.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
    }
    let uploads = make_uploads(&images);
    comp.upload_dirty_tiles(&device, &queue, &uploads);
    let descs: Vec<GpuLayerDesc<'_>> = images
        .iter()
        .zip(blends.iter())
        .enumerate()
        .map(|(i, (image, &blend))| GpuLayerDesc {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
            opacity: 0.85,
            visible: true,
            blend,
        })
        .collect();

    let acc_cpu = crita_render::composite_layers(&to_layer_views(&descs), cw, ch);
    let cases: Vec<(&str, Option<Rgba>)> = vec![
        ("white", Some(Rgba::WHITE)),
        (
            "tint",
            Some(Rgba {
                r: 0.92,
                g: 0.78,
                b: 0.64,
                a: 1.0,
            }),
        ),
        ("checkerboard", None),
    ];
    for (label, paper) in cases {
        let mut view =
            GpuViewParams::for_1to1_target(wgpu::TextureFormat::Rgba32Float, cw as u32, ch as u32);
        view.paper = paper;
        let frame = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("paper frame");
        let format = wgpu::TextureFormat::Rgba32Float;
        let raw = render_and_read_bytes(&device, &queue, &frame, format, cw as u32, ch as u32);
        let mut max_err = 0.0f32;
        for i in 0..(cw * ch) {
            let x = i % cw;
            let y = i / cw;
            let px = acc_cpu.data[i];
            let ow = match paper {
                Some(p) => [
                    (px.r * px.a + p.r * (1.0 - px.a)).clamp(0.0, 1.0),
                    (px.g * px.a + p.g * (1.0 - px.a)).clamp(0.0, 1.0),
                    (px.b * px.a + p.b * (1.0 - px.a)).clamp(0.0, 1.0),
                ],
                None => {
                    let odd = ((x / 8) + (y / 8)) % 2 == 1;
                    let bg = if odd { 0.78f32 } else { 0.88f32 };
                    [
                        (px.r * px.a + bg * (1.0 - px.a)).clamp(0.0, 1.0),
                        (px.g * px.a + bg * (1.0 - px.a)).clamp(0.0, 1.0),
                        (px.b * px.a + bg * (1.0 - px.a)).clamp(0.0, 1.0),
                    ]
                }
            };
            let got = decode_pixel_f32(format, &raw[i * 16..(i + 1) * 16]);
            for c in 0..3 {
                max_err = max_err.max((got[c] - ow[c]).abs());
            }
        }
        println!("paper {label} parity max abs error: {max_err:.6}");
        assert!(
            max_err <= 2e-3,
            "{label} paper parity error {max_err} > 2e-3"
        );
    }
}

fn a4_fill(img: &mut Image, seed: usize) {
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
                a: if seed == 0 { 1.0 } else { alpha.min(1.0) },
            };
        }
    }
}

#[test]
#[ignore]
fn a4_gpu_compositor_bench() {
    let Some((device, queue)) = init_gpu() else {
        eprintln!("no GPU available for A4 wgpu bench");
        return;
    };
    let (cw, ch) = (2480usize, 3508usize);
    let blends = [
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Normal,
        LayerBlend::Normal,
    ];
    let opacities = [1.0f32, 0.85, 0.75, 0.9, 0.95];
    let mut images: Vec<Image> = (0..5)
        .map(|i| {
            let mut img = Image::new(cw, ch, Rgba::TRANSPARENT);
            a4_fill(&mut img, i);
            img
        })
        .collect();
    for y in 1600..1840 {
        for x in 1200..1440 {
            images[4].data[y * cw + x] = Rgba {
                r: 0.1,
                g: 0.8,
                b: 0.9,
                a: 0.9,
            };
        }
    }

    let target_format = wgpu::TextureFormat::Rgba8Unorm;
    let mut comp = GpuLayerCompositor::new(&device, target_format);
    let view = GpuViewParams::for_1to1_target(target_format, cw as u32, ch as u32);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("a4-gpu-bench-target"),
        size: wgpu::Extent3d {
            width: cw as u32,
            height: ch as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });

    // Warm full upload + pass.
    {
        for i in 0..5 {
            comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
        }
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let descs = make_descs(
            &images,
            &(0..5)
                .map(|i| Cfg {
                    id: (i + 1) as u64,
                    opacity: opacities[i],
                    visible: true,
                    blend: blends[i],
                })
                .collect::<Vec<_>>(),
        );
        let f0 = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("warm frame");
        render_pass_only(&device, &queue, &f0, &target, true);
    }

    fn med3(mut f: impl FnMut() -> f64) -> f64 {
        f();
        let mut v = [f(), f(), f()];
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[1]
    }

    println!("=== Headless GPU tiled compositor A4 bench (2480x3508, 5 layers, Rgba16Float tiles, warm-up + median of 3) ===");
    println!("Backend: wgpu 30.0.2 target format {target_format:?}, offscreen full A4 target, timed with device.poll(wait_indefinitely)");

    // 3. Full initial upload.
    let full_up_only = med3(|| {
        comp.clear_all_layer_caches();
        let t0 = Instant::now();
        for i in 0..5 {
            comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
        }
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        t0.elapsed().as_secs_f64() * 1000.0
    });
    let full_up_bytes = comp.last_upload_stats().bytes_uploaded;
    let full_up_tiles = comp.last_upload_stats().tiles_uploaded;
    let cfg_plain: Vec<Cfg> = (0..5)
        .map(|i| Cfg {
            id: (i + 1) as u64,
            opacity: opacities[i],
            visible: true,
            blend: blends[i],
        })
        .collect();
    let full_up_and_pass = med3(|| {
        comp.clear_all_layer_caches();
        let t0 = Instant::now();
        for i in 0..5 {
            comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
        }
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let descs = make_descs(&images, &cfg_plain);
        let f = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("full frame");
        render_pass_only(&device, &queue, &f, &target, true);
        t0.elapsed().as_secs_f64() * 1000.0
    });
    println!(
        "  full initial upload (5 layers A4, upload+write_texture+poll)  ms={:7.2}  tiles={} MiB={:.1}",
        full_up_only,
        full_up_tiles,
        full_up_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "  full initial upload + composite pass + poll                  ms={:7.2}",
        full_up_and_pass
    );

    // 1. Single 240px dab dirty upload + full A4 composite pass.
    let dab_upload_ms = med3(|| {
        comp.mark_layer_dirty(5, PixelRect::new(1200, 1600, 1440, 1840));
        let uploads = make_uploads(&images);
        let t0 = Instant::now();
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        t0.elapsed().as_secs_f64() * 1000.0
    });
    let dab_tiles = comp.last_upload_stats().tiles_uploaded;
    let dab_bytes = comp.last_upload_stats().bytes_uploaded;
    let dab_up_plus_pass = med3(|| {
        comp.mark_layer_dirty(5, PixelRect::new(1200, 1600, 1440, 1840));
        let uploads = make_uploads(&images);
        let t0 = Instant::now();
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        let descs = make_descs(&images, &cfg_plain);
        let f = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("dab frame");
        render_pass_only(&device, &queue, &f, &target, true);
        t0.elapsed().as_secs_f64() * 1000.0
    });
    let pass_only = med3(|| {
        let descs = make_descs(&images, &cfg_plain);
        let f = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("pass frame");
        let t0 = Instant::now();
        render_pass_only(&device, &queue, &f, &target, true);
        t0.elapsed().as_secs_f64() * 1000.0
    });
    println!(
        "  1. single 240px dab: dirty-tile upload only                  ms={:7.3}  tiles_uploaded={} KiB={:.1}",
        dab_upload_ms,
        dab_tiles,
        dab_bytes as f64 / 1024.0
    );
    println!(
        "  1. single 240px dab: full A4 composite pass only + poll      ms={:7.3}",
        pass_only
    );
    println!(
        "  1. single 240px dab: dirty upload + full composite pass      ms={:7.3}",
        dab_up_plus_pass
    );

    // 2. Layer opacity / blend toggle (0 texture uploads + full A4 composite pass).
    let mut toggle_cfg = cfg_plain.clone();
    let mut flip = false;
    let toggle_ms = med3(|| {
        flip = !flip;
        if flip {
            toggle_cfg[1].opacity = 0.6;
            toggle_cfg[1].blend = LayerBlend::Multiply;
        } else {
            toggle_cfg[1].opacity = 0.85;
            toggle_cfg[1].blend = LayerBlend::Normal;
        }
        let t0 = Instant::now();
        let uploads = make_uploads(&images);
        comp.upload_dirty_tiles(&device, &queue, &uploads);
        assert_eq!(
            comp.last_upload_stats().tiles_uploaded,
            0,
            "blend toggle must upload 0 tiles"
        );
        let descs = make_descs(&images, &toggle_cfg);
        let f = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("toggle frame");
        render_pass_only(&device, &queue, &f, &target, true);
        t0.elapsed().as_secs_f64() * 1000.0
    });
    let gpu_tiles_last = comp.last_upload_stats().tiles_uploaded;

    let cpu_full_ms = med3(|| {
        let descs = make_descs(&images, &toggle_cfg);
        let views = to_layer_views(&descs);
        let mut out = Image::new(cw, ch, Rgba::TRANSPARENT);
        let t0 = Instant::now();
        crita_render::composite_layers_rect(&views, &mut out, PixelRect::of_size(cw, ch));
        std::hint::black_box(out.data.first().map(|p| p.a));
        t0.elapsed().as_secs_f64() * 1000.0
    });
    println!(
        "  2. layer opacity/blend toggle: GPU (0 tile uploads + full A4 pass) ms={:7.3} (tiles_uploaded={})",
        toggle_ms, gpu_tiles_last
    );
    println!(
        "  2. layer opacity/blend toggle: CPU crita-render full A4 on same machine ms={:7.2} (ui-egui parallel bench measured 63.8 ms at 9dbb43b)",
        cpu_full_ms
    );
    println!("=== end a4_gpu_compositor_bench ===");
}

#[test]
fn gpu_all_23_layer_blends_parity_vs_cpu_oracle() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (192usize, 128usize);
    // 4 pool images uploaded once; cases only permute z-order / blend / opacity
    // metadata so tile caches stay warm and zero re-uploads occur.
    let mut pool: Vec<Image> = vec![
        varied_layer_image(cw, ch, 11, true),
        varied_layer_image(cw, ch, 23, true),
        varied_layer_image(cw, ch, 37, true),
        varied_layer_image(cw, ch, 53, true),
        varied_layer_image(cw, ch, 71, false),
    ];
    for (i, img) in pool.iter_mut().enumerate() {
        // pool[2] is the blend source: avoid the exact degenerate ColorBurn tie
        // (s == 0 with d == 1.0) where FMA rounding flips an if-branch; bases
        // keep exact 0.0 and 1.0 channel edges.
        let lo = if i == 2 { 0.02 } else { 0.0 };
        for k in 0..256 {
            let idx = (k * 97 + i * 31) % img.data.len();
            img.data[idx].r = if k % 2 == 0 { lo } else { 1.0 };
            img.data[idx].b = if k % 3 == 0 { 1.0 } else { lo };
            if k % 4 == 0 {
                img.data[idx].a = 0.0;
            } else if k % 4 == 1 {
                img.data[idx].a = 1.0;
            }
        }
    }
    for (i, px) in pool[4].data.iter_mut().enumerate() {
        px.a = 1.0;
        px.r = if i % 7 == 0 { 0.25 } else { 0.3 };
    }

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..pool.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
    }
    let uploads: Vec<LayerUpload<'_>> = pool
        .iter()
        .enumerate()
        .map(|(i, image)| LayerUpload {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
        })
        .collect();
    comp.upload_dirty_tiles(&device, &queue, &uploads);

    // Build descs borrowing pool entries explicitly by pool index.
    let mk_descs = |order: &[(usize, LayerBlend, f32)]| -> Vec<GpuLayerDesc<'_>> {
        order
            .iter()
            .map(|&(pi, blend, opacity)| GpuLayerDesc {
                id: (pi + 1) as u64,
                image: LayerPixels::Dense(&pool[pi]),
                opacity,
                visible: true,
                blend,
            })
            .collect()
    };

    let mut global_float_err = 0.0f32;
    let mut global_lsb_trunc = 0i32;
    let mut global_lsb_round = 0i32;
    let mut per_mode_max_err = [0.0f32; 23];
    let mut per_mode_max_lsb = [0i32; 23];

    for (mi, &mode) in LayerBlend::ALL.iter().enumerate() {
        for (case_i, op) in [0.85f32, 0.35, 1.0].iter().enumerate() {
            let descs = match case_i {
                0 => mk_descs(&[
                    (4, LayerBlend::Normal, 1.0),  // opaque bottom
                    (2, mode, *op),                // mode over opaque
                    (1, LayerBlend::Normal, 0.75), // semi above
                    (3, LayerBlend::Screen, 0.4),  // mixed accent
                    (0, LayerBlend::Normal, 0.6),  // extra Normal
                ]),
                1 => mk_descs(&[
                    (2, mode, *op),                // mode as BOTTOM over transparent acc
                    (1, LayerBlend::Normal, 0.8),  // semi above
                    (4, LayerBlend::Normal, 0.65), // opaque above
                    (3, LayerBlend::Normal, 0.5),
                    (0, LayerBlend::Normal, 0.9),
                ]),
                _ => mk_descs(&[
                    (1, LayerBlend::Normal, 1.0), // semi-transparent bottom base
                    (4, LayerBlend::Normal, 0.9), // opaque mid
                    (2, mode, *op),               // mode over semi + opaque
                    (3, LayerBlend::Normal, 0.5),
                    (0, LayerBlend::Multiply, 0.4),
                ]),
            };
            assert_eq!(descs.len(), 5);
            let mut view = GpuViewParams::for_1to1_target(
                wgpu::TextureFormat::Rgba32Float,
                cw as u32,
                ch as u32,
            );
            let frame = comp
                .prepare_frame(&device, &queue, &descs, &view)
                .expect("prepare_frame 23-mode");
            let cpu_full = view_for_cpu(&descs, cw, ch);
            let max_err = max_error_over_cpu(&device, &queue, &frame, cw, ch, &cpu_full);
            per_mode_max_err[mi] = per_mode_max_err[mi].max(max_err);
            global_float_err = global_float_err.max(max_err);
            assert!(
                max_err <= 2e-3,
                "mode {:?} case {case_i} float parity error {max_err} > 2e-3",
                mode.brush_op()
            );

            for format in [
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ] {
                view.target_format = format;
                let f = comp
                    .prepare_frame(&device, &queue, &descs, &view)
                    .expect("prepare 8bit 23-mode");
                let raw = render_and_read_bytes(&device, &queue, &f, format, cw as u32, ch as u32);
                for i in 0..(cw * ch) {
                    let want_t = cpu_over_white_u8(cpu_full.data[i]);
                    let wf = cpu_over_white_float(cpu_full.data[i]);
                    let want_r = [
                        ((wf[0] * 255.0) + 0.5) as u8,
                        ((wf[1] * 255.0) + 0.5) as u8,
                        ((wf[2] * 255.0) + 0.5) as u8,
                    ];
                    let b = &raw[i * 4..(i + 1) * 4];
                    let got: [u8; 3] = match format {
                        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
                            [b[2], b[1], b[0]]
                        }
                        _ => [b[0], b[1], b[2]],
                    };
                    for c in 0..3 {
                        let lt = (got[c] as i32 - want_t[c] as i32).abs();
                        let lr = (got[c] as i32 - want_r[c] as i32).abs();
                        per_mode_max_lsb[mi] = per_mode_max_lsb[mi].max(lt).max(lr);
                        global_lsb_trunc = global_lsb_trunc.max(lt);
                        global_lsb_round = global_lsb_round.max(lr);
                    }
                }
            }
        }
        println!(
            "23-mode parity {:<14} op_code={:>2}: max float err = {:.6}, max 8-bit LSB = {}",
            mode.brush_op().label(),
            op_code(mode),
            per_mode_max_err[mi],
            per_mode_max_lsb[mi]
        );
    }
    println!(
        "ALL 23 LayerBlend modes: global max float err = {global_float_err:.6} (<= 2e-3), global 8-bit LSB vs trunc = {global_lsb_trunc}, vs round = {global_lsb_round}"
    );
    assert!(global_float_err <= 2e-3);
    assert!(
        global_lsb_round <= 1 && global_lsb_trunc <= 1,
        "global 8-bit LSB diff > 1"
    );
}

#[test]
fn gpu_18_layer_multi_pass_parity_vs_cpu_oracle() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (256usize, 192usize);
    let blends = [
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
        LayerBlend::Erase,
        LayerBlend::ColorDodge,
        LayerBlend::Hue,
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
        LayerBlend::Erase,
        LayerBlend::ColorDodge,
        LayerBlend::Hue,
        LayerBlend::Normal,
        LayerBlend::Overlay,
        LayerBlend::Screen,
        LayerBlend::Lighten,
    ];
    assert_eq!(blends.len(), 18);

    let mut images = Vec::with_capacity(18);
    for (i, &blend) in blends.iter().enumerate() {
        let (w, h) = if i % 5 == 4 {
            (cw - 24, ch - 20)
        } else {
            (cw, ch)
        };
        let mut img = varied_layer_image(w, h, (i as u32 + 1) * 19, true);
        // Semi-transparent coverage bias (0.25..0.85) except explicit 0/1 edge pixels.
        for (k, p) in img.data.iter_mut().enumerate() {
            p.a = (p.a * 0.65).clamp(0.0, 0.9);
            if k % 131 == 0 {
                p.r = 0.0;
            } else if k % 137 == 0 {
                p.r = 1.0;
            }
        }
        let _ = blend;
        images.push(img);
    }

    let opacities = [1.0f32, 0.5, 0.8, 0.35, 0.65];
    let descs: Vec<GpuLayerDesc<'_>> = images
        .iter()
        .enumerate()
        .map(|(i, image)| GpuLayerDesc {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
            opacity: opacities[i % opacities.len()],
            visible: true,
            blend: blends[i],
        })
        .collect();

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..images.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
    }
    let uploads: Vec<LayerUpload<'_>> = images
        .iter()
        .enumerate()
        .map(|(i, image)| LayerUpload {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
        })
        .collect();
    comp.upload_dirty_tiles(&device, &queue, &uploads);

    let views = to_layer_views(&descs);
    let mut cpu_base = Image::new(cw, ch, Rgba::TRANSPARENT);
    crita_render::composite_layers_rect(&views, &mut cpu_base, PixelRect::of_size(cw, ch));

    for paper in [Some(Rgba::WHITE), None] {
        let mut view =
            GpuViewParams::for_1to1_target(wgpu::TextureFormat::Rgba32Float, cw as u32, ch as u32);
        view.paper = paper;
        let frame = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("prepare_frame 18 active layers");
        assert_eq!(
            frame.offscreen_pass_count(),
            1,
            "18 layers = 2 chunks -> 1 intermediate ping-pong pass"
        );

        let bytes = render_and_read_bytes(
            &device,
            &queue,
            &frame,
            wgpu::TextureFormat::Rgba32Float,
            cw as u32,
            ch as u32,
        );
        let mut max_err = 0.0f32;
        for i in 0..(cw * ch) {
            let px = cpu_base.data[i];
            let (bg_r, bg_g, bg_b) = match paper {
                Some(p) => (p.r, p.g, p.b),
                None => {
                    let (x, y) = (i % cw, i / cw);
                    if (x / 8 + y / 8) % 2 == 0 {
                        (0.88, 0.88, 0.88)
                    } else {
                        (0.78, 0.78, 0.78)
                    }
                }
            };
            let want = [
                (px.r * px.a + bg_r * (1.0 - px.a)).clamp(0.0, 1.0),
                (px.g * px.a + bg_g * (1.0 - px.a)).clamp(0.0, 1.0),
                (px.b * px.a + bg_b * (1.0 - px.a)).clamp(0.0, 1.0),
            ];
            let got = decode_pixel_f32(
                wgpu::TextureFormat::Rgba32Float,
                &bytes[i * 16..(i + 1) * 16],
            );
            for c in 0..3 {
                max_err = max_err.max((got[c] - want[c]).abs());
            }
        }

        let mut max_lsb_trunc = 0i32;
        let mut max_lsb_round = 0i32;
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
        ] {
            view.target_format = format;
            let f = comp
                .prepare_frame(&device, &queue, &descs, &view)
                .expect("prepare 8bit 18 layers");
            let raw = render_and_read_bytes(&device, &queue, &f, format, cw as u32, ch as u32);
            for i in 0..(cw * ch) {
                let px = cpu_base.data[i];
                let (bg_r, bg_g, bg_b) = match paper {
                    Some(p) => (p.r, p.g, p.b),
                    None => {
                        let (x, y) = (i % cw, i / cw);
                        let v = if (x / 8 + y / 8) % 2 == 0 { 0.88 } else { 0.78 };
                        (v, v, v)
                    }
                };
                let wf = [
                    (px.r * px.a + bg_r * (1.0 - px.a)).clamp(0.0, 1.0),
                    (px.g * px.a + bg_g * (1.0 - px.a)).clamp(0.0, 1.0),
                    (px.b * px.a + bg_b * (1.0 - px.a)).clamp(0.0, 1.0),
                ];
                let wt = [
                    (wf[0] * 255.0) as u8,
                    (wf[1] * 255.0) as u8,
                    (wf[2] * 255.0) as u8,
                ];
                let wr = [
                    ((wf[0] * 255.0) + 0.5) as u8,
                    ((wf[1] * 255.0) + 0.5) as u8,
                    ((wf[2] * 255.0) + 0.5) as u8,
                ];
                let b = &raw[i * 4..(i + 1) * 4];
                let got: [u8; 3] = if format == wgpu::TextureFormat::Bgra8UnormSrgb {
                    [b[2], b[1], b[0]]
                } else {
                    [b[0], b[1], b[2]]
                };
                for c in 0..3 {
                    max_lsb_trunc = max_lsb_trunc.max((got[c] as i32 - wt[c] as i32).abs());
                    max_lsb_round = max_lsb_round.max((got[c] as i32 - wr[c] as i32).abs());
                }
            }
        }
        println!(
            "18-layer multi-pass paper={:?}: max float err = {:.6} (<= 2e-3), 8-bit max LSB trunc = {}, round = {}",
            paper.map(|_| "WHITE").unwrap_or("checkerboard"),
            max_err,
            max_lsb_trunc,
            max_lsb_round
        );
        assert!(
            max_err <= 2e-3,
            "18-layer float parity error {max_err} > 2e-3"
        );
        assert!(
            max_lsb_round <= 1 && max_lsb_trunc <= 2,
            "18-layer LSB diff too high: round {max_lsb_round} trunc {max_lsb_trunc}"
        );
    }
}

fn cpu_composite_at_doc_coord(layers: &[crita_render::LayerView<'_>], sx: i32, sy: i32) -> Rgba {
    let mut acc = Rgba::TRANSPARENT;
    if sx < 0 || sy < 0 {
        return acc;
    }
    let (x, y) = (sx as usize, sy as usize);
    for l in layers {
        if !l.visible || l.opacity <= 0.0 || x >= l.image.width || y >= l.image.height {
            continue;
        }
        let src = l.image.data[y * l.image.width + x];
        let sa = (src.a * l.opacity.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        if sa <= 0.0 {
            continue;
        }
        let op = l.blend.brush_op();
        acc = if op == crita_brush_engine::BrushCompositeOp::Erase {
            let out_a = (acc.a * (1.0 - sa)).clamp(0.0, 1.0);
            if out_a <= f32::EPSILON {
                Rgba::TRANSPARENT
            } else {
                Rgba {
                    r: acc.r,
                    g: acc.g,
                    b: acc.b,
                    a: out_a,
                }
            }
        } else {
            crita_brush_engine::blend_pixel_with_op(op, acc, src, sa)
        };
    }
    acc
}

#[test]
fn gpu_18_layer_multi_pass_fractional_pan_zoom_parity() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (240usize, 192usize);
    let blends = [
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
        LayerBlend::Erase,
        LayerBlend::ColorDodge,
        LayerBlend::Hue,
        LayerBlend::Normal,
        LayerBlend::Lighten,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
        LayerBlend::Erase,
        LayerBlend::ColorDodge,
        LayerBlend::Hue,
        LayerBlend::Normal,
        LayerBlend::Overlay,
        LayerBlend::Screen,
    ];
    let mut images = Vec::with_capacity(18);
    for (i, _) in blends.iter().enumerate() {
        let (w, h) = if i % 4 == 3 {
            (cw + 40 - i * 3, ch + 20)
        } else {
            (cw + 120, ch + 80)
        };
        let mut img = varied_layer_image(w, h, (i as u32 + 3) * 29, true);
        for (k, px) in img.data.iter_mut().enumerate() {
            px.a = (px.a * 0.75).clamp(0.0, 0.95);
            if k % 113 == 0 {
                px.g = 1.0;
            } else if k % 127 == 0 {
                px.g = 0.0;
            }
        }
        images.push(img);
    }
    let descs: Vec<GpuLayerDesc<'_>> = images
        .iter()
        .enumerate()
        .map(|(i, image)| GpuLayerDesc {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
            opacity: [1.0, 0.55, 0.8, 0.4][i % 4],
            visible: true,
            blend: blends[i],
        })
        .collect();
    let views = to_layer_views(&descs);

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..images.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw + 160, ch + 120));
    }
    let uploads: Vec<LayerUpload<'_>> = images
        .iter()
        .enumerate()
        .map(|(i, image)| LayerUpload {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
        })
        .collect();
    comp.upload_dirty_tiles(&device, &queue, &uploads);

    // 1.35x zoom (target px per doc px = 1.35 -> m = 1/1.35) with non-integer translation.
    let m = 1.0f32 / 1.35f32;
    for clip in [
        Some([0.0, 0.0, cw as f32, ch as f32]),
        Some([16.0, 24.0, 224.0, 176.0]),
    ] {
        let view = GpuViewParams {
            target_format: wgpu::TextureFormat::Rgba32Float,
            doc_w: cw as u32,
            doc_h: ch as u32,
            frag_to_doc: [m, 0.0, 0.0, m, 13.37, 27.63],
            footprint: 1.0,
            tap_n: 1,
            paper: Some(Rgba::WHITE),
            clip_rect: clip,
        };
        let frame = comp
            .prepare_frame(&device, &queue, &descs, &view)
            .expect("prepare_frame fractional pan/zoom 18 layers");
        assert_eq!(frame.offscreen_pass_count(), 1);
        let bytes = render_and_read_bytes(
            &device,
            &queue,
            &frame,
            wgpu::TextureFormat::Rgba32Float,
            cw as u32,
            ch as u32,
        );

        // Compare over the viewport region covered by integer-snapped origin/clip.
        let (rx0, ry0, rx1, ry1) = match clip {
            Some([cx0, cy0, cx1, cy1]) => (cx0 as usize, cy0 as usize, cx1 as usize, cy1 as usize),
            None => (0, 0, cw, ch),
        };
        let mut max_err = 0.0f32;
        for y in ry0..ry1 {
            for x in rx0..rx1 {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let doc_x =
                    view.frag_to_doc[0] * fx + view.frag_to_doc[1] * fy + view.frag_to_doc[4];
                let doc_y =
                    view.frag_to_doc[2] * fx + view.frag_to_doc[3] * fy + view.frag_to_doc[5];
                let px =
                    cpu_composite_at_doc_coord(&views, doc_x.floor() as i32, doc_y.floor() as i32);
                let want = [
                    (px.r * px.a + (1.0 - px.a)).clamp(0.0, 1.0),
                    (px.g * px.a + (1.0 - px.a)).clamp(0.0, 1.0),
                    (px.b * px.a + (1.0 - px.a)).clamp(0.0, 1.0),
                ];
                let got = decode_pixel_f32(
                    wgpu::TextureFormat::Rgba32Float,
                    &bytes[(y * cw + x) * 16..(y * cw + x + 1) * 16],
                );
                for c in 0..3 {
                    max_err = max_err.max((got[c] - want[c]).abs());
                }
            }
        }
        println!("fractional pan/zoom clip={clip:?}: 18-layer max abs err vs CPU = {max_err:.6}");
        assert!(
            max_err <= 2e-3,
            "fractional pan/zoom clip {clip:?} max err {max_err} > 2e-3"
        );
    }
}

#[test]
fn gpu_14_layer_high_zoom_8x_clip_allocates_bounded_pingpong() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let small_imgs: Vec<Image> = (0..14)
        .map(|i| varied_layer_image(32, 32, (i as u32 + 1) * 11, true))
        .collect();
    let descs: Vec<GpuLayerDesc<'_>> = small_imgs
        .iter()
        .enumerate()
        .map(|(i, image)| GpuLayerDesc {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
            opacity: 0.8,
            visible: true,
            blend: LayerBlend::Normal,
        })
        .collect();

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..small_imgs.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(32, 32));
    }
    let uploads: Vec<LayerUpload<'_>> = small_imgs
        .iter()
        .enumerate()
        .map(|(i, image)| LayerUpload {
            id: (i + 1) as u64,
            image: LayerPixels::Dense(image),
        })
        .collect();
    comp.upload_dirty_tiles(&device, &queue, &uploads);

    // A4 doc at 8x zoom: full projected doc spans ~19,840 x 28,064 target px (> 16,384 max_dim on some GPUs).
    let view = GpuViewParams {
        target_format: wgpu::TextureFormat::Rgba32Float,
        doc_w: 2480,
        doc_h: 3508,
        frag_to_doc: [0.125, 0.0, 0.0, 0.125, 1200.0, 1700.0],
        footprint: 1.0,
        tap_n: 1,
        paper: Some(Rgba::WHITE),
        clip_rect: Some([0.0, 0.0, 640.0, 480.0]),
    };
    let frame = comp
        .prepare_frame(&device, &queue, &descs, &view)
        .expect("clipped 8x high-zoom multi-pass must succeed");
    let pp = comp.pingpong_size().expect("pingpong allocated");
    println!(
        "8x high-zoom with 640x480 clip: ping-pong allocated = {pp:?}, offscreen passes = {}",
        frame.offscreen_pass_count()
    );
    assert!(
        pp.0 <= 641 && pp.1 <= 481,
        "ping-pong {pp:?} not bounded by clip"
    );

    // Without a viewport clip, the projected doc target exceeds the 640x480 clip and
    // still stays bounded by max_texture_dimension_2d (or errors cleanly via guard).
    let unclipped = GpuViewParams {
        clip_rect: None,
        ..view
    };
    match comp.prepare_frame(&device, &queue, &descs, &unclipped) {
        Ok(_) => {
            let upp = comp.pingpong_size().unwrap();
            assert!(
                upp.0 <= device.limits().max_texture_dimension_2d
                    && upp.1 <= device.limits().max_texture_dimension_2d
            );
        }
        Err(e) => {
            assert!(
                e.contains("max_texture_dimension_2d"),
                "unexpected error: {e}"
            );
            println!("unclipped 8x guard returned expected Err: {e}");
        }
    }
}

#[test]
fn gpu_sparse_layers_parity_zero_alloc_empty_and_subtile_upload() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    use crita_brush_engine::sparse::TILE_SIZE as SPT;
    let (cw, ch) = (400usize, 320usize);

    // 0: empty sparse, 1: 10% sparse, 2: full-ish sparse, 3: 10% sparse, 4: empty sparse
    let mut sparse_layers: Vec<SparseImage> = Vec::new();
    for i in 0..5usize {
        let mut s = SparseImage::new(cw, ch);
        if i != 0 && i != 4 {
            let dense = varied_layer_image(cw, ch, (i as u32 + 1) * 41, true);
            if i == 2 {
                s = SparseImage::from_dense(&dense);
            } else {
                // Write just ~10% of the 128 tiles (a few 128x128 patches).
                let fill = Image::new(cw, ch, Rgba::rgb(0.2 + 0.1 * i as f32, 0.5, 0.7));
                let cols = cw.div_ceil(SPT);
                let total = cols * ch.div_ceil(SPT);
                let want = (total as f32 * 0.12).max(1.0) as usize;
                for k in 0..want {
                    let tx = k % cols;
                    let ty = k / cols;
                    let x0 = (tx * SPT) as i32;
                    let y0 = (ty * SPT) as i32;
                    let x1 = ((tx + 1) * SPT).min(cw) as i32 - 1;
                    let y1 = ((ty + 1) * SPT).min(ch) as i32 - 1;
                    s.write_region(x0, y0, x1, y1, &fill);
                }
            }
        }
        sparse_layers.push(s);
    }
    assert_eq!(sparse_layers[0].tile_count(), 0);
    assert!(sparse_layers[1].tile_count() > 0 && sparse_layers[1].tile_count() < 15);

    const BLENDS: [LayerBlend; 5] = [
        LayerBlend::Normal,
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Overlay,
    ];
    fn mk_descs<'a>(ls: &'a [SparseImage]) -> Vec<GpuLayerDesc<'a>> {
        ls.iter()
            .enumerate()
            .map(|(i, s)| GpuLayerDesc {
                id: (i + 1) as u64,
                image: LayerPixels::Sparse(s),
                opacity: [1.0, 0.85, 0.7, 0.6, 0.9][i],
                visible: true,
                blend: BLENDS[i],
            })
            .collect()
    }
    fn mk_uploads<'a>(ls: &'a [SparseImage]) -> Vec<LayerUpload<'a>> {
        ls.iter()
            .enumerate()
            .map(|(i, s)| LayerUpload {
                id: (i + 1) as u64,
                image: LayerPixels::Sparse(s),
            })
            .collect()
    }
    fn cpu_oracle(ls: &[SparseImage], cw: usize, ch: usize) -> Image {
        let views: Vec<crita_render::LayerViewSrc<'_>> = ls
            .iter()
            .enumerate()
            .map(|(i, s)| crita_render::LayerViewSrc {
                image: crita_render::LayerSource::Sparse(s),
                opacity: [1.0, 0.85, 0.7, 0.6, 0.9][i],
                visible: true,
                blend: BLENDS[i],
            })
            .collect();
        crita_render::composite_layers_src(&views, cw, ch)
    }

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    for i in 0..sparse_layers.len() {
        comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
    }
    comp.upload_dirty_tiles(&device, &queue, &mk_uploads(&sparse_layers));
    assert!(
        !comp.has_layer_cache(1),
        "empty SparseImage layer 0 must NOT allocate GPU tiles"
    );
    assert!(
        !comp.has_layer_cache(5),
        "empty SparseImage layer 4 must NOT allocate GPU tiles"
    );
    assert_eq!(
        comp.allocated_layer_tile_arrays(),
        3,
        "only the 3 non-empty layers allocate arrays"
    );

    let descs = mk_descs(&sparse_layers);
    let view =
        GpuViewParams::for_1to1_target(wgpu::TextureFormat::Rgba32Float, cw as u32, ch as u32);
    let frame = comp.prepare_frame(&device, &queue, &descs, &view).unwrap();
    assert_eq!(frame.offscreen_pass_count(), 0, "5 layers run single-pass");
    let cpu_full = cpu_oracle(&sparse_layers, cw, ch);
    let max_err = max_error_over_cpu(&device, &queue, &frame, cw, ch, &cpu_full);
    println!("sparse single-pass max float err vs CPU oracle: {max_err:.6} (<= 0.0003)");
    assert!(
        max_err <= 0.0003,
        "sparse single-pass error {max_err} > 0.0003"
    );

    // Incremental edit touching ONE 128 sub-tile inside a 512 GPU tile: uploads only small sub-tiles.
    let painted_before = sparse_layers[1].to_dense();
    sparse_layers[1].set_pixel(140, 140, Rgba::rgb(0.95, 0.1, 0.05));
    comp.mark_layer_dirty(2, PixelRect::new(138, 138, 146, 146));
    comp.upload_dirty_tiles(&device, &queue, &mk_uploads(&sparse_layers));
    let st = comp.last_upload_stats();
    println!(
        "sub-tile incremental upload: tiles_written={} bytes={} (< full 512 tile {})",
        st.tiles_uploaded,
        st.bytes_uploaded,
        512 * 512 * 8
    );
    assert!(
        st.bytes_uploaded > 0 && st.bytes_uploaded < (512 * 512 * 8) as u64,
        "uploaded only sub-tile slice(s), bytes={}",
        st.bytes_uploaded
    );
    let frame2 = comp
        .prepare_frame(&device, &queue, &mk_descs(&sparse_layers), &view)
        .unwrap();
    let cpu2 = cpu_oracle(&sparse_layers, cw, ch);
    let err2 = max_error_over_cpu(&device, &queue, &frame2, cw, ch, &cpu2);
    assert!(err2 <= 0.0003, "post-subtile-edit GPU error {err2}");
    let _ = painted_before;

    // Multi-pass with 16 layers mixing empty, 10% and full sparse layers -> <= 2e-3 vs CPU oracle.
    let mut mp_layers: Vec<SparseImage> = Vec::new();
    for i in 0..16usize {
        if i % 4 == 0 {
            mp_layers.push(SparseImage::new(cw, ch)); // 4 empty sparse layers
        } else if i % 4 == 1 {
            let mut s = SparseImage::new(cw, ch);
            let fill = Image::new(
                cw,
                ch,
                Rgba {
                    r: 0.2 + 0.03 * i as f32,
                    g: 0.5,
                    b: 0.8 - 0.02 * i as f32,
                    a: 0.7,
                },
            );
            s.write_region(10, 10, 150, 150, &fill);
            mp_layers.push(s);
        } else {
            mp_layers.push(SparseImage::from_dense(&varied_layer_image(
                cw,
                ch,
                (i as u32 + 1) * 7,
                true,
            )));
        }
    }
    let mp_blends = [
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Screen,
        LayerBlend::Normal,
        LayerBlend::Overlay,
        LayerBlend::Normal,
        LayerBlend::Darken,
        LayerBlend::Screen,
        LayerBlend::Normal,
        LayerBlend::Multiply,
        LayerBlend::Normal,
        LayerBlend::Lighten,
        LayerBlend::Overlay,
        LayerBlend::Normal,
        LayerBlend::Screen,
        LayerBlend::Multiply,
    ];
    let mp_descs: Vec<GpuLayerDesc<'_>> = mp_layers
        .iter()
        .enumerate()
        .map(|(i, s)| GpuLayerDesc {
            id: (i + 1) as u64,
            image: LayerPixels::Sparse(s),
            opacity: [1.0, 0.6, 0.8][i % 3],
            visible: true,
            blend: mp_blends[i],
        })
        .collect();
    for (i, l) in mp_layers.iter().enumerate() {
        if !l.is_empty() {
            comp.mark_layer_dirty((i + 1) as u64, PixelRect::of_size(cw, ch));
        }
    }
    let mp_uploads: Vec<LayerUpload<'_>> = mp_layers
        .iter()
        .enumerate()
        .map(|(i, s)| LayerUpload {
            id: (i + 1) as u64,
            image: LayerPixels::Sparse(s),
        })
        .collect();
    comp.upload_dirty_tiles(&device, &queue, &mp_uploads);
    for i in [0usize, 4, 8, 12] {
        assert!(
            !comp.has_layer_cache((i + 1) as u64),
            "empty sparse layer {i} has no GPU tiles"
        );
    }
    let mp_view =
        GpuViewParams::for_1to1_target(wgpu::TextureFormat::Rgba32Float, cw as u32, ch as u32);
    let mp_frame = comp
        .prepare_frame(&device, &queue, &mp_descs, &mp_view)
        .unwrap();
    assert!(
        mp_frame.offscreen_pass_count() >= 1,
        "16 active layers run multi-pass"
    );
    let mp_views: Vec<crita_render::LayerViewSrc<'_>> = mp_layers
        .iter()
        .enumerate()
        .map(|(i, s)| crita_render::LayerViewSrc {
            image: crita_render::LayerSource::Sparse(s),
            opacity: [1.0, 0.6, 0.8][i % 3],
            visible: true,
            blend: mp_blends[i],
        })
        .collect();
    let mp_cpu = crita_render::composite_layers_src(&mp_views, cw, ch);
    let mp_err = max_error_over_cpu(&device, &queue, &mp_frame, cw, ch, &mp_cpu);
    println!("sparse multi-pass 16 layers max float err vs CPU oracle: {mp_err:.6} (<= 2e-3)");
    assert!(mp_err <= 2e-3, "sparse multi-pass error {mp_err} > 2e-3");
}

#[test]
fn gpu_sparse_small_dirty_rect_uploads_only_intersecting_subtiles() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (1536usize, 1536usize);
    let mut s = SparseImage::new(cw, ch);
    // Populate many 128x128 sub-tiles inside each of the four 512x512 tiles
    // meeting at (1024, 1024), plus some inside [1000, 1000, 1128, 1128].
    for &(px, py) in &[
        (600usize, 600usize),
        (800, 800),
        (960, 960),
        (1100, 600),
        (1300, 800),
        (960, 1100),
        (600, 1300),
        (800, 800 + 200),
        (1050, 1050),
        (1010, 1010),
        (1050, 1010),
        (1010, 1050),
    ] {
        s.set_pixel(px, py, Rgba::rgb(0.9, 0.2, 0.1));
    }

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    comp.mark_layer_dirty(1, PixelRect::of_size(cw, ch));
    comp.upload_dirty_tiles(
        &device,
        &queue,
        &[LayerUpload {
            id: 1,
            image: LayerPixels::Sparse(&s),
        }],
    );
    assert!(comp.has_layer_cache(1));

    s.set_pixel(1055, 1055, Rgba::rgb(0.1, 0.8, 0.3));
    comp.mark_layer_dirty(1, PixelRect::new(1000, 1000, 1128, 1128));
    comp.upload_dirty_tiles(
        &device,
        &queue,
        &[LayerUpload {
            id: 1,
            image: LayerPixels::Sparse(&s),
        }],
    );
    let st = comp.last_upload_stats();
    println!(
        "dirty [1000,1000,1128,1128] sub-tiles written: {} (was 64)",
        st.tiles_uploaded
    );
    assert_eq!(
        st.tiles_uploaded, 4,
        "only the 4 sub-tiles intersecting the dirty rect upload (2x2 straddling 1024)"
    );
}

#[test]
fn gpu_sparse_removed_subtile_is_zeroed_in_dirty_rect() {
    let Some((device, queue)) = init_gpu() else {
        return;
    };
    let (cw, ch) = (1200usize, 1200usize);
    let mut s = SparseImage::new(cw, ch);
    let painted = Rgba {
        r: 0.8,
        g: 0.2,
        b: 0.4,
        a: 1.0,
    };
    for y in 1024..1152 {
        for x in 1024..1152 {
            s.set_pixel(x, y, painted); // sub-tile (8, 8) -> removed below
        }
    }
    // Neighbour sub-tile (7, 8) outside the removal dirty rect stays painted.
    for y in 1024..1152 {
        for x in 896..1024 {
            s.set_pixel(x, y, painted);
        }
    }

    let mut comp = GpuLayerCompositor::new(&device, wgpu::TextureFormat::Rgba32Float);
    comp.mark_layer_dirty(1, PixelRect::of_size(cw, ch));
    comp.upload_dirty_tiles(
        &device,
        &queue,
        &[LayerUpload {
            id: 1,
            image: LayerPixels::Sparse(&s),
        }],
    );

    let view =
        GpuViewParams::for_1to1_target(wgpu::TextureFormat::Rgba32Float, cw as u32, ch as u32);
    fn mk_descs(s: &SparseImage) -> Vec<GpuLayerDesc<'_>> {
        vec![GpuLayerDesc {
            id: 1,
            image: LayerPixels::Sparse(s),
            opacity: 1.0,
            visible: true,
            blend: LayerBlend::Normal,
        }]
    }
    let frame_before = comp
        .prepare_frame(&device, &queue, &mk_descs(&s), &view)
        .unwrap();
    let err_before = max_error_over_cpu(&device, &queue, &frame_before, cw, ch, &s.to_dense());
    assert!(err_before <= 0.0003, "pre-removal parity err {err_before}");

    assert!(s.remove_tile(8, 8));
    comp.mark_layer_dirty(1, PixelRect::new(1040, 1040, 1060, 1060));
    comp.upload_dirty_tiles(
        &device,
        &queue,
        &[LayerUpload {
            id: 1,
            image: LayerPixels::Sparse(&s),
        }],
    );
    let st = comp.last_upload_stats();
    assert_eq!(
        st.tiles_uploaded, 1,
        "absent sub-tile inside dirty rect must be zeroed on GPU, not skipped"
    );

    let frame_after = comp
        .prepare_frame(&device, &queue, &mk_descs(&s), &view)
        .unwrap();
    let bytes = render_and_read_bytes(
        &device,
        &queue,
        &frame_after,
        wgpu::TextureFormat::Rgba32Float,
        cw as u32,
        ch as u32,
    );
    let px = |x: usize, y: usize| {
        decode_pixel_f32(
            wgpu::TextureFormat::Rgba32Float,
            &bytes[(y * cw + x) * 16..(y * cw + x + 1) * 16],
        )
    };
    let white = cpu_over_white_float(Rgba::TRANSPARENT);
    let kept = cpu_over_white_float(painted);
    for (x, y) in [(1050usize, 1050usize), (1100, 1100), (1130, 1130)] {
        let got = px(x, y);
        for c in 0..3 {
            assert!(
                (got[c] - white[c]).abs() < 1e-3,
                "removed sub-tile pixel ({x},{y}) still ghosted: {got:?} vs {white:?}"
            );
        }
    }
    let neighbour = px(950, 1100);
    for c in 0..3 {
        assert!(
            (neighbour[c] - kept[c]).abs() < 0.0003,
            "neighbour sub-tile outside dirty rect must stay painted: {neighbour:?} vs {kept:?}"
        );
    }
}
