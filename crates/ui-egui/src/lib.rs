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
pub mod color_panel;
pub mod i18n;
pub mod panels;
pub mod widgets;
pub mod window;

pub use app::CritaApp;
