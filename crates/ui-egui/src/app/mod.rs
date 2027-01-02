//! The Crita app shell: state (`state`), the brush tool (`tool`), the dock
//! wiring (`dock`), diagnostic dumps (`diagnostics`), the command catalog
//! (`commands`, ADR-0026) and tests.

mod assets_io;
mod commands;
mod diagnostics;
mod doc_io;
mod dock;
pub(crate) mod file_import;
pub(crate) mod layers;
mod liquify;
pub(crate) mod outline;
mod panels;
mod state;
mod stroke;
#[cfg(test)]
mod tests;
mod tool;
mod tool_settings;

pub(crate) use state::Tool;
pub use state::{CritaApp, DocPreset};
