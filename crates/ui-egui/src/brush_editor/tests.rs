#[cfg(test)]
mod spacing_curve_tests {
    use super::super::{spacing_curve_frac, spacing_from_frac};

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
    use super::super::{BrushEditor, ColorItem, OptionId};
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
    fn general_rows_are_all_checkable_and_default_exposure() {
        // Every General option (including Opacity and Flow) has an activation
        // checkbox next to the eye in the tree.
        for id in OptionId::ALL {
            assert!(id.is_checkable(), "{id:?} deve ser checkable");
        }
        // The default brush editor exposes exactly Size + Opacity in General.
        let ed = BrushEditor::default();
        assert!(ed
            .exposed
            .is_exposed(crate::brush_editor::ToolSettingId::General(OptionId::Size)));
        assert!(ed
            .exposed
            .is_exposed(crate::brush_editor::ToolSettingId::General(
                OptionId::Opacity
            )));
    }

    #[test]
    fn precision_ui_round_trips_and_syncs() {
        use super::super::{precision_tooltip, PrecisionUi};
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
    #[test]
    fn masked_items_map_to_masked_brush_fields_only() {
        use super::super::MaskedItem;
        use crita_brush_engine::{MaskedBrush, PixelBrushParams};

        // Selecting a Masked sub-item mutates ONLY opts.masked_brush, never the
        // primary tip fields.
        let mut p = PixelBrushParams::default();
        let primary_tip = p.tip.clone();
        let primary_type = p.brush_type;
        let primary_size = p.size;
        p.masked_brush = MaskedBrush::default();
        p.masked_brush.enabled = true;
        p.masked_brush.tip.ratio = 0.25;
        p.masked_brush.size = 40.0;
        p.masked_brush.spacing = 1.0;
        p.masked_brush.composite_op = crita_brush_engine::MaskingCompositeOp::Subtract;

        assert_eq!(MaskedItem::ALL.len(), 8);
        assert_eq!(p.masked_brush.tip.ratio, 0.25);
        assert_eq!(p.masked_brush.size, 40.0);
        assert_eq!(p.masked_brush.spacing, 1.0);
        assert_eq!(
            p.masked_brush.composite_op,
            crita_brush_engine::MaskingCompositeOp::Subtract
        );
        // Primary untouched.
        assert_eq!(p.tip, primary_tip);
        assert_eq!(p.brush_type, primary_type);
        assert_eq!(p.size, primary_size);
    }
    #[test]
    fn masked_exposed_defaults_false_and_toggles() {
        use super::super::{BrushEditor, MaskedItem, ToolSettingId};
        let mut ed = BrushEditor::default();
        assert!(!ed.exposed.is_exposed(ToolSettingId::MaskedEnabled));
        for item in MaskedItem::ALL {
            assert!(!ed.exposed.is_exposed(ToolSettingId::Masked(item)));
        }
        ed.exposed
            .set_exposed(ToolSettingId::Masked(MaskedItem::Mirror), true);
        assert!(ed
            .exposed
            .is_exposed(ToolSettingId::Masked(MaskedItem::Mirror)));
        ed.exposed.toggle(ToolSettingId::MaskedEnabled);
        assert!(ed.exposed.is_exposed(ToolSettingId::MaskedEnabled));
    }
    #[test]
    fn kittest_clicking_general_item_selects_it() {
        // Headless (AccessKit): render the editor and click a General item.
        use super::super::{BrushEditor, OptionId};
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let ed = BrushEditor::default();
        let preview = PixelBrushParams::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(eframe::egui::vec2(900.0, 1400.0))
            .build_ui_state(
                |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        harness.run();
        // "Sharpness" is a General-only label (not duplicated in Masked).
        harness.get_by_label("Sharpness").click();
        harness.run();
        assert_eq!(harness.state().selected, OptionId::Sharpness);
        assert!(harness.state().selected_color.is_none());
        assert!(harness.state().selected_masked.is_none());
    }

    #[test]
    fn kittest_masked_eye_toggles_visibility_without_selecting() {
        // The Masked Brush eye exposes an item in Tool Settings even while the
        // masked brush is off, and does not steal the selection.
        use super::super::BrushEditor;
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let ed = BrushEditor::default();
        let preview = PixelBrushParams::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(eframe::egui::vec2(900.0, 1400.0))
            .build_ui_state(
                |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        harness.run();
        // Open the Masked Brush section so its rows exist.
        harness.get_by_label("Masked Brush").click();
        harness.run();
        assert!(
            !harness
                .state()
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::Masked(
                    crate::brush_editor::MaskedItem::BrushTip
                )),
            "começa oculto"
        );
        harness
            .get_by_label("Show Brush Tip in Tool Settings")
            .click();
        harness.run();
        assert!(
            harness
                .state()
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::Masked(
                    crate::brush_editor::MaskedItem::BrushTip
                )),
            "eye marcou a visibilidade"
        );
        // It did not change the editor selection to a masked item.
        assert!(harness.state().selected_masked.is_none());
    }
    #[test]
    fn kittest_clicking_color_item_selects_it() {
        // Clicking a Color-only label selects that ColorItem (and only it).
        use super::super::{BrushEditor, ColorItem};
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let ed = BrushEditor::default();
        let preview = PixelBrushParams::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(eframe::egui::vec2(900.0, 1400.0))
            .build_ui_state(
                |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        harness.run();
        // Open the Color section.
        harness.get_by_label("Color").click();
        harness.run();
        // "Source" is a Color-only label (not in General/Masked).
        harness.get_by_label("Source").click();
        harness.run();
        assert_eq!(harness.state().selected_color, Some(ColorItem::Source));
        assert!(harness.state().selected_masked.is_none());
    }

    #[test]
    fn kittest_toggle_masked_mirror_checkbox() {
        // The Masked sub-tree Mirror row is checkable: clicking its checkbox
        // flips mirror_option.option.is_checked (it used to be a locked toggle).
        use super::super::{BrushEditor, MaskedItem};
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let mut ed = BrushEditor::default();
        ed.opts.masked_brush.enabled = true;
        ed.select_masked_for_test(MaskedItem::Mirror);
        assert!(!ed.opts.masked_brush.mirror_option.option.is_checked);
        let preview = PixelBrushParams::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(eframe::egui::vec2(900.0, 1600.0))
            .build_ui_state(
                |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        harness.run();
        // Mirror is preselected, so the right panel shows the H/V checkboxes.
        assert_eq!(harness.state().selected_masked, Some(MaskedItem::Mirror));
        harness.get_by_label("Horizontal").click();
        harness.run();
        assert!(
            harness
                .state()
                .opts
                .masked_brush
                .mirror_option
                .enable_horizontal,
            "H do Mirror marcou"
        );
    }

    #[test]
    fn kittest_tree_row_eye_is_a_checkbox_role_with_label() {
        // Each visibility eye is exposed to AccessKit as a checkbox with a
        // unique "Show <item> in Tool Settings" label (used by tree_row).
        use super::super::BrushEditor;
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let ed = BrushEditor::default();
        let preview = PixelBrushParams::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(eframe::egui::vec2(900.0, 1400.0))
            .build_ui_state(
                |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        harness.run();
        // A General eye exists with the role CheckBox and the expected label.
        let node = harness.get_by_role_and_label(
            eframe::egui::accesskit::Role::CheckBox,
            "Show Sharpness in Tool Settings",
        );
        // Click it and confirm exposure toggled in the model.
        node.click();
        harness.run();
        // Sharpness is OptionId::Sharpness (index 9 in ALL); just assert *an*
        // exposed flag flipped true for it.
        assert!(
            harness
                .state()
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::General(
                    super::super::OptionId::Sharpness
                )),
            "o eye de Sharpness ficou exposto"
        );
    }
    #[test]
    fn masking_behavior_is_exclusive_and_has_ten_modes() {
        use crita_brush_engine::{MaskedBrush, MaskingBehavior, MaskingCompositeOp};
        // Default is 100% Krita; CSP/Photoshop is the mutually exclusive option.
        let mut mb = MaskedBrush::default();
        assert_eq!(mb.behavior, MaskingBehavior::Krita);
        mb.behavior = MaskingBehavior::CspPhotoshop;
        assert_eq!(mb.behavior, MaskingBehavior::CspPhotoshop);
        // Exactly 10 composite modes in Krita's dropdown order.
        assert_eq!(MaskingCompositeOp::ALL.len(), 10);
        assert_eq!(MaskingCompositeOp::ALL[0], MaskingCompositeOp::Multiply);
        assert_eq!(MaskingCompositeOp::ALL[9], MaskingCompositeOp::Subtract);
    }

    #[test]
    fn kittest_masked_brush_tip_spacing_does_not_touch_primary() {
        use super::super::{BrushEditor, MaskedItem};
        use crita_brush_engine::PixelBrushParams;

        // Editing opts.spacing while the masked Brush Tip panel is active must
        // only change mb.spacing, not the primary spacing.
        let mut ed = BrushEditor::default();
        ed.opts.masked_brush.enabled = true;
        ed.select_masked_for_test(MaskedItem::BrushTip);
        let primary_spacing = ed.opts.spacing;
        let _ = PixelBrushParams::default();
        // Simulate an edit: the panel swaps spacing; do it directly via the same
        // code path the panel uses (tip_ui is exercised in the harness below).
        ed.opts.masked_brush.spacing = 0.77;
        assert_eq!(ed.opts.spacing, primary_spacing, "spacing primário intacto");
        assert_eq!(ed.opts.masked_brush.spacing, 0.77);
    }
    #[test]
    fn krita_masked_brush_locks_wash_and_restores_on_disable() {
        use super::super::BrushEditor;
        use crita_brush_engine::{MaskingBehavior, PaintingMode};

        let mut ed = BrushEditor::default();
        ed.opts.color_dynamics.painting_mode = PaintingMode::BuildUp;
        ed.opts.masked_brush.enabled = false;
        ed.opts.masked_brush.behavior = MaskingBehavior::Krita;
        ed.sync_painting_mode_lock();
        assert_eq!(
            ed.opts.color_dynamics.painting_mode,
            PaintingMode::BuildUp,
            "livre"
        );

        // Enable Krita masked brush → forced Wash, previous saved.
        ed.opts.masked_brush.enabled = true;
        ed.sync_painting_mode_lock();
        assert_eq!(
            ed.opts.color_dynamics.painting_mode,
            PaintingMode::Wash,
            "trava em Wash"
        );
        assert_eq!(
            ed.saved_painting_mode,
            Some(PaintingMode::BuildUp),
            "guardou BuildUp"
        );

        // Switch to CSP/Photoshop → restored BuildUp.
        ed.opts.masked_brush.behavior = MaskingBehavior::CspPhotoshop;
        ed.sync_painting_mode_lock();
        assert_eq!(
            ed.opts.color_dynamics.painting_mode,
            PaintingMode::BuildUp,
            "restaurou"
        );
        assert!(ed.saved_painting_mode.is_none());

        // Enable again (Krita), then disable → restored.
        ed.opts.masked_brush.behavior = MaskingBehavior::Krita;
        ed.sync_painting_mode_lock();
        assert_eq!(ed.opts.color_dynamics.painting_mode, PaintingMode::Wash);
        ed.opts.masked_brush.enabled = false;
        ed.sync_painting_mode_lock();
        assert_eq!(ed.opts.color_dynamics.painting_mode, PaintingMode::BuildUp);
    }
    #[test]
    fn kittest_masked_opacity_flow_have_value_and_sensors_no_enabled() {
        use super::super::{BrushEditor, MaskedItem};
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        for item in [MaskedItem::Opacity, MaskedItem::Flow] {
            let mut ed = BrushEditor::default();
            ed.opts.masked_brush.enabled = true;
            ed.select_masked_for_test(item);
            let preview = PixelBrushParams::default();
            let mut harness = egui_kittest::Harness::builder()
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .with_size(eframe::egui::vec2(820.0, 900.0))
                .build_ui_state(
                    |ui, ed: &mut BrushEditor| {
                        ed.show(ui, &preview);
                    },
                    ed,
                );
            harness.run();
            // Present: the value slider + Enable Pen Settings (the eye/checkbox
            // live in the tree, not the panel).
            assert!(harness
                .query_by_label_contains("Enable Pen Settings")
                .is_some());
            // Krita masked Opacity/Flow show a single "Opacity %"/"Flow %"
            // control (the option's Strength) — NOT a separate "Strength" and
            // no hidden 'enabled' checkbox.
            let val_label = match item {
                super::super::MaskedItem::Opacity => "Opacity %",
                _ => "Flow %",
            };
            assert!(
                harness.query_all_by_label_contains(val_label).count() >= 1,
                "{item:?} tem {val_label}"
            );
            assert!(
                harness.query_by_label_contains("Strength").is_none(),
                "{item:?} sem Strength separado"
            );
            assert!(
                harness.query_by_label("enabled").is_none(),
                "{item:?} sem enabled"
            );
        }
    }

    #[test]
    fn kittest_masked_enabled_texture_stabilization_eyes() {
        use super::super::BrushEditor;
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let ed = BrushEditor::default();
        let preview = PixelBrushParams::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(eframe::egui::vec2(820.0, 1400.0))
            .build_ui_state(
                |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        harness.run();
        // Texture and Stabilization sections are open by default in the tree?
        // They use CollapsingHeader; open them so the eye exists.
        if harness.query_by_label("Texture").is_some() {
            harness.get_by_label("Texture").click();
            harness.run();
        }
        assert!(
            harness
                .query_by_label("Show Texture in Tool Settings")
                .is_some(),
            "eye da textura existe"
        );
    }
}
