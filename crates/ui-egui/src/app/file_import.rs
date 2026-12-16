//! Native asset import through `craft::dialogs` (the OS file picker).
//!
//! The picker UI never blocks: clicking Import queues a `PickRequest` through
//! the host's shared [`Files`](craft::host::Files) service and records the
//! ticket. Each frame the app pumps the [`FilePanels`] (with the eframe window
//! as parent) and, when a ticket answers, indexes the chosen file with
//! `BrushAssets::import_file` and selects it — or reports an inline error.
//!
//! This module is the app-side glue only; the editor exposes a headless,
//! dialog-free `pending_import` request that this module fulfils.

use std::path::PathBuf;
use std::sync::Arc;

pub(crate) use craft::dialogs::service::FilePanels;
use craft::host::Wake;
use craft::host::{Files, PickId, PickRequest, Picked};
use eframe::egui;

use crate::brush_assets::{BrushAssets, CatalogKind};

/// The panels + service pair for the native picker (built once at startup).
pub(crate) fn build_service(ctx: &egui::Context) -> (Arc<dyn Files>, FilePanels) {
    let ctx = ctx.clone();
    let wake = Wake::new(move || ctx.request_repaint());
    let (service, panels) = craft::dialogs::service::FileService::new(wake);
    (Arc::new(service), panels)
}

/// Queues a native "open one file" pick for `kind`, returning its ticket. The
/// extensions offered are the ones the asset kind accepts.
pub(crate) fn queue_pick(files: &dyn Files, kind: CatalogKind) -> PickId {
    let exts: &[&str] = match kind {
        CatalogKind::PredefinedTip => &["gbr", "gih", "png"],
        CatalogKind::Pattern => &["pat", "png"],
        _ => &["png"],
    };
    let title = match kind {
        CatalogKind::Pattern => "Import texture",
        _ => "Import brush tip",
    };
    files.pick(
        PickRequest::open("crita-assets")
            .title(title)
            .filter("Assets", exts),
    )
}

/// Pumps the panels (must run every frame on the main thread) with the window
/// as parent so the native sheets attach correctly.
pub(crate) fn pump(panels: &mut FilePanels, frame: &mut eframe::Frame) {
    // The window handle is `Send + Sync + HasWindowHandle + HasDisplayHandle`
    // when winit exposes it; without one the dialog shows free-standing.
    if let Some(window) = frame.winit_window() {
        panels.pump(Some(window));
    }
}

/// Reads finished picks, indexing each answered file and handing back the
/// `(kind, imported_asset_id)` for the app to select. Unanswered tickets stay in
/// `pending`. Errors on a chosen-but-invalid file come back as `Err(message)`.
pub(crate) fn collect(
    files: &dyn Files,
    pending: &mut Vec<(PickId, CatalogKind)>,
    assets: &mut BrushAssets,
) -> Vec<Result<(CatalogKind, crita_assets::AssetId), (CatalogKind, String)>> {
    let mut done = Vec::new();
    let mut still_open = Vec::new();
    for (id, kind) in pending.drain(..) {
        match files.take_answer(id) {
            None => still_open.push((id, kind)),
            Some(Picked::Paths(paths)) => {
                let path: Option<PathBuf> = paths.into_iter().next();
                match path {
                    Some(p) => match assets.import_file(&p) {
                        Some(asset_id) => done.push(Ok((kind, asset_id))),
                        None => done.push(Err((kind, format!("Could not read {}", p.display())))),
                    },
                    None => done.push(Err((kind, "No file chosen".to_owned()))),
                }
            }
            // Cancelled or an unsupported answer: silently dropped.
            Some(_) => {}
        }
    }
    *pending = still_open;
    done
}
