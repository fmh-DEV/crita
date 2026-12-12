//! Brush Editor prototype (ADR-0010, WIP): edits the Pixel Engine options
//! that already exist in the core, with the Krita layout — the option list,
//! "Enable Pen Settings" (sensors) and an editable response curve.
//!
//! The editor does not invent parameters: every option here is a
//! `CurveOption` the engine already consumes (Size, Ratio, Spacing, Mirror,
//! Softness, Rotation, Sharpness, Scatter, Opacity, Flow). Options not yet
//! ported (Color dynamics, Texture, Masked Brush, Brush Tip) are listed
//! greyed out as placeholders so the gap stays visible.
//!
//! The preview strip at the bottom paints with the real `PixelBrush` along
//! a pressure ramp (10% → 100%), so a curve edit is visible immediately —
//! replacing the old "simulate pressure" slider as the way to test.

use craft::ui::contract::Show as _;
use craft::ui::display::{Picture, PictureSize};
use craft::ui::list::ThumbSize;
use craft::ui::primitives::Revision;
use crita_brush_engine::{
    AutoBrushMask, BrushApplication, BrushTip, BrushType, CubicCurve, CurveMode, CurveOption,
    CurvePoint, DabGeometry, GrayTile, Image, MaskType, PaintOp, PenSample, PixelBrush,
    PixelBrushParams, PrecisionMode, Rgba, SampledTip, SensorData, SensorId, Stabilization,
    TipKind, TipShape, AIRBRUSH_RATE_MAX, AIRBRUSH_RATE_MIN,
};
use eframe::egui::{self, Pos2, Sense, Stroke, Vec2};

use crate::canvas::color_image;
use crate::i18n::t;

/// Options the Pixel Engine implements today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionId {
    Size,
    Ratio,
    Spacing,
    Mirror,
    Softness,
    Rotation,
    Sharpness,
    Scatter,
    Opacity,
    Flow,
}

impl OptionId {
    /// Krita's General order (Opacity/Flow first, then the brush options).
    pub const ALL: [OptionId; 10] = [
        OptionId::Opacity,
        OptionId::Flow,
        OptionId::Size,
        OptionId::Ratio,
        OptionId::Spacing,
        OptionId::Mirror,
        OptionId::Softness,
        OptionId::Rotation,
        OptionId::Sharpness,
        OptionId::Scatter,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OptionId::Size => "Size",
            OptionId::Ratio => "Ratio",
            OptionId::Spacing => "Spacing",
            OptionId::Mirror => "Mirror",
            OptionId::Softness => "Softness",
            OptionId::Rotation => "Rotation",
            OptionId::Sharpness => "Sharpness",
            OptionId::Scatter => "Scatter",
            OptionId::Opacity => "Opacity",
            OptionId::Flow => "Flow",
        }
    }

    fn is_checkable(self) -> bool {
        // Krita: Flow is not checkable (always applied).
        self != OptionId::Flow
    }

    /// Index into the `exposed` table.
    pub fn index(self) -> usize {
        match self {
            OptionId::Opacity => 0,
            OptionId::Flow => 1,
            OptionId::Size => 2,
            OptionId::Ratio => 3,
            OptionId::Spacing => 4,
            OptionId::Mirror => 5,
            OptionId::Softness => 6,
            OptionId::Rotation => 7,
            OptionId::Sharpness => 8,
            OptionId::Scatter => 9,
        }
    }
}

/// O preset do brush agora é estado do core (`crita-brush-engine`); o editor
/// edita um draft desse tipo e o app commita via `tools.setBrush`
/// (`crita-engine`). Mantemos o alias para o código do painel.
/// Acesso à dinâmica por `OptionId` no preset do core.
pub fn option_of<'a>(brush: &'a PixelBrushParams, id: OptionId) -> &'a CurveOption {
    match id {
        OptionId::Size => &brush.size_option,
        OptionId::Ratio => &brush.ratio_option,
        OptionId::Spacing => &brush.spacing_option,
        OptionId::Mirror => &brush.mirror_option.option,
        OptionId::Softness => &brush.softness_option,
        OptionId::Rotation => &brush.rotation_option,
        OptionId::Sharpness => &brush.sharpness_option,
        OptionId::Scatter => &brush.scatter_option,
        OptionId::Opacity => &brush.opacity_option,
        OptionId::Flow => &brush.flow_option,
    }
}

pub fn option_of_mut<'a>(brush: &'a mut PixelBrushParams, id: OptionId) -> &'a mut CurveOption {
    match id {
        OptionId::Size => &mut brush.size_option,
        OptionId::Ratio => &mut brush.ratio_option,
        OptionId::Spacing => &mut brush.spacing_option,
        OptionId::Mirror => &mut brush.mirror_option.option,
        OptionId::Softness => &mut brush.softness_option,
        OptionId::Rotation => &mut brush.rotation_option,
        OptionId::Sharpness => &mut brush.sharpness_option,
        OptionId::Scatter => &mut brush.scatter_option,
        OptionId::Opacity => &mut brush.opacity_option,
        OptionId::Flow => &mut brush.flow_option,
    }
}

/// Items listed under the `Color` section in the tree (Krita order). Each
/// opens a specific right-panel editor; `None` selection means the General
/// option panel is shown instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorItem {
    Source,
    Darken,
    Mix,
    Hue,
    Saturation,
    Value,
    Airbrush,
    Rate,
    PaintingMode,
    ColorMixing,
}

impl ColorItem {
    pub const ALL: [ColorItem; 10] = [
        ColorItem::Source,
        ColorItem::Darken,
        ColorItem::Mix,
        ColorItem::Hue,
        ColorItem::Saturation,
        ColorItem::Value,
        ColorItem::Airbrush,
        ColorItem::Rate,
        ColorItem::PaintingMode,
        ColorItem::ColorMixing,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ColorItem::Source => "Source",
            ColorItem::Darken => "Darken",
            ColorItem::Mix => "Mix",
            ColorItem::Hue => "Hue",
            ColorItem::Saturation => "Saturation",
            ColorItem::Value => "Value",
            ColorItem::Airbrush => "Airbrush",
            ColorItem::Rate => "Rate",
            ColorItem::PaintingMode => "Painting Mode",
            ColorItem::ColorMixing => "Color Mixing",
        }
    }

    /// Index into the `color_exposed` visibility table.
    pub fn index(self) -> usize {
        ColorItem::ALL.iter().position(|&x| x == self).unwrap_or(0)
    }

    /// The item has a real on/off toggle of its own (like General's
    /// checkable options). `PaintingMode`/`ColorMixing` are mode selectors
    /// (no enable flag), so show just the visibility eye for them.
    pub fn is_checkable(self) -> bool {
        !matches!(self, ColorItem::PaintingMode | ColorItem::ColorMixing)
    }

    /// Whether the item's on/off flag is currently enabled (for the tree
    /// checkbox and the muted label). Mode-only items are always "on".
    pub fn is_enabled(self, b: &PixelBrushParams) -> bool {
        match self {
            ColorItem::Source => b.color_dynamics.source.is_checked,
            ColorItem::Darken => b.color_dynamics.darken.is_checked,
            ColorItem::Mix => b.color_dynamics.mix.is_checked,
            ColorItem::Hue => b.color_dynamics.hsv.is_checked,
            ColorItem::Saturation => b.color_dynamics.sat.is_checked,
            ColorItem::Value => b.color_dynamics.val.is_checked,
            ColorItem::Airbrush => b.airbrush.enabled,
            ColorItem::Rate => b.airbrush.option.is_checked,
            ColorItem::PaintingMode | ColorItem::ColorMixing => true,
        }
    }

    /// Toggle the item's on/off flag (no-op for mode-only items).
    pub fn set_enabled(self, b: &mut PixelBrushParams, on: bool) {
        match self {
            ColorItem::Source => b.color_dynamics.source.is_checked = on,
            ColorItem::Darken => b.color_dynamics.darken.is_checked = on,
            ColorItem::Mix => b.color_dynamics.mix.is_checked = on,
            ColorItem::Hue => b.color_dynamics.hsv.is_checked = on,
            ColorItem::Saturation => b.color_dynamics.sat.is_checked = on,
            ColorItem::Value => b.color_dynamics.val.is_checked = on,
            ColorItem::Airbrush => b.airbrush.enabled = on,
            ColorItem::Rate => b.airbrush.option.is_checked = on,
            ColorItem::PaintingMode | ColorItem::ColorMixing => {}
        }
    }
}

/// Editor state that is not part of the preset: selection, drag and the
/// cached preview.
pub struct BrushEditor {
    pub opts: PixelBrushParams,
    pub selected: OptionId,
    drag_point: Option<usize>,
    /// Which sensor's own curve is being edited (when not sharing one).
    selected_sensor: SensorId,
    preview: Option<egui::TextureHandle>,
    preview_key: String,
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
struct PrecisionUi {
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
fn precision_tooltip(level: u8) -> String {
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
            preview_key: String::new(),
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
/// então todos usam o mesmo checkbox habilitado.
const SENSORS: [(SensorId, &str); 16] = [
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
    /// Draws the editor. `preview` is a fully built brush (base scalars +
    /// options + colour) used to render the pressure strip.
    pub fn show(&mut self, ui: &mut egui::Ui, preview: &PixelBrushParams) {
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
                                ui.horizontal(|ui| {
                                    // Visibility "eye": just the checkbox
                                    // (no placeholder text); hover says it.
                                    ui.checkbox(&mut self.exposed[id.index()], "")
                                        .on_hover_text(t("show this setting in Tool Settings"));
                                    if id.is_checkable() {
                                        let mut on = checked;
                                        if ui.checkbox(&mut on, "").changed() {
                                            option_of_mut(&mut self.opts, id).is_checked = on;
                                        }
                                    } else {
                                        // Krita: Flow is "not checkable" (always
                                        // applied). Show a checked+disabled toggle
                                        // so the second checkbox stays visible and
                                        // aligned with the others (previously an
                                        // empty 18px gap made it look missing).
                                        let mut always_on = true;
                                        ui.add_enabled(
                                            false,
                                            egui::Checkbox::without_text(&mut always_on),
                                        )
                                        .on_hover_text(t(
                                            "Flow is always applied (not switchable)",
                                        ));
                                    }
                                    // Explicit primary-text colour always
                                    // (dark on the light theme): readable
                                    // in both states. Disabled (unchecked)
                                    // options are the only muted ones.
                                    // `selectable_label` paints the
                                    // selection fill BEHIND the text, so
                                    // the label stays visible when selected
                                    // (the manual rect after the label
                                    // covered "Size" before).
                                    let ink = ui.visuals().text_color();
                                    let text = if checked {
                                        egui::RichText::new(t(id.label())).color(ink)
                                    } else {
                                        egui::RichText::new(t(id.label()))
                                            .color(ink.gamma_multiply(0.45))
                                    };
                                    if ui
                                        .selectable_label(
                                            self.selected == id && self.selected_color.is_none(),
                                            text,
                                        )
                                        .clicked()
                                    {
                                        self.selected = id;
                                        self.selected_color = None;
                                        self.drag_point = None;
                                    }
                                });
                            }
                        });
                        egui::CollapsingHeader::new(
                            egui::RichText::new(t("Color")).color(ui.visuals().text_color()),
                        )
                        .id_salt("color_section")
                        .default_open(false)
                        .show(ui, |ui| {
                            let ink = ui.visuals().text_color();
                            for item in ColorItem::ALL {
                                let enabled = item.is_enabled(&self.opts);
                                ui.horizontal(|ui| {
                                    // Same two checkboxes as the General rows:
                                    // the "eye" (show in Tool Settings) and the
                                    // item's on/off toggle.
                                    ui.checkbox(&mut self.color_exposed[item.index()], "")
                                        .on_hover_text(t("show this setting in Tool Settings"));
                                    if item.is_checkable() {
                                        let mut on = enabled;
                                        if ui.checkbox(&mut on, "").changed() {
                                            item.set_enabled(&mut self.opts, on);
                                        }
                                    } else {
                                        // Mode selector (Painting Mode, Color
                                        // Mixing): no on/off flag — keep the
                                        // column aligned like the disabled Flow
                                        // toggle.
                                        let mut always_on = true;
                                        ui.add_enabled(
                                            false,
                                            egui::Checkbox::without_text(&mut always_on),
                                        );
                                    }
                                    let text = if enabled {
                                        egui::RichText::new(t(item.label())).color(ink)
                                    } else {
                                        egui::RichText::new(t(item.label()))
                                            .color(ink.gamma_multiply(0.45))
                                    };
                                    if ui
                                        .selectable_label(self.selected_color == Some(item), text)
                                        .clicked()
                                    {
                                        self.selected_color = Some(item);
                                        self.drag_point = None;
                                    }
                                });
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
                        match self.selected_color {
                            Some(item) => self.color_item_panel(ui, item),
                            None => self.option_panel(ui),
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
    fn write_precision(&mut self) {
        let mode = self.precision_ui.to_mode();
        self.opts.precision = mode;
        self.precision_ui.last_written = Some(mode);
    }

    fn texture_ui(&mut self, ui: &mut egui::Ui) {
        use crita_brush_engine::TexturePattern;
        let tex = &mut self.opts.texture;
        ui.checkbox(&mut tex.enabled, t("Enabled"));
        ui.add_enabled_ui(tex.enabled, |ui| {
            egui::ComboBox::from_id_salt("texture_pattern")
                .selected_text(match tex.pattern {
                    TexturePattern::Checker => t("Checker"),
                    TexturePattern::Dots => t("Dots"),
                    TexturePattern::Noise => t("Noise"),
                })
                .show_ui(ui, |ui| {
                    for p in [
                        TexturePattern::Checker,
                        TexturePattern::Dots,
                        TexturePattern::Noise,
                    ] {
                        let label = match p {
                            TexturePattern::Checker => t("Checker"),
                            TexturePattern::Dots => t("Dots"),
                            TexturePattern::Noise => t("Noise"),
                        };
                        ui.selectable_value(&mut tex.pattern, p, label);
                    }
                });
            let mut strength = tex.strength * 100.0;
            if ui
                .add(egui::Slider::new(&mut strength, 0.0..=100.0).text(t("Strength %")))
                .changed()
            {
                tex.strength = strength / 100.0;
            }
            ui.add(
                egui::Slider::new(&mut tex.scale, 2.0..=64.0)
                    .text(t("Scale px"))
                    .fixed_decimals(0),
            );
        });
    }

    /// Right-panel editor for the selected `Color` item. The dynamics
    /// (Darken/Mix/Hue/Saturation/Value/Rate) open the same curve/sensor
    /// editor as the General options (`curve_panel`); Source and Painting
    /// Mode are radio groups; Airbrush shows rate + override.
    fn color_item_panel(&mut self, ui: &mut egui::Ui, item: ColorItem) {
        use crita_brush_engine::{PaintingMode, SourceMode};
        match item {
            ColorItem::Source => {
                let cd = &mut self.opts.color_dynamics;
                ui.label(t("Source"));
                for m in [
                    SourceMode::PlainColor,
                    SourceMode::Gradient,
                    SourceMode::UniformRandom,
                    SourceMode::TotalRandom,
                    SourceMode::Pattern,
                    SourceMode::LockedPattern,
                ] {
                    ui.radio_value(&mut cd.source_mode, m, t(m.label()));
                }
                // Descrição curta da opção escolhida (Krita mostra o tooltip).
                let desc = match cd.source_mode {
                    SourceMode::PlainColor => "Foreground colour.",
                    SourceMode::Gradient => "Foreground -> background by the source curve.",
                    SourceMode::UniformRandom => "Random colour per dab.",
                    SourceMode::TotalRandom => "Per-pixel random noise.",
                    SourceMode::Pattern => "Canvas pattern (canvas-aligned).",
                    SourceMode::LockedPattern => "Pattern locked to the dab.",
                };
                ui.small(t(desc));
                // Gradient usa a curva do fator "source" (0=fg, 1=bg).
                if cd.source_mode == SourceMode::Gradient {
                    let mut opt = self.opts.color_dynamics.source.clone();
                    self.curve_panel(ui, &mut opt, &t("Source curve"));
                    self.opts.color_dynamics.source = opt;
                }
            }
            ColorItem::Darken => {
                let mut opt = self.opts.color_dynamics.darken.clone();
                self.curve_panel(ui, &mut opt, &t("Darken"));
                self.opts.color_dynamics.darken = opt;
            }
            ColorItem::Mix => {
                ui.horizontal(|ui| {
                    ui.small(t("Foreground"));
                    ui.add_space(6.0);
                    ui.small(t("Background"));
                });
                let mut opt = self.opts.color_dynamics.mix.clone();
                self.curve_panel(ui, &mut opt, &t("Mix"));
                self.opts.color_dynamics.mix = opt;
            }
            ColorItem::Hue => {
                ui.horizontal(|ui| {
                    ui.small("+180°");
                    ui.add_space(6.0);
                    ui.small("-180°");
                });
                let mut opt = self.opts.color_dynamics.hsv.clone();
                self.curve_panel(ui, &mut opt, &t("Hue"));
                self.opts.color_dynamics.hsv = opt;
            }
            ColorItem::Saturation => {
                ui.horizontal(|ui| {
                    ui.small("+100%");
                    ui.add_space(6.0);
                    ui.small("-100%");
                });
                let mut opt = self.opts.color_dynamics.sat.clone();
                self.curve_panel(ui, &mut opt, &t("Saturation"));
                self.opts.color_dynamics.sat = opt;
            }
            ColorItem::Value => {
                ui.horizontal(|ui| {
                    ui.small("+100%");
                    ui.add_space(6.0);
                    ui.small("-100%");
                });
                let mut opt = self.opts.color_dynamics.val.clone();
                self.curve_panel(ui, &mut opt, &t("Value"));
                self.opts.color_dynamics.val = opt;
            }
            ColorItem::Rate => {
                // Krita: "Rate" é um curve option (sensores/curva) que modula
                // a taxa do Airbrush. O slider base fica no painel Airbrush.
                ui.small(t("Rate modulated by speed/pressure/fade (when enabled)."));
                let mut opt = self.opts.airbrush.option.clone();
                self.curve_panel(ui, &mut opt, &t("Rate"));
                self.opts.airbrush.option = opt;
            }
            ColorItem::Airbrush => {
                let air = &mut self.opts.airbrush;
                ui.checkbox(&mut air.enabled, t("Airbrush"))
                    .on_hover_text(t("Emit dabs by time while the cursor is still"));
                ui.add_enabled_ui(air.enabled, |ui| {
                    // Krita range: 1.00..1000.00 dabs/s (Hz). Log bar so both
                    // the slow (1-10) and fast (100-1000) ends stay usable.
                    ui.add(
                        egui::Slider::new(&mut air.rate, AIRBRUSH_RATE_MIN..=AIRBRUSH_RATE_MAX)
                            .text(t("Rate /s"))
                            .logarithmic(true)
                            .fixed_decimals(2),
                    );
                    ui.checkbox(&mut air.override_spacing, t("Override Spacing"));
                });
            }
            ColorItem::PaintingMode => {
                let cd = &mut self.opts.color_dynamics;
                ui.label(t("Painting Mode"));
                ui.radio_value(&mut cd.painting_mode, PaintingMode::BuildUp, t("Build up"));
                ui.small(t("Accumulate dabs (creamy build-up)."));
                ui.radio_value(&mut cd.painting_mode, PaintingMode::Wash, t("Wash"));
                ui.small(t("Uniform coverage without build-up."));
            }
            ColorItem::ColorMixing => {
                // Propriedade do brush (como o tip): modelo de mistura de tinta.
                use crita_brush_engine::ColorMixMode;
                let mode = &mut self.opts.color_mix_mode;
                ui.label(t("Pigment mixing model"));
                ui.radio_value(mode, ColorMixMode::None, t("None"));
                ui.small(t("Paint the brush colour as-is (no pickup)."));
                ui.radio_value(mode, ColorMixMode::Spectral, t("Spectral (K-M)"));
                ui.small(t("Physical 38-band Kubelka-Munk (accurate, heavier)."));
                ui.radio_value(mode, ColorMixMode::Pbm, t("Pigment-Based Mixing"));
                ui.small(t("O(1) analytic Kubelka-Munk, no LUT (fast)."));
                ui.separator();
                // Mistura por dab: cada dab coleta a cor do canvas sob ele (do
                // tamanho do dab) e mistura com a cor do pincel — pincel sujo
                // real. No vazio pinta a cor do pincel.
                ui.add_enabled_ui(self.opts.color_mix_mode.is_active(), |ui| {
                    ui.checkbox(&mut self.opts.mix_per_dab, t("Mix per dab"))
                        .on_hover_text(t("Each dab picks up the canvas colour under it and mixes. Empty areas keep the brush colour."));
                    ui.add_enabled_ui(self.opts.mix_per_dab, |ui| {
                        let mut amt = self.opts.color_mix_amount * 100.0;
                        if ui
                            .add(egui::Slider::new(&mut amt, 0.0..=100.0).text(t("Mix amount %")))
                            .changed()
                        {
                            self.opts.color_mix_amount = (amt / 100.0).clamp(0.0, 1.0);
                        }
                        ui.add(
                            egui::Slider::new(&mut self.opts.mix_sample_scale, 0.5..=4.0)
                                .text(t("Sample radius (× dab)")),
                        )
                        .on_hover_text(t("How much of the canvas around each dab is sampled for the mix."));
                    });
                });
            }
        }
    }

    fn masked_ui(&mut self, ui: &mut egui::Ui) {
        let mb = &mut self.opts.masked_brush;
        ui.checkbox(&mut mb.enabled, t("Enabled"))
            .on_hover_text(t("Second tip multiplied into the dab coverage"));
        ui.add_enabled_ui(mb.enabled, |ui| {
            let mut op = mb.opacity * 100.0;
            if ui
                .add(egui::Slider::new(&mut op, 0.0..=100.0).text(t("Opacity %")))
                .changed()
            {
                mb.opacity = op / 100.0;
            }
            let mut flow = mb.flow * 100.0;
            if ui
                .add(egui::Slider::new(&mut flow, 0.0..=100.0).text(t("Flow %")))
                .changed()
            {
                mb.flow = flow / 100.0;
            }
            ui.add(
                egui::Slider::new(&mut mb.size, 0.1..=4.0)
                    .text(t("Size ×"))
                    .fixed_decimals(2),
            );
            let mut ang = mb.angle.to_degrees();
            if ui
                .add(egui::Slider::new(&mut ang, -180.0..=180.0).text(t("Angle °")))
                .changed()
            {
                mb.angle = ang.to_radians();
            }
            // Tip secundário: shape/ratio (o resto herda o do brush principal).
            let mut ratio = mb.tip.ratio * 100.0;
            if ui
                .add(egui::Slider::new(&mut ratio, 5.0..=100.0).text(t("Tip ratio %")))
                .changed()
            {
                mb.tip.ratio = ratio / 100.0;
            }
        });
    }

    fn stabilization_ui(&mut self, ui: &mut egui::Ui) {
        // Estabilização POR BRUSH (estilo CSP): cada preset carrega a sua.
        // O modelo vive no engine (`crita_brush_engine::Stabilization`); aqui
        // só editamos o draft, com um grupo de controles por modo.
        use crita_brush_engine::StabilizationMode;
        ui.label(
            egui::RichText::new(t("Stroke stabilization (this brush)"))
                .small()
                .weak(),
        );
        let current = self.opts.stabilization.mode.name();
        egui::ComboBox::from_id_salt("stabilization_mode")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for mode in [
                    StabilizationMode::None,
                    StabilizationMode::Basic,
                    StabilizationMode::Weighted,
                    StabilizationMode::Stabilizer,
                    StabilizationMode::Pixel,
                ] {
                    ui.selectable_value(&mut self.opts.stabilization.mode, mode, mode.name());
                }
            });
        let st = &mut self.opts.stabilization;
        match st.mode {
            StabilizationMode::None => {
                ui.label(egui::RichText::new(t("Stabilization is off")).weak());
            }
            StabilizationMode::Basic => Self::stabilization_basic_ui(ui, st),
            StabilizationMode::Weighted => Self::stabilization_weighted_ui(ui, st),
            StabilizationMode::Stabilizer => Self::stabilization_stabilizer_ui(ui, st),
            StabilizationMode::Pixel => Self::stabilization_pixel_ui(ui, st),
        }
        // Link kept in the preset but not a stroke input; mirror here so the
        // two-value modes never hold mismatched pairs on screen.
        Self::apply_stabilizer_link(st);
    }

    /// Basic: só o "Snap to Assistants" (Krita). O Bézier usa a distância
    /// interna padrão; não expomos distância neste modo, como no Krita.
    fn stabilization_basic_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
        ui.checkbox(&mut st.snap_to_assistants, t("Snap to Assistants"));
    }

    /// Weighted: distância em velocidade máx/mín (com link), cauda, suavizar
    /// pressão e distância escalável. Todos ligados no `Weighted` do engine.
    fn stabilization_weighted_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
        // Compact link toggle: an icon between the two values, always on its
        // own row so it never gets clipped by a long label in a narrow panel.
        ui.horizontal(|ui| {
            ui.label(t("Distance by speed"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                Self::link_toggle(ui, &mut st.keep_aspect_ratio, "stabilization_link_distance");
            });
        });
        let linked = st.keep_aspect_ratio;
        let mut max = st.smoothness_distance_max;
        if ui
            .add(
                egui::Slider::new(&mut max, 0.0..=200.0)
                    .text(t("Distance at Max Speed"))
                    .step_by(1.0),
            )
            .changed()
        {
            st.smoothness_distance_max = max;
            if linked {
                st.smoothness_distance_min = max;
            }
        }
        // Min follows Max while linked (Krita's KeepAspectRatio default true),
        // so show the shared value; only grey when linked, with a hint.
        let mut min = if linked {
            st.smoothness_distance_max
        } else {
            st.smoothness_distance_min
        };
        let mut resp = ui.add_enabled(
            !linked,
            egui::Slider::new(&mut min, 0.0..=200.0)
                .text(t("Distance at Min Speed"))
                .step_by(1.0),
        );
        if linked {
            resp = resp.on_disabled_hover_text(t("Linked to Distance at Max Speed"));
        }
        if resp.changed() && !linked {
            st.smoothness_distance_min = min;
        }
        let mut tail = st.tail_aggressiveness * 100.0;
        if ui
            .add(
                egui::Slider::new(&mut tail, 0.0..=100.0)
                    .text(t("Stroke Ending"))
                    .suffix(" %"),
            )
            .changed()
        {
            st.tail_aggressiveness = tail / 100.0;
        }
        ui.checkbox(&mut st.smooth_pressure, t("Smooth pressure"));
        ui.checkbox(&mut st.scalable_distance, t("Scalable distance"));
    }

    /// Stabilizer: contagem de amostras (velocidade máx/mín, com link),
    /// delay (px), fechar a curva no fim e estabilizar sensores.
    fn stabilization_stabilizer_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
        ui.horizontal(|ui| {
            ui.label(t("Samples by speed"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                Self::link_toggle(
                    ui,
                    &mut st.keep_stabilizer_aspect,
                    "stabilization_link_samples",
                );
            });
        });
        let linked = st.keep_stabilizer_aspect;
        let mut max = st.stabilizer_samples_max;
        if ui
            .add(egui::Slider::new(&mut max, 1..=200).text(t("Sample Count at Max Speed")))
            .changed()
        {
            st.stabilizer_samples_max = max;
            st.stabilizer_use_samples = true;
            if linked {
                st.stabilizer_samples_min = max;
            }
        }
        let mut min = if linked {
            st.stabilizer_samples_max
        } else {
            st.stabilizer_samples_min
        };
        let mut resp = ui.add_enabled(
            !linked,
            egui::Slider::new(&mut min, 1..=200).text(t("Sample Count at Min Speed")),
        );
        if linked {
            resp = resp.on_disabled_hover_text(t("Linked to Sample Count at Max Speed"));
        }
        if resp.changed() && !linked {
            st.stabilizer_samples_min = min.min(st.stabilizer_samples_max);
            st.stabilizer_use_samples = true;
        }
        ui.checkbox(&mut st.use_delay_distance, t("Delay"));
        ui.add_enabled(
            st.use_delay_distance,
            egui::Slider::new(&mut st.delay_distance, 0.0..=200.0)
                .text(t("Delay distance"))
                .suffix(" px"),
        );
        ui.checkbox(&mut st.finish_stabilized_curve, t("Finish line"));
        ui.checkbox(&mut st.stabilize_sensors, t("Stabilize sensors"));
    }

    /// Pixel: só o "Snap to Assistants" (Krita).
    fn stabilization_pixel_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
        ui.checkbox(&mut st.snap_to_assistants, t("Snap to Assistants"));
    }

    /// A compact chain/link toggle (icon + tooltip) for a min/max pair, on its
    /// own row so it is always visible in a narrow panel.
    fn link_toggle(ui: &mut egui::Ui, linked: &mut bool, id: &str) {
        // Text label, never an emoji: a glyph missing from the default font
        // drew nothing, so the button "vanished" when toggled. Both states use
        // plain font text, always visible; the button frame marks "linked".
        let (label, tip) = if *linked {
            (t("Linked"), t("Linked: min follows max"))
        } else {
            (t("Unlinked"), t("Unlinked: min and max independent"))
        };
        let button = egui::Button::new(egui::RichText::new(label).size(12.0))
            .frame(*linked)
            .small();
        if ui.add(button).on_hover_text(tip).clicked() {
            *linked = !*linked;
        }
        let _ = id;
    }

    /// Mirrors the linked pair in the model so the preset never holds an
    /// inconsistent min/max pair while linked.
    fn apply_stabilizer_link(st: &mut Stabilization) {
        if st.keep_stabilizer_aspect {
            st.stabilizer_samples_min = st.stabilizer_samples_max;
        }
    }

    fn tip_ui(&mut self, ui: &mut egui::Ui) {
        // Three exclusive tabs (Krita: Auto / Predefined / Text, each keeping
        // its own settings). The active tab is `opts.brush_type`; switching it
        // never loses the other tabs' data.
        ui.horizontal(|ui| {
            let tabs = [
                (BrushType::Auto, t("Auto")),
                (BrushType::Predefined, t("Predefined")),
                (BrushType::Text, t("Text")),
            ];
            for (kind, label) in tabs {
                if ui
                    .selectable_label(self.opts.brush_type == kind, label)
                    .clicked()
                {
                    self.opts.brush_type = kind;
                }
            }
        });
        ui.separator();
        // Preview of the current tip (Krita: brush->image() fitted into the tab).
        self.tip_preview(ui);
        ui.separator();
        match self.opts.brush_type {
            BrushType::Auto => self.auto_tip_ui(ui),
            BrushType::Predefined => self.predefined_tip_ui(ui),
            BrushType::Text => self.text_tip_ui(ui),
        }
    }

    /// The tip thumbnail for whichever tab is active.
    fn tip_preview(&mut self, ui: &mut egui::Ui) {
        // Revision must change whenever the *bitmap content* changes, not just
        // its size (every built-in tip is the same 64×64, so `data.len()` is the
        // same and the Picture cache would keep showing the first tip). Hash the
        // bytes plus the adjustments that affect the preview.
        let bmp = &self.opts.sampled.bitmap;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a offset basis
        for &b in bmp.data.iter() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let adj = (
            self.opts.sampled.auto_midpoint,
            self.opts.sampled.midpoint,
            self.opts.sampled.brightness.to_bits(),
            self.opts.sampled.contrast.to_bits(),
        );
        let revision = Revision::of(&format!(
            "{:?}|{:?}|{}x{}|{:?}|{h:x}",
            self.opts.brush_type, self.opts.tip, bmp.width, bmp.height, adj,
        ));
        let image = || self.current_tip_preview();
        ui.vertical_centered(|ui| {
            Picture::new("", 0xC71A_7B5, &image)
                .revision(revision)
                .extent(PictureSize::Thumb(ThumbSize::Large))
                .show(ui);
        });
    }

    fn current_tip_preview(&self) -> egui::ColorImage {
        match self.opts.brush_type {
            BrushType::Auto => brush_tip_preview(&self.opts.tip),
            BrushType::Predefined | BrushType::Text => {
                gray_tile_preview(&self.opts.sampled.bitmap, &self.opts.sampled)
            }
        }
    }

    fn auto_tip_ui(&mut self, ui: &mut egui::Ui) {
        {
            {
                let tip = &mut self.opts.tip;
                // Krita's Brush Tip order: Mask Type, Shape, Anti-alias,
                // Diameter (Size lives in Tool Settings), Ratio, Fade, Angle,
                // Spikes, Randomness, Density, Spacing.
                ui.horizontal(|ui| {
                    ui.label(t("Mask Type"));
                    egui::ComboBox::from_id_salt("tip-type")
                        .selected_text(match tip.mask_type {
                            MaskType::Default => t("Default"),
                            MaskType::Soft => t("Soft"),
                            MaskType::Gaussian => t("Gaussian"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut tip.mask_type,
                                MaskType::Default,
                                t("Default"),
                            );
                            ui.selectable_value(&mut tip.mask_type, MaskType::Soft, t("Soft"));
                            ui.selectable_value(
                                &mut tip.mask_type,
                                MaskType::Gaussian,
                                t("Gaussian"),
                            );
                        });
                });
                ui.horizontal(|ui| {
                    ui.label(t("Shape"));
                    egui::ComboBox::from_id_salt("tip-shape")
                        .selected_text(match tip.shape {
                            TipShape::Circle => t("Circle"),
                            TipShape::Rectangle => t("Rectangle"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut tip.shape, TipShape::Circle, t("Circle"));
                            ui.selectable_value(
                                &mut tip.shape,
                                TipShape::Rectangle,
                                t("Rectangle"),
                            );
                        });
                });
                ui.checkbox(&mut tip.antialias, t("Antialias edges"));

                let mut ratio = tip.ratio;
                if ui
                    .add(egui::Slider::new(&mut ratio, 0.01..=1.0).text(t("Ratio")))
                    .changed()
                {
                    tip.ratio = ratio;
                }

                // Krita: the Soft mask replaces the Fade fields with its
                // softness curve (the curve IS the falloff); showing Fade there
                // would have no effect on the mask.
                if tip.mask_type == MaskType::Soft {
                    ui.add_space(4.0);
                    ui.label(t("Softness curve"));
                    curve_editor(ui, &mut tip.softness_curve, &mut self.soft_drag);
                } else {
                    ui.label(t("Fade"));
                    ui.checkbox(&mut self.fade_link, t("Link fade H/V"));
                    let mut fade_h = tip.fade_h * 100.0;
                    let mut fade_v = tip.fade_v * 100.0;
                    if self.fade_link {
                        if ui
                            .add(egui::Slider::new(&mut fade_h, 0.0..=100.0).text(t("Fade %")))
                            .changed()
                        {
                            tip.fade_h = fade_h / 100.0;
                            tip.fade_v = fade_h / 100.0;
                        }
                    } else {
                        if ui
                            .add(egui::Slider::new(&mut fade_h, 0.0..=100.0).text(t("Fade H %")))
                            .changed()
                        {
                            tip.fade_h = fade_h / 100.0;
                        }
                        if ui
                            .add(egui::Slider::new(&mut fade_v, 0.0..=100.0).text(t("Fade V %")))
                            .changed()
                        {
                            tip.fade_v = fade_v / 100.0;
                        }
                    }
                }

                let mut angle = tip.angle.to_degrees();
                if ui
                    .add(egui::Slider::new(&mut angle, -180.0..=180.0).text(t("Angle °")))
                    .changed()
                {
                    tip.angle = angle.to_radians();
                }
                ui.add(egui::Slider::new(&mut tip.spikes, 2..=20).text(t("Spikes")));
                let mut randomness = tip.randomness * 100.0;
                if ui
                    .add(egui::Slider::new(&mut randomness, 0.0..=100.0).text(t("Randomness %")))
                    .changed()
                {
                    tip.randomness = randomness / 100.0;
                }
                let mut density = tip.density * 100.0;
                if ui
                    .add(egui::Slider::new(&mut density, 0.0..=100.0).text(t("Density %")))
                    .changed()
                {
                    tip.density = density / 100.0;
                }
                ui.horizontal(|ui| {
                    ui.checkbox(&mut tip.auto_spacing, t("Auto"))
                        .on_hover_text(t("Automatic spacing: coeff·√diameter"));
                    // Krita: Spacing stays editable with Auto on (it is not
                    // greyed out). The engine ignores `params.spacing` while
                    // auto drives the step, so with Auto we edit the *effective
                    // fraction* (coeff/√diameter) and write it back into the auto
                    // coefficient — dragging always changes the painted stroke
                    // and nothing is overwritten on the next frame. With Auto
                    // off, the same field is the manual fraction.
                    let d = self.opts.size.max(1.0);
                    let sqrt_d = d.sqrt();
                    let mut spacing = if tip.auto_spacing {
                        // coeff/√d is the equivalent fraction of the diameter.
                        (tip.auto_spacing_coeff / sqrt_d).clamp(0.02, 10.0)
                    } else {
                        self.opts.spacing
                    };
                    if spacing_slider(ui, &mut spacing, &t("Spacing")) {
                        if tip.auto_spacing {
                            // fraction → coeff so auto spacing uses it.
                            tip.auto_spacing_coeff = (spacing * sqrt_d).clamp(0.05, 5.0);
                        } else {
                            self.opts.spacing = spacing;
                        }
                    }
                });
            }
        }
    }

    /// Predefined tab (Krita: `kis_predefined_brush_chooser`). Order matches
    /// Krita's panel top-to-bottom: the tip gallery/import first, then the
    /// current tip's name/details, then **Size → Rotation → Spacing → Brush
    /// mode (+ adjustments) → Reset Predefined Tip**.
    fn predefined_tip_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(t("Predefined brush tips"));
        // Disk-backed tips first (from the brush-asset catalog; metadata only —
        // pixels load lazily on click). Falls back to built-in procedural tips
        // when no `assets/tips` folder is present.
        let disk_tips = self.assets.tips();
        if !disk_tips.is_empty() {
            let mut clicked: Option<crate::brush_assets::TipEntry> = None;
            egui::Grid::new("asset-gallery")
                .num_columns(5)
                .spacing([4.0, 4.0])
                .show(ui, |ui| {
                    for (i, entry) in disk_tips.iter().enumerate() {
                        if ui
                            .add(egui::Button::new(&entry.name).min_size(egui::vec2(44.0, 26.0)))
                            .on_hover_text(format!("{} × {}", entry.width, entry.height))
                            .clicked()
                        {
                            clicked = Some(entry.clone());
                        }
                        if (i + 1) % 5 == 0 {
                            ui.end_row();
                        }
                    }
                });
            if let Some(entry) = clicked {
                // Load (and cache) the prepared tip, then hand the engine a
                // SampledTip whose bitmap is a shared Arc — no per-dab alloc.
                if let Some(sampled) = self
                    .assets
                    .load_sampled(&entry.id, self.opts.sampled.effective_application())
                {
                    self.opts.sampled = sampled;
                    self.opts.brush_type = BrushType::Predefined;
                    self.predefined_name = entry.name;
                }
            }
        } else {
            // Gallery of procedural tips (no `.gbr` parser yet; a task of its own).
            egui::Grid::new("predefined-gallery")
                .num_columns(5)
                .spacing([4.0, 4.0])
                .show(ui, |ui| {
                    for (i, (name, make)) in builtin_tips().into_iter().enumerate() {
                        if ui
                            .add(egui::Button::new(t(name)).min_size(egui::vec2(44.0, 26.0)))
                            .clicked()
                        {
                            // Keep the brush-mode adjustments, swap the bitmap + name.
                            // Built-in tips are generated grayscale images, treated as
                            // IMAGE tips (they can use Color image/Lightness map, like a
                            // colour .gbr in Krita).
                            self.opts.sampled.bitmap = make();
                            self.opts.sampled.kind = TipKind::Image;
                            self.opts.sampled.refresh_auto_midpoint();
                            self.opts.brush_type = BrushType::Predefined;
                            self.predefined_name = name.to_owned();
                        }
                        if (i + 1) % 5 == 0 {
                            ui.end_row();
                        }
                    }
                });
        }
        ui.horizontal(|ui| {
            ui.label(t("Import"));
            ui.text_edit_singleline(&mut self.import_path);
            if ui
                .button(t("Load"))
                .on_hover_text(t("Load the typed image path (PNG) as a tip"))
                .clicked()
            {
                if let Some(tile) = load_image_as_tip(&self.import_path) {
                    self.opts.sampled.bitmap = tile;
                    // An imported image carries colour → IMAGE tip.
                    self.opts.sampled.kind = TipKind::Image;
                    self.opts.sampled.refresh_auto_midpoint();
                    self.opts.brush_type = BrushType::Predefined;
                    self.predefined_name = std::path::Path::new(self.import_path.trim())
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Imported")
                        .to_owned();
                }
            }
        });
        ui.separator();
        // Current tip name + details (Krita: name label + "Mask/Image (W × H)").
        let (bw, bh) = {
            let b = &self.opts.sampled.bitmap;
            (b.width, b.height)
        };
        let name = if self.predefined_name.is_empty() {
            t("Brush Tip")
        } else {
            self.predefined_name.clone()
        };
        ui.label(egui::RichText::new(name).strong());
        ui.label(format!(
            "{} ({bw} × {bh})",
            brush_kind_label(self.opts.sampled.application)
        ));
        ui.add_space(4.0);
        // Size (Krita shows it here; it is the same value as Tool Settings'
        // "Brush size" — `opts.size` — not a second copy).
        ui.add(egui::Slider::new(&mut self.opts.size, 1.0..=1000.0).text(t("Size")));
        // Rotation.
        let mut angle = self.opts.tip.angle.to_degrees();
        if ui
            .add(egui::Slider::new(&mut angle, -180.0..=180.0).text(t("Rotation °")))
            .changed()
        {
            self.opts.tip.angle = angle.to_radians();
        }
        // Spacing (Auto + value), same semantics as the Auto tab.
        self.spacing_row(ui);
        ui.separator();
        // Brush mode (Krita: the combo is disabled when the tip offers a single
        // application — an alpha-only MASK tip; and the Neutral point/Brightness/
        // Contrast only enable for the lightness-based modes, `adjustmentsEnabled
        // = currentIndex > 1`).
        let supported = self.opts.sampled.supported_applications();
        let app_enabled = supported.len() > 1;
        let mut app = self.opts.sampled.effective_application();
        ui.horizontal(|ui| {
            ui.label(t("Brush mode"));
            ui.add_enabled_ui(app_enabled, |ui| {
                egui::ComboBox::from_id_salt("predefined-application")
                    .selected_text(brush_kind_label(app))
                    .show_ui(ui, |ui| {
                        for &a in supported {
                            ui.selectable_value(&mut app, a, brush_kind_label(a));
                        }
                    });
            });
        });
        // Keep the stored application consistent with what the tip supports.
        self.opts.sampled.application = app;
        let adj_enabled = app.uses_lightness_adjustments();
        ui.add_enabled_ui(adj_enabled, |ui| {
            let mut auto_mid = self.opts.sampled.auto_midpoint;
            ui.horizontal(|ui| {
                if ui.checkbox(&mut auto_mid, t("Auto")).changed() {
                    self.opts.sampled.auto_midpoint = auto_mid;
                }
                // Krita keeps the Neutral point slider enabled even with Auto on:
                // Auto only makes the *effective* neutral point follow the tip's
                // mean; the field stays interactive (and shows that mean).
                let mut mid = if auto_mid {
                    (self.opts.sampled.effective_midpoint() * 255.0).round() as i32
                } else {
                    self.opts.sampled.midpoint as i32
                };
                let resp = ui.add(egui::Slider::new(&mut mid, 0..=255).text(t("Neutral point")));
                if resp.changed() && !auto_mid {
                    // While Auto is off, a drag sets the manual midpoint.
                    self.opts.sampled.midpoint = mid.clamp(0, 255) as u8;
                }
                resp.on_hover_text(if auto_mid {
                    t("Auto: the neutral point follows the tip's mean luminance")
                } else {
                    t("Manual neutral point")
                });
            });
            let mut bright = self.opts.sampled.brightness * 100.0;
            if ui
                .add(egui::Slider::new(&mut bright, -100.0..=100.0).text(t("Brightness %")))
                .changed()
            {
                self.opts.sampled.brightness = (bright / 100.0).clamp(-1.0, 1.0);
            }
            let mut contrast = self.opts.sampled.contrast * 100.0;
            if ui
                .add(egui::Slider::new(&mut contrast, -100.0..=100.0).text(t("Contrast %")))
                .changed()
            {
                self.opts.sampled.contrast = (contrast / 100.0).clamp(-1.0, 1.0);
            }
            if ui.button(t("Reset Adjustments")).clicked() {
                self.opts.sampled.auto_midpoint = true;
                self.opts.sampled.midpoint = 127;
                self.opts.sampled.brightness = 0.0;
                self.opts.sampled.contrast = 0.0;
            }
        });
        ui.add_space(6.0);
        if ui
            .button(t("Reset Predefined Tip"))
            .on_hover_text(t("Restore the tip bitmap and its adjustments to defaults"))
            .clicked()
        {
            self.opts.sampled = SampledTip::default();
            self.predefined_name.clear();
        }
    }

    /// Text tab (Krita: `kis_text_brush_chooser`): text, font size, spacing,
    /// pipe mode. Rasterised with `fontdue` to a grayscale mask stored in
    /// `opts.sampled` (Krita rasterises its text tips the same way).
    fn text_tip_ui(&mut self, ui: &mut egui::Ui) {
        let mut text_changed = false;
        ui.horizontal(|ui| {
            ui.label(t("Text"));
            text_changed = ui.text_edit_singleline(&mut self.text.text).changed();
        });
        if text_changed {
            self.rebuild_text_tip();
        }
        let mut size = self.text.font_size;
        if ui
            .add(egui::Slider::new(&mut size, 8.0..=512.0).text(t("Font size")))
            .changed()
        {
            self.text.font_size = size;
            self.rebuild_text_tip();
        }
        let mut pipe = self.text.pipe_mode;
        if ui
            .checkbox(&mut pipe, t("Pipe mode"))
            .on_hover_text(t("Use only one character at a time"))
            .changed()
        {
            self.text.pipe_mode = pipe;
            self.rebuild_text_tip();
        }
        self.rotation_and_spacing(ui);
        // Ensure the tip reflects the text whenever this tab is shown (e.g. the
        // very first time, or after switching tabs away and back).
        let sig = (
            self.text.text.clone(),
            self.text.font_size.to_bits(),
            self.text.pipe_mode,
        );
        if self.text.last_render.as_ref() != Some(&sig) && !self.text.text.trim().is_empty() {
            self.rebuild_text_tip();
        }
    }

    /// Rotation (Angle) and Spacing shared by the Predefined and Text tabs
    /// (Krita: `CommonData` angle/spacing live here, not per tab).
    fn rotation_and_spacing(&mut self, ui: &mut egui::Ui) {
        let mut angle = self.opts.tip.angle.to_degrees();
        if ui
            .add(egui::Slider::new(&mut angle, -180.0..=180.0).text(t("Rotation °")))
            .changed()
        {
            self.opts.tip.angle = angle.to_radians();
        }
        self.spacing_row(ui);
    }

    /// The Auto + Spacing row (shared by the Predefined and Text tabs).
    fn spacing_row(&mut self, ui: &mut egui::Ui) {
        let tip = &mut self.opts.tip;
        ui.horizontal(|ui| {
            ui.checkbox(&mut tip.auto_spacing, t("Auto"))
                .on_hover_text(t("Automatic spacing"));
            let d = self.opts.size.max(1.0);
            let sqrt_d = d.sqrt();
            let mut spacing = if tip.auto_spacing {
                (tip.auto_spacing_coeff / sqrt_d).clamp(0.02, 10.0)
            } else {
                self.opts.spacing
            };
            if spacing_slider(ui, &mut spacing, &t("Spacing")) {
                if tip.auto_spacing {
                    tip.auto_spacing_coeff = (spacing * sqrt_d).clamp(0.05, 5.0);
                } else {
                    self.opts.spacing = spacing;
                }
            }
        });
    }

    /// Rasterises the current text into `opts.sampled.bitmap`.
    fn rebuild_text_tip(&mut self) {
        let text = if self.text.pipe_mode {
            self.text
                .text
                .chars()
                .next()
                .map(String::from)
                .unwrap_or_default()
        } else {
            self.text.text.clone()
        };
        self.text.last_render = Some((
            self.text.text.clone(),
            self.text.font_size.to_bits(),
            self.text.pipe_mode,
        ));
        if let Some(tile) = rasterize_text(&text, self.text.font_size) {
            self.opts.sampled.bitmap = tile;
            self.opts.sampled.refresh_auto_midpoint();
            self.opts.brush_type = BrushType::Text;
        }
    }

    /// Shared curve/sensor editor body used by both the General options and
    /// the Color dynamics (Krita: KisCurveOption widget). Renders strength,
    /// "Enable Pen Settings", the sensor list, the curve-mode picker, the
    /// shared curve and the per-sensor curve — exactly the existing widgets.
    fn curve_panel(&mut self, ui: &mut egui::Ui, opt: &mut CurveOption, title: &str) {
        ui.label(title);
        ui.checkbox(&mut opt.is_checked, "enabled");
        let max = opt.strength_max.max(opt.strength);
        ui.add(egui::Slider::new(&mut opt.strength, opt.strength_min..=max).text(t("Strength")));
        ui.checkbox(&mut opt.use_curve, t("Enable Pen Settings"));
        if !opt.use_curve {
            return;
        }
        ui.checkbox(
            &mut opt.use_same_curve,
            t("Share curve across all settings"),
        );
        ui.add_space(4.0);
        ui.label(t("Sensors"));
        let mut selected_sensor = self.selected_sensor;
        for (sid, name) in SENSORS {
            let mut active = opt.sensors.iter().any(|s| s.id == sid && s.is_active);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut active, "").changed() {
                    set_sensor(opt, sid, active);
                }
                let selected = selected_sensor == sid;
                if ui.selectable_label(selected, t(name)).clicked() {
                    selected_sensor = sid;
                    ensure_sensor(opt, sid);
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(t("Curves calculation mode"));
            egui::ComboBox::from_id_salt("curve-mode-color")
                .selected_text(curve_mode_label(opt.curve_mode))
                .show_ui(ui, |ui| {
                    for mode in [
                        CurveMode::Multiply,
                        CurveMode::Add,
                        CurveMode::Max,
                        CurveMode::Min,
                        CurveMode::Difference,
                    ] {
                        ui.selectable_value(&mut opt.curve_mode, mode, curve_mode_label(mode));
                    }
                });
        });
        ui.add_space(4.0);
        if opt.use_same_curve {
            curve_editor(ui, &mut opt.common_curve, &mut self.drag_point);
        } else {
            ensure_sensor(opt, selected_sensor);
            if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
                let name = SENSORS
                    .iter()
                    .find(|(sid, _)| *sid == selected_sensor)
                    .map(|(_, n)| *n)
                    .unwrap_or("sensor");
                ui.label(format!("{} {name}", t("Curve:")));
                curve_editor(ui, &mut opt.sensors[i].curve, &mut self.drag_point);
            }
        }
        self.selected_sensor = selected_sensor;
    }

    fn option_panel(&mut self, ui: &mut egui::Ui) {
        let id = self.selected;
        // Mirror/Scatter/Sharpness carry extra non-CurveOption fields; read
        // them out before borrowing the option itself.
        let (mut mirror_h, mut mirror_v) = (
            self.opts.mirror_option.enable_horizontal,
            self.opts.mirror_option.enable_vertical,
        );
        let (mut scatter_x, mut scatter_y, mut softness) = (
            self.opts.scatter_x,
            self.opts.scatter_y,
            self.opts.sharpness_softness,
        );
        let mut selected_sensor = self.selected_sensor;
        {
            let opt = option_of_mut(&mut self.opts, id);
            ui.label(id.label());
            if id.is_checkable() {
                ui.checkbox(&mut opt.is_checked, "enabled");
            }
            let max = opt.strength_max.max(opt.strength);
            ui.add(egui::Slider::new(&mut opt.strength, opt.strength_min..=max).text("strength"));
            ui.checkbox(&mut opt.use_curve, "Enable Pen Settings");
            if opt.use_curve {
                ui.checkbox(&mut opt.use_same_curve, "Share curve across all settings");
                ui.add_space(4.0);
                ui.label("sensors");
                // Krita: each sensor row is selectable on its own; the name
                // highlights in blue and edits THAT sensor's curve, whether or
                // not the checkbox (activation) is ticked.
                for (sid, name) in SENSORS {
                    let mut active = opt.sensors.iter().any(|s| s.id == sid && s.is_active);
                    ui.horizontal(|ui| {
                        // Every sensor has the same enabled checkbox and styling.
                        if ui.checkbox(&mut active, "").changed() {
                            set_sensor(opt, sid, active);
                        }
                        // The row itself selects the sensor for curve editing
                        // (blue when selected, Krita style) even if the
                        // activation checkbox is empty.
                        let selected = selected_sensor == sid;
                        if ui.selectable_label(selected, t(name)).clicked() {
                            selected_sensor = sid;
                            ensure_sensor(opt, sid);
                        }
                    });
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("mode");
                    egui::ComboBox::from_id_salt("curve-mode")
                        .selected_text(curve_mode_label(opt.curve_mode))
                        .show_ui(ui, |ui| {
                            for mode in [
                                CurveMode::Multiply,
                                CurveMode::Add,
                                CurveMode::Max,
                                CurveMode::Min,
                                CurveMode::Difference,
                            ] {
                                ui.selectable_value(
                                    &mut opt.curve_mode,
                                    mode,
                                    curve_mode_label(mode),
                                );
                            }
                        });
                });
                ui.add_space(4.0);
                if opt.use_same_curve {
                    curve_editor(ui, &mut opt.common_curve, &mut self.drag_point);
                } else {
                    ensure_sensor(opt, selected_sensor);
                    if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
                        let name = SENSORS
                            .iter()
                            .find(|(sid, _)| *sid == selected_sensor)
                            .map(|(_, n)| *n)
                            .unwrap_or("sensor");
                        ui.label(format!("{} {name}", t("Curve:")));
                        curve_editor(ui, &mut opt.sensors[i].curve, &mut self.drag_point);
                    }
                }
                // Per-sensor options (Krita: KisDrawingAngleSensorData,
                // KisSensorWithLengthData).
                ensure_sensor(opt, selected_sensor);
                if let Some(i) = opt.sensors.iter().position(|s| s.id == selected_sensor) {
                    let sensor = &mut opt.sensors[i];
                    match selected_sensor {
                        SensorId::DrawingAngle => {
                            ui.checkbox(&mut sensor.locked_angle_mode, t("Lock angle"));
                            ui.checkbox(&mut sensor.fan_corners, t("Fan corners"));
                            // Krita shows the fan step field always, even with
                            // Fan Corners off (it is the value it will use).
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut sensor.fan_corners_step)
                                        .range(1..=180)
                                        .speed(1.0)
                                        .suffix("°"),
                                );
                                ui.label(t("Fan step"));
                            });
                            let mut offset = sensor.angle_offset as f32;
                            if ui
                                .add(
                                    egui::Slider::new(&mut offset, -180.0..=180.0)
                                        .text(t("Angle offset °")),
                                )
                                .changed()
                            {
                                sensor.angle_offset = f64::from(offset);
                            }
                        }
                        SensorId::Fade => {
                            ui.checkbox(&mut sensor.is_periodic, t("Repeat"));
                            ui.add(
                                egui::DragValue::new(&mut sensor.length)
                                    .range(1..=5000)
                                    .prefix(format!("{} ", t("Length (dabs)"))),
                            );
                        }
                        SensorId::Distance => {
                            ui.checkbox(&mut sensor.is_periodic, t("Repeat"));
                            ui.add(
                                egui::DragValue::new(&mut sensor.length)
                                    .range(1..=9999)
                                    .prefix(format!("{} ", t("Length (px)"))),
                            );
                        }
                        SensorId::Time => {
                            ui.checkbox(&mut sensor.is_periodic, t("Repeat"));
                            ui.add(
                                egui::DragValue::new(&mut sensor.length)
                                    .range(1..=10000)
                                    .prefix(format!("{} ", t("Duration (ms)"))),
                            );
                        }
                        _ => {}
                    }
                }
            }
            if id == OptionId::Mirror {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut mirror_h, "horizontal");
                    ui.checkbox(&mut mirror_v, "vertical");
                });
            }
            if id == OptionId::Scatter {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut scatter_x, "X");
                    ui.checkbox(&mut scatter_y, "Y");
                });
            }
            if id == OptionId::Sharpness {
                ui.add(egui::Slider::new(&mut softness, 0..=100).text("soft edge %"));
            }
        }
        self.selected_sensor = selected_sensor;
        if id == OptionId::Mirror {
            self.opts.mirror_option.enable_horizontal = mirror_h;
            self.opts.mirror_option.enable_vertical = mirror_v;
        }
        if id == OptionId::Scatter {
            self.opts.scatter_x = scatter_x;
            self.opts.scatter_y = scatter_y;
        }
        if id == OptionId::Sharpness {
            self.opts.sharpness_softness = softness;
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui, params: &PixelBrushParams) {
        let key = format!("{:?}", params);
        if self.preview.is_none() || key != self.preview_key {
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
            self.preview_key = key;
        }
        ui.label("preview: pressure 10% → 100%");
        if let Some(tex) = &self.preview {
            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::new(300.0, 84.0)));
        }
    }
}

/// Ensures the sensor exists in the option so it can carry its own curve,
/// without changing its activation state (Krita keeps a curve per sensor even
/// when the checkbox is empty).
fn ensure_sensor(opt: &mut CurveOption, id: SensorId) {
    if !opt.sensors.iter().any(|s| s.id == id) {
        opt.sensors.push(SensorData::new(id));
    }
}

fn set_sensor(opt: &mut CurveOption, id: SensorId, active: bool) {
    if let Some(s) = opt.sensors.iter_mut().find(|s| s.id == id) {
        s.is_active = active;
    } else if active {
        let mut s = SensorData::new(id);
        s.is_active = true;
        opt.sensors.push(s);
    }
}

fn curve_mode_label(mode: CurveMode) -> &'static str {
    match mode {
        CurveMode::Multiply => "multiply",
        CurveMode::Add => "add",
        CurveMode::Max => "max",
        CurveMode::Min => "min",
        CurveMode::Difference => "difference",
    }
}

/// Interactive cubic curve editor: drag points, double-click to add,
/// right-click to remove an interior point.
fn curve_editor(ui: &mut egui::Ui, curve: &mut CubicCurve, drag: &mut Option<usize>) {
    // Responsivo: cresce até 210 px em painéis largos e encolhe até a largura
    // disponível em painéis estreitos. O `.min(avail)` garante que o quadrado
    // NUNCA ultrapasse a coluna (era isso que o empurrava para baixo da barra
    // de rolagem).
    let avail = ui.available_width().max(0.0);
    let side = avail.clamp(60.0, 210.0).min(avail);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    let to_screen = |x: f32, y: f32| {
        Pos2::new(
            rect.left() + x * rect.width(),
            rect.bottom() - y * rect.height(),
        )
    };
    let from_screen = |p: Pos2| {
        (
            ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0),
            ((rect.bottom() - p.y) / rect.height().max(1.0)).clamp(0.0, 1.0),
        )
    };
    let nearest = |points: &[CurvePoint], p: Pos2| -> Option<usize> {
        points
            .iter()
            .enumerate()
            .map(|(i, q)| (i, to_screen(q.x as f32, q.y as f32).distance(p)))
            .filter(|(_, d)| *d < 9.0)
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .map(|(i, _)| i)
    };

    if response.drag_started() {
        *drag = response
            .interact_pointer_pos()
            .and_then(|p| nearest(curve.points(), p));
    }
    if response.dragged() {
        if let (Some(i), Some(p)) = (*drag, response.interact_pointer_pos()) {
            let mut pts = curve.points().to_vec();
            let (mut x, y) = from_screen(p);
            if i == 0 {
                x = 0.0;
            } else if i == pts.len() - 1 {
                x = 1.0;
            } else {
                let lo = (pts[i - 1].x as f32 + 0.01).min(0.99);
                let hi = (pts[i + 1].x as f32 - 0.01).max(0.01);
                x = x.clamp(lo, hi);
            }
            pts[i].x = x as f64;
            pts[i].y = y as f64;
            *curve = CubicCurve::from_points(&pts);
        }
    }
    if response.drag_stopped() {
        *drag = None;
    }
    if response.secondary_clicked() {
        if let Some(p) = response.interact_pointer_pos() {
            if let Some(i) = nearest(curve.points(), p) {
                if i > 0 && i < curve.points().len() - 1 {
                    let mut v = curve.points().to_vec();
                    v.remove(i);
                    *curve = CubicCurve::from_points(&v);
                }
            }
        }
    }
    if response.double_clicked() {
        if let Some(p) = response.interact_pointer_pos() {
            let (x, y) = from_screen(p);
            let mut pts = curve.points().to_vec();
            if x > 0.01 && x < 0.99 && pts.iter().all(|q| (q.x as f32 - x).abs() > 0.02) {
                pts.push(CurvePoint {
                    x: x as f64,
                    y: y as f64,
                    is_corner: false,
                });
                *curve = CubicCurve::from_points(&pts);
            }
        }
    }

    // Theme-driven curve editor: the canvas uses the theme's sunken background,
    // the grid the weak text colour, the curve the primary text colour — so it
    // reads on the light craft theme instead of a hardcoded dark box.
    let visuals = ui.visuals();
    let bg = visuals.extreme_bg_color;
    let grid = visuals.weak_text_color().gamma_multiply(0.5);
    let curve_ink = visuals.text_color();
    let accent = visuals.selection.bg_fill;
    painter.rect_filled(rect, egui::CornerRadius::ZERO, bg);
    for i in 1..4 {
        let f = i as f32 / 4.0;
        painter.line_segment(
            [to_screen(f, 0.0), to_screen(f, 1.0)],
            Stroke::new(1.0, grid),
        );
        painter.line_segment(
            [to_screen(0.0, f), to_screen(1.0, f)],
            Stroke::new(1.0, grid),
        );
    }
    painter.line_segment(
        [to_screen(0.0, 0.0), to_screen(1.0, 1.0)],
        Stroke::new(1.0, grid),
    );

    let mut prev = to_screen(0.0, curve.value(0.0) as f32);
    for i in 1..=64 {
        let x = i as f64 / 64.0;
        let p = to_screen(x as f32, curve.value(x) as f32);
        painter.line_segment([prev, p], Stroke::new(2.0, curve_ink));
        prev = p;
    }
    for (i, q) in curve.points().iter().enumerate() {
        let p = to_screen(q.x as f32, q.y as f32);
        let r = if *drag == Some(i) { 5.5 } else { 4.0 };
        painter.circle_filled(p, r, accent);
        painter.circle_stroke(p, r, Stroke::new(1.5, curve_ink));
    }
    ui.label("drag points · double-click adds · right-click removes");
}

/// The brush tip as an RGBA image for the Picture preview (Krita:
/// `KisAutoBrush::image()`): the mask is generated at a fixed radius with the
/// tip's ratio and angle, so the preview shows shape, fade, spikes and
/// randomness. Black with alpha, over the Picture's checker.
/// Spacing slider bounds and curve. The real value stays the decimal fraction
/// (0.02..=10.00, the engine/preset unit); only the bar POSITION is remapped
/// through a power curve so the low range gets most of the travel: with
/// `SPACING_POW = 0.30`, 1.00 sits at ~50 % of the bar, 5.00 at ~81 % and 10.00
/// at the end — the Krita-like non-linear feel. Because the value is derived
/// from the fraction and the fraction from the value, drag and typed input
/// agree and the number applied to the brush is exact.
pub(crate) const SPACING_MIN: f64 = 0.02;
pub(crate) const SPACING_MAX: f64 = 10.0;
const SPACING_POW: f64 = 0.30;

/// Bar fraction (0..=1) for a spacing value (the inverse mapping).
fn spacing_curve_frac(value: f64) -> f64 {
    let norm = ((value.clamp(SPACING_MIN, SPACING_MAX) - SPACING_MIN)
        / (SPACING_MAX - SPACING_MIN))
        .clamp(0.0, 1.0);
    norm.powf(SPACING_POW)
}

/// Spacing value for a bar fraction (0..=1).
fn spacing_from_frac(frac: f64) -> f64 {
    let frac = frac.clamp(0.0, 1.0);
    SPACING_MIN + frac.powf(1.0 / SPACING_POW) * (SPACING_MAX - SPACING_MIN)
}

/// Non-linear Spacing slider. Draws over the bar fraction (linear thumb travel)
/// but shows and parses the real value: `custom_formatter` prints
/// `spacing_from_frac`, `custom_parser` maps a typed value back to the fraction.
/// Returns `true` when the value changed.
pub(crate) fn spacing_slider(ui: &mut egui::Ui, value: &mut f32, label: &str) -> bool {
    let mut frac = spacing_curve_frac(*value as f64);
    let response = ui.add(
        egui::Slider::new(&mut frac, 0.0..=1.0)
            .custom_formatter(|f, _| format!("{:.2}", spacing_from_frac(f)))
            .custom_parser(|s| s.trim().parse::<f64>().ok().map(spacing_curve_frac))
            .text(label),
    );
    if response.changed() {
        *value = spacing_from_frac(frac) as f32;
        true
    } else {
        false
    }
}

/// The label for a brush application (Krita: Alpha mask / Color image).
fn brush_kind_label(app: BrushApplication) -> String {
    match app {
        BrushApplication::AlphaMask => t("Alpha mask"),
        BrushApplication::ColorImage => t("Color image"),
        BrushApplication::LightnessMap => t("Lightness map"),
        BrushApplication::GradientMap => t("Gradient map"),
    }
}

/// Preview of a sampled (bitmap) tip: the bitmap scaled to a square, with the
/// brush-mode adjustments applied and drawn over transparency.
fn gray_tile_preview(bitmap: &GrayTile, tip: &SampledTip) -> egui::ColorImage {
    const SIDE: usize = 192;
    let mut pixels = vec![egui::Color32::TRANSPARENT; SIDE * SIDE];
    if !bitmap.is_valid() {
        return egui::ColorImage::new([SIDE, SIDE], pixels);
    }
    // Fit the bitmap into a centred square, keeping aspect.
    let bw = bitmap.width as f32;
    let bh = bitmap.height as f32;
    let scale = SIDE as f32 / bw.max(bh);
    let dw = (bw * scale).round().max(1.0);
    let dh = (bh * scale).round().max(1.0);
    let ox = (SIDE as f32 - dw) * 0.5;
    let oy = (SIDE as f32 - dh) * 0.5;
    for py in 0..SIDE {
        for px in 0..SIDE {
            let u = (px as f32 - ox) / dw;
            let v = (py as f32 - oy) / dh;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let cov = bitmap.get(
                ((u * bw) as u32).min(bitmap.width.saturating_sub(1)),
                ((v * bh) as u32).min(bitmap.height.saturating_sub(1)),
            );
            let a = (tip.adjust(cov).clamp(0.0, 1.0) * 255.0).round() as u8;
            if a > 0 {
                pixels[py * SIDE + px] = egui::Color32::from_rgba_unmultiplied(0, 0, 0, a);
            }
        }
    }
    egui::ColorImage::new([SIDE, SIDE], pixels)
}

type TipBuilder = fn() -> GrayTile;

/// Built-in procedural brush tips for the Predefined gallery (name, builder).
/// Mirrors the Krita idea of a gallery of bitmap tips; these are generated
/// deterministically so the app ships without external `.gbr` assets.
fn builtin_tips() -> Vec<(&'static str, TipBuilder)> {
    vec![
        ("Round", || GrayTile::from_fn(64, 64, disc(31.0, 1.0))),
        ("Soft", || GrayTile::from_fn(64, 64, disc(31.0, 0.3))),
        ("Chalk", || GrayTile::from_fn(64, 64, chalk())),
        ("Splatter", || GrayTile::from_fn(64, 64, splatter())),
        ("Dots", || GrayTile::from_fn(64, 64, dots())),
        ("Square", || {
            GrayTile::from_fn(64, 64, |x, y| {
                let d = ((x as f32 + 0.5 - 32.0).abs()).max((y as f32 + 0.5 - 32.0).abs());
                if d <= 30.0 {
                    1.0
                } else {
                    0.0
                }
            })
        }),
    ]
}

/// A soft disc: 1 inside `r*inner`, fading to 0 at `r`.
fn disc(r: f32, inner: f32) -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - 32.0, y as f32 + 0.5 - 32.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d <= r * inner {
            1.0
        } else if d <= r {
            (r - d) / (r * (1.0 - inner)).max(1e-3)
        } else {
            0.0
        }
    }
}

/// Deterministic hash noise in 0..1 for the procedural tips.
fn hash01(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x
        .wrapping_mul(374761393)
        .wrapping_add(y.wrapping_mul(668265263))
        .wrapping_add(seed);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

fn chalk() -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - 32.0, y as f32 + 0.5 - 32.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d > 30.0 {
            0.0
        } else {
            // Grainy interior: noise thresholded by distance falloff.
            let n = hash01(x / 2, y / 2, 7);
            let edge = 1.0 - (d / 30.0).powi(2);
            if n < edge * 0.9 {
                (0.6 + 0.4 * n).clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
    }
}

fn splatter() -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - 32.0, y as f32 + 0.5 - 32.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d > 31.0 {
            return 0.0;
        }
        // Sparse droplets: a few random blobs.
        let n = hash01(x / 3, y / 3, 11);
        if n > 0.72 {
            1.0
        } else {
            0.0
        }
    }
}

fn dots() -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        // A grid of small round dots.
        let cell = 12.0;
        let (cx, cy) = (x as f32 % cell - cell * 0.5, y as f32 % cell - cell * 0.5);
        let d = (cx * cx + cy * cy).sqrt();
        if d <= 3.0 {
            1.0
        } else {
            0.0
        }
    }
}

/// Loads a PNG file from `path` as a grayscale tip (luminance → coverage).
/// Returns `None` if the file can't be read or isn't a supported image.
fn load_image_as_tip(path: &str) -> Option<GrayTile> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 {
        return None;
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    let mut data = Vec::with_capacity((w * h) as usize);
    for i in 0..(w * h) as usize {
        let px = &buf[i * channels..i * channels + channels];
        let (lum, alpha) = match channels {
            1 => (px[0], 255),
            2 => (px[0], px[1]),
            3 => (
                ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8,
                255,
            ),
            _ => (
                ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8,
                px[3],
            ),
        };
        // Alpha-0 pixels (transparent) become empty; otherwise use luminance.
        data.push(((u16::from(lum) * u16::from(alpha)) / 255) as u8);
    }
    Some(GrayTile::from_u8(w, h, data))
}

/// Rasterises `text` to a grayscale tip using a system font via `fontdue`.
/// `px` is the target cap height in tip pixels. Returns `None` if no font is
/// found or the text is blank.
fn rasterize_text(text: &str, px: f32) -> Option<GrayTile> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let font = load_system_font()?;
    let font = fontdue::Font::from_bytes(font, fontdue::FontSettings::default()).ok()?;
    let size = px.max(1.0);
    // First pass: measure the layout.
    let mut width = 0.0f32;
    let mut height = 0.0f32;
    for ch in text.chars() {
        let (m, _) = font.rasterize(ch, size);
        width += m.advance_width;
        height = height.max(m.height as f32);
    }
    let w = width.ceil().max(1.0) as u32;
    let h = height.ceil().max(1.0) as u32;
    let mut data = vec![0u8; (w * h) as usize];
    let mut pen_x = 0.0f32;
    for ch in text.chars() {
        let (m, bitmap) = font.rasterize(ch, size);
        let gx = pen_x.round() as i32 + m.xmin;
        for row in 0..m.height {
            for col in 0..m.width {
                let cov = bitmap[row * m.width + col];
                if cov == 0 {
                    continue;
                }
                let x = gx + col as i32;
                let y = row as i32;
                if x >= 0 && (x as u32) < w && (y as u32) < h {
                    let idx = (y as u32 * w + x as u32) as usize;
                    data[idx] = data[idx].max(cov);
                }
            }
        }
        pen_x += m.advance_width;
    }
    Some(GrayTile::from_u8(w, h, data))
}

/// Finds a system font file to rasterise the Text tab. Tries a few well-known
/// paths per OS; the first that reads wins.
fn load_system_font() -> Option<Vec<u8>> {
    const CANDIDATES: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/System/Library/Fonts/SFNS.ttf",
        "/Library/Fonts/Arial.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    CANDIDATES.iter().find_map(|p| std::fs::read(p).ok())
}

fn brush_tip_preview(tip: &BrushTip) -> egui::ColorImage {
    const RADIUS: f32 = 96.0;
    let geom = DabGeometry {
        ratio: tip.ratio,
        rotation: tip.angle,
        softness: 1.0,
        mirror_h: false,
        mirror_v: false,
        // The tip thumbnail is logical (1 px ≈ 1 point), like the preview strip.
        device_scale: 1.0,
    };
    let mask = AutoBrushMask::with_tip(RADIUS, &geom, tip, 0, [0.0, 0.0]);
    // Canvas of CONSTANT side, based only on the base diameter (never on the
    // rotated AABB): rotating the tip grows its bounding box, but must not
    // rescale the shape. A fixed side keeps 1 mask texel = 1 preview pixel for
    // every Angle, and the square image is shown without distortion by the
    // square thumbnail. `sqrt(2)` covers the worst case (square tip at 45°).
    let side = (2.0 * RADIUS * std::f32::consts::SQRT_2).ceil() as usize + 2;
    let ox = side.saturating_sub(mask.width) / 2;
    let oy = side.saturating_sub(mask.height) / 2;
    let mut pixels = vec![egui::Color32::TRANSPARENT; side * side];
    for y in 0..mask.height {
        for x in 0..mask.width {
            let a = (mask.at(x, y).clamp(0.0, 1.0) * 255.0).round() as u8;
            if a > 0 {
                pixels[(oy + y) * side + (ox + x)] =
                    egui::Color32::from_rgba_unmultiplied(0, 0, 0, a);
            }
        }
    }
    egui::ColorImage::new([side, side], pixels)
}

#[cfg(test)]
mod spacing_curve_tests {
    use super::{spacing_curve_frac, spacing_from_frac};

    #[test]
    fn spacing_curve_round_trips_and_places_one_near_the_middle() {
        // Idempotência valor→fração→valor em toda a faixa.
        for v in [0.02_f64, 0.1, 0.25, 0.5, 1.0, 2.0, 4.0, 5.0, 10.0] {
            let back = spacing_from_frac(spacing_curve_frac(v));
            assert!((back - v).abs() < 1e-3, "round-trip {v} -> {back}");
        }
        // Curva não linear: 1.00 perto do meio; 5.00 bem acima; extremos fixos.
        assert!((spacing_curve_frac(1.0) - 0.5).abs() < 0.05, "1.00 ~ meio");
        assert!(spacing_curve_frac(5.0) > 0.75, "5.00 bem acima do meio");
        assert!(spacing_curve_frac(0.02) < 1e-6);
        assert!((spacing_curve_frac(10.0) - 1.0).abs() < 1e-6);
        // Mais resolução na faixa baixa: 0.02..=1.00 ocupa ~metade da barra.
        assert!(spacing_curve_frac(1.0) > 0.45, "faixa baixa ocupa ~metade");
    }
}

#[cfg(test)]
mod color_tree_tests {
    use super::{BrushEditor, ColorItem, OptionId};
    use crita_brush_engine::PixelBrushParams;

    #[test]
    fn color_items_have_distinct_indices_into_visibility_table() {
        // The `Color` tree rows write `color_exposed[item.index()]`; indices
        // must be unique and in range so each row's eye is independent.
        let mut seen = std::collections::HashSet::new();
        for item in ColorItem::ALL {
            let i = item.index();
            assert!(
                i < ColorItem::ALL.len(),
                "{:?} index {i} out of range",
                item
            );
            assert!(seen.insert(i), "duplicate index {i} for {:?}", item);
        }
        assert_eq!(seen.len(), ColorItem::ALL.len());
    }

    #[test]
    fn color_toggle_roundtrips_through_is_enabled() {
        // is_enabled reflects set_enabled for checkable items (the tree's on/off
        // checkbox); mode-only items are always "on".
        let mut b = PixelBrushParams::default();
        for item in ColorItem::ALL {
            if item.is_checkable() {
                let before = item.is_enabled(&b);
                item.set_enabled(&mut b, !before);
                assert_eq!(item.is_enabled(&b), !before, "{:?} não alternou", item);
            } else {
                assert!(
                    item.is_enabled(&b),
                    "{:?} (mode) deve estar sempre on",
                    item
                );
            }
        }
        // Specific flags land where expected.
        let mut b = PixelBrushParams::default();
        ColorItem::Airbrush.set_enabled(&mut b, true);
        assert!(b.airbrush.enabled);
        ColorItem::Darken.set_enabled(&mut b, true);
        assert!(b.color_dynamics.darken.is_checked);
    }

    #[test]
    fn flow_row_has_a_visible_second_toggle_and_is_not_checkable() {
        // Flow keeps Krita's "not checkable" semantics (engine ignores the
        // flag), so the tree must render a fixed/always-on second toggle — not
        // an empty gap that looks like the checkbox vanished.
        assert!(
            !OptionId::Flow.is_checkable(),
            "Flow deve ser não-switchable"
        );
        // And the default brush editor exposes a 10-slot table (one per General
        // option) plus a Color table sized to the Color tree.
        let ed = BrushEditor::default();
        assert_eq!(ed.exposed.len(), OptionId::ALL.len());
        assert_eq!(ed.color_exposed.len(), ColorItem::ALL.len());
    }

    #[test]
    fn precision_ui_round_trips_and_syncs() {
        use super::{precision_tooltip, PrecisionUi};
        use crita_brush_engine::PrecisionMode;

        // Default edit-state matches Krita: level 5, Auto off.
        let mut ui = PrecisionUi::default();
        assert_eq!(
            ui.to_mode(),
            PrecisionMode {
                level: 5,
                auto: false
            }
        );

        // Level is clamped to 1..=5 and round-trips through the model.
        ui.level = 9;
        assert_eq!(
            ui.to_mode(),
            PrecisionMode {
                level: 5,
                auto: false
            }
        );
        ui.level = 0;
        assert_eq!(
            ui.to_mode(),
            PrecisionMode {
                level: 1,
                auto: false
            }
        );
        ui.level = 4;
        ui.auto = true;
        assert_eq!(
            ui.to_mode(),
            PrecisionMode {
                level: 4,
                auto: true
            }
        );

        // sync_from adopts an external preset value once, then is idempotent.
        ui.sync_from(PrecisionMode {
            level: 2,
            auto: false,
        });
        assert_eq!(ui.level, 2);
        assert!(!ui.auto);
        ui.level = 3;
        ui.sync_from(PrecisionMode {
            level: 2,
            auto: false,
        }); // already adopted
        assert_eq!(
            ui.level, 3,
            "não sobrescreve enquanto não mudou externamente"
        );

        // Every level has a distinct, non-empty tooltip (Krita text).
        for lvl in 1..=5u8 {
            assert!(
                !precision_tooltip(lvl).is_empty(),
                "nível {lvl} sem tooltip"
            );
        }
        assert!(precision_tooltip(1).contains("fastest"));
        assert!(precision_tooltip(5).contains("best quality"));
    }

    #[test]
    fn auto_neutral_point_stays_available_and_resolves_the_mean() {
        // Krita: in Lightness/Gradient map, Auto does NOT disable the Neutral
        // point control; it makes the effective value follow the tip mean. The
        // model must always expose an effective midpoint for the slider.
        use crita_brush_engine::{BrushApplication, GrayTile, SampledTip, TipKind};
        let mut s = SampledTip {
            bitmap: GrayTile::from_fn(8, 8, |_, _| 0.2),
            kind: TipKind::Image,
            application: BrushApplication::LightnessMap,
            auto_midpoint: true,
            ..SampledTip::default()
        };
        s.refresh_auto_midpoint();
        // Effective midpoint is the mean (~0.2), and it is displayable (0..255).
        let shown = (s.effective_midpoint() * 255.0).round() as i32;
        assert!(
            (40..=60).contains(&shown),
            "auto mostra a média ~51: {shown}"
        );
        // Toggling Auto off keeps an effective value (the manual midpoint).
        s.auto_midpoint = false;
        s.midpoint = 109;
        let shown_manual = (s.effective_midpoint() * 255.0).round() as i32;
        assert_eq!(shown_manual, 109, "manual exibe o valor configurado");
        // Both application modes that enable adjustments allow this.
        assert!(BrushApplication::LightnessMap.uses_lightness_adjustments());
        assert!(BrushApplication::GradientMap.uses_lightness_adjustments());
    }
}
