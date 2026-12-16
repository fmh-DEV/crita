//! Reusable `AssetPicker`: a modal window with a search field, a thumbnail grid
//! of the brush-tip/texture catalog, tags, and Import / Rescan actions.
//!
//! It is the only widget that turns a catalog entry into engine data: on select
//! it calls `BrushAssets` (lazy decode) and returns the picked `(id, name,
//! spacing)` to the caller, which binds it into `PixelBrushParams`. It never
//! touches the paint hot path and never decodes pixels for the grid — thumbnails
//! are 48 px previews cached per `AssetId` in an `egui::TextureHandle`.
//!
//! ## Non-blocking
//!
//! Scan/import run synchronously but are bounded (header-only scan; one file on
//! import) and produce only metadata, so they never stall a frame on a large
//! library. Decoding a full bitmap happens once, lazily, on selection.

use std::collections::HashMap;
use std::path::Path;

use crita_assets::{AssetId, BrushAssetKind};
use crita_brush_engine::BrushApplication;
use eframe::egui;

use crate::brush_assets::BrushAssets;
use crate::i18n::t;

const THUMB_SIDE: u32 = 48;

/// One picker's UI state (each picker instance is independent).
pub(crate) struct AssetPicker {
    kind: BrushAssetKind,
    open: bool,
    query: String,
    /// Active tag filter (`None` = all).
    tag: Option<String>,
    /// Typed import path.
    import_path: String,
    /// Last rescan/import result, shown as a status line.
    status: Option<String>,
    /// Cached thumbnails, keyed by asset id (decoded once, reused).
    thumbs: HashMap<AssetId, egui::TextureHandle>,
}

impl Default for AssetPicker {
    /// A closed, empty brush-tip picker (used to `mem::take` for a swap).
    fn default() -> Self {
        AssetPicker::for_tips()
    }
}

impl AssetPicker {
    pub(crate) fn new(kind: BrushAssetKind) -> Self {
        AssetPicker {
            kind,
            open: false,
            query: String::new(),
            tag: None,
            import_path: String::new(),
            status: None,
            thumbs: HashMap::new(),
        }
    }

    pub(crate) fn for_tips() -> Self {
        AssetPicker::new(BrushAssetKind::PredefinedTip)
    }

    pub(crate) fn for_textures() -> Self {
        AssetPicker::new(BrushAssetKind::Pattern)
    }

    pub(crate) fn open(&mut self) {
        self.open = true;
    }

    fn title(&self) -> String {
        match self.kind {
            BrushAssetKind::Pattern => t("Choose texture"),
            _ => t("Choose brush tip"),
        }
    }

    /// Shows the picker (only when open). Returns the picked entry
    /// `(id, name, suggested_spacing)` when the user selects one.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        assets: &mut BrushAssets,
        application: BrushApplication,
    ) -> Option<(AssetId, String, Option<f32>)> {
        let _ = application;
        if !self.open {
            return None;
        }
        let mut picked: Option<(AssetId, String, Option<f32>)> = None;
        let mut open = self.open;
        let title = self.title();
        egui::Window::new(title)
            .id(egui::Id::unique(("asset_picker", self.kind.folder())))
            .open(&mut open)
            .resizable(true)
            .default_size([520.0, 460.0])
            .collapsible(false)
            .show(ctx, |ui| {
                self.body(ui, assets, &mut picked);
            });
        self.open = open;
        if picked.is_some() {
            self.open = false;
        }
        picked
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        assets: &mut BrushAssets,
        picked: &mut Option<(AssetId, String, Option<f32>)>,
    ) {
        // Search + actions.
        ui.horizontal(|ui| {
            ui.label(t("Search"));
            ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(t("name or tag")));
            if ui.button(t("Rescan")).clicked() {
                let added = assets.rescan();
                self.status = Some(format!("{} {}", t("found"), assets.total()));
                let _ = added;
                // Drop thumbnails so a changed catalog re-decodes.
                self.thumbs.clear();
            }
            if ui
                .button(t("Import…"))
                .on_hover_text(t("Index a .gbr/.gih/.pat/.png file (path field below)"))
                .clicked()
            {
                let path = Path::new(self.import_path.trim()).to_path_buf();
                if let Some(id) = assets.import_file(&path) {
                    let name = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Imported")
                        .to_owned();
                    let sp = assets.suggested_spacing(&id);
                    *picked = Some((id, name, sp));
                } else {
                    self.status = Some(t("Could not import that file"));
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(t("Import path"));
            ui.add(
                egui::TextEdit::singleline(&mut self.import_path)
                    .hint_text("/path/to/file.gbr")
                    .desired_width(300.0),
            );
        });
        // Tag chips.
        let tags = assets.tags(self.kind);
        if !tags.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(self.tag.is_none(), t("All")).clicked() {
                    self.tag = None;
                }
                for tag in tags.iter().take(12) {
                    let active = self.tag.as_deref() == Some(tag.as_str());
                    if ui.selectable_label(active, tag).clicked() {
                        self.tag = if active { None } else { Some(tag.clone()) };
                    }
                }
            });
        }
        if let Some(status) = &self.status {
            ui.label(egui::RichText::new(status).small().weak());
        }
        ui.separator();

        let entries = assets.list(self.kind, &self.query, self.tag.as_deref());
        if entries.is_empty() {
            ui.label(t(
                "No assets found. Set CRITA_ASSETS_DIR / CRITA_KRITA_DIR or use Import.",
            ));
            return;
        }
        egui::ScrollArea::vertical()
            .max_height(340.0)
            .show(ui, |ui| {
                egui::Grid::new(("asset_grid", self.kind.folder()))
                    .num_columns(4)
                    .spacing([8.0, 8.0])
                    .show(ui, |ui| {
                        for (i, entry) in entries.iter().enumerate() {
                            let tex = self.thumb(ui.ctx(), assets, &entry.id);
                            let resp = ui.vertical(|ui| {
                                // A missing thumbnail (corrupt asset) shows a blank box.
                                let size = egui::vec2(THUMB_SIDE as f32, THUMB_SIDE as f32);
                                let r = match &tex {
                                    Some(h) => ui.add(
                                        egui::Image::new(h)
                                            .fit_to_exact_size(size)
                                            .sense(egui::Sense::click()),
                                    ),
                                    None => ui.add_sized(size, egui::Label::new("")),
                                };
                                ui.label(egui::RichText::new(&entry.name).small());
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} [{}]",
                                        entry.origin,
                                        entry.format.extension()
                                    ))
                                    .small()
                                    .weak(),
                                );
                                r
                            });
                            let r = resp.inner;
                            let hover = format!(
                                "{} × {} — {}\n{}",
                                entry.width,
                                entry.height,
                                entry.origin,
                                entry.tags.join(", ")
                            );
                            let r = r.on_hover_text(hover);
                            if r.clicked() {
                                *picked = Some((
                                    entry.id.clone(),
                                    entry.name.clone(),
                                    entry.suggested_spacing,
                                ));
                            }
                            if (i + 1) % 4 == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });
    }

    /// Returns the (cached) thumbnail texture for `id`, decoding it once.
    fn thumb(
        &mut self,
        ctx: &egui::Context,
        assets: &mut BrushAssets,
        id: &AssetId,
    ) -> Option<egui::TextureHandle> {
        if let Some(h) = self.thumbs.get(id) {
            return Some(h.clone());
        }
        let th = assets.thumbnail(id, THUMB_SIDE)?;
        // RGBA8 → egui ColorImage.
        let mut pixels = Vec::with_capacity(th.rgba.len() / 4);
        for p in th.rgba.as_chunks::<4>().0 {
            pixels.push(egui::Color32::from_rgba_unmultiplied(
                p[0], p[1], p[2], p[3],
            ));
        }
        let img = egui::ColorImage::new([THUMB_SIDE as usize, THUMB_SIDE as usize], pixels);
        let handle = ctx.load_texture(
            format!("asset-thumb-{}", id.as_str()),
            img,
            egui::TextureOptions::LINEAR,
        );
        self.thumbs.insert(id.clone(), handle.clone());
        Some(handle)
    }
}
