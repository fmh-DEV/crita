//! Texture and Masked Brush sections of the brush editor.
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::i18n::t;

impl BrushEditor {
    pub(crate) fn texture_ui(&mut self, ui: &mut egui::Ui) {
        use crita_brush_engine::TexturePattern;
        let tex = &mut self.opts.texture;
        ui.horizontal(|ui| {
            crate::brush_editor::tree_row::eye_for(
                ui,
                &mut self.exposed,
                crate::brush_editor::ToolSettingId::Texture,
                "Texture",
            );
            ui.checkbox(&mut tex.enabled, t("Enabled"));
        });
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

    /// Masked Brush section: `Enabled` toggle + the sub-item tree in Krita's
    /// order. Selecting a row drives the right panel (`masked_item_panel`).
    pub(crate) fn masked_ui(&mut self, ui: &mut egui::Ui) {
        use crate::brush_editor::tree_row::tree_row;
        use crate::brush_editor::MaskedItem;

        let enabled = self.opts.masked_brush.enabled;
        let ink = ui.visuals().text_color();
        // Enabled row: eye (masked_enabled_exposed) + on/off + label.
        let mut enabled_resp = None;
        ui.horizontal(|ui| {
            // Same vector eye icon as the rest of the tree.
            crate::brush_editor::tree_row::eye_for(
                ui,
                &mut self.exposed,
                crate::brush_editor::ToolSettingId::MaskedEnabled,
                "Masked Brush Enabled",
            );
            let resp = ui.checkbox(
                &mut self.opts.masked_brush.enabled,
                egui::RichText::new(t("Enabled")).color(ink),
            );
            resp.clone()
                .on_hover_text(t("Second tip composed into the dab coverage"));
            enabled_resp = Some(resp);
        });
        if let Some(resp) = enabled_resp {
            if resp.changed() && self.opts.masked_brush.enabled && self.selected_masked.is_none() {
                self.selected_masked = Some(MaskedItem::BrushTip);
                self.selected_color = None;
            }
        }
        for item in MaskedItem::ALL {
            let checked = masked_item_checked(&self.opts.masked_brush, item);
            let checkable = masked_item_checkable(item);
            let mut on = if checkable { Some(checked) } else { None };
            // The eye stays clickable even when the masked brush is off; only
            // the on/off toggle is gated by `enabled` (tree_row's toggle_enabled).
            let out = tree_row(
                ui,
                &mut self.exposed,
                crate::brush_editor::ToolSettingId::Masked(item),
                on.as_mut(),
                checked,
                &t(item.label()),
                self.selected_masked == Some(item),
                item.label(),
                enabled,
            );
            if let Some(v) = on {
                if out.toggle_changed && v != checked {
                    masked_item_set_checked(&mut self.opts.masked_brush, item, v);
                }
            }
            if out.clicked {
                self.selected_masked = Some(item);
                self.selected_color = None;
                self.drag_point = None;
            }
        }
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
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.opts.masked_brush.use_master_size,
                        t("Use master size"),
                    );
                    ui.add_enabled_ui(!self.opts.masked_brush.use_master_size, |ui| {
                        ui.add(
                            egui::Slider::new(&mut self.opts.masked_brush.size, 1.0..=500.0)
                                .text(t("Size")),
                        );
                    });
                });
                ui.separator();
                // Reuse the full Brush Tip editor on the secondary tip by
                // temporarily swapping it into `opts`.
                let mb = std::mem::take(&mut self.opts.masked_brush);
                let saved_type = self.opts.brush_type;
                let saved_tip = std::mem::replace(&mut self.opts.tip, mb.tip.clone());
                let saved_sampled = std::mem::replace(&mut self.opts.sampled, mb.sampled.clone());
                let saved_size = self.opts.size;
                let saved_spacing = self.opts.spacing;
                self.opts.brush_type = mb.brush_type;
                self.opts.size = mb.size;
                self.opts.spacing = mb.spacing;
                self.tip_ui(ui);
                // Read back what the tip editor changed.
                let new_type = self.opts.brush_type;
                let new_tip = std::mem::replace(&mut self.opts.tip, saved_tip);
                let new_sampled = std::mem::replace(&mut self.opts.sampled, saved_sampled);
                let new_size = self.opts.size;
                let new_spacing = self.opts.spacing;
                self.opts.brush_type = saved_type;
                self.opts.size = saved_size;
                self.opts.spacing = saved_spacing;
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
                // Single "Opacity %" slider editing mb.opacity; no Strength,
                // no separate "enabled" (the tree checkbox drives curve use).
                let mut pct = self.opts.masked_brush.opacity * 100.0;
                if ui
                    .add(
                        egui::Slider::new(&mut pct, 0.0..=100.0)
                            .text(t("Opacity %"))
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    self.opts.masked_brush.opacity = pct / 100.0;
                }
                let mut opt = self.opts.masked_brush.opacity_option.clone();
                self.curve_sensors_panel(ui, &mut opt);
                self.opts.masked_brush.opacity_option = opt;
            }
            MaskedItem::Flow => {
                let mut pct = self.opts.masked_brush.flow * 100.0;
                if ui
                    .add(
                        egui::Slider::new(&mut pct, 0.0..=100.0)
                            .text(t("Flow %"))
                            .fixed_decimals(0),
                    )
                    .changed()
                {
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
                    ui.checkbox(&mut mo.enable_horizontal, t("Horizontal"));
                    ui.checkbox(&mut mo.enable_vertical, t("Vertical"));
                });
                self.opts.masked_brush.mirror_option = mo;
            }
            MaskedItem::Scatter => {
                let mut opt = self.opts.masked_brush.scatter_option.clone();
                self.curve_panel(ui, &mut opt, "Scatter");
                self.opts.masked_brush.scatter_option = opt;
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.opts.masked_brush.scatter_x, t("Horizontal"));
                    ui.checkbox(&mut self.opts.masked_brush.scatter_y, t("Vertical"));
                });
            }
        }
    }
}

/// Whether a masked sub-item's option is checked (drives the tree checkbox
/// and the muted label).
fn masked_item_checked(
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

fn masked_item_checkable(item: crate::brush_editor::MaskedItem) -> bool {
    use crate::brush_editor::MaskedItem;
    // Every sub-item has an activation checkbox except BrushTip (the section's
    // own `Enabled` row is its activation).
    !matches!(item, MaskedItem::BrushTip)
}

fn masked_item_set_checked(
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
