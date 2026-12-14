//! Diagnostic dumps: write the canvas (and window) pixels to `target/tmp` for
//! offline inspection.

use eframe::egui;

use crita_brush_engine::Image;

/// Directory diagnostics are written to: `<workspace>/target/tmp`. Derived
/// from the crate's manifest dir (the workspace member), so it does not depend
/// on the process' working directory.
pub(crate) fn dump_dir() -> std::path::PathBuf {
    // `crates/ui-egui` → `crates` → workspace root.
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    workspace.join("target").join("tmp")
}

/// Writes `stem` as both `target/tmp/<stem>.ppm` (binary P6, exact) and
/// `target/tmp/<stem>.png` (opens directly in any image viewer — no `sips`
/// needed). The PPM is the byte-exact diagnostic; the PNG is a convenience
/// copy of the same pixels. Both paths are logged to stderr.
pub(crate) fn write_dumps(
    stem: &str,
    width: usize,
    height: usize,
    rgb: impl Iterator<Item = [u8; 3]> + Clone,
) {
    let dir = dump_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("dump {}: {e}", dir.display());
        return;
    }
    write_ppm(&dir.join(format!("{stem}.ppm")), width, height, rgb.clone());
    write_png(&dir.join(format!("{stem}.png")), width, height, rgb);
}

/// Writes a binary PPM (P6) with no external dep.
pub(crate) fn write_ppm(
    path: &std::path::Path,
    width: usize,
    height: usize,
    rgb: impl Iterator<Item = [u8; 3]>,
) {
    let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
    for p in rgb {
        out.extend_from_slice(&p);
    }
    match std::fs::write(path, out) {
        Ok(()) => eprintln!("dump: {}", path.display()),
        Err(e) => eprintln!("dump {}: {e}", path.display()),
    }
}

/// Writes an RGB8 PNG via the `png` crate (a small, well-tested encoder, same
/// as the `image` crate uses). Any image viewer can open it.
pub(crate) fn write_png(
    path: &std::path::Path,
    width: usize,
    height: usize,
    rgb: impl Iterator<Item = [u8; 3]>,
) {
    let mut data = Vec::with_capacity(width * height * 3);
    for p in rgb {
        data.extend_from_slice(&p);
    }
    let file = match std::fs::File::create(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("dump {}: {e}", path.display());
            return;
        }
    };
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    match encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&data))
    {
        Ok(()) => eprintln!("dump: {}", path.display()),
        Err(e) => eprintln!("dump {}: {e}", path.display()),
    }
}

/// File stem of the canvas dump. Tests use their own stem so they never
/// overwrite or delete the dump of a running app (or of each other).
pub(crate) fn canvas_dump_stem() -> &'static str {
    if cfg!(test) {
        "crita-canvas-test"
    } else {
        "crita-canvas"
    }
}

pub(crate) fn dump_canvas(image: &Image) {
    let rgb = image.data.iter().map(|p| {
        let c = |v: f32| ((v * p.a + (1.0 - p.a)).clamp(0.0, 1.0) * 255.0) as u8;
        [c(p.r), c(p.g), c(p.b)]
    });
    write_dumps(canvas_dump_stem(), image.width, image.height, rgb);
}

pub(crate) fn request_window_dump(ctx: &egui::Context) {
    ctx.request_screenshot(|image| {
        let rgb = image.pixels.iter().map(|p| [p.r(), p.g(), p.b()]);
        write_dumps("crita-window", image.width(), image.height(), rgb);
    });
}
