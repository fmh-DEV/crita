//! CSP-style `Asset Manager` dock panel.
//!
//! A full asset browser on the `crita-assets` catalog + libraries, using only
//! `craft` components (`TextField::search`, `Button`, `Tile`, `ThumbnailSlider`,
//! `Popover`) — no raw `egui::Window`, no manual file-path field. Its layout:
//!
//! ```text
//! [ search ............ ] [Import File…] [Import .bundle…] [Rescan]
//! +-----------------+----------------------------------------------+
//! | categories      | tile grid (zoomable)                         |
//! | libraries(+tog) |                                              |
//! | origins / tags  +----------------------------------------------+
//! |                 | inspector: thumb, name, kind, origin, tags…  |
//! +-----------------+----------------------------------------------+
//! ```
//!
//! Apply (double-click / button) maps the selected asset to the active brush:
//! `BrushTip` → `set_predefined_tip`, `PaperTexture`/`Pattern` →
//! `set_texture_bitmap`, `BrushPreset` (`.kpp`) → `PixelBrushParams` + a notice
//! listing unsupported fields. The catalog/libraries live in [`BrushAssets`];
//! this module only owns ephemeral UI state and raises import requests.

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::list::ThumbAspect;
use craft::ui::popover::Popover;
use craft::ui::text::TextField;
use craft::ui::tile_grid::{card_picture_side, ThumbnailSlider, Tile, TileZoom};
use crita_assets::{AssetFilter, AssetKind, AssetOrigin, LibraryId};
use eframe::egui;

use crate::app::file_import::ImportTarget;
use crate::brush_assets::BrushAssets;
use crate::i18n::t;

/// The category rows in the left tree (CSP-style virtual folders).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    All,
    Presets,
    Tips,
    TexturesAndPaper,
    Patterns,
    Tones,
    Gradients,
    Comic,
    Favorites,
    Recent,
}

impl Category {
    const ALL: [Category; 10] = [
        Category::All,
        Category::Presets,
        Category::Tips,
        Category::TexturesAndPaper,
        Category::Patterns,
        Category::Tones,
        Category::Gradients,
        Category::Comic,
        Category::Favorites,
        Category::Recent,
    ];

    fn label(self) -> &'static str {
        match self {
            Category::All => "All",
            Category::Presets => "Brush Presets",
            Category::Tips => "Brush Tips",
            Category::TexturesAndPaper => "Textures & Paper",
            Category::Patterns => "Patterns",
            Category::Tones => "Tones",
            Category::Gradients => "Gradients",
            Category::Comic => "Comic",
            Category::Favorites => "Favorites",
            Category::Recent => "Recent",
        }
    }

    /// Whether this category can show `BrushPreset`s (so the engine-compat
    /// checkbox is meaningful): `All`/`None`, `Presets`, `Favorites`, `Recent`.
    /// Tips/textures/patterns/tones/gradients/comic never hold presets.
    fn can_have_presets(self) -> bool {
        matches!(
            self,
            Category::All | Category::Presets | Category::Favorites | Category::Recent
        )
    }

    /// Whether an asset belongs in this category.
    fn accepts(self, kind: AssetKind, favorite: bool) -> bool {
        match self {
            Category::All => true,
            Category::Presets => kind == AssetKind::BrushPreset,
            Category::Tips => kind == AssetKind::BrushTip,
            Category::TexturesAndPaper => {
                matches!(kind, AssetKind::PaperTexture | AssetKind::Pattern)
            }
            Category::Patterns => kind == AssetKind::Pattern,
            Category::Tones => kind == AssetKind::Tone,
            Category::Gradients => kind == AssetKind::Gradient,
            Category::Comic => {
                matches!(kind, AssetKind::FramingTemplate | AssetKind::Balloon)
            }
            Category::Favorites => favorite,
            Category::Recent => true, // filtered separately by `recent`.
        }
    }
}

/// A `.kpp` preset mapped by the panel, handed to the app to install:
/// shared brush params, optional Color Smudge params + smudge pressure curves,
/// the unsupported-field report and the preset name.
pub(crate) type PendingPreset = (
    crita_brush_engine::PixelBrushParams,
    Option<crita_brush_engine::ColorSmudgeParams>,
    Option<Box<crita_brush_engine::ColorSmudgeCurves>>,
    Vec<String>,
    String,
);

/// Ephemeral Asset Manager UI state (owned by `CritaApp`, persisted catalog in
/// [`BrushAssets`]).
pub(crate) struct AssetManagerState {
    query: String,
    category: Option<Category>,
    origin: Option<AssetOrigin>,
    tag: Option<String>,
    library: Option<LibraryId>,
    selected: Option<crita_assets::AssetId>,
    zoom: f64,
    /// Import requests raised this frame (consumed by the app to run the OS
    /// picker). `None` when nothing was asked.
    import_requests: Vec<ImportTarget>,
    /// A discreet status line (import result, unsupported fields, …).
    status: Option<String>,
    /// The bundle pending removal confirmation (`slug`), shown in an inline
    /// craft popover — never `egui::Window`.
    confirm_remove: Option<String>,
    /// A newly imported asset to auto-select on the next refresh.
    pending_select: Option<crita_assets::AssetId>,
    /// The inspector's "add tag" field (persisted across frames).
    new_tag: String,
    /// In-memory thumbnail cache (AssetId, side) → texture, so tiles/inspector
    /// do not reload from disk every frame.
    thumbs: std::collections::HashMap<(crita_assets::AssetId, u32), egui::TextureHandle>,
    /// A `.kpp` preset mapped this pass, for the app to install into the brush.
    pub(crate) preset_to_apply: Option<PendingPreset>,
    /// Cross-engine preset refusal pending a switch action:
    /// `(preset_id, target_engine_id, preset_name)`. Shown as an inline warning
    /// with a "Switch engine & Apply" button instead of only a faint status line.
    engine_mismatch: Option<(crita_assets::AssetId, String, String)>,
    /// `(target_engine_id, preset_id)` requested by the mismatch banner button.
    switch_engine_request: Option<(String, crita_assets::AssetId)>,
    /// Hide presets whose engine differs from the active engine (ADR-0002).
    /// On by default so the grid only shows applicable presets.
    only_compatible_presets: bool,
    /// Cached tag chips for the active category/kind, keyed by the cache key so
    /// an idle frame never re-walks `assets.tags(...)`.
    tags_cache: Option<(TagsKey, Vec<String>)>,
    /// Cached grid entries, keyed by the full filter state + catalog generation,
    /// so an idle frame never re-runs `assets.query(...)`.
    entries_cache: Option<(EntriesKey, Vec<crate::brush_assets::AssetEntry>)>,
    /// Synchronous-thumbnail decode budget for the current frame (reset each
    /// frame): at most `THUMB_BUDGET` new thumbnails are loaded from disk.
    thumb_budget: u32,
}

/// Cache key for the tag chips: the catalog generation + the category (which
/// selects the kind) is enough because the left column's tags only depend on
/// those.
#[derive(Clone, PartialEq, Eq)]
struct TagsKey {
    generation: u64,
    category: Option<Category>,
}

/// Cache key for the grid entries: everything `filter()` depends on, plus the
/// catalog generation.
#[derive(Clone, PartialEq, Eq)]
struct EntriesKey {
    generation: u64,
    category: Option<Category>,
    origin: Option<AssetOrigin>,
    library: Option<crita_assets::LibraryId>,
    tag: Option<String>,
    query: String,
    compatible: Option<String>,
}

/// Max new thumbnails decoded from disk per frame (the rest load next frame,
/// which `request_repaint`s).
const THUMB_BUDGET: u32 = 2;

impl Default for AssetManagerState {
    fn default() -> Self {
        AssetManagerState {
            query: String::new(),
            category: None,
            origin: None,
            tag: None,
            library: None,
            selected: None,
            zoom: 1.0,
            import_requests: Vec::new(),
            status: None,
            confirm_remove: None,
            pending_select: None,
            new_tag: String::new(),
            thumbs: std::collections::HashMap::new(),
            preset_to_apply: None,
            engine_mismatch: None,
            switch_engine_request: None,
            only_compatible_presets: true,
            tags_cache: None,
            entries_cache: None,
            thumb_budget: THUMB_BUDGET,
        }
    }
}

impl AssetManagerState {
    /// Drains the import requests raised this frame.
    pub(crate) fn take_import_requests(&mut self) -> Vec<ImportTarget> {
        std::mem::take(&mut self.import_requests)
    }

    pub(crate) fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some(msg.into());
    }

    pub(crate) fn take_engine_switch_request(&mut self) -> Option<(String, crita_assets::AssetId)> {
        self.switch_engine_request.take()
    }

    pub(crate) fn request_engine_switch_for_mismatch(&mut self) {
        if let Some((preset_id, target_engine, _)) = &self.engine_mismatch {
            self.switch_engine_request = Some((target_engine.clone(), preset_id.clone()));
        }
    }

    /// Test-only: the current status line.
    #[cfg(test)]
    pub(crate) fn status_for_test(&self) -> Option<String> {
        self.status.clone()
    }

    /// Marks `id` to be selected after the next refresh (post-import).
    pub(crate) fn select_imported(&mut self, id: &crita_assets::AssetId) {
        self.pending_select = Some(id.clone());
        self.new_tag.clear();
        self.category = Some(Category::All);
        self.query.clear();
        self.origin = None;
        self.tag = None;
        self.library = None;
    }

    /// Applies the pending selection once the catalog has the asset (after an
    /// import) and prunes a stale selection.
    pub(crate) fn refresh(&mut self, assets: &BrushAssets) {
        if let Some(id) = self.pending_select.take() {
            self.selected = Some(id);
            self.new_tag.clear();
        }
        if let Some(id) = &self.selected {
            if assets.entry(id).is_none() {
                self.selected = None;
            }
        }
    }

    /// The cache key for the grid's filtered entries: everything `filter()`
    /// reads plus the catalog generation.
    fn entries_key(&self, generation: u64, engine_id: &str) -> EntriesKey {
        EntriesKey {
            generation,
            category: self.category,
            origin: self.origin,
            library: self.library.clone(),
            tag: self.tag.clone(),
            query: self.query.clone(),
            compatible: if self.only_compatible_presets {
                Some(engine_id.to_owned())
            } else {
                None
            },
        }
    }

    /// The current filter for the grid. `engine_id` is the active brush engine
    /// (used only when `only_compatible_presets` is on, to hide presets from
    /// other engines).
    fn filter<'a>(&'a self, engine_id: &'a str) -> AssetFilter<'a> {
        let cat = self.category.unwrap_or(Category::All);
        // A single-kind category narrows the kind; the composite ones
        // (Textures & Paper, Comic, All, …) are matched per-entry after the query.
        let kind = single_kind(cat);
        AssetFilter {
            compatible_engine: if self.only_compatible_presets {
                Some(engine_id)
            } else {
                None
            },
            kind,
            origin: self.origin,
            library_id: self.library.as_ref(),
            virtual_folder: None,
            favorite: if cat == Category::Favorites {
                Some(true)
            } else {
                None
            },
            recent: if cat == Category::Recent {
                Some(50)
            } else {
                None
            },
            tag: self.tag.as_deref(),
            query: &self.query,
            // Overview hides disabled libraries; but when the user explicitly
            // selected a library in the left list, show it regardless so they
            // can inspect before re-enabling.
            enabled_only: self.library.is_none(),
        }
    }
}

/// The single asset kind a category narrows to, if any (composite categories
/// like Textures & Paper / Comic / All map to `None` and are matched per-entry).
fn single_kind(cat: Category) -> Option<AssetKind> {
    match cat {
        Category::Tips => Some(AssetKind::BrushTip),
        Category::Presets => Some(AssetKind::BrushPreset),
        Category::Patterns => Some(AssetKind::Pattern),
        Category::Tones => Some(AssetKind::Tone),
        Category::Gradients => Some(AssetKind::Gradient),
        _ => None,
    }
}

/// What the panel asks the app to do to the active brush when an asset is
/// applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AssetApply {
    None,
    /// A tip / texture / preset was applied (the asset id for `mark_used`).
    Applied {
        id: crita_assets::AssetId,
    },
}

/// Draws the Asset Manager into `ui`. Returns the apply request (the app applies
/// it to `ToolState`/`BrushEditor` and shows the notice).
pub(crate) fn show(
    ui: &mut egui::Ui,
    state: &mut AssetManagerState,
    assets: &mut BrushAssets,
    active_engine_id: &str,
) -> AssetApply {
    // Reset the per-frame thumbnail decode budget (a new frame, a fresh budget).
    state.thumb_budget = THUMB_BUDGET;
    state.refresh(assets);
    let mut apply = AssetApply::None;

    // ---- top bar -----------------------------------------------------------
    ui.horizontal(|ui| {
        let mut q = std::mem::take(&mut state.query);
        TextField::search(t("Search"), Bind::bound(&mut q))
            .sizing(Sizing::FillWidth)
            .show(ui);
        state.query = q;
        if Button::new(t("Import File…")).show(ui).clicked() {
            state.import_requests.push(ImportTarget::File);
        }
        if Button::new(t("Import .bundle…")).show(ui).clicked() {
            state.import_requests.push(ImportTarget::Bundle);
        }
        if Button::new(t("Rescan")).show(ui).clicked() {
            let added = assets.rescan();
            state.set_status(format!("{added} {}", t("new assets")));
            state.thumbs.clear();
            state.refresh(assets);
        }
    });
    if let Some(status) = &state.status {
        ui.label(egui::RichText::new(status).small().weak());
    }
    if let Some((_, target_engine, preset_name)) = state.engine_mismatch.clone() {
        let target_label = crita_brush_engine::factory_for(&target_engine)
            .map(|f| f.name)
            .unwrap_or(target_engine.as_str());
        ui.label(
            egui::RichText::new(format!(
                "{} '{preset_name}'",
                t("Preset uses another engine:")
            ))
            .color(egui::Color32::from_rgb(215, 120, 20))
            .strong(),
        );
        if Button::new(format!("{}: {target_label}", t("Switch engine & Apply")))
            .show(ui)
            .clicked()
        {
            state.request_engine_switch_for_mismatch();
        }
    }
    ui.separator();

    // ---- body: left column + centre grid + inspector ----------------------
    let avail = ui.available_height();
    ui.horizontal_top(|ui| {
        // Left column (~220 px): categories, libraries, origins, tags.
        ui.allocate_ui_with_layout(
            egui::vec2(230.0, avail),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("am_left")
                    .show(ui, |ui| {
                        left_column(ui, state, assets);
                    });
            },
        );
        ui.separator();
        // Centre + inspector, stacked.
        ui.vertical(|ui| {
            // Grid toolbar (zoom) + grid.
            ui.horizontal(|ui| {
                ui.label(t("Assets"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ThumbnailSlider::new(
                        t("Card size"),
                        Bind::bound(&mut state.zoom),
                        TileZoom::Ladder,
                    )
                    .show(ui);
                });
            });
            // Engine-compatibility toggle (Krita: only presets for the active
            // paint op). Only shown where presets can appear; in tips/patterns/
            // textures/tones/gradients/comic it has no effect and would just
            // clutter the panel. Dynamic label names the current engine.
            let mut only = state.only_compatible_presets;
            if state.category.unwrap_or(Category::All).can_have_presets() {
                let label = format!(
                    "{} ({})",
                    t("Compatible with active engine"),
                    crita_assets::paintop_display_name(active_engine_id)
                );
                let out = craft::ui::choice::Checkbox::new(Bind::bound(&mut only))
                    .label(label)
                    .size(craft::theme::ControlSize::Sm)
                    .show(ui);
                if out.value().is_some() {
                    state.only_compatible_presets = only;
                }
            }
            let grid_h = (avail - 260.0).max(120.0);
            // Single virtualized ScrollArea lives inside `grid()` (`show_rows`);
            // no outer `ScrollArea` here — nesting it double-scrolled and
            // defeated the row virtualization.
            if let Some(id) = grid(ui, state, assets, active_engine_id, grid_h) {
                apply_asset(&id, assets, state, &mut apply, active_engine_id);
            }
            ui.separator();
            inspector(ui, state, assets, &mut apply, active_engine_id);
        });
    });
    apply
}

/// The left column: category tree, libraries (with enable/remove), origins, tags.
fn left_column(ui: &mut egui::Ui, state: &mut AssetManagerState, assets: &mut BrushAssets) {
    ui.add_space(2.0);
    ui.label(egui::RichText::new(t("Categories")).strong());
    for cat in Category::ALL {
        let selected = state.category == Some(cat);
        if Button::new(cat.label())
            .selected(selected)
            .show(ui)
            .clicked()
        {
            state.category = if selected { None } else { Some(cat) };
            state.library = None;
            state.origin = None;
        }
    }

    ui.add_space(6.0);
    ui.label(egui::RichText::new(t("Libraries")).strong());
    let libraries = assets.libraries();
    for lib in &libraries {
        ui.horizontal(|ui| {
            let mut enabled = assets.is_library_enabled(&lib.id);
            let mut toggle = enabled;
            if ui.checkbox(&mut toggle, "").changed() {
                enabled = toggle;
                assets.set_library_enabled(&lib.id, enabled);
            }
            let is_selected = state.library.as_ref() == Some(&lib.id);
            let label = format!("{} ({})", lib.name, lib.kind.as_str());
            if Button::new(label).selected(is_selected).show(ui).clicked() {
                state.library = if is_selected {
                    None
                } else {
                    Some(lib.id.clone())
                };
            }
        });
        // A bundle can be removed (with an inline craft popover confirm).
        if lib.kind == crita_assets::LibraryKind::Bundle {
            bundle_remove_row(ui, state, assets, lib);
        }
    }

    ui.add_space(6.0);
    ui.label(egui::RichText::new(t("Origin")).strong());
    ui.horizontal_wrapped(|ui| {
        if Button::new(t("Any"))
            .selected(state.origin.is_none())
            .show(ui)
            .clicked()
        {
            state.origin = None;
        }
        for origin in [
            AssetOrigin::Created,
            AssetOrigin::Downloaded,
            AssetOrigin::BuiltIn,
            AssetOrigin::External,
        ] {
            let active = state.origin == Some(origin);
            if Button::new(origin_label(origin))
                .selected(active)
                .show(ui)
                .clicked()
            {
                state.origin = if active { None } else { Some(origin) };
            }
        }
    });

    // Tags for the active kind (or the union across kinds).
    ui.add_space(6.0);
    ui.label(egui::RichText::new(t("Tags")).strong());
    let kind = match state.category {
        Some(Category::Tips) => Some(AssetKind::BrushTip),
        Some(Category::Patterns) => Some(AssetKind::Pattern),
        Some(Category::Presets) => Some(AssetKind::BrushPreset),
        _ => None,
    };
    // Cached tag chips: recompute only when the catalog or the category
    // changed (an idle frame reuses the cache — no `assets.tags` walk).
    let key = TagsKey {
        generation: assets.generation(),
        category: state.category,
    };
    if state.tags_cache.as_ref().map(|(k, _)| k) != Some(&key) {
        // With no single kind (All/Favorites/Recent/None), aggregate across kinds.
        let tags = match kind {
            Some(k) => assets.tags(k),
            None => {
                let mut all = Vec::new();
                for k in AssetKind::ALL {
                    for t in assets.tags(k) {
                        if !all.iter().any(|x: &String| x.eq_ignore_ascii_case(&t)) {
                            all.push(t);
                        }
                    }
                }
                all.sort();
                all
            }
        };
        state.tags_cache = Some((key, tags));
    }
    let tags = &state.tags_cache.as_ref().expect("set above").1;
    let mut new_tag: Option<Option<String>> = None;
    ui.horizontal_wrapped(|ui| {
        for tag in tags.iter().take(16) {
            let active = state.tag.as_deref() == Some(tag.as_str());
            if Button::new(tag.clone()).selected(active).show(ui).clicked() {
                new_tag = Some(if active { None } else { Some(tag.clone()) });
            }
        }
    });
    if let Some(t) = new_tag {
        state.tag = t;
    }
}

/// A bundle row's Remove action with an inline craft popover confirmation.
fn bundle_remove_row(
    ui: &mut egui::Ui,
    state: &mut AssetManagerState,
    assets: &mut BrushAssets,
    lib: &crita_assets::LibraryInfo,
) {
    let slug = lib
        .root_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let remove = Button::new(t("Remove…")).show(ui);
        if remove.response.clicked() {
            state.confirm_remove = Some(slug.clone());
        }
        let mut open = state.confirm_remove.as_deref() == Some(slug.as_str());
        let mut confirmed = false;
        let mut cancel = false;
        Popover::new(t("Remove pack?"), Bind::bound(&mut open))
            .opened_by(&remove.response)
            .show(ui, |ui, _| {
                ui.label(format!("Remove '{slug}' and delete its files?"));
                ui.horizontal(|ui| {
                    if Button::new(t("Remove")).show(ui).clicked() {
                        confirmed = true;
                    }
                    if Button::new(t("Cancel")).show(ui).clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            open = false;
        }
        if confirmed {
            match assets.remove_bundle(&slug) {
                Ok(()) => state.set_status(format!("Removed pack '{slug}'")),
                Err(e) => state.set_status(format!("Could not remove '{slug}': {e}")),
            }
            open = false;
            state.thumbs.clear();
            state.refresh(assets);
        }
        if !open {
            state.confirm_remove = None;
        }
    });
}

/// The tile grid; returns the double-clicked asset id.
///
/// Virtualized: the entries are cached (keyed on the filter + catalog
/// generation), and only the rows in view are built each frame
/// (`ScrollArea::show_rows`), so a big catalog does not build thousands of
/// tiles — nor decode thousands of thumbnails — every frame.
fn grid(
    ui: &mut egui::Ui,
    state: &mut AssetManagerState,
    assets: &mut BrushAssets,
    active_engine_id: &str,
    grid_h: f32,
) -> Option<crita_assets::AssetId> {
    let cat = state.category.unwrap_or(Category::All);
    // Cache the (filtered, category-accepted) entries.
    let key = state.entries_key(assets.generation(), active_engine_id);
    if state.entries_cache.as_ref().map(|(k, _)| k) != Some(&key) {
        let mut entries = assets.query(&state.filter(active_engine_id));
        entries.retain(|e| cat.accepts(e.kind, e.favorite));
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        state.entries_cache = Some((key, entries));
    }
    // Move the cached entries out (no per-frame clone): we need a mutable
    // `state` inside `show_rows` (`cached_thumb`, `selected`), which conflicts
    // with borrowing the cache. Take the Vec, use it, put it back.
    let entries = std::mem::take(&mut state.entries_cache.as_mut().expect("set above").1);
    if entries.is_empty() {
        state.entries_cache.as_mut().expect("present").1 = entries;
        ui.label(t("No assets. Adjust filters or import a file."));
        return None;
    }

    // Real card metrics from craft, so `per_row`/`row_h` match the actual
    // `Tile` footprint (its card width includes the picture plus the caption
    // column/padding, and its height the detail/caption band — using the bare
    // thumbnail `side` overestimated columns and clipped the rightmost card).
    let side = ((card_picture_side(ui) * state.zoom.max(0.5) as f32) as u32).max(8);
    let side_f = side as f32;
    // What the tile adds around a `CaptionPlace::None` picture with a detail
    // line (the grid uses `.detail(...)`), straight from the same style source
    // the `Tile` uses — so the layout cannot drift from the widget.
    let env = craft::ui::runtime::env::Env::of(ui);
    let cx = craft::ui::style::StyleCx::of_env(ui.ctx(), &env);
    let around = Tile::around_picture(&cx, craft::ui::tile_grid::CaptionPlace::None, true);
    let card_w = side_f + around.width();
    let card_h = side_f + around.top + around.bottom;
    let avail = ui.available_width().max(card_w);
    let spacing = 8.0;
    let per_row = (((avail + spacing) / (card_w + spacing)).floor() as usize).max(1);
    let row_h = card_h + spacing;
    let rows = entries.len().div_ceil(per_row);

    let mut double_clicked = None;
    let mut clicked: Option<crita_assets::AssetId> = None;
    egui::ScrollArea::vertical()
        .id_salt("am_grid_rows")
        .max_height(grid_h)
        .show_rows(ui, row_h, rows, |ui, row_range| {
            for row in row_range {
                ui.horizontal(|ui| {
                    let start = row * per_row;
                    let end = (start + per_row).min(entries.len());
                    for entry in &entries[start..end] {
                        let tex = cached_thumb(ui.ctx(), state, assets, &entry.id, side);
                        let selected = state.selected.as_ref() == Some(&entry.id);
                        let label = entry.name.clone();
                        let detail = match &entry.paintop_id {
                            Some(op) => format!(
                                "{} · {} · {}",
                                entry.kind.folder(),
                                crita_assets::paintop_display_name(op),
                                entry.origin.as_str()
                            ),
                            None => {
                                format!("{} · {}", entry.kind.folder(), entry.origin.as_str())
                            }
                        };
                        let mut tile = Tile::new(label.clone())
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
                            .detail(detail);
                        if selected {
                            tile = tile.selected(true);
                        }
                        let out = tile.show(ui);
                        if out.response.clicked() {
                            clicked = Some(entry.id.clone());
                        }
                        if out.response.double_clicked() {
                            double_clicked = Some(entry.id.clone());
                        }
                    }
                });
            }
        });
    // Put the entries back into the cache (we took them to avoid a clone).
    state.entries_cache.as_mut().expect("present").1 = entries;
    if let Some(id) = clicked {
        state.selected = Some(id);
    }
    // Enter applies the selected asset, but only when no text field (Search /
    // Add tag) is capturing the keyboard.
    if !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        if let Some(id) = &state.selected {
            double_clicked = Some(id.clone());
        }
    }
    double_clicked
}

/// The inspector for the selected asset (footer).
/// The inspector for the selected asset (footer).
fn inspector(
    ui: &mut egui::Ui,
    state: &mut AssetManagerState,
    assets: &mut BrushAssets,
    apply: &mut AssetApply,
    active_engine_id: &str,
) {
    let Some(id) = state.selected.clone() else {
        ui.label(t("Select an asset to inspect."));
        return;
    };
    let Some(entry) = assets.entry(&id) else {
        return;
    };
    ui.horizontal(|ui| {
        if let Some(h) = cached_thumb(ui.ctx(), state, assets, &id, 72) {
            ui.add(egui::Image::new(&h).fit_to_exact_size(egui::vec2(72.0, 72.0)));
        }
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(&entry.name).strong());
            // Include the preset's engine (Krita `paintopid`) when present.
            let mut line = format!("{} · {}", entry.kind.folder(), entry.origin.as_str());
            if let Some(op) = &entry.paintop_id {
                line.push_str(" · ");
                line.push_str(crita_assets::paintop_display_name(op));
            }
            line.push_str(" · ");
            line.push_str(entry.format.extension());
            ui.label(line);
            ui.label(format!("{}: {}", t("Library"), entry.library_id.as_str()));
            ui.label(format!("{}: {}", t("Folder"), entry.virtual_folder));
        });
    });
    // Quick tag editing + favourite + apply.
    ui.horizontal(|ui| {
        let mut fav = entry.favorite;
        if crate::widgets::checkbox_sm(ui, &mut fav, t("Favorite")) {
            assets.set_favorite(&id, fav);
            state.refresh(assets);
        }
        ui.label(t("Add tag:"));
        let mut tag = std::mem::take(&mut state.new_tag);
        let tf = TextField::new(t("tag"), Bind::bound(&mut tag)).show(ui);
        state.new_tag = tag;
        let add_clicked = Button::new("+").show(ui).clicked();
        // Enter only commits when the tag field itself is focused (or just lost
        // focus to Enter), never from a global Enter elsewhere.
        let enter_in_field = (tf.response.has_focus() || tf.response.lost_focus())
            && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (add_clicked || enter_in_field) && !state.new_tag.trim().is_empty() {
            assets.add_user_tag(&id, state.new_tag.trim());
            state.new_tag.clear();
            state.refresh(assets);
            // Keep focus in the field for quick successive tags.
            tf.response.request_focus();
        }
    });
    if !entry.tags.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for tag in &entry.tags {
                ui.label(format!("#{tag}"));
            }
        });
    }
    if Button::new(t("Apply")).show(ui).clicked() {
        apply_asset(&id, assets, state, apply, active_engine_id);
    }
}

/// Resolves and applies the asset into the active brush, choosing the action by
/// kind; requests the app to install it. The app then shows the unsupported
/// fields notice (for `.kpp`) and marks the asset used.
fn target_engine_id_for(paintop_id: Option<&str>) -> Option<String> {
    crita_brush_engine::registry()
        .iter()
        .find(|f| crita_assets::paintop_matches_engine(paintop_id, f.id))
        .map(|f| f.id.to_owned())
}

pub(crate) fn apply_asset(
    id: &crita_assets::AssetId,
    assets: &mut BrushAssets,
    state: &mut AssetManagerState,
    apply: &mut AssetApply,
    active_engine_id: &str,
) {
    let Some(entry) = assets.entry(id) else {
        return;
    };
    if matches!(entry.kind, AssetKind::BrushPreset) {
        state.engine_mismatch = None;
    }
    match entry.kind {
        AssetKind::BrushPreset => {
            // ADR-0002: never force a preset from another engine into the
            // active one. Refuse with a clear status + switch action instead.
            if !crita_assets::paintop_matches_engine(entry.paintop_id.as_deref(), active_engine_id)
            {
                let preset_engine = entry
                    .paintop_id
                    .as_deref()
                    .map(crita_assets::paintop_display_name)
                    .unwrap_or("unknown engine");
                if let Some(target) = target_engine_id_for(entry.paintop_id.as_deref()) {
                    state.engine_mismatch = Some((id.clone(), target, entry.name.clone()));
                }
                state.set_status(format!(
                    "Cannot apply '{}': uses {} (active engine is {})",
                    entry.name,
                    preset_engine,
                    crita_assets::paintop_display_name(active_engine_id)
                ));
                return;
            }
            match assets.apply_kpp(id, active_engine_id) {
                Ok(applied) => {
                    // Defensive: the outcome's compatibility is the source of truth
                    // even if the pre-check above somehow passed a stale flag.
                    if !applied.is_compatible {
                        let preset_engine = crita_assets::paintop_display_name(&applied.paintop_id);
                        if let Some(target) = target_engine_id_for(Some(&applied.paintop_id)) {
                            state.engine_mismatch = Some((id.clone(), target, entry.name.clone()));
                        }
                        state.set_status(format!(
                            "Cannot apply '{}': uses {} (active engine is {})",
                            entry.name,
                            preset_engine,
                            crita_assets::paintop_display_name(active_engine_id)
                        ));
                        return;
                    }
                    // The app reads this from `state` to install the preset.
                    state.preset_to_apply = Some((
                        applied.params.clone(),
                        applied.colorsmudge,
                        applied.colorsmudge_curves.clone(),
                        applied.unsupported_fields.clone(),
                        entry.name.clone(),
                    ));
                    // Keys the importer neither consumed nor recognized (typos / new
                    // Krita keys) are shown so real presets surface them in the app.
                    let unmapped_suffix = if applied.unmapped_keys.is_empty() {
                        String::new()
                    } else {
                        format!(" [unmapped: {}]", applied.unmapped_keys.join(", "))
                    };
                    // `report.warnings` (missing tip in catalog, decode errors, …)
                    // were stored but never shown — surface them so a preset whose
                    // tip failed to load can't apply "successfully" in silence.
                    let warnings_suffix = if applied.warnings.is_empty() {
                        String::new()
                    } else {
                        format!(" [warnings: {}]", applied.warnings.join("; "))
                    };
                    if !applied.unsupported_fields.is_empty() {
                        state.set_status(format!(
                            "Preset applied; unsupported or fallback in {}: {}{}{}",
                            crita_assets::paintop_display_name(active_engine_id),
                            applied.unsupported_fields.join(", "),
                            unmapped_suffix,
                            warnings_suffix
                        ));
                    } else {
                        state.set_status(format!(
                            "Preset applied{unmapped_suffix}{warnings_suffix}"
                        ));
                    }
                }
                Err(e) => {
                    state.set_status(format!("Could not read preset '{}': {e}", entry.name));
                }
            }
        }
        AssetKind::BrushTip => {
            assets.mark_used(id);
            *apply = AssetApply::Applied { id: id.clone() };
        }
        AssetKind::PaperTexture | AssetKind::Pattern | AssetKind::Gradient => {
            assets.mark_used(id);
            *apply = AssetApply::Applied { id: id.clone() };
        }
        _ => {
            state.set_status(format!(
                "{} {} {}",
                t("Apply not supported for"),
                entry.kind.folder(),
                ""
            ));
        }
    }
}

/// Quantize a requested thumbnail side to a few buckets so dragging the zoom
/// slider does not reload every file at every pixel size.
fn quantize_side(side: u32) -> u32 {
    match side {
        0..=56 => 48,
        57..=80 => 64,
        81..=112 => 96,
        _ => 128,
    }
}

/// Cached (by egui texture) thumbnail for `id`.
///
/// `side` is quantized to a few buckets (48/64/96/128) so a zoom drag reuses
/// textures instead of reloading every file. Decoding is *budgeted* per frame:
/// at most `THUMB_BUDGET` new thumbnails load from disk in one frame; a pending
/// item past the budget is skipped (a placeholder) and `request_repaint` asks
/// for another frame so it appears shortly — never a hitch.
fn cached_thumb(
    ctx: &egui::Context,
    state: &mut AssetManagerState,
    assets: &mut BrushAssets,
    id: &crita_assets::AssetId,
    side: u32,
) -> Option<egui::TextureHandle> {
    let side = quantize_side(side.max(8));
    let key = (id.clone(), side);
    if let Some(h) = state.thumbs.get(&key) {
        return Some(h.clone());
    }
    // Budget: skip (and request a repaint) once this frame has loaded enough.
    if state.thumb_budget == 0 {
        ctx.request_repaint();
        return None;
    }
    state.thumb_budget -= 1;
    let th = assets.thumbnail(id, side)?;
    let mut pixels = Vec::with_capacity(th.rgba.len() / 4);
    for p in th.rgba.as_chunks::<4>().0 {
        pixels.push(egui::Color32::from_rgba_unmultiplied(
            p[0], p[1], p[2], p[3],
        ));
    }
    let img = egui::ColorImage::new([side as usize, side as usize], pixels);
    let handle = ctx.load_texture(
        format!("am-thumb-{}-{side}", id.as_str()),
        img,
        egui::TextureOptions::LINEAR,
    );
    state.thumbs.insert(key, handle.clone());
    Some(handle)
}

fn origin_label(origin: AssetOrigin) -> &'static str {
    match origin {
        AssetOrigin::Created => "Created",
        AssetOrigin::Downloaded => "Downloaded",
        AssetOrigin::BuiltIn => "Built-in",
        AssetOrigin::External => "External",
    }
}

/// Test-only: exercise the apply path for `id` from outside the panel.
#[cfg(test)]
pub(crate) fn apply_for_test(
    id: &crita_assets::AssetId,
    assets: &mut BrushAssets,
    state: &mut AssetManagerState,
    apply: &mut AssetApply,
) {
    apply_asset(id, assets, state, apply, "defaultbrush");
}

/// Test-only: exercise the apply path with an explicit active engine id (to
/// assert the ADR-0002 cross-engine refusal).
#[cfg(test)]
pub(crate) fn apply_for_test_with_engine(
    id: &crita_assets::AssetId,
    assets: &mut BrushAssets,
    state: &mut AssetManagerState,
    apply: &mut AssetApply,
    active_engine_id: &str,
) {
    apply_asset(id, assets, state, apply, active_engine_id);
}

#[cfg(test)]
mod category_tests {
    use super::Category;

    #[test]
    fn can_have_presets_only_for_preset_categories() {
        // Categories that can show BrushPresets → the engine-compat checkbox
        // is meaningful.
        for c in [
            Category::All,
            Category::Presets,
            Category::Favorites,
            Category::Recent,
        ] {
            assert!(c.can_have_presets(), "{c:?} should allow presets");
        }
        // Categories that never hold presets → checkbox hidden (no effect).
        for c in [
            Category::Tips,
            Category::TexturesAndPaper,
            Category::Patterns,
            Category::Tones,
            Category::Gradients,
            Category::Comic,
        ] {
            assert!(!c.can_have_presets(), "{c:?} must not allow presets");
        }
        // `None` (no category chosen) defaults to All → allowed.
        assert!(Category::All.can_have_presets());
    }
}
