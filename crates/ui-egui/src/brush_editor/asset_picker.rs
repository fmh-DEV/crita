//! Reusable `AssetPicker`: a `craft` [`Popover`] anchored to the `Choose tip…` /
//! `Choose texture…` button, with a `craft` search field, tag chips, a `Tile`
//! grid of the brush-tip/texture catalog, and Rescan / Import actions.
//!
//! It follows the PhotoCraft picker pattern: the button opens a non-modal
//! popover hung from itself (`opened_by`), dismissed by `Esc`, a press outside
//! or a pick. Import uses the **native OS file picker** (`craft::dialogs` via
//! the host's `Files` service) — the app queues the request and applies the
//! answer on a later frame; the picker never blocks the UI thread.
//!
//! It is the only widget that turns a catalog entry into engine data: on select
//! it hands the caller `(id, name, spacing)`, which binds the `SampledTip`. It
//! never touches the paint hot path and never decodes pixels for the grid —
//! thumbnails are 48 px previews cached per `AssetId` in an `egui::TextureHandle`.

use std::collections::HashMap;

use craft::behavior::overlay::{Align, Side};
use craft::ui::buttons::Button;
use craft::ui::contract::overlay::{Anchor, Place, SizeLimits};
use craft::ui::contract::{Bind, Props as _, SaveKey, Show as _, ShowContainer as _, Sizing};
use craft::ui::list::ThumbAspect;
use craft::ui::popover::Popover;
use craft::ui::text::TextField;
use craft::ui::tile_grid::Tile;
use crita_assets::{AssetId, BrushAssetKind};
use crita_brush_engine::BrushApplication;
use eframe::egui;

use crate::brush_assets::BrushAssets;
use crate::i18n::t;

const THUMB_SIDE: u32 = 48;

/// A request to import a file of `kind` through the native OS picker. The app
/// turns this into a `host.files().pick(..)` and applies the answer next frame.
pub(crate) struct ImportRequest {
    pub kind: BrushAssetKind,
}

/// One picker's UI state (each picker instance is independent).
pub(crate) struct AssetPicker {
    kind: BrushAssetKind,
    open: bool,
    query: String,
    /// Active tag filter (`None` = all).
    tag: Option<String>,
    /// Last import error, shown inline (`craft`-styled status line).
    error: Option<String>,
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
            error: None,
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

    /// Test-only: whether the popover is showing.
    #[cfg(test)]
    pub(crate) fn is_open_for_test(&self) -> bool {
        self.open
    }

    /// Surfaces an import failure inline (set by the app when the native picker
    /// answers with an invalid file).
    #[allow(dead_code)]
    pub(crate) fn set_error(&mut self, msg: impl Into<String>) {
        self.error = Some(msg.into());
    }

    /// The kinds this picker lists: a texture picker shows both `Pattern` and
    /// `PaperTexture`; a tip picker shows `BrushTip`.
    fn listed_kinds(&self) -> Vec<crita_assets::AssetKind> {
        use crita_assets::AssetKind;
        match self.kind {
            AssetKind::Pattern | AssetKind::PaperTexture => {
                vec![AssetKind::Pattern, AssetKind::PaperTexture]
            }
            k => vec![k],
        }
    }

    fn title(&self) -> String {
        match self.kind {
            BrushAssetKind::Pattern => t("Choose texture"),
            _ => t("Choose brush tip"),
        }
    }

    /// The save key for the popover's remembered size (per kind, distinct).
    fn save_key(&self) -> SaveKey {
        SaveKey::named(format!("crita.assets.{}", self.kind.folder()))
    }

    /// Shows the picker as a `craft` popover anchored to `opener` (the button
    /// that opened it). Returns the picked entry `(id, name, spacing)` when the
    /// user selects one, or an [`ImportRequest`] when they ask for a native pick.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        opener: &egui::Response,
        assets: &mut BrushAssets,
        _application: BrushApplication,
    ) -> PickerAction {
        let mut action = PickerAction::None;
        let title = self.title();
        let key = self.save_key();
        // Bind the popover to a local copy of `open`: it is written back after,
        // so the body closure can still take `&mut self`.
        let mut open = self.open;
        Popover::new(title, Bind::bound(&mut open))
            .opened_by(opener)
            .resizable(true)
            .remember(key)
            .overlay(|o| {
                o.place(Place::anchored(Anchor::Response, Side::Below, Align::Start))
                    .size(egui::vec2(540.0, 470.0))
                    .size_limits(SizeLimits::new(
                        egui::vec2(320.0, 240.0),
                        egui::vec2(900.0, 820.0),
                    ))
            })
            .show(ui, |ui, _| {
                action = self.body(ui, assets);
            });
        // A pick (or Import) closes the popover; `Esc` / press-outside already
        // wrote `false` into `open`.
        if !matches!(action, PickerAction::None) {
            open = false;
        }
        self.open = open;
        if self.open {
            PickerAction::None
        } else {
            action
        }
    }

    fn body(&mut self, ui: &mut egui::Ui, assets: &mut BrushAssets) -> PickerAction {
        let mut action = PickerAction::None;

        // Search field (craft) filling the width.
        let mut query = std::mem::take(&mut self.query);
        let field =
            TextField::search(t("Search"), Bind::bound(&mut query)).sizing(Sizing::FillWidth);
        field.show(ui);
        self.query = query;

        // Actions row: Rescan + Import (native OS picker via craft::dialogs).
        ui.horizontal(|ui| {
            if Button::new(t("Rescan")).show(ui).clicked() {
                assets.rescan();
                // The catalog changed; drop cached thumbnails so they re-decode.
                self.thumbs.clear();
                self.error = None;
            }
            if Button::new(t("Import…"))
                .tooltip(t("Pick a .gbr/.gih/.png (tip) or .pat/.png (texture) file"))
                .show(ui)
                .clicked()
            {
                action = PickerAction::Import(ImportRequest { kind: self.kind });
            }
            let kinds = self.listed_kinds();
            let count = assets
                .list_kinds(&kinds, &self.query, self.tag.as_deref())
                .len();
            ui.label(egui::RichText::new(format!("{count} {}", t("found"))).weak());
        });

        // Tag filter chips (craft selectable buttons).
        let tags = assets.tags(self.kind);
        if !tags.is_empty() {
            let mut new_tag: Option<Option<String>> = None;
            ui.horizontal_wrapped(|ui| {
                if Button::new(t("All"))
                    .selected(self.tag.is_none())
                    .show(ui)
                    .clicked()
                {
                    new_tag = Some(None);
                }
                for tag in tags.iter().take(12) {
                    let active = self.tag.as_deref() == Some(tag.as_str());
                    if Button::new(tag.clone()).selected(active).show(ui).clicked() {
                        new_tag = Some(if active { None } else { Some(tag.clone()) });
                    }
                }
            });
            if let Some(t) = new_tag {
                self.tag = t;
            }
        }
        if let Some(err) = &self.error {
            crate::widgets::notice_error(ui, err);
        }

        let kinds = self.listed_kinds();
        let entries = assets.list_kinds(&kinds, &self.query, self.tag.as_deref());
        if entries.is_empty() {
            ui.label(t(
                "No assets found. Set CRITA_ASSETS_DIR / CRITA_KRITA_DIR or use Import.",
            ));
            return action;
        }
        // Clone the light metadata so the borrow of `assets` ends before we
        // decode thumbnails (which needs `assets` again) inside the grid.
        let entries: Vec<_> = entries
            .into_iter()
            .map(|e| {
                (
                    e.id,
                    e.name,
                    e.origin,
                    e.format,
                    e.width,
                    e.height,
                    e.suggested_spacing,
                    e.tags,
                )
            })
            .collect();
        // A wrapping grid of craft `Tile`s (picture + caption), each clickable.
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, name, origin, format, width, height, suggested_spacing, tags) in &entries {
                    let tex = self.thumb(ui.ctx(), assets, id);
                    let selected = self.tag.as_deref() == Some(origin.as_str());
                    let mut tile = Tile::new(name.clone())
                        .thumb(ThumbAspect::SQUARE, move |cx, rect| {
                            if let Some(h) = &tex {
                                cx.picture(
                                    h.id(),
                                    rect,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                    0.0,
                                );
                            }
                        })
                        .detail(format!("{} [{}]", origin.as_str(), format.extension()));
                    if selected {
                        tile = tile.selected(true);
                    }
                    let out = tile.show(ui);
                    let hover = format!("{width} × {height}\n{}", tags.join(", "));
                    let clicked = craft::ui::contract::clicked(&out.response);
                    out.response.on_hover_text(hover);
                    if clicked {
                        action = PickerAction::Picked(PickedAsset {
                            id: id.clone(),
                            name: name.clone(),
                            suggested_spacing: *suggested_spacing,
                        });
                    }
                }
            });
        });
        action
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

/// The asset the user picked from the grid.
pub(crate) struct PickedAsset {
    pub id: AssetId,
    pub name: String,
    pub suggested_spacing: Option<f32>,
}

/// What a picker pass produced.
pub(crate) enum PickerAction {
    /// Nothing this pass.
    None,
    /// The user selected `asset` (the caller binds it and the popover closes).
    Picked(PickedAsset),
    /// The user asked for the native file picker (the app queues it).
    Import(ImportRequest),
}
