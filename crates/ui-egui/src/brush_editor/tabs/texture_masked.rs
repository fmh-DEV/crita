//! Texture and Masked Brush sections of the brush editor.
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::i18n::t;

impl BrushEditor {
    pub(crate) fn texture_ui(&mut self, ui: &mut egui::Ui) {
        use crate::brush_editor::TextureSubtab;
        // Krita: two sub-tabs at the top of the Texture panel, each keeping its
        // own settings (the texture source vs. the sampling options).
        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.texture_subtab == TextureSubtab::Texture, t("Texture"))
                .clicked()
            {
                self.texture_subtab = TextureSubtab::Texture;
            }
            if ui
                .selectable_label(self.texture_subtab == TextureSubtab::Options, t("Options"))
                .clicked()
            {
                self.texture_subtab = TextureSubtab::Options;
            }
        });
        ui.separator();
        match self.texture_subtab {
            TextureSubtab::Texture => self.texture_source_ui(ui),
            TextureSubtab::Options => self.texture_options_ui(ui),
        }
    }

    /// The `Texture` sub-tab: enable checkbox, strength, the selected bitmap
    /// summary (48×48 preview, name, dims, Choose/Clear) and the procedural
    /// fallback when no bitmap is bound.
    fn texture_source_ui(&mut self, ui: &mut egui::Ui) {
        use crita_brush_engine::TexturePattern;
        let tex_enabled = self.opts.texture.enabled;
        ui.horizontal(|ui| {
            crate::widgets::checkbox_sm(ui, &mut self.opts.texture.enabled, t("Texture"));
        });
        let mut texture_opener: Option<egui::Response> = None;
        ui.add_enabled_ui(tex_enabled, |ui| {
            // Texture source: an imported bitmap (`.pat`/`.png`) takes precedence
            // over the procedural pattern. Both are chosen through the picker.
            let bitmap_bound = self.opts.texture.bitmap.is_some();
            // Summary row (like Brush Tip): 48×48 preview + name/dims + Choose +
            // Clear, or a "None" slot when no bitmap is bound.
            ui.horizontal(|ui| {
                if let Some(tile) = self.opts.texture.bitmap.clone() {
                    let key = crate::brush_editor::TextureSummaryKey::from_tile(&tile);
                    if self.texture_summary_tex.as_ref().map(|(k, _)| k) != Some(&key) {
                        let preview = texture_square_preview(&tile, 48);
                        let handle = ui.ctx().load_texture(
                            "texture-summary",
                            preview,
                            egui::TextureOptions::LINEAR,
                        );
                        self.texture_summary_tex = Some((key, handle));
                    }
                    if let Some((_, tex)) = &self.texture_summary_tex {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(48.0, 48.0)));
                    }
                    let name = if self.texture_name.is_empty() {
                        t("Texture")
                    } else {
                        self.texture_name.clone()
                    };
                    // Clone so the inner closure does not re-borrow `self.opts`.
                    let dims = format!(
                        "{} × {}",
                        self.opts.texture.bitmap.as_ref().map_or(0, |t| t.width),
                        self.opts.texture.bitmap.as_ref().map_or(0, |t| t.height),
                    );
                    ui.vertical(|ui| {
                        // Panel ink keeps the name legible in both themes.
                        ui.label(
                            egui::RichText::new(name)
                                .strong()
                                .color(ui.visuals().text_color()),
                        );
                        ui.label(egui::RichText::new(dims).small().weak());
                        let opener = ui.button(t("Choose texture…"));
                        if opener
                            .clone()
                            .on_hover_text(t("Open the texture picker (disk .pat/.png catalog)"))
                            .clicked()
                        {
                            self.texture_picker.open();
                        }
                        texture_opener = Some(opener);
                        if ui
                            .button(t("Clear"))
                            .on_hover_text(t("Remove the texture"))
                            .clicked()
                        {
                            self.opts.texture.bitmap = None;
                            self.texture_name.clear();
                            self.texture_summary_tex = None;
                        }
                    });
                } else {
                    // Discrete "None" slot.
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(230));
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        t("None"),
                        egui::FontId::proportional(11.0),
                        egui::Color32::from_gray(120),
                    );
                    ui.vertical(|ui| {
                        ui.label(t("Pattern: None"));
                        let opener = ui.button(t("Choose texture…"));
                        if opener
                            .clone()
                            .on_hover_text(t("Open the texture picker (disk .pat/.png catalog)"))
                            .clicked()
                        {
                            self.texture_picker.open();
                        }
                        texture_opener = Some(opener);
                    });
                }
            });
            // Procedural pattern dropdown (still offered when no bitmap bound).
            if !bitmap_bound {
                egui::ComboBox::from_id_salt("texture_pattern")
                    .selected_text(match self.opts.texture.pattern {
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
                            ui.selectable_value(&mut self.opts.texture.pattern, p, label);
                        }
                    });
            }
            let mut strength = self.opts.texture.strength * 100.0;
            if crate::widgets::slider_f32_unit(
                ui,
                &mut strength,
                0.0..=100.0,
                t("Strength %"),
                crate::widgets::Unit::Percent,
                0,
                false,
                true,
            ) {
                self.opts.texture.strength = strength / 100.0;
            }
        });
        // The craft popover texture picker (search + grid + native import + rescan).
        if let Some(opener) = texture_opener {
            let mut picker = std::mem::replace(
                &mut self.texture_picker,
                crate::brush_editor::asset_picker::AssetPicker::for_textures(),
            );
            let action = picker.show(
                ui,
                &opener,
                &mut self.assets,
                crita_brush_engine::BrushApplication::AlphaMask,
            );
            self.texture_picker = picker;
            match action {
                crate::brush_editor::asset_picker::PickerAction::None => {}
                crate::brush_editor::asset_picker::PickerAction::Picked(p) => {
                    if let Some(tile) = self.assets.load_texture(&p.id) {
                        self.opts.texture.bitmap = Some(tile);
                        self.opts.texture.enabled = true;
                        // Krita: a freshly chosen texture has effect at once.
                        if self.opts.texture.strength == 0.0 {
                            self.opts.texture.strength = 1.0;
                        }
                        self.texture_name = p.name.clone();
                    }
                }
                crate::brush_editor::asset_picker::PickerAction::Import(req) => {
                    self.pending_import = Some(req);
                }
            }
        }
    }

    /// The `Options` sub-tab (Krita: `Texture -> Options`), layout and order
    /// matching the Krita panel top to bottom.
    fn texture_options_ui(&mut self, ui: &mut egui::Ui) {
        use crita_brush_engine::{CutoffPolicy, TextureScaleMult, TexturingMode};
        let tex = &mut self.opts.texture;
        // 1. Texturing mode + Soft texturing.
        ui.horizontal(|ui| {
            ui.label(t("Texturing Mode:"));
            egui::ComboBox::from_id_salt("texture-mode")
                .selected_text(t(tex.mode.label()))
                .show_ui(ui, |ui| {
                    for m in TexturingMode::ALL {
                        ui.selectable_value(&mut tex.mode, m, t(m.label()));
                    }
                });
            crate::widgets::checkbox_sm(ui, &mut tex.soft_texturing, t("Soft texturing"));
        });
        // 2. Scale (2 decimals) + multiplier combo.
        let mut scale = tex.scale;
        crate::widgets::slider_f32_unit(
            ui,
            &mut scale,
            0.01..=10.0,
            t("Scale:"),
            crate::widgets::Unit::None,
            2,
            false,
            true,
        );
        tex.scale = scale.clamp(0.01, 10.0);
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("texture-scale-mult")
                .selected_text(tex.scale_multiplier.label())
                .show_ui(ui, |ui| {
                    for m in TextureScaleMult::ALL {
                        ui.selectable_value(&mut tex.scale_multiplier, m, m.label());
                    }
                });
        });
        // 3-5. Brightness / Contrast / Neutral point.
        let mut brightness = tex.brightness;
        crate::widgets::slider_f32_unit(
            ui,
            &mut brightness,
            -1.0..=1.0,
            t("Brightness:"),
            crate::widgets::Unit::None,
            2,
            false,
            true,
        );
        tex.brightness = brightness.clamp(-1.0, 1.0);
        let mut contrast = tex.contrast;
        crate::widgets::slider_f32_unit(
            ui,
            &mut contrast,
            0.0..=2.0,
            t("Contrast:"),
            crate::widgets::Unit::None,
            2,
            false,
            true,
        );
        tex.contrast = contrast.clamp(0.0, 2.0);
        let mut neutral = tex.neutral_point;
        crate::widgets::slider_f32_unit(
            ui,
            &mut neutral,
            0.0..=1.0,
            t("Neutral point:"),
            crate::widgets::Unit::None,
            2,
            false,
            true,
        );
        tex.neutral_point = neutral.clamp(0.0, 1.0);
        // 6. Cutoff policy.
        ui.horizontal(|ui| {
            ui.label(t("Cutoff Policy:"));
            egui::ComboBox::from_id_salt("texture-cutoff-policy")
                .selected_text(t(tex.cutoff_policy.label()))
                .show_ui(ui, |ui| {
                    for p in CutoffPolicy::ALL {
                        ui.selectable_value(&mut tex.cutoff_policy, p, t(p.label()));
                    }
                });
        });
        // 7. Cutoff gradient bar with two draggable handles (disabled when the
        //    policy is Cut Off Disabled).
        let cutoff_enabled = tex.cutoff_policy != CutoffPolicy::Disabled;
        let (lo, hi) = cutoff_bar(ui, cutoff_enabled, tex.cutoff_left, tex.cutoff_right);
        tex.cutoff_left = lo;
        tex.cutoff_right = hi;
        // 8-9. Horizontal / Vertical offset. Krita: the field is the **maximum**
        // offset used when `Random Offset` is on (so it is disabled while the
        // axis is not random) and the fixed offset when it is off. One value per
        // axis, toggled by the matching `Random Offset` checkbox.
        ui.horizontal(|ui| {
            let mut ox = tex.offset.0.round() as i32;
            crate::widgets::slider_i32(
                ui,
                &mut ox,
                -512..=512,
                t("Horizontal Offset:"),
                tex.random_offset_x,
            );
            tex.offset.0 = ox as f32;
            crate::widgets::checkbox_sm(ui, &mut tex.random_offset_x, t("Random Offset"));
        });
        ui.horizontal(|ui| {
            let mut oy = tex.offset.1.round() as i32;
            crate::widgets::slider_i32(
                ui,
                &mut oy,
                -512..=512,
                t("Vertical Offset:"),
                tex.random_offset_y,
            );
            tex.offset.1 = oy as f32;
            crate::widgets::checkbox_sm(ui, &mut tex.random_offset_y, t("Random Offset"));
        });
        // 10-11. Invert / Auto invert for eraser.
        crate::widgets::checkbox_sm(ui, &mut tex.invert, t("Invert Pattern"));
        crate::widgets::checkbox_sm(
            ui,
            &mut tex.auto_invert_for_eraser,
            t("Auto Invert For Eraser"),
        );
    }

    /// Right-panel for the selected Masked Brush sub-item. Reuses the primary
    /// tip editor (`tip_ui`) for the secondary tip (by swapping its tip fields
    /// in/out of `opts`) and the `curve_panel` for the dynamics — no duplicated
    /// widget code.
    pub(crate) fn masked_item_panel(
        &mut self,
        ui: &mut egui::Ui,
        item: crate::brush_editor::MaskedItem,
    ) {
        use crate::brush_editor::MaskedItem;
        use crita_brush_engine::{MaskingBehavior, MaskingCompositeOp};

        match item {
            MaskedItem::BrushTip => {
                // Behavior: mutually exclusive Krita (Mask) vs CSP/Photoshop (Dual).
                ui.horizontal(|ui| {
                    ui.label(t("Behavior"));
                    let mut beh = self.opts.masked_brush.behavior;
                    egui::ComboBox::from_id_salt("masked-behavior")
                        .selected_text(match beh {
                            MaskingBehavior::Krita => t("Krita (Mask)"),
                            MaskingBehavior::CspPhotoshop => t("CSP / Photoshop (Dual)"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut beh,
                                MaskingBehavior::Krita,
                                t("Krita (Mask)"),
                            )
                            .on_hover_text(t(
                                "Krita: Opacity/Flow paint the mask (AlphaDarken); the mode combines dst and src directly",
                            ));
                            ui.selectable_value(
                                &mut beh,
                                MaskingBehavior::CspPhotoshop,
                                t("CSP / Photoshop (Dual)"),
                            )
                            .on_hover_text(t(
                                "Dual brush: Flow builds coverage; Opacity is the mix strength over the primary",
                            ));
                        });
                    self.opts.masked_brush.behavior = beh;
                });
                // Blending mode + use-master-size (Krita: compositeOp + useMasterSize).
                ui.horizontal(|ui| {
                    ui.label(t("Blending Mode"));
                    let mut op = self.opts.masked_brush.composite_op;
                    egui::ComboBox::from_id_salt("masked-composite")
                        .selected_text(t(op.label()))
                        .show_ui(ui, |ui| {
                            for &m in &MaskingCompositeOp::ALL {
                                ui.selectable_value(&mut op, m, t(m.label()));
                            }
                        });
                    self.opts.masked_brush.composite_op = op;
                });
                crate::widgets::checkbox_sm(
                    ui,
                    &mut self.opts.masked_brush.use_master_size,
                    t("Use master size"),
                );
                // Its own vertical block (label + number + track), disabled with
                // `Use master size`; never squeezed beside the checkbox.
                let _ = crate::widgets::slider_f32_unit(
                    ui,
                    &mut self.opts.masked_brush.size,
                    1.0..=500.0,
                    t("Size"),
                    crate::widgets::Unit::Px,
                    2,
                    false,
                    !self.opts.masked_brush.use_master_size,
                );
                ui.separator();
                // Reuse the full Brush Tip editor on the secondary tip by
                // temporarily swapping it into `opts`. The masked tip must NOT
                // clobber the primary tip's name or its picker state, so we save
                // `predefined_name` and swap in the dedicated masked picker for
                // the duration of `tip_ui`.
                let mb = std::mem::take(&mut self.opts.masked_brush);
                let saved_type = self.opts.brush_type;
                let saved_tip = std::mem::replace(&mut self.opts.tip, mb.tip.clone());
                let saved_sampled = std::mem::replace(&mut self.opts.sampled, mb.sampled.clone());
                let saved_size = self.opts.size;
                let saved_spacing = self.opts.spacing;
                let saved_size_locked = self.tip_size_locked;
                let saved_name = std::mem::take(&mut self.predefined_name);
                let saved_tip_id = self.selected_tip_id.take();
                let saved_summary_tex = self.tip_summary_tex.take();
                let primary_picker = std::mem::replace(
                    &mut self.tip_picker,
                    std::mem::take(&mut self.masked_tip_picker),
                );
                self.opts.brush_type = mb.brush_type;
                // Krita: with `Use master size` on, the secondary diameter follows
                // the primary — show that effective size on a disabled control
                // instead of `mb.size` (whose edits are discarded on readback).
                if mb.use_master_size {
                    self.opts.size = mb.effective_size(saved_size);
                    self.tip_size_locked = true;
                } else {
                    self.opts.size = mb.size;
                    self.tip_size_locked = false;
                }
                self.opts.spacing = mb.spacing;
                self.tip_ui(ui);
                // Read back what the tip editor changed.
                let new_type = self.opts.brush_type;
                let new_tip = std::mem::replace(&mut self.opts.tip, saved_tip);
                let new_sampled = std::mem::replace(&mut self.opts.sampled, saved_sampled);
                let new_size = self.opts.size;
                let new_spacing = self.opts.spacing;
                let masked_name = std::mem::replace(&mut self.predefined_name, saved_name);
                self.selected_tip_id = saved_tip_id;
                self.tip_summary_tex = saved_summary_tex;
                // Restore the primary picker; keep the masked picker for next time.
                self.masked_tip_picker = std::mem::replace(&mut self.tip_picker, primary_picker);
                let _ = masked_name; // masked tip name is shown by the reused editor
                self.opts.brush_type = saved_type;
                self.opts.size = saved_size;
                self.opts.spacing = saved_spacing;
                self.tip_size_locked = saved_size_locked;
                self.opts.masked_brush = mb;
                self.opts.masked_brush.spacing = new_spacing;
                self.opts.masked_brush.brush_type = new_type;
                self.opts.masked_brush.tip = new_tip;
                self.opts.masked_brush.sampled = new_sampled;
                if !self.opts.masked_brush.use_master_size {
                    self.opts.masked_brush.size = new_size;
                }
            }
            MaskedItem::Opacity => {
                // Parity with General -> Opacity: the title, then one clean
                // percent slider, then the shared sensors/curve tail.
                ui.label(t("Opacity"));
                let mut pct = self.opts.masked_brush.opacity * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut pct,
                    0.0..=100.0,
                    t("Opacity %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    self.opts.masked_brush.opacity = pct / 100.0;
                }
                let mut opt = self.opts.masked_brush.opacity_option.clone();
                self.curve_sensors_panel(ui, &mut opt);
                self.opts.masked_brush.opacity_option = opt;
            }
            MaskedItem::Flow => {
                // Parity with General -> Flow: the title, then one clean
                // percent slider, then the shared sensors/curve tail.
                ui.label(t("Flow"));
                let mut pct = self.opts.masked_brush.flow * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut pct,
                    0.0..=100.0,
                    t("Flow %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    self.opts.masked_brush.flow = pct / 100.0;
                }
                let mut opt = self.opts.masked_brush.flow_option.clone();
                self.curve_sensors_panel(ui, &mut opt);
                self.opts.masked_brush.flow_option = opt;
            }
            MaskedItem::Size => {
                let mut opt = self.opts.masked_brush.size_option.clone();
                self.curve_panel(ui, &mut opt, "Size");
                self.opts.masked_brush.size_option = opt;
            }
            MaskedItem::Ratio => {
                let mut opt = self.opts.masked_brush.ratio_option.clone();
                self.curve_panel(ui, &mut opt, "Ratio");
                self.opts.masked_brush.ratio_option = opt;
            }
            MaskedItem::Rotation => {
                let mut opt = self.opts.masked_brush.rotation_option.clone();
                self.curve_panel(ui, &mut opt, "Rotation");
                self.opts.masked_brush.rotation_option = opt;
            }
            MaskedItem::Mirror => {
                let mo = &mut self.opts.masked_brush.mirror_option.clone();
                let mut mo = mo.clone();
                self.curve_panel(ui, &mut mo.option, "Mirror");
                ui.horizontal(|ui| {
                    crate::widgets::checkbox_sm(ui, &mut mo.enable_horizontal, t("Horizontal"));
                    crate::widgets::checkbox_sm(ui, &mut mo.enable_vertical, t("Vertical"));
                });
                self.opts.masked_brush.mirror_option = mo;
            }
            MaskedItem::Scatter => {
                let mut opt = self.opts.masked_brush.scatter_option.clone();
                self.curve_panel(ui, &mut opt, "Scatter");
                self.opts.masked_brush.scatter_option = opt;
                ui.horizontal(|ui| {
                    crate::widgets::checkbox_sm(
                        ui,
                        &mut self.opts.masked_brush.scatter_x,
                        t("Horizontal"),
                    );
                    crate::widgets::checkbox_sm(
                        ui,
                        &mut self.opts.masked_brush.scatter_y,
                        t("Vertical"),
                    );
                });
            }
        }
    }
}

/// Whether a masked sub-item's option is checked (drives the tree checkbox
/// and the muted label).
pub(crate) fn masked_item_checked(
    mb: &crita_brush_engine::MaskedBrush,
    item: crate::brush_editor::MaskedItem,
) -> bool {
    use crate::brush_editor::MaskedItem;
    match item {
        MaskedItem::BrushTip => true,
        MaskedItem::Opacity => mb.opacity_option.is_checked,
        MaskedItem::Flow => mb.flow_option.is_checked,
        MaskedItem::Size => mb.size_option.is_checked,
        MaskedItem::Ratio => mb.ratio_option.is_checked,
        MaskedItem::Rotation => mb.rotation_option.is_checked,
        MaskedItem::Mirror => mb.mirror_option.option.is_checked,
        MaskedItem::Scatter => mb.scatter_option.is_checked,
    }
}

pub(crate) fn masked_item_checkable(item: crate::brush_editor::MaskedItem) -> bool {
    use crate::brush_editor::MaskedItem;
    // Every sub-item has an activation checkbox except BrushTip (the section's
    // own `Enabled` row is its activation).
    !matches!(item, MaskedItem::BrushTip)
}

pub(crate) fn masked_item_set_checked(
    mb: &mut crita_brush_engine::MaskedBrush,
    item: crate::brush_editor::MaskedItem,
    on: bool,
) {
    use crate::brush_editor::MaskedItem;
    match item {
        MaskedItem::Opacity => mb.opacity_option.is_checked = on,
        MaskedItem::Flow => mb.flow_option.is_checked = on,
        MaskedItem::Size => mb.size_option.is_checked = on,
        MaskedItem::Ratio => mb.ratio_option.is_checked = on,
        MaskedItem::Rotation => mb.rotation_option.is_checked = on,
        MaskedItem::Mirror => mb.mirror_option.option.is_checked = on,
        MaskedItem::Scatter => mb.scatter_option.is_checked = on,
        _ => {}
    }
}

/// Which handle of the `Cutoff` bar a drag holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Handle {
    #[default]
    Left,
    Right,
}

/// Draws the `Cutoff` bar of the Texture -> Options tab (Krita's two-handle
/// gradient from black to white) and returns the dragged
/// `(cutoff_left, cutoff_right)` in `0..=255`; when `enabled` is false it draws
/// dimmed and unchanged.
fn cutoff_bar(ui: &mut egui::Ui, enabled: bool, left: u8, right: u8) -> (u8, u8) {
    let height = 18.0;
    let width = ui.available_width().max(80.0);
    let sense = if enabled {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), sense);
    let bar = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.center().y - 5.0),
        egui::pos2(rect.right(), rect.center().y + 5.0),
    );
    let painter = ui.painter();
    // Track: black -> white gradient across the full 0..255 range.
    let n = 32;
    for i in 0..n {
        let t0 = i as f32 / n as f32;
        let t1 = (i + 1) as f32 / n as f32;
        let g = (t0 * 255.0) as u8;
        let c = egui::Color32::from_gray(if enabled { g } else { 90 + g / 4 });
        let x0 = bar.left() + bar.width() * t0;
        let x1 = bar.left() + bar.width() * t1;
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, bar.top()),
                egui::pos2(x1 + 0.5, bar.bottom()),
            ),
            egui::CornerRadius::ZERO,
            c,
        );
    }
    painter.rect_stroke(
        bar,
        egui::CornerRadius::same(2),
        egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Outside,
    );
    let (mut left, mut right) = (left, right);
    if enabled {
        let to_x = |v: u8| bar.left() + bar.width() * (f32::from(v) / 255.0);
        let from_x =
            |x: f32| (((x - bar.left()) / bar.width()).clamp(0.0, 1.0) * 255.0).round() as u8;
        // Which handle the current drag holds. An id per bar keeps the two
        // cutoff bars of different editors apart.
        let handle_id = response.id.with("cutoff_handle");
        // Pick the handle for a new press: the nearest one, but on an exact tie
        // (equal handles, e.g. both 0) follow the pointer side so the bar never
        // locks the two handles together.
        let pick = |x: f32| -> Handle {
            let d_left = (x - to_x(left)).abs();
            let d_right = (x - to_x(right)).abs();
            if (d_left - d_right).abs() < 0.5 {
                if from_x(x) >= right {
                    Handle::Right
                } else {
                    Handle::Left
                }
            } else if d_left < d_right {
                Handle::Left
            } else {
                Handle::Right
            }
        };
        let mut held: Option<Handle> = ui
            .data(|d| d.get_temp::<Option<Handle>>(handle_id))
            .flatten();
        if response.drag_started() || response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                held = Some(pick(pos.x));
                ui.data_mut(|d| d.insert_temp(handle_id, held));
            }
        }
        if !response.dragged() && response.drag_stopped() {
            held = None;
            ui.data_mut(|d| d.insert_temp(handle_id, None::<Handle>));
        } else if !ui.input(|i| i.pointer.any_down()) {
            held = None;
            ui.data_mut(|d| d.insert_temp(handle_id, None::<Handle>));
        }
        // During a held drag move only the held handle (clamped so the pair
        // never crosses), so crossing the other cursor cannot jump.
        if let (Some(h), Some(pos)) = (held, response.interact_pointer_pos()) {
            if response.dragged() {
                let v = from_x(pos.x);
                match h {
                    Handle::Left => left = v.min(right),
                    Handle::Right => right = v.max(left),
                }
            }
        }
    }
    // Handles: a thin marker line + a small triangle pointing at the value.
    let handle = |v: u8, color: egui::Color32| {
        let x = bar.left() + bar.width() * (f32::from(v) / 255.0);
        painter.line_segment(
            [egui::pos2(x, bar.top()), egui::pos2(x, bar.bottom())],
            egui::Stroke::new(1.0, color),
        );
        let top = bar.top();
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(x, top - 1.0),
                egui::pos2(x - 4.0, top - 7.0),
                egui::pos2(x + 4.0, top - 7.0),
            ],
            color,
            egui::Stroke::NONE,
        ));
    };
    let ink = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    handle(left, ui.visuals().selection.bg_fill);
    handle(right, ink);
    (left, right)
}

/// A 48×48 (or `side`) tinted preview of a texture tile (real tones, no
/// inversion), used by the Texture summary row.
fn texture_square_preview(tile: &crita_brush_engine::GrayTile, side: u32) -> egui::ColorImage {
    let side = side.max(8);
    let mut pixels = vec![egui::Color32::from_gray(230); (side * side) as usize];
    if tile.is_valid() {
        for y in 0..side {
            for x in 0..side {
                let u = x as f32 / side as f32;
                let v = y as f32 / side as f32;
                let cov = tile.get(
                    ((u * tile.width as f32) as u32).min(tile.width.saturating_sub(1)),
                    ((v * tile.height as f32) as u32).min(tile.height.saturating_sub(1)),
                );
                let g = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
                pixels[(y * side + x) as usize] = egui::Color32::from_gray(g);
            }
        }
    }
    egui::ColorImage::new([side as usize, side as usize], pixels)
}
