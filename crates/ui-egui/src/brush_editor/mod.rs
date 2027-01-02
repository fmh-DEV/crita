//! Brush Editor (ADR-0010, WIP): edits the Pixel Engine options that already
//! exist in the core, with the Krita layout — the option list, "Enable Pen
//! Settings" (sensors) and an editable response curve.
//!
//! The editor does not invent parameters: every option here is a `CurveOption`
//! the engine already consumes. The preview strip at the bottom paints with the
//! real `PixelBrush` along a pressure ramp (10% → 100%), so a curve edit is
//! visible immediately.
//!
//! Split into submodules (refactor, no behaviour change):
//! - `options`      — `OptionId`/`ColorItem` + `option_of`/`option_of_mut`.
//! - `curve_widget` — sensor/curve widgets + spacing bar helpers.
//! - `tip_preview`  — tip thumbnails, built-in catalogue, import, text raster.
//! - `stabilization`— the Stabilization section.
//! - `tabs/`        — `tip_tab`, `texture_masked`, `dynamics_tab`.
//! - `tests`        — unit tests.
pub(crate) mod asset_picker;
mod curve_widget;
pub(crate) mod options;
pub mod stabilization;
mod tabs;
#[cfg(test)]
mod tests;
mod tip_preview;
pub(crate) mod tree;

pub(crate) use curve_widget::spacing_slider;
#[cfg(test)]
pub(crate) use curve_widget::{spacing_curve_frac, spacing_from_frac};
pub use options::{
    option_of, option_of_mut, ColorItem, ExposedSettings, LiquifyItem, OptionId, SmudgeItem,
    ToolSettingId,
};

use craft::ui::contract::{Props as _, Show as _};
use crita_brush_engine::{
    Image, PaintOp, PenSample, PixelBrush, PixelBrushParams, PrecisionMode, Rgba, SensorId,
};
use eframe::egui::{self, Vec2};

use crate::canvas::color_image;
use crate::i18n::t;

/// Editor state that is not part of the preset: selection, drag and the
/// cached preview.
/// Sub-items of the Masked Brush tree (Krita order under "Masked Brush").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskedItem {
    BrushTip,
    Opacity,
    Flow,
    Size,
    Ratio,
    Rotation,
    Mirror,
    Scatter,
}

impl MaskedItem {
    pub const ALL: [MaskedItem; 8] = [
        MaskedItem::BrushTip,
        MaskedItem::Opacity,
        MaskedItem::Flow,
        MaskedItem::Size,
        MaskedItem::Ratio,
        MaskedItem::Rotation,
        MaskedItem::Mirror,
        MaskedItem::Scatter,
    ];
    /// Index into the `masked_exposed` visibility table.
    pub fn index(self) -> usize {
        MaskedItem::ALL.iter().position(|&x| x == self).unwrap_or(0)
    }
    pub fn label(self) -> &'static str {
        match self {
            MaskedItem::BrushTip => "Brush Tip",
            MaskedItem::Opacity => "Opacity",
            MaskedItem::Flow => "Flow",
            MaskedItem::Size => "Size",
            MaskedItem::Ratio => "Ratio",
            MaskedItem::Rotation => "Rotation",
            MaskedItem::Mirror => "Mirror",
            MaskedItem::Scatter => "Scatter",
        }
    }
}

/// Identity + settings of a tip used to decide whether the cached summary
/// preview must be regenerated. Uses the bitmap `Arc` pointer (not its bytes)
/// so comparing is O(1) and only a real tip/settings change invalidates it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TipSummaryKey {
    ptr: usize,
    len: usize,
    width: u32,
    height: u32,
    kind: crita_brush_engine::TipKind,
    application: crita_brush_engine::BrushApplication,
    auto_midpoint: bool,
    midpoint: u8,
    auto_midpoint_value: f32,
    brightness: f32,
    contrast: f32,
}

impl TipSummaryKey {
    fn from_tip(tip: &crita_brush_engine::SampledTip) -> Self {
        TipSummaryKey {
            ptr: std::sync::Arc::as_ptr(&tip.bitmap.data) as *const u8 as usize,
            len: tip.bitmap.data.len(),
            width: tip.bitmap.width,
            height: tip.bitmap.height,
            kind: tip.kind,
            application: tip.effective_application(),
            auto_midpoint: tip.auto_midpoint,
            midpoint: tip.midpoint,
            auto_midpoint_value: tip.auto_midpoint_value,
            brightness: tip.brightness,
            contrast: tip.contrast,
        }
    }
}

/// Identity of the current texture bitmap (by `Arc` pointer + dims) so the
/// texture summary preview only reloads when the texture actually changes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextureSummaryKey {
    ptr: usize,
    len: usize,
    width: u32,
    height: u32,
}

impl TextureSummaryKey {
    fn from_tile(tile: &crita_brush_engine::GrayTile) -> Self {
        TextureSummaryKey {
            ptr: std::sync::Arc::as_ptr(&tile.data) as *const u8 as usize,
            len: tile.data.len(),
            width: tile.width,
            height: tile.height,
        }
    }
}

/// The Texture section's sub-tabs (Krita: `Texture` | `Options`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum TextureSubtab {
    #[default]
    Texture,
    Options,
}

pub struct BrushEditor {
    pub opts: PixelBrushParams,
    pub selected: OptionId,
    drag_point: Option<usize>,
    /// Which sensor's own curve is being edited (when not sharing one).
    selected_sensor: SensorId,
    preview: Option<egui::TextureHandle>,
    /// Last params the preview texture was built from (compared by value; the
    /// GrayTile/dense tip compares by `Arc` pointer, so this is cheap and
    /// allocation-free — no giant `format!` per frame).
    preview_params: Option<PixelBrushParams>,
    preview_last_build: Option<std::time::Instant>,
    fade_link: bool,
    soft_drag: Option<usize>,
    /// True while `tip_ui` renders the Masked Brush's secondary tip with
    /// `Use master size` on: the tip's Diameter/Size follows the primary and is
    /// shown disabled (edits would be discarded on readback anyway).
    tip_size_locked: bool,
    /// Single registry of which settings are mirrored into the Tool Settings
    /// panel (replaces the old loose arrays/flags). See [`ExposedSettings`].
    pub exposed: ExposedSettings,
    /// Which tree groups are open (craft `OpenSet`); General open by default.
    pub tree_open: craft::ui::list::OpenSet<tree::TreeNodeKey>,
    /// Texture section shown in the right panel (`Pattern` = the texture UI,
    /// `Strength` = Strength % + Pen Settings curve panel).
    pub selected_texture: Option<tree::TextureItem>,
    /// Blending Mode panel shown in the right panel.
    pub selected_blending: bool,
    /// The last non-Erase blending mode, restored when the Eraser toggle is
    /// switched off (Krita: re-selecting the previous mode).
    pub last_non_erase_blend: crita_brush_engine::BrushCompositeOp,
    /// Which Blending Mode groups are expanded (Favorites open by default).
    pub blend_open: std::collections::HashSet<crita_brush_engine::BlendCategory>,
    /// The Blending Mode filter text.
    pub blend_filter: String,
    /// Which Color item is selected in the tree (`None` = General option panel).
    selected_color: Option<ColorItem>,
    /// Which Masked Brush sub-item is selected (`None` = not in the masked tree).
    selected_masked: Option<MaskedItem>,
    /// Saved Painting Mode before the Krita Masked Brush forced Wash (restored
    /// when the mask is disabled or switched to CSP/Photoshop).
    saved_painting_mode: Option<crita_brush_engine::PaintingMode>,
    /// When on, brush edits re-render the last finished stroke on the canvas
    /// (live preview). When off, edits only change the current brush and the
    /// canvas is left untouched. Read by the app every frame.
    pub live_preview: bool,
    /// True while the active engine is `colorsmudge`: shows the Color Smudge
    /// section in Advanced Tool Settings and hides the Pixel-only mix fields.
    /// Synced from the app each frame (not persisted).
    pub is_colorsmudge: bool,
    /// Color Smudge params being edited (mirrors `ToolState::colorsmudge`). The
    /// app copies it in when not dirty and writes it back when `dirty`.
    pub colorsmudge: crita_brush_engine::ColorSmudgeParams,
    /// Set whenever a Color Smudge control was edited this frame; the app then
    /// copies `colorsmudge` back into `ToolState::colorsmudge`.
    pub colorsmudge_dirty: bool,
    /// Which `Length`/`ColorRate`/`Radius` sliders were edited this frame so the
    /// app can re-check their `.kpp` curve gate (`is_checked`).
    pub colorsmudge_dirty_flags: ColorSmudgeDirty,
    /// UI edit-state for Precision. Mirrors the Krita model (level 1..=5 +
    /// Auto); kept separate from the preset so edits are stable across frames.
    precision_ui: PrecisionUi,
    /// Text-tab edit state (Krita: TextBrushData). Rasterised to a `SampledTip`
    /// bitmap on change and stored in `opts.sampled`; the fields also survive
    /// switching tabs because they live here, not in the shared `sampled`.
    text: TextUi,
    /// Path typed in the Predefined tab's Import field (PNG/JPEG tip file).
    /// A queued native-file import request (set by a picker's Import button, run
    /// by the app on a later frame through `craft::dialogs`). Cleared once run.
    pub(crate) pending_import: Option<crate::brush_editor::asset_picker::ImportRequest>,
    /// Name of the selected predefined tip (Krita: the tip-name label).
    pub(crate) predefined_name: String,
    /// Id of the selected predefined tip asset (to highlight it in the compact
    /// `Predefined` grid); `None` for a procedural built-in or the default tip.
    pub(crate) selected_tip_id: Option<crita_assets::AssetId>,
    /// Disk-backed brush-asset catalog + lazy prepared-tip cache. Scanned once
    /// (from `CRITA_ASSETS_DIR` or `assets/`), listed without loading pixels;
    /// a tip is decoded only when selected. Empty fallback = built-in tips.
    pub(crate) assets: crate::brush_assets::BrushAssets,
    /// Modal brush-tip picker state (search + grid + import + rescan) for the
    /// primary tip.
    tip_picker: crate::brush_editor::asset_picker::AssetPicker,
    /// Separate picker state for the masked brush's tip, so its search/grid
    /// never leaks into the primary tip's picker.
    masked_tip_picker: crate::brush_editor::asset_picker::AssetPicker,
    /// Modal texture picker state.
    texture_picker: crate::brush_editor::asset_picker::AssetPicker,
    /// Cached 40×40 preview of the current tip for `tip_summary_row`, with the
    /// signature it was built from (so the texture is only regenerated when the
    /// tip/settings actually change, not every frame).
    tip_summary_tex: Option<(TipSummaryKey, egui::TextureHandle)>,
    /// Name of the currently bound texture/pattern (Krita: pattern name).
    pub(crate) texture_name: String,
    /// Cached 48×48 preview of `opts.texture.bitmap` for the Texture -> Pattern
    /// summary row.
    texture_summary_tex: Option<(TextureSummaryKey, egui::TextureHandle)>,
    /// Active sub-tab of the Texture section (Krita: `Texture` | `Options`).
    texture_subtab: TextureSubtab,
    /// Per-frame budget for loading gallery thumbnails from disk (the Predefined
    /// grid), reset in `show`. Avoids decoding every tip at once.
    pub(crate) gallery_budget: u32,
    /// Cached 48×48 gallery thumbnails for the Predefined tip grid, keyed by
    /// (id, side) so tiles do not reload from disk every frame.
    gallery_thumbs: std::collections::HashMap<(crita_assets::AssetId, u32), egui::TextureHandle>,
}

/// Text-tab settings (Krita `TextBrushData`: text, font, pipe mode).
struct TextUi {
    text: String,
    font_size: f32,
    pipe_mode: bool,
    /// Signature of the last rasterised tip `(text, size, pipe)`, so the bitmap
    /// is rebuilt only when the text settings change, not every frame.
    last_render: Option<(String, u32, bool)>,
}

impl Default for TextUi {
    fn default() -> Self {
        TextUi {
            text: "A".to_owned(),
            font_size: 128.0,
            pipe_mode: false,
            last_render: None,
        }
    }
}

/// Mirrors `PrecisionMode` (Krita `PrecisionData`: `precisionLevel` 1..=5 +
/// `useAutoPrecision`) for editing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PrecisionUi {
    level: u8,
    auto: bool,
    /// Last value written into `opts.precision`, to detect external changes.
    last_written: Option<PrecisionMode>,
}

impl Default for PrecisionUi {
    fn default() -> Self {
        PrecisionUi {
            level: 5,
            auto: false,
            last_written: None,
        }
    }
}

impl PrecisionUi {
    /// Adopt the preset's precision when it changed outside this widget.
    fn sync_from(&mut self, m: PrecisionMode) {
        if self.last_written == Some(m) {
            return;
        }
        self.level = m.level.clamp(1, 5);
        self.auto = m.auto;
        self.last_written = Some(m);
    }

    fn to_mode(self) -> PrecisionMode {
        PrecisionMode {
            level: self.level.clamp(1, 5),
            auto: self.auto,
        }
    }
}

/// Krita `calcPrecisionToolTip` (kis_brush_selection_widget.cpp): the exact
/// per-level tooltip text describing subpixel/brush-size precision.
pub(crate) fn precision_tooltip(level: u8) -> String {
    match level.clamp(1, 5) {
        1 => t("Precision Level 1 (fastest)\nSubpixel precision: disabled\nBrush size precision: 5%\n\nOptimal for very big brushes"),
        2 => t("Precision Level 2\nSubpixel precision: disabled\nBrush size precision: 1%\n\nOptimal for big brushes"),
        3 => t("Precision Level 3\nSubpixel precision: disabled\nBrush size precision: exact"),
        4 => t("Precision Level 4 (optimal)\nSubpixel precision: 50%\nBrush size precision: exact\n\nGives up to 50% better performance in comparison to Level 5"),
        _ => t("Precision Level 5 (best quality)\nSubpixel precision: exact\nBrush size precision: exact\n\nThe slowest performance. Best quality."),
    }
}

impl Default for BrushEditor {
    fn default() -> Self {
        Self {
            opts: PixelBrushParams::default(),
            selected: OptionId::Size,
            drag_point: None,
            selected_sensor: SensorId::Pressure,
            preview: None,
            preview_params: None,
            preview_last_build: None,
            fade_link: true,
            soft_drag: None,
            tip_size_locked: false,
            exposed: ExposedSettings::default(),
            selected_texture: None,
            selected_blending: false,
            last_non_erase_blend: crita_brush_engine::BrushCompositeOp::Normal,
            blend_open: {
                let mut set = std::collections::HashSet::new();
                set.insert(crita_brush_engine::BlendCategory::Favorites);
                set
            },
            blend_filter: String::new(),
            tree_open: {
                let mut o = craft::ui::list::OpenSet::new();
                o.set(&tree::TreeNodeKey::General, true);
                o
            },
            selected_color: None,
            selected_masked: None,
            saved_painting_mode: None,
            // Off by default: live re-render of the last stroke on brush edits
            // is opt-in (it re-executes the whole stroke; the user enables it
            // when they want the preview).
            live_preview: false,
            is_colorsmudge: false,
            colorsmudge: crita_brush_engine::ColorSmudgeParams {
                krita_engine: true,
                ..Default::default()
            },
            colorsmudge_dirty: false,
            colorsmudge_dirty_flags: ColorSmudgeDirty::default(),
            precision_ui: PrecisionUi::default(),
            text: TextUi::default(),
            pending_import: None,
            predefined_name: String::new(),
            selected_tip_id: None,
            assets: crate::brush_assets::BrushAssets::load_default(),
            tip_picker: crate::brush_editor::asset_picker::AssetPicker::for_tips(),
            masked_tip_picker: crate::brush_editor::asset_picker::AssetPicker::for_tips(),
            texture_picker: crate::brush_editor::asset_picker::AssetPicker::for_textures(),
            tip_summary_tex: None,
            texture_name: String::new(),
            texture_summary_tex: None,
            texture_subtab: TextureSubtab::default(),
            gallery_budget: 2,
            gallery_thumbs: std::collections::HashMap::new(),
        }
    }
}

/// SENSORS: todos têm fonte de input no engine hoje (Speed/Time vêm do
/// StrokeMetrics; Tangential/Perspective do PenSample, com fallback neutro),
pub(crate) const SENSORS: [(SensorId, &str); 16] = [
    (SensorId::Pressure, "Pressure"),
    (SensorId::PressureIn, "Pressure in"),
    (SensorId::TangentialPressure, "Tangential pressure"),
    (SensorId::DrawingAngle, "Drawing angle"),
    (SensorId::XTilt, "X-Tilt"),
    (SensorId::YTilt, "Y-Tilt"),
    (SensorId::TiltDirection, "Tilt direction"),
    (SensorId::TiltElevation, "Tilt elevation"),
    (SensorId::Rotation, "Rotation"),
    (SensorId::FuzzyPerDab, "Fuzzy dab"),
    (SensorId::FuzzyPerStroke, "Fuzzy stroke"),
    (SensorId::Speed, "Speed"),
    (SensorId::Fade, "Fade"),
    (SensorId::Distance, "Distance"),
    (SensorId::Time, "Time"),
    (SensorId::Perspective, "Perspective"),
];

/// Tracks which `Color Smudge` scalar sliders were edited in one frame so the
/// app reactivates the matching `.kpp` `Pressure<Opt>` curve gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorSmudgeDirty {
    pub length: bool,
    pub color_rate: bool,
    pub radius: bool,
}

impl BrushEditor {
    /// The Color Smudge section of Advanced Tool Settings (Krita
    /// `KisColorSmudgeOp` options). Every row carries its own eye so only the
    /// chosen options appear in the compact Tool Settings panel.
    pub(crate) fn color_smudge_ui(&mut self, ui: &mut egui::Ui) {
        use crita_brush_engine::SmudgeMode;
        let mut changed = false;
        for item in SmudgeItem::ALL {
            ui.horizontal(|ui| {
                crate::widgets::EyeToggle::setting(
                    &mut self.exposed,
                    ToolSettingId::Smudge(item),
                    item.label(),
                )
                .show(ui);
                match item {
                    SmudgeItem::Mode => {
                        let mut mode = self.colorsmudge.mode;
                        crate::widgets::select(
                            ui,
                            &mut mode,
                            &[
                                (
                                    SmudgeMode::Smearing,
                                    smudge_mode_label(SmudgeMode::Smearing),
                                ),
                                (SmudgeMode::Dulling, smudge_mode_label(SmudgeMode::Dulling)),
                            ],
                            "cs_mode",
                        );
                        if mode != self.colorsmudge.mode {
                            self.colorsmudge.mode = mode;
                            changed = true;
                        }
                    }
                    SmudgeItem::Engine => {
                        changed |= crate::widgets::checkbox_sm(
                            ui,
                            &mut self.colorsmudge.use_new_engine,
                            t("Use New Engine"),
                        );
                    }
                    SmudgeItem::SmearAlpha => {
                        changed |= crate::widgets::checkbox_sm(
                            ui,
                            &mut self.colorsmudge.smear_alpha,
                            t("Smear Alpha"),
                        );
                    }
                    SmudgeItem::Length => {
                        let mut v = self.colorsmudge.smudge_rate;
                        if crate::widgets::slider_f32(
                            ui,
                            &mut v,
                            0.0..=1.0,
                            t("Smudge Length"),
                            false,
                            true,
                        ) {
                            // The slider is the strength max (Krita `strengthValue`).
                            self.colorsmudge.smudge_rate = v;
                            self.colorsmudge.max_smudge_rate = v;
                            self.colorsmudge_dirty_flags.length = true;
                            changed = true;
                        }
                    }
                    SmudgeItem::ColorRate => {
                        if crate::widgets::slider_f32(
                            ui,
                            &mut self.colorsmudge.color_rate,
                            0.0..=1.0,
                            t("Color Rate"),
                            false,
                            true,
                        ) {
                            self.colorsmudge_dirty_flags.color_rate = true;
                            changed = true;
                        }
                    }
                    SmudgeItem::Radius => {
                        let max = if self.colorsmudge.use_new_engine {
                            1.0
                        } else {
                            3.0
                        };
                        if crate::widgets::slider_f32(
                            ui,
                            &mut self.colorsmudge.smudge_radius,
                            0.0..=max,
                            t("Smudge Radius"),
                            false,
                            true,
                        ) {
                            self.colorsmudge_dirty_flags.radius = true;
                            changed = true;
                        }
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            changed |= crate::widgets::checkbox_sm(
                ui,
                &mut self.colorsmudge.overlay_mode,
                t("Overlay mode"),
            );
        });
        if changed {
            self.colorsmudge.krita_engine = true;
            self.colorsmudge_dirty = true;
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, preview: &PixelBrushParams) {
        // Reset the per-frame gallery thumbnail budget.
        self.gallery_budget = 2;
        // Keep the Painting Mode lock in sync with the Masked Brush state.
        self.sync_painting_mode_lock();
        ui.add_space(4.0);
        ui.label(t("Advanced Tool Settings"));
        ui.separator();
        // Fixed footer first so the scroll area gets the remaining height; the
        // Precision bar sits at the bottom of the panel, OUTSIDE the scrolling
        // body (never inside Brush Tip, never in the section tree), just above
        // the app footer — matching the reference layout.
        egui::Panel::bottom("brush_editor_footer")
            .resizable(false)
            // No frame of its own: the footer inherits the panel's light
            // background instead of painting a default dark strip.
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.precision_bar(ui);
            });
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::CollapsingHeader::new(
                    egui::RichText::new(t("Brush Tip")).color(ui.visuals().text_color()),
                )
                .default_open(true)
                .show(ui, |ui| self.tip_ui(ui));
                ui.add_space(4.0);
                // Mesmo padrão recolhível do "Brush Tip" (setinha/disclosure).
                egui::CollapsingHeader::new(
                    egui::RichText::new(t("Stabilization")).color(ui.visuals().text_color()),
                )
                .default_open(true)
                .show(ui, |ui| self.stabilization_ui(ui));
                ui.add_space(4.0);
                if self.is_colorsmudge {
                    egui::CollapsingHeader::new(
                        egui::RichText::new(t("Color Smudge")).color(ui.visuals().text_color()),
                    )
                    .default_open(true)
                    .show(ui, |ui| self.color_smudge_ui(ui));
                    ui.add_space(4.0);
                }
                // Krita order in the brush settings tree: General, Color,
                // Texture, Masked Brush. All four live in one craft
                // `List::tree(true)` (left) with [eye | check | name] columns;
                // the selected node routes the right panel. General starts
                // open. Colours come from the craft/egui theme (no hardcoded
                // background), so the tree reads on the active theme.
                ui.horizontal_top(|ui| {
                    // craft-first tree: one `List::tree` with [eye|check|name]
                    // columns (sweepable), replacing the old CollapsingHeaders.
                    let total = ui.available_width();
                    let nav_w = (total - 170.0).clamp(120.0, 200.0);
                    let mut activated = None;
                    ui.vertical(|ui| {
                        ui.set_width(nav_w);
                        activated = tree::show(self, ui);
                        ui.add_space(4.0);
                        let cb = craft::ui::choice::Checkbox::new(
                            craft::ui::contract::Bind::bound(&mut self.live_preview),
                        )
                        .label(t("Live Preview"))
                        .tooltip(t("Apply brush edits to the last stroke on the canvas"))
                        .size(craft::theme::ControlSize::Sm);
                        cb.show(ui);
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(0.0);
                        ui.set_max_width(ui.available_width());
                        if let Some(node) = activated {
                            self.select_node(node);
                        }
                        match self.selected_node() {
                            tree::TreeNodeKey::MaskedItem(mi) => self.masked_item_panel(ui, mi),
                            tree::TreeNodeKey::ColorItem(item) => self.color_item_panel(ui, item),
                            tree::TreeNodeKey::TextureItem(tree::TextureItem::Pattern) => {
                                self.texture_ui(ui)
                            }
                            tree::TreeNodeKey::TextureItem(tree::TextureItem::Strength) => {
                                self.texture_strength_panel(ui)
                            }
                            tree::TreeNodeKey::BlendingMode => self.blending_mode_panel(ui),
                            tree::TreeNodeKey::Option(id) => {
                                self.selected = id;
                                self.option_panel(ui);
                            }
                            _ => self.option_panel(ui),
                        }
                    });
                });
                ui.add_space(4.0);
                self.preview(ui, preview);
            });
    }

    /// Fixed footer bar of the brush editor: Precision (Krita's
    /// KisPrecisionOption). Lives OUTSIDE the scrolling body so it is always
    /// reachable, and it only reads/mutates `opts.precision` — no rasterization
    /// math here (that is `crita_brush_engine::PrecisionMode::effective`).
    fn precision_bar(&mut self, ui: &mut egui::Ui) {
        // Adopt the preset's value when it changed elsewhere (preset load, undo).
        self.precision_ui.sync_from(self.opts.precision);
        ui.add_space(2.0);
        // Krita layout (wdgbrushchooser.ui): [Auto] ..... [Precision: 1..5].
        // The slider is disabled while Auto is on (auto picks the level from the
        // dab size), exactly like Krita's `setDisabled` on the slider + label.
        ui.horizontal(|ui| {
            let mut auto = self.precision_ui.auto;
            let out = craft::ui::choice::Checkbox::new(craft::ui::contract::Bind::bound(&mut auto))
                .label(t("Auto"))
                .tooltip(t(
                    "Pick the precision level automatically from the brush size",
                ))
                .size(craft::theme::ControlSize::Sm)
                .show(ui);
            if out.value().is_some() {
                self.precision_ui.auto = auto;
                self.write_precision();
            }
            // The level field takes the room left, so `Auto` keeps its own width
            // and the label + track never spill. The live value comes from
            // `out.value()` so dragging the thumb updates every frame.
            ui.add_space(6.0);
            ui.label(t("Precision:"));
            let tip =
                craft::ui::contract::Tooltip::from(precision_tooltip(self.precision_ui.level));
            let mut level = self.precision_ui.level.clamp(1, 5) as i32;
            if crate::widgets::slider_i32_tip(
                ui,
                &mut level,
                1..=5,
                "",
                !self.precision_ui.auto,
                Some(tip),
            ) {
                self.precision_ui.level = level.clamp(1, 5) as u8;
                self.write_precision();
            }
        });
        ui.add_space(2.0);
        ui.separator();
    }

    /// Test-only: swap the asset catalog (e.g. a temp dir) without rescanning
    /// the user's folders.
    #[cfg(test)]
    pub(crate) fn set_assets_for_test(&mut self, assets: crate::brush_assets::BrushAssets) {
        self.assets = assets;
    }

    /// Test-only: choose the active Texture sub-tab.
    #[cfg(test)]
    pub(crate) fn set_texture_subtab_for_test(&mut self, tab: TextureSubtab) {
        self.texture_subtab = tab;
    }

    /// A cached 48×48 gallery thumbnail for `id` (asset id), loaded from the
    /// catalog on first use and reused thereafter.
    pub(crate) fn gallery_thumb(
        &mut self,
        ctx: &egui::Context,
        id: &crita_assets::AssetId,
        side: u32,
    ) -> Option<egui::TextureHandle> {
        let key = (id.clone(), side);
        if let Some(h) = self.gallery_thumbs.get(&key) {
            return Some(h.clone());
        }
        // Budget: load at most a few new thumbnails per frame; a pending one is
        // skipped (placeholder) and a repaint is requested so it appears soon.
        if self.gallery_budget == 0 {
            ctx.request_repaint();
            return None;
        }
        self.gallery_budget -= 1;
        let th = self.assets.thumbnail(id, side)?;
        let mut pixels = Vec::with_capacity(th.rgba.len() / 4);
        for p in th.rgba.as_chunks::<4>().0 {
            pixels.push(egui::Color32::from_rgba_unmultiplied(
                p[0], p[1], p[2], p[3],
            ));
        }
        let img = egui::ColorImage::new([side as usize, side as usize], pixels);
        let handle = ctx.load_texture(
            format!("predet-thumb-{}-{side}", id.as_str()),
            img,
            egui::TextureOptions::LINEAR,
        );
        self.gallery_thumbs.insert(key, handle.clone());
        Some(handle)
    }

    /// Applies an asset picked through the native file picker (or any caller)
    /// to the primary tip: binds the shared `SampledTip`, sets the name. Same
    /// path as the picker grid, so imported assets behave like catalogued ones.
    pub(crate) fn apply_picked_tip(
        &mut self,
        id: &crita_assets::AssetId,
        name: &str,
        spacing: Option<f32>,
    ) {
        if let Some(sampled) = self
            .assets
            .load_sampled(id, self.opts.sampled.effective_application())
        {
            self.opts.sampled = sampled;
            self.opts.brush_type = crita_brush_engine::BrushType::Predefined;
            self.predefined_name = name.to_owned();
            if let (Some(sp), false) = (spacing, self.opts.tip.auto_spacing) {
                self.opts.spacing = sp;
            }
        }
    }

    /// Surfaces a failed picker-import inline on the tip or texture picker,
    /// depending on the wanted kind.
    pub(crate) fn report_picker_import_error(
        &mut self,
        kind: crita_assets::AssetKind,
        msg: impl Into<String>,
    ) {
        let msg = msg.into();
        match kind {
            crita_assets::AssetKind::Pattern
            | crita_assets::AssetKind::PaperTexture
            | crita_assets::AssetKind::Tone => self.texture_picker.set_error(msg),
            _ => self.tip_picker.set_error(msg),
        }
    }

    /// Test-only: preselect a Masked sub-item without going through the tree.
    #[cfg(test)]
    pub(crate) fn select_masked_for_test(&mut self, item: crate::brush_editor::MaskedItem) {
        self.selected_masked = Some(item);
        self.selected_color = None;
    }

    /// Krita Masked Brush forces `Wash`: save the user's Painting Mode on
    /// entering the lock and restore it on leaving (disabled or CSP behavior).
    /// Idempotent per frame; only acts on the enabled/behavior transition.
    pub(crate) fn sync_painting_mode_lock(&mut self) {
        use crita_brush_engine::{MaskingBehavior, PaintingMode};
        let mb = &self.opts.masked_brush;
        let locked = mb.enabled && mb.behavior == MaskingBehavior::Krita;
        let cd = &mut self.opts.color_dynamics;
        if locked {
            if cd.painting_mode != PaintingMode::Wash {
                if self.saved_painting_mode.is_none() {
                    self.saved_painting_mode = Some(cd.painting_mode);
                }
                cd.painting_mode = PaintingMode::Wash;
            }
        } else if let Some(prev) = self.saved_painting_mode.take() {
            cd.painting_mode = prev;
        }
    }

    /// The tree node currently shown in the right panel.
    pub(crate) fn selected_node(&self) -> tree::TreeNodeKey {
        if self.selected_blending {
            tree::TreeNodeKey::BlendingMode
        } else if let Some(ti) = self.selected_texture {
            tree::TreeNodeKey::TextureItem(ti)
        } else if let Some(mi) = self.selected_masked {
            tree::TreeNodeKey::MaskedItem(mi)
        } else if let Some(ci) = self.selected_color {
            tree::TreeNodeKey::ColorItem(ci)
        } else {
            tree::TreeNodeKey::Option(self.selected)
        }
    }

    /// Route the right panel from a tree selection.
    pub(crate) fn select_node(&mut self, node: tree::TreeNodeKey) {
        self.drag_point = None;
        match node {
            tree::TreeNodeKey::Option(id) => {
                self.selected = id;
                self.selected_texture = None;
                self.selected_color = None;
                self.selected_masked = None;
                self.selected_blending = false;
            }
            tree::TreeNodeKey::ColorItem(ci) => {
                self.selected_color = Some(ci);
                self.selected_texture = None;
                self.selected_masked = None;
                self.selected_blending = false;
            }
            tree::TreeNodeKey::MaskedItem(mi) => {
                self.selected_masked = Some(mi);
                self.selected_texture = None;
                self.selected_color = None;
                self.selected_blending = false;
            }
            tree::TreeNodeKey::TextureItem(item) => {
                self.selected_texture = Some(item);
                self.selected_color = None;
                self.selected_masked = None;
                self.selected_blending = false;
            }
            // Pressing the Texture group header keeps the current child panel
            // (it is a pure group header now, like General).
            tree::TreeNodeKey::Texture => {}
            tree::TreeNodeKey::BlendingMode => {
                self.selected_blending = true;
                self.selected_texture = None;
                self.selected_color = None;
                self.selected_masked = None;
            }
            _ => {}
        }
    }

    fn write_precision(&mut self) {
        let mode = self.precision_ui.to_mode();
        self.opts.precision = mode;
        self.precision_ui.last_written = Some(mode);
    }

    fn preview(&mut self, ui: &mut egui::Ui, params: &PixelBrushParams) {
        const PREVIEW_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
        let dirty = self.preview.is_none() || self.preview_params.as_ref() != Some(params);
        let should_build = if !dirty {
            false
        } else if self.preview.is_none() {
            true
        } else {
            match self.preview_last_build {
                None => true,
                Some(t) => {
                    let elapsed = t.elapsed();
                    if elapsed >= PREVIEW_MIN_INTERVAL {
                        true
                    } else {
                        ui.ctx()
                            .request_repaint_after(PREVIEW_MIN_INTERVAL - elapsed);
                        false
                    }
                }
            }
        };
        if should_build {
            let (w, h) = (300usize, 84usize);
            let mut p = params.clone();
            // Preview: sem coleta do canvas (o canvas do preview é vazio e o
            // propósito é mostrar o brush, não a mistura).
            p.auto_mix = None;
            p.mix_per_dab = false;
            let mut img = Image::new(w, h, Rgba::TRANSPARENT);
            let mut brush = PixelBrush::new(p);
            let steps = 48;
            let mut last = None;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let x = 8.0 + t * (w as f32 - 16.0);
                let y = h as f32 * 0.5 + (t * std::f32::consts::TAU).sin() * (h as f32 * 0.25);
                let s = PenSample {
                    pressure: 0.1 + 0.9 * t,
                    ..PenSample::mouse(x, y)
                };
                if i == 0 {
                    brush.reset_stroke();
                }
                brush.line_to(&mut img, &s);
                last = Some((x, y));
            }
            let _ = last;
            let image = color_image(&img);
            match &mut self.preview {
                Some(tex) => tex.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.preview = Some(ui.ctx().load_texture(
                        "brush-editor-preview",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
            self.preview_params = Some(params.clone());
            self.preview_last_build = Some(std::time::Instant::now());
        }
        ui.label("preview: pressure 10% → 100%");
        if let Some(tex) = &self.preview {
            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::new(300.0, 84.0)));
        }
    }
}

/// Set a masked sub-item's activation.
pub(crate) fn masked_set_checked(
    mb: &mut crita_brush_engine::MaskedBrush,
    node: tree::TreeNodeKey,
    on: bool,
) {
    match node {
        tree::TreeNodeKey::Masked => mb.enabled = on,
        tree::TreeNodeKey::MaskedItem(item) => tabs::masked_item_set_checked(mb, item, on),
        _ => {}
    }
}

pub(crate) fn liquify_mode_label(mode: crita_brush_engine::LiquifyMode) -> String {
    use crate::i18n::t;
    use crita_brush_engine::LiquifyMode as M;
    match mode {
        M::Push => t("Push"),
        M::Expand => t("Expand"),
        M::Pinch => t("Pinch"),
        M::PushLeft => t("Push left"),
        M::PushRight => t("Push right"),
        M::TwirlCw => t("Twirl CW"),
        M::TwirlCcw => t("Twirl CCW"),
        M::Reconstruct => t("Reconstruct"),
        M::Smooth => t("Smooth"),
    }
}

fn smudge_mode_label(m: crita_brush_engine::SmudgeMode) -> String {
    use crita_brush_engine::SmudgeMode;
    match m {
        SmudgeMode::Smearing => t("Smearing"),
        SmudgeMode::Dulling => t("Dulling"),
    }
}
