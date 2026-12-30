//! crita-ui-egui — refined egui/eframe shell for Crita.
//!
//! GUI crate: it may depend on the core crates (brush engine, document,
//! workspace), never the reverse (golden rule 1). The dock manager and app
//! runtime come from craft (ADR-0007); `panels` is Crita's panel registry
//! and `app` wires the shell. Layout follows CSP Studio Mode (ADR-0003).

pub mod app;
pub mod asset_manager;
pub mod brush_assets;
pub mod brush_editor;
pub mod canvas;
pub(crate) mod canvas_wgpu;
pub mod color_panel;
pub mod i18n;
pub mod panels;
pub mod widgets;
pub mod window;

pub use app::CritaApp;

/// Runs the native Crita application window (canonical shell entry point).
pub fn run() -> eframe::Result<()> {
    run_with_initial_file(None)
}

/// Runs the shell and opens `initial_file` (a `.crita` path) on startup if given.
pub fn run_with_initial_file(initial_file: Option<std::path::PathBuf>) -> eframe::Result<()> {
    let decision = window::decide();
    let options = window::native_options(&decision);
    eframe::run_native(
        "crita",
        options,
        Box::new(move |cc| {
            let mut app = CritaApp::with_decision(cc, decision);
            if let Some(path) = initial_file {
                app.open_document_path_cmd(path);
            }
            Ok(Box::new(app))
        }),
    )
}
