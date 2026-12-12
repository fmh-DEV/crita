//! The Crita app shell: state (`state`), the brush tool (`tool`), the dock
//! wiring (`dock`), diagnostic dumps (`diagnostics`) and tests.

mod diagnostics;
mod dock;
mod state;
#[cfg(test)]
mod tests;
mod tool;

pub use state::{CritaApp, DocPreset};
