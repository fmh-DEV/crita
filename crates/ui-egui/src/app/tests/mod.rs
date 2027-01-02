//! Tests for the app shell.

// Shared imports for the test submodules.
mod prelude {
    pub(crate) use super::verify_ppm_header;
    pub(crate) use crate::app::diagnostics::{canvas_dump_stem, dump_dir, write_dumps};
    pub(crate) use crate::app::state::{CritaApp, DocPreset, Tool};
    pub(crate) use craft::theme::Srgba;
    pub(crate) use crita_brush_engine::Surface as _;
    pub(crate) use crita_brush_engine::{Image, Rgba, Stabilization, StrokeCommand};
    pub(crate) use eframe::egui;
    pub(crate) use std::time::{Duration, Instant};
}

#[cfg(test)]
pub(crate) fn verify_ppm_header(bytes: &[u8], width: usize, height: usize) -> Result<(), String> {
    // Parse the four header tokens, honoring `#` comments like netpbm.
    let mut pos = 0;
    let mut tokens: Vec<&[u8]> = Vec::new();
    let len = bytes.len();
    while tokens.len() < 4 {
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < len && bytes[pos] == b'#' {
            while pos < len && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let start = pos;
        while pos < len && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return Err("header truncado".into());
        }
        tokens.push(&bytes[start..pos]);
    }
    pos += 1; // single whitespace separating the header from the raster
    if tokens[0] != b"P6" {
        return Err(format!("magic não é P6: {:?}", tokens[0]));
    }
    let parse = |t: &[u8]| {
        std::str::from_utf8(t)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
    };
    if parse(tokens[1]) != Some(width) || parse(tokens[2]) != Some(height) {
        return Err(format!(
            "dimensões no header != {width}×{height}: {:?} {:?}",
            tokens[1], tokens[2]
        ));
    }
    if parse(tokens[3]) != Some(255) {
        return Err(format!("maxval != 255: {:?}", tokens[3]));
    }
    let expected = pos + width * height * 3;
    if bytes.len() != expected {
        return Err(format!(
            "tamanho {} != esperado {} (header {pos} + {}×{}×3)",
            bytes.len(),
            expected,
            width,
            height
        ));
    }
    Ok(())
}

mod a4_pipeline_bench;
mod command_tests;
mod core_shell;
mod layers_merge_review;
mod layers_stack;
mod liquify;
mod outline;
mod strokes_undo;
mod tools_ui;
