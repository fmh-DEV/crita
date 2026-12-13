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
mod curve_widget;
mod options;
pub mod stabilization;
mod tabs;
#[cfg(test)]
mod tests;
mod tip_preview;
mod tree_row;

pub(crate) use curve_widget::spacing_slider;
#[cfg(test)]
pub(crate) use curve_widget::{spacing_curve_frac, spacing_from_frac};
pub use options::{option_of, option_of_mut, ColorItem, OptionId};

use crita_brush_engine::{
    Image, PaintOp, PenSample, PixelBrush, PixelBrushParams, PrecisionMode, Rgba, SensorId,
};
use eframe::egui::{self, Vec2};

use crate::canvas::color_image;
use crate::i18n::t;

/// Editor state that is not part of the preset: selection, drag and the
/// cached preview.
/// Sub-items of the Masked Brush tree (Krita order under "Masked Brush").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MaskedItem {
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
    pub(crate) const ALL: [MaskedItem; 8] = [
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
    pub(crate) fn index(self) -> usize {
        MaskedItem::ALL.iter().position(|&x| x == self).unwrap_or(0)
    }
    pub(crate) fn label(self) -> &'static str {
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
    fade_link: bool,
    soft_drag: Option<usize>,
    /// CSP "eye": whether the option is mirrored in the Tool Settings window.
    pub exposed: [bool; 10],
    /// CSP "eye" per `Color` item: whether the item is mirrored in Tool
    /// Settings. Same role as `exposed` for the General options. Indexed by
    /// position in `ColorItem::ALL`.
    pub color_exposed: [bool; ColorItem::ALL.len()],
    /// Which Color item is selected in the tree (`None` = General option panel).
    selected_color: Option<ColorItem>,
    /// Which Masked Brush sub-item is selected (`None` = not in the masked tree).
    selected_masked: Option<MaskedItem>,
    /// CSP "eye" for the Masked Brush `Enabled` toggle (show it in Tool
    /// Settings). Same role as `exposed`/`color_exposed`.
    pub masked_enabled_exposed: bool,
    /// CSP "eye" per Masked Brush sub-item (indexed by `MaskedItem::index`).
    pub masked_exposed: [bool; MaskedItem::ALL.len()],
    /// Saved Painting Mode before the Krita Masked Brush forced Wash (restored
    /// when the mask is disabled or switched to CSP/Photoshop).
    saved_painting_mode: Option<crita_brush_engine::PaintingMode>,
    /// When on, brush edits re-render the last finished stroke on the canvas
    /// (live preview). When off, edits only change the current brush and the
    /// canvas is left untouched. Read by the app every frame.
    pub live_preview: bool,
    /// UI edit-state for Precision. Mirrors the Krita model (level 1..=5 +
    /// Auto); kept separate from the preset so edits are stable across frames.
    precision_ui: PrecisionUi,
    /// Text-tab edit state (Krita: TextBrushData). Rasterised to a `SampledTip`
    /// bitmap on change and stored in `opts.sampled`; the fields also survive
    /// switching tabs because they live here, not in the shared `sampled`.
    text: TextUi,
    /// Path typed in the Predefined tab's Import field (PNG/JPEG tip file).
    import_path: String,
    /// Name of the selected predefined tip (Krita: the tip-name label).
    predefined_name: String,
    /// Disk-backed brush-asset catalog + lazy prepared-tip cache. Scanned once
    /// (from `CRITA_ASSETS_DIR` or `assets/`), listed without loading pixels;
    /// a tip is decoded only when selected. Empty fallback = built-in tips.
    assets: crate::brush_assets::BrushAssets,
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
            fade_link: true,
            soft_drag: None,
            exposed: {
                let mut e = [false; 10];
                e[OptionId::Size.index()] = true;
                e[OptionId::Opacity.index()] = true;
                e
            },
            color_exposed: [false; ColorItem::ALL.len()],
            selected_color: None,
            selected_masked: None,
            masked_enabled_exposed: false,
            masked_exposed: [false; MaskedItem::ALL.len()],
            saved_painting_mode: None,
            live_preview: true,
            precision_ui: PrecisionUi::default(),
            text: TextUi::default(),
            import_path: String::new(),
            predefined_name: String::new(),
            assets: crate::brush_assets::BrushAssets::load_default(),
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

impl BrushEditor {
    pub fn show(&mut self, ui: &mut egui::Ui, preview: &PixelBrushParams) {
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
                // Krita order in the brush settings tree: General, Color,
                // Texture, Masked Brush. Every section is a CollapsingHeader
                // (same triangle); General starts open. All text uses the
                // craft/egui theme colours — no hardcoded dark background, so
                // the tree matches the active (light) theme with readable
                // high-contrast labels; muted is reserved for disabled items.
                ui.horizontal_top(|ui| {
                    // A largura da árvore cede espaço ao editor da direita:
                    // fixar 170 + um editor de 150..210 estourava o painel e
                    // empurrava a curva PARA BAIXO da barra de rolagem (ela
                    // ficava coberta). Reservamos ~150 px para o editor.
                    let total = ui.available_width();
                    let nav_w = (total - 150.0).clamp(110.0, 170.0);
                    ui.vertical(|ui| {
                        // Fixed width: with_right_to_left rows below would
                        // otherwise expand the column to the whole panel and
                        // squeeze the curve/sensor editor (right column) to
                        // zero width ("editor disappeared").
                        ui.set_width(nav_w);
                        egui::CollapsingHeader::new(
                            egui::RichText::new(t("General")).color(ui.visuals().text_color()),
                        )
                        .id_salt("general_section")
                        .default_open(true)
                        .show(ui, |ui| {
                            for id in OptionId::ALL {
                                let checked = option_of(&self.opts, id).is_checked;
                                let selected = self.selected == id
                                    && self.selected_color.is_none()
                                    && self.selected_masked.is_none();
                                let checkable = if id.is_checkable() {
                                    Some(checked)
                                } else {
                                    None
                                };
                                let mut on = checkable;
                                let out = tree_row::tree_row(
                                    ui,
                                    &mut self.exposed[id.index()],
                                    on.as_mut(),
                                    checked,
                                    &t(id.label()),
                                    selected,
                                    id.label(),
                                    true,
                                );
                                if let Some(v) = on {
                                    if out.toggle_changed && v != checked {
                                        option_of_mut(&mut self.opts, id).is_checked = v;
                                    }
                                }
                                if out.clicked {
                                    self.selected = id;
                                    self.selected_color = None;
                                    self.selected_masked = None;
                                    self.drag_point = None;
                                }
                            }
                        });
                        egui::CollapsingHeader::new(
                            egui::RichText::new(t("Color")).color(ui.visuals().text_color()),
                        )
                        .id_salt("color_section")
                        .default_open(false)
                        .show(ui, |ui| {
                            for item in ColorItem::ALL {
                                let enabled = item.is_enabled(&self.opts);
                                let selected = self.selected_color == Some(item)
                                    && self.selected_masked.is_none();
                                let mut on = if item.is_checkable() {
                                    Some(enabled)
                                } else {
                                    None
                                };
                                let out = tree_row::tree_row(
                                    ui,
                                    &mut self.color_exposed[item.index()],
                                    on.as_mut(),
                                    enabled,
                                    &t(item.label()),
                                    selected,
                                    item.label(),
                                    true,
                                );
                                if let Some(v) = on {
                                    if out.toggle_changed && v != enabled {
                                        item.set_enabled(&mut self.opts, v);
                                    }
                                }
                                if out.clicked {
                                    self.selected_color = Some(item);
                                    self.selected_masked = None;
                                    self.drag_point = None;
                                }
                            }
                        });
                        egui::CollapsingHeader::new(
                            egui::RichText::new(t("Texture")).color(ui.visuals().text_color()),
                        )
                        .id_salt("texture_section")
                        .default_open(false)
                        .show(ui, |ui| self.texture_ui(ui));
                        egui::CollapsingHeader::new(
                            egui::RichText::new(t("Masked Brush")).color(ui.visuals().text_color()),
                        )
                        .id_salt("masked_section")
                        .default_open(false)
                        .show(ui, |ui| self.masked_ui(ui));
                        ui.add_space(4.0);
                        // Live preview toggle: when on, editing a brush parameter
                        // re-renders the last finished stroke on the canvas in
                        // place. When off, edits only change the current brush
                        // and leave the canvas untouched (the app reads this).
                        ui.checkbox(&mut self.live_preview, t("Live Preview"))
                            .on_hover_text(t("Apply brush edits to the last stroke on the canvas"));
                    });
                    ui.separator();
                    // O editor da direita ocupa só a largura restante (nunca
                    // transborda para o lado, sob a barra de rolagem); o
                    // gráfico da curva encolhe até caber.
                    ui.vertical(|ui| {
                        ui.set_min_width(0.0);
                        ui.set_max_width(ui.available_width());
                        if let Some(mi) = self.selected_masked {
                            self.masked_item_panel(ui, mi);
                        } else if let Some(item) = self.selected_color {
                            self.color_item_panel(ui, item);
                        } else {
                            self.option_panel(ui);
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
        // Krita layout (wdgbrushchooser.ui): [Auto] ..... [Precision:] [slider 1..5].
        // The slider is disabled while Auto is on (auto picks the level from the
        // dab size), exactly like Krita's `setDisabled` on the slider + label.
        ui.horizontal(|ui| {
            let mut auto = self.precision_ui.auto;
            if ui
                .checkbox(&mut auto, t("Auto"))
                .on_hover_text(t(
                    "Pick the precision level automatically from the brush size",
                ))
                .changed()
            {
                self.precision_ui.auto = auto;
                self.write_precision();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut level = self.precision_ui.level.clamp(1, 5);
                ui.add_enabled_ui(!self.precision_ui.auto, |ui| {
                    let resp = ui.add(
                        egui::Slider::new(&mut level, 1..=5)
                            .show_value(true)
                            .clamping(egui::SliderClamping::Always),
                    );
                    if resp.changed() {
                        self.precision_ui.level = level.clamp(1, 5);
                        self.write_precision();
                    }
                    resp.on_hover_text(precision_tooltip(level));
                });
                ui.label(t("Precision:"));
            });
        });
        ui.add_space(2.0);
        ui.separator();
    }

    /// Publishes the edited precision to the preset draft (the app commits the
    /// draft to the tool state, like every other editor control).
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

    fn write_precision(&mut self) {
        let mode = self.precision_ui.to_mode();
        self.opts.precision = mode;
        self.precision_ui.last_written = Some(mode);
    }

    fn preview(&mut self, ui: &mut egui::Ui, params: &PixelBrushParams) {
        if self.preview.is_none() || self.preview_params.as_ref() != Some(params) {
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
        }
        ui.label("preview: pressure 10% → 100%");
        if let Some(tex) = &self.preview {
            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::new(300.0, 84.0)));
        }
    }
}
