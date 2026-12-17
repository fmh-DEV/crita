//! Brush Tip tab of the brush editor: the Auto/Predefined/Text sub-tabs, the
//! tip preview, the built-in gallery, image import and text rasterisation.
use craft::ui::contract::Show as _;
use craft::ui::display::{Picture, PictureSize};
use craft::ui::list::ThumbSize;
use craft::ui::primitives::Revision;
use crita_brush_engine::{BrushType, MaskType, SampledTip, TipKind, TipShape};
use eframe::egui;

use crate::brush_editor::curve_widget::{curve_editor, spacing_slider};
use crate::brush_editor::tip_preview::{
    brush_kind_label, brush_tip_preview, builtin_tips, gray_tile_preview, rasterize_text,
};
use crate::brush_editor::BrushEditor;
use crate::i18n::t;

/// The Diameter slider bound directly to the brush's base size, so it can be
/// called while `opts.tip` is mutably borrowed. Logarithmic (`1..=1000 px`)
/// keeps both fine (`8.01 px`) and big (`1000 px`) brushes easy to adjust;
/// disabled when the tip is locked to the primary (Masked Brush `Use master
/// size`).
pub(crate) fn diameter_slider(ui: &mut egui::Ui, size: &mut f32, enabled: bool, label: &str) {
    crate::widgets::slider_f32_unit(
        ui,
        size,
        1.0..=1000.0,
        label.to_owned(),
        crate::widgets::Unit::Px,
        2,
        true,
        enabled,
    );
}

impl BrushEditor {
    pub(crate) fn tip_ui(&mut self, ui: &mut egui::Ui) {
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
    pub(crate) fn tip_preview(&mut self, ui: &mut egui::Ui) {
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
            Picture::new("", 0xC71A7B5, &image)
                .revision(revision)
                .extent(PictureSize::Thumb(ThumbSize::Large))
                .show(ui);
        });
    }

    pub(crate) fn current_tip_preview(&self) -> egui::ColorImage {
        match self.opts.brush_type {
            BrushType::Auto => brush_tip_preview(&self.opts.tip),
            BrushType::Predefined | BrushType::Text => {
                gray_tile_preview(&self.opts.sampled.bitmap, &self.opts.sampled)
            }
        }
    }

    pub(crate) fn auto_tip_ui(&mut self, ui: &mut egui::Ui) {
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
                crate::widgets::checkbox_sm(ui, &mut tip.antialias, t("Antialias edges"));

                // Diameter: the brush's base size in px (`opts.size`, the same
                // field as Tool Settings' "Brush size" and the Predefined tab's
                // "Size" — not the Size *dynamics* curve in General). Auto
                // Spacing below reads it.
                diameter_slider(
                    ui,
                    &mut self.opts.size,
                    !self.tip_size_locked,
                    &t("Diameter"),
                );

                let mut ratio = tip.ratio;
                if crate::widgets::slider_f32(ui, &mut ratio, 0.01..=1.0, t("Ratio"), false, true) {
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
                    crate::widgets::checkbox_sm(ui, &mut self.fade_link, t("Link fade H/V"));
                    let mut fade_h = tip.fade_h * 100.0;
                    let mut fade_v = tip.fade_v * 100.0;
                    if self.fade_link {
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut fade_h,
                            0.0..=100.0,
                            t("Fade %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            tip.fade_h = fade_h / 100.0;
                            tip.fade_v = fade_h / 100.0;
                        }
                    } else {
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut fade_h,
                            0.0..=100.0,
                            t("Fade H %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            tip.fade_h = fade_h / 100.0;
                        }
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut fade_v,
                            0.0..=100.0,
                            t("Fade V %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            tip.fade_v = fade_v / 100.0;
                        }
                    }
                }

                let mut angle = tip.angle.to_degrees();
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut angle,
                    -180.0..=180.0,
                    t("Angle °"),
                    crate::widgets::Unit::Degrees,
                    0,
                    false,
                    true,
                ) {
                    tip.angle = angle.to_radians();
                }
                let mut spikes = tip.spikes as i32;
                if crate::widgets::slider_i32(ui, &mut spikes, 2..=20, t("Spikes"), true) {
                    tip.spikes = spikes.clamp(2, 20) as u32;
                }
                let mut randomness = tip.randomness * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut randomness,
                    0.0..=100.0,
                    t("Randomness %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    tip.randomness = randomness / 100.0;
                }
                let mut density = tip.density * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut density,
                    0.0..=100.0,
                    t("Density %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    tip.density = density / 100.0;
                }
                ui.horizontal(|ui| {
                    crate::widgets::checkbox_sm(ui, &mut tip.auto_spacing, t("Auto"));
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

    /// Current-tip summary row: thumbnail + name + "open picker" button. The
    /// picker (`AssetPicker`) shows the disk catalog grid with search/import.
    fn tip_summary_row(&mut self, ui: &mut egui::Ui) {
        let name = if self.predefined_name.is_empty() {
            t("Brush Tip")
        } else {
            self.predefined_name.clone()
        };
        let mut opener: Option<egui::Response> = None;
        ui.horizontal(|ui| {
            // 40×40 thumbnail of the current sampled bitmap. The preview + texture
            // are cached and only regenerated when the tip/settings change (see
            // `TipSummaryKey`), so this is not rebuilt every frame.
            let key = crate::brush_editor::TipSummaryKey::from_tip(&self.opts.sampled);
            if self.tip_summary_tex.as_ref().map(|(k, _)| k) != Some(&key) {
                let preview = crate::brush_editor::tip_preview::gray_tile_preview(
                    &self.opts.sampled.bitmap,
                    &self.opts.sampled,
                );
                let handle =
                    ui.ctx()
                        .load_texture("tip-summary", preview, egui::TextureOptions::LINEAR);
                self.tip_summary_tex = Some((key, handle));
            }
            if let Some((_, tex)) = &self.tip_summary_tex {
                ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(40.0, 40.0)));
            }
            ui.vertical(|ui| {
                // Paint the selected tip's name in the panel ink so it stays
                // legible in both the light and the dark theme (a bare default
                // label can resolve to near-white on a light surface).
                ui.label(
                    egui::RichText::new(name)
                        .strong()
                        .color(ui.visuals().strong_text_color()),
                );
                let resp = ui.button(t("Choose tip…"));
                opener = Some(resp);
            });
        });
        let Some(opener) = opener else { return };
        let open_clicked = opener
            .clone()
            .on_hover_text(t("Open the brush tip picker (disk catalog)"))
            .clicked();
        if open_clicked {
            self.tip_picker.open();
        }
        // The craft popover AssetPicker (search + grid + native import + rescan).
        let mut picker = std::mem::replace(
            &mut self.tip_picker,
            crate::brush_editor::asset_picker::AssetPicker::new(
                crate::brush_assets::CatalogKind::PredefinedTip,
            ),
        );
        let app = self.opts.sampled.effective_application();
        let action = picker.show(ui, &opener, &mut self.assets, app);
        self.tip_picker = picker;
        self.handle_picker_action(action);
    }

    /// Applies a picker result to the current (primary) tip: binds a picked
    /// asset, or queues the native-file import request for the app to run.
    pub(crate) fn handle_picker_action(
        &mut self,
        action: crate::brush_editor::asset_picker::PickerAction,
    ) {
        use crate::brush_editor::asset_picker::PickerAction;
        match action {
            PickerAction::None => {}
            PickerAction::Picked(p) => {
                self.apply_tip_asset(&p.id, &p.name, p.suggested_spacing);
            }
            PickerAction::Import(req) => {
                self.pending_import = Some(req);
            }
        }
    }

    /// Loads `id` from the catalog into the current (primary) tip. Uses the
    /// shared-Arc `SampledTip`; seeds Spacing from the header if provided.
    fn apply_tip_asset(&mut self, id: &crita_assets::AssetId, name: &str, spacing: Option<f32>) {
        if let Some(sampled) = self
            .assets
            .load_sampled(id, self.opts.sampled.effective_application())
        {
            self.opts.sampled = sampled;
            self.opts.brush_type = BrushType::Predefined;
            self.predefined_name = name.to_owned();
            self.selected_tip_id = Some(id.clone());
            if let Some(sp) = spacing {
                // Seed the manual spacing only when auto-spacing is off, so we
                // never silently override the auto drive.
                if !self.opts.tip.auto_spacing {
                    self.opts.spacing = sp;
                }
            }
        }
    }

    /// Predefined tab (Krita: `kis_predefined_brush_chooser`). Order matches
    /// Krita's panel top-to-bottom: the tip gallery/import first, then the
    /// current tip's name/details, then **Size → Rotation → Spacing → Brush
    /// mode (+ adjustments) → Reset Predefined Tip**.
    pub(crate) fn predefined_tip_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(t("Predefined brush tips"));
        // Current tip summary (name + thumbnail) with a button to open the
        // AssetPicker; procedural built-ins stay a one-click fallback below.
        self.tip_summary_row(ui);
        ui.add_space(4.0);
        // Disk-backed tips (from the brush-asset catalog; metadata only —
        // pixels load lazily on click). Falls back to built-in procedural tips
        // when no tips are found on disk.
        let disk_tips = self.assets.tips();
        if !disk_tips.is_empty() {
            let mut clicked: Option<crita_assets::AssetId> = None;
            // Krita-style compact grid: small square tip thumbnails on a white
            // card with a subtle border, the selected tip ringed. Five columns,
            // names/dimensions shown on hover (Krita's predefined brush grid).
            let side = 44.0_f32;
            egui::ScrollArea::vertical()
                .id_salt("predefined-gallery-scroll")
                .max_height(200.0)
                .show(ui, |ui| {
                    egui::Grid::new("predefined-disk-grid")
                        .num_columns(5)
                        .spacing([4.0, 4.0])
                        .show(ui, |ui| {
                            for (i, entry) in disk_tips.iter().enumerate() {
                                let selected = self.selected_tip_id.as_ref() == Some(&entry.id);
                                let tex = self.gallery_thumb(ui.ctx(), &entry.id, 48);
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(side, side),
                                    egui::Sense::click(),
                                );
                                if ui.is_rect_visible(rect) {
                                    let painter = ui.painter();
                                    // White tile (tips are transparent over white).
                                    painter.rect_filled(
                                        rect,
                                        egui::CornerRadius::same(3),
                                        egui::Color32::WHITE,
                                    );
                                    if let Some(tex) = &tex {
                                        let pad = 3.0;
                                        painter.image(
                                            tex.id(),
                                            rect.shrink(pad),
                                            egui::Rect::from_min_max(
                                                egui::pos2(0.0, 0.0),
                                                egui::pos2(1.0, 1.0),
                                            ),
                                            egui::Color32::WHITE,
                                        );
                                    }
                                    // Subtle border; accent ring when selected.
                                    let (stroke, width) = if selected {
                                        (ui.visuals().selection.bg_fill, 2.0)
                                    } else {
                                        (ui.visuals().widgets.noninteractive.bg_stroke.color, 1.0)
                                    };
                                    painter.rect_stroke(
                                        rect,
                                        egui::CornerRadius::same(3),
                                        egui::Stroke::new(width, stroke),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                let dims = format!("{} × {}", entry.width, entry.height);
                                let resp = resp.on_hover_text(format!("{} — {}", entry.name, dims));
                                if resp.clicked() {
                                    clicked = Some(entry.id.clone());
                                }
                                if (i + 1) % 5 == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                });
            if let Some(id) = clicked {
                if let Some(entry) = disk_tips.iter().find(|e| e.id == id) {
                    let (name, spacing) = (entry.name.clone(), entry.suggested_spacing);
                    self.apply_tip_asset(&entry.id, &name, spacing);
                }
            }
        }
        // Procedural built-ins, always available as the fallback.
        ui.add_space(2.0);
        ui.label(t("Procedural"));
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
                        // A procedural tip is not a catalog asset.
                        self.selected_tip_id = None;
                    }
                    if (i + 1) % 5 == 0 {
                        ui.end_row();
                    }
                }
            });
        // Import goes through the native OS file picker (craft::dialogs): no
        // manual path field. The app runs the request and applies the answer.
        ui.horizontal(|ui| {
            if ui
                .button(t("Import…"))
                .on_hover_text(t("Open the file picker (.gbr/.gih/.png)"))
                .clicked()
            {
                self.pending_import = Some(crate::brush_editor::asset_picker::ImportRequest {
                    kind: crate::brush_assets::CatalogKind::PredefinedTip,
                });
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
        // "Brush size" — `opts.size` — not a second copy). Disabled when the
        // Masked Brush locks the secondary tip to the master size.
        diameter_slider(ui, &mut self.opts.size, !self.tip_size_locked, &t("Size"));
        // Rotation.
        let mut angle = self.opts.tip.angle.to_degrees();
        if crate::widgets::slider_f32_unit(
            ui,
            &mut angle,
            -180.0..=180.0,
            t("Rotation °"),
            crate::widgets::Unit::Degrees,
            0,
            false,
            true,
        ) {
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
                if crate::widgets::checkbox_sm(ui, &mut auto_mid, t("Auto")) {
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
                // The slider field is its own vertical block (label + number +
                // track), so the checkbox gets its own line start and is never
                // squeezed.
                let changed =
                    crate::widgets::slider_i32(ui, &mut mid, 0..=255, t("Neutral point"), true);
                if changed && !auto_mid {
                    // While Auto is off, a drag sets the manual midpoint.
                    self.opts.sampled.midpoint = mid.clamp(0, 255) as u8;
                }
            });
            let mut bright = self.opts.sampled.brightness * 100.0;
            if crate::widgets::slider_f32_unit(
                ui,
                &mut bright,
                -100.0..=100.0,
                t("Brightness %"),
                crate::widgets::Unit::Percent,
                0,
                false,
                true,
            ) {
                self.opts.sampled.brightness = (bright / 100.0).clamp(-1.0, 1.0);
            }
            let mut contrast = self.opts.sampled.contrast * 100.0;
            if crate::widgets::slider_f32_unit(
                ui,
                &mut contrast,
                -100.0..=100.0,
                t("Contrast %"),
                crate::widgets::Unit::Percent,
                0,
                false,
                true,
            ) {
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
            self.selected_tip_id = None;
        }
    }

    /// Text tab (Krita: `kis_text_brush_chooser`): text, font size, spacing,
    /// pipe mode. Rasterised with `fontdue` to a grayscale mask stored in
    /// `opts.sampled` (Krita rasterises its text tips the same way).
    pub(crate) fn text_tip_ui(&mut self, ui: &mut egui::Ui) {
        let mut text_changed = false;
        ui.horizontal(|ui| {
            ui.label(t("Text"));
            text_changed = ui.text_edit_singleline(&mut self.text.text).changed();
        });
        if text_changed {
            self.rebuild_text_tip();
        }
        let mut size = self.text.font_size;
        if crate::widgets::slider_f32_unit(
            ui,
            &mut size,
            8.0..=512.0,
            t("Font size"),
            crate::widgets::Unit::Px,
            0,
            false,
            true,
        ) {
            self.text.font_size = size;
            self.rebuild_text_tip();
        }
        let mut pipe = self.text.pipe_mode;
        if crate::widgets::checkbox_sm(ui, &mut pipe, t("Pipe mode")) {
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
    pub(crate) fn rotation_and_spacing(&mut self, ui: &mut egui::Ui) {
        let mut angle = self.opts.tip.angle.to_degrees();
        if crate::widgets::slider_f32_unit(
            ui,
            &mut angle,
            -180.0..=180.0,
            t("Rotation °"),
            crate::widgets::Unit::Degrees,
            0,
            false,
            true,
        ) {
            self.opts.tip.angle = angle.to_radians();
        }
        self.spacing_row(ui);
    }

    /// The Auto + Spacing row (shared by the Predefined and Text tabs).
    pub(crate) fn spacing_row(&mut self, ui: &mut egui::Ui) {
        let tip = &mut self.opts.tip;
        ui.horizontal(|ui| {
            crate::widgets::checkbox_sm(ui, &mut tip.auto_spacing, t("Auto"));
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
    pub(crate) fn rebuild_text_tip(&mut self) {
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
}
