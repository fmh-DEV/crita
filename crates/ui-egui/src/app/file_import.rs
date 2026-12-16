//! Native asset import through `craft::dialogs` (the OS file picker).
//!
//! The UI never blocks: clicking Import queues a `PickRequest` through the
//! host's shared [`Files`](craft::host::Files) service and records the ticket.
//! Each frame the app pumps the [`FilePanels`] (with the eframe window as
//! parent) and, when a ticket answers, hands the chosen path back to the app —
//! which indexes it (`BrushAssets::import_file`) or installs a pack
//! (`BrushAssets::import_bundle`) and selects it, or reports an inline error.
//!
//! This module knows nothing about `BrushAssets`; it only asks the OS for a
//! path and returns it, so the import is headless-testable.

use std::path::PathBuf;
use std::sync::Arc;

pub(crate) use craft::dialogs::service::FilePanels;
use craft::host::Wake;
use craft::host::{Files, PickId, PickRequest, Picked};
use eframe::egui;

/// What the user is importing, so the answer is routed correctly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImportTarget {
    /// A single asset file from the Asset Manager (`.gbr`/`.gih`/`.pat`/`.png`/
    /// `.kpp`).
    File,
    /// A Krita `.bundle` pack.
    Bundle,
    /// A file picked from a BrushEditor picker (tip/texture); on success it is
    /// applied to the active brush immediately. Carries the wanted catalog kind.
    BrushPicker(crita_assets::AssetKind),
}

impl ImportTarget {
    fn extensions(self) -> (&'static [&'static str], &'static str) {
        match self {
            ImportTarget::File => (&["gbr", "gih", "pat", "png", "kpp"], "Import asset"),
            ImportTarget::Bundle => (&["bundle"], "Import .bundle"),
            ImportTarget::BrushPicker(kind) => match kind {
                crita_assets::AssetKind::Pattern
                | crita_assets::AssetKind::PaperTexture
                | crita_assets::AssetKind::Tone => (&["pat", "png"], "Import texture"),
                crita_assets::AssetKind::BrushPreset => (&["kpp", "json"], "Import preset"),
                _ => (&["gbr", "gih", "png"], "Import brush tip"),
            },
        }
    }
}

/// The panels + service pair for the native picker (built once at startup).
pub(crate) fn build_service(ctx: &egui::Context) -> (Arc<dyn Files>, FilePanels) {
    let ctx = ctx.clone();
    let wake = Wake::new(move || ctx.request_repaint());
    let (service, panels) = craft::dialogs::service::FileService::new(wake);
    (Arc::new(service), panels)
}

/// Queues a native "open one file" pick for `target`, returning its ticket.
pub(crate) fn queue_pick(files: &dyn Files, target: ImportTarget) -> PickId {
    let (exts, title) = target.extensions();
    files.pick(
        PickRequest::open("crita-assets")
            .title(title)
            .filter("Assets", exts),
    )
}

/// Pumps the panels (must run every frame on the main thread) with the window
/// as parent so the native sheets attach correctly.
pub(crate) fn pump(panels: &mut FilePanels, frame: &mut eframe::Frame) {
    if let Some(window) = frame.winit_window() {
        panels.pump(Some(window));
    }
}

/// Reads finished picks: answered tickets yield `Ok(path)`, a cancelled/invalid
/// answer yields `Err(message)`. Unanswered tickets stay in `pending`.
pub(crate) fn collect(
    files: &dyn Files,
    pending: &mut Vec<(PickId, ImportTarget)>,
) -> Vec<(ImportTarget, Result<PathBuf, String>)> {
    let mut done = Vec::new();
    let mut still_open = Vec::new();
    for (id, target) in pending.drain(..) {
        match files.take_answer(id) {
            None => still_open.push((id, target)),
            Some(Picked::Paths(paths)) => match paths.into_iter().next() {
                Some(p) => done.push((target, Ok(p))),
                None => done.push((target, Err("No file chosen".to_owned()))),
            },
            Some(_) => {}
        }
    }
    *pending = still_open;
    done
}
