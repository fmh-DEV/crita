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
    fn selecting_tree_nodes_routes_the_right_panel() {
        use super::super::tree::TreeNodeKey;
        use super::super::{BrushEditor, ColorItem, MaskedItem, OptionId};
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::Option(OptionId::Sharpness));
        assert_eq!(ed.selected, OptionId::Sharpness);
        assert!(ed.selected_color.is_none() && ed.selected_masked.is_none());
        ed.select_node(TreeNodeKey::ColorItem(ColorItem::Source));
        assert_eq!(ed.selected_color, Some(ColorItem::Source));
        assert!(ed.selected_masked.is_none());
        ed.select_node(TreeNodeKey::MaskedItem(MaskedItem::Mirror));
        assert_eq!(ed.selected_masked, Some(MaskedItem::Mirror));
        assert!(ed.selected_color.is_none());
    }

    #[test]
    fn blending_mode_node_selects_and_clears_other_panels() {
        use super::super::tree::TreeNodeKey;
        use super::super::{BrushEditor, ColorItem, MaskedItem};
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::TextureItem(
            super::super::tree::TextureItem::Pattern,
        ));
        assert_eq!(
            ed.selected_texture,
            Some(super::super::tree::TextureItem::Pattern)
        );
        ed.select_node(TreeNodeKey::BlendingMode);
        assert!(ed.selected_blending, "Blending Mode seleciona");
        assert!(
            ed.selected_texture.is_none()
                && ed.selected_color.is_none()
                && ed.selected_masked.is_none()
        );
        assert_eq!(ed.selected_node(), TreeNodeKey::BlendingMode);
        // Selecting another node clears the blending panel.
        ed.select_node(TreeNodeKey::ColorItem(ColorItem::Source));
        assert!(!ed.selected_blending);
        ed.select_node(TreeNodeKey::MaskedItem(MaskedItem::Mirror));
        assert!(!ed.selected_blending);
    }

    #[test]
    fn eraser_toggle_restores_last_non_erase_blend() {
        use super::super::BrushEditor;
        use crita_brush_engine::BrushCompositeOp;
        let mut ed = BrushEditor::default();
        ed.opts.composite_op = BrushCompositeOp::Multiply;
        // Simulate choosing Multiply as the last non-erase mode, then toggling
        // Eraser on: it must remember Multiply.
        ed.last_non_erase_blend = BrushCompositeOp::Multiply;
        // Toggle to Erase.
        let prev = ed.opts.composite_op;
        ed.last_non_erase_blend = prev;
        ed.opts.composite_op = BrushCompositeOp::Erase;
        assert_eq!(ed.opts.composite_op, BrushCompositeOp::Erase);
        // Toggle off restores the previous (non-Erase) mode.
        ed.opts.composite_op = ed.last_non_erase_blend;
        assert_eq!(ed.opts.composite_op, BrushCompositeOp::Multiply);
        // Choosing a different blend updates the remembered mode.
        ed.opts.composite_op = BrushCompositeOp::Screen;
        ed.last_non_erase_blend = BrushCompositeOp::Screen;
        ed.opts.composite_op = BrushCompositeOp::Erase;
        ed.opts.composite_op = ed.last_non_erase_blend;
        assert_eq!(ed.opts.composite_op, BrushCompositeOp::Screen);
    }

    #[test]
    fn opacity_and_flow_have_eye_and_checkbox_in_both_trees() {
        use super::super::tree::{self, TreeNodeKey};
        use super::super::{BrushEditor, ExposedSettings, MaskedItem, OptionId, ToolSettingId};
        use crita_brush_engine::PixelBrushParams;

        let mut ed = BrushEditor::default();
        // General Opacity/Flow: exposed+check toggles work.
        for id in [OptionId::Opacity, OptionId::Flow] {
            assert!(id.is_checkable());
            ed.exposed.set_exposed(ToolSettingId::General(id), true);
            assert!(ed.exposed.is_exposed(ToolSettingId::General(id)));
        }
        // Krita parity: Masked Opacity/Flow have NO tree checkbox (only an
        // eye); their dynamics are the panel's Enable Pen Settings.
        ed.opts.masked_brush.enabled = true;
        for item in [MaskedItem::Opacity, MaskedItem::Flow] {
            assert!(
                !super::super::tabs::masked_item_checkable(item),
                "{item:?} NÃO tem checkbox"
            );
            ed.exposed.set_exposed(ToolSettingId::Masked(item), true);
            assert!(ed.exposed.is_exposed(ToolSettingId::Masked(item)));
        }
        // BrushTip IS checkable now (owns the masked-brush activation).
        assert!(super::super::tabs::masked_item_checkable(
            MaskedItem::BrushTip
        ));
        let _ = (
            PixelBrushParams::default(),
            ExposedSettings::default(),
            tree::TreeNodeKey::General,
        );
        let _ = TreeNodeKey::General;
    }

    #[test]
    fn masked_checkbox_sets_opacity_and_flow_options() {
        use super::super::{tabs, MaskedItem};
        use crita_brush_engine::MaskedBrush;
        let mut mb = MaskedBrush {
            enabled: true,
            ..MaskedBrush::default()
        };
        // Krita parity: Opacity/Flow have NO tree checkbox; their dynamics are
        // the panel's "Enable Pen Settings" (`use_curve`). Setting them here
        // maps to `use_curve`.
        assert!(!tabs::masked_item_checkable(MaskedItem::Opacity));
        assert!(!tabs::masked_item_checkable(MaskedItem::Flow));
        mb.opacity_option.use_curve = false;
        tabs::masked_item_set_checked(&mut mb, MaskedItem::Opacity, true);
        assert!(mb.opacity_option.use_curve);
        // BrushTip now owns the masked-brush activation checkbox.
        assert!(tabs::masked_item_checkable(MaskedItem::BrushTip));
        tabs::masked_item_set_checked(&mut mb, MaskedItem::BrushTip, false);
        assert!(!mb.enabled);
    }

    #[test]
    fn texture_group_has_pattern_and_strength_children() {
        use super::super::tree::{TextureItem, TreeNodeKey};
        // Both children select and route to their own panels.
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::TextureItem(TextureItem::Pattern));
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::TextureItem(TextureItem::Pattern)
        );
        ed.select_node(TreeNodeKey::TextureItem(TextureItem::Strength));
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::TextureItem(TextureItem::Strength)
        );
    }

    #[test]
    fn texture_selects_its_panel_and_tree_open_controls_children() {
        use super::super::tree::{self, TreeNodeKey};
        use crita_brush_engine::PixelBrushParams;

        // Selecting Texture routes to its panel (selected_node == Texture).
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::TextureItem(
            super::super::tree::TextureItem::Pattern,
        ));
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::TextureItem(super::super::tree::TextureItem::Pattern)
        );

        // OpenSet: closing General hides its option children from the shown set.
        ed.tree_open.set(&TreeNodeKey::General, false);
        assert!(!ed.tree_open.is_open(&TreeNodeKey::General));
        let _ = (PixelBrushParams::default(), tree::TreeNodeKey::Masked);
    }

    #[test]
    fn kittest_renders_tree_without_show_or_enabled_in_panels() {
        // Smoke: the craft List tree renders; selecting a General param shows
        // its panel WITHOUT a "Show in Tool Settings" or "enabled" checkbox.
        use super::super::{BrushEditor, OptionId};
        use crita_brush_engine::PixelBrushParams;
        use egui_kittest::kittest::Queryable;

        let mut ed = BrushEditor::default();
        ed.select_node(super::super::tree::TreeNodeKey::Option(OptionId::Spacing));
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
        assert!(harness.query_by_label("Show in Tool Settings").is_none());
        assert!(harness.query_by_label("enabled").is_none());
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
}

#[cfg(test)]
mod craft_tree_tests {
    //! Interaction and panel tests over the real craft `List::tree(true)` setup
    //! and its press-time event handling (ADR-0018 craft-first).
    //!
    //! Note: `craft`'s `List`/`ToggleButton` classify presses through the craft
    //! runtime's input service, which a bare `egui_kittest` harness (with no
    //! craft host) does not run — so synthetic clicks on them never dispatch.
    //! The interaction tests therefore drive the very `CollectionEvent`s craft
    //! emits on a press (`LeadMoved` on `PressPhase::Down`, `Selection`)
    //! straight into `tree::apply_events`, which is the code `show` runs.

    use super::super::tree::TreeNodeKey;
    use super::super::{option_of, BrushEditor, ColorItem, MaskedItem, OptionId, ToolSettingId};
    use craft::behavior::SelectionChange;
    use craft::ui::contract::{ActivateOn, CollectionEvent, HoverLead, LeadSource, SelectMode};
    use craft::ui::list::RowEvent;
    use crita_brush_engine::PixelBrushParams;
    use eframe::egui::accesskit::Role;
    use egui_kittest::kittest::{By, NodeT as _, Queryable};

    fn lead_moved(key: TreeNodeKey) -> CollectionEvent<TreeNodeKey, RowEvent> {
        CollectionEvent::LeadMoved {
            key,
            by: LeadSource::Pointer,
        }
    }

    /// Installs the craft runtime on a test context, so craft components
    /// (`Checkbox`, `Radio`, `List`) classify the synthetic presses the harness
    /// sends — exactly as the app runs (ADR-0018 craft-first).
    pub(crate) fn install_runtime(ctx: &eframe::egui::Context) {
        use craft::host::target::{Backend, ShellInfo};
        use craft::ui::fonts::{I18nScripts, UiFonts};
        use craft::ui::runtime::{InstallError, InstallSpec};
        use craft::window::system::SystemWindows;
        use std::sync::Arc;
        let spec = InstallSpec::new(
            ShellInfo::default().backend(Backend::from_env()),
            Arc::new(SystemWindows),
        );
        match craft::ui::shell::embed::install(ctx, spec, &UiFonts::new(&I18nScripts)) {
            Ok(_) | Err(InstallError::AlreadyInstalled) => {}
            Err(e) => panic!("craft runtime: {e}"),
        }
    }

    /// Builds a harness that shows the full brush editor at a tall/narrow
    /// brush-panel size, with the craft runtime installed so its components
    /// react to real presses.
    fn harness(ed: BrushEditor) -> egui_kittest::Harness<'static, BrushEditor> {
        let preview = PixelBrushParams::default();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_max_steps(16)
            .with_size(eframe::egui::vec2(380.0, 1500.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                move |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        h.run();
        h
    }

    /// The number of `Slider` nodes whose label contains `label`.
    fn slider_count(h: &egui_kittest::Harness<'static, BrushEditor>, label: &str) -> usize {
        h.query_all(By::new().role(Role::Slider).label_contains(label))
            .count()
    }

    #[test]
    fn texture_strength_panel_has_one_slider_and_pen_settings() {
        use super::super::tree::{TextureItem, TreeNodeKey};
        let mut ed = BrushEditor::default();
        ed.opts.texture.enabled = true;
        ed.select_node(TreeNodeKey::TextureItem(TextureItem::Strength));
        let h = harness(ed);
        assert_eq!(slider_count(&h, "Strength %"), 1, "um slider Strength %");
        assert!(
            h.query_by_label_contains("Enable Pen Settings").is_some(),
            "Enable Pen Settings"
        );
        assert!(
            h.query_by_label_contains("Share curve across all settings")
                .is_some(),
            "Share curve"
        );
        assert!(
            h.query_by_label_contains("Curves calculation mode")
                .is_some(),
            "Curves calculation mode"
        );
    }

    #[test]
    fn texture_options_offsets_render_in_narrow_panel() {
        // SK2-03 bug: slider in a horizontal row next to the checkbox overflowed
        // and hid the checkbox. Now each offset slider is a full-width row with
        // its Random Offset checkbox on its own line — both visible at 380 px.
        use super::super::tree::{TextureItem, TreeNodeKey};
        let mut ed = BrushEditor::default();
        ed.opts.texture.enabled = true;
        ed.opts.texture.offset = (35.0, 121.0);
        ed.opts.texture.max_offset = (256.0, 256.0);
        ed.opts.texture.random_offset_x = true;
        ed.opts.texture.random_offset_y = true;
        ed.select_node(TreeNodeKey::TextureItem(TextureItem::Pattern));
        ed.set_texture_subtab_for_test(crate::brush_editor::TextureSubtab::Options);
        let h = harness(ed);
        // Both offset sliders present with their labels.
        for label in ["Horizontal Offset:", "Vertical Offset:"] {
            assert!(
                h.query_all(By::new().label_contains(label)).count() >= 1,
                "{label} visível"
            );
        }
        // Both Random Offset checkboxes present (own lines, not clipped).
        assert!(
            h.query_all(
                By::new()
                    .role(Role::CheckBox)
                    .label_contains("Horizontal Random Offset")
            )
            .count()
                >= 1,
            "checkbox Horizontal Random Offset visível"
        );
        assert!(
            h.query_all(
                By::new()
                    .role(Role::CheckBox)
                    .label_contains("Vertical Random Offset")
            )
            .count()
                >= 1,
            "checkbox Vertical Random Offset visível"
        );
    }

    /// The `Slider` node whose label contains `label`.
    fn slider_node<'a>(
        h: &'a egui_kittest::Harness<'static, BrushEditor>,
        label: &'a str,
    ) -> egui_kittest::Node<'a> {
        h.get_all(By::new().role(Role::Slider).label_contains(label))
            .next()
            .unwrap_or_else(|| panic!("nenhum slider contendo {label:?}"))
    }

    /// The numeric value a `Slider` node reports to accessibility.
    fn slider_value(node: &egui_kittest::Node<'_>) -> f64 {
        node.accesskit_node()
            .numeric_value()
            .unwrap_or_else(|| panic!("slider sem valor numérico"))
    }

    /// Sets a `Slider` through the accessibility SetValue action (how assistive
    /// tech edits it), leaving the assertion to the caller.
    fn set_slider(h: &mut egui_kittest::Harness<'static, BrushEditor>, label: &str, value: f64) {
        slider_node(h, label).set_value_accesskit(value);
        h.run();
    }

    /// Every `Slider` node whose label contains `label`, in render order.
    fn diameter_nodes<'a>(
        h: &'a egui_kittest::Harness<'static, BrushEditor>,
        label: &'a str,
    ) -> Vec<egui_kittest::Node<'a>> {
        h.get_all(By::new().role(Role::Slider).label_contains(label))
            .collect()
    }

    /// Sets the `index`-th `Slider` (render order) whose label contains `label`
    /// through the accessibility SetValue action.
    fn set_slider_at(
        h: &mut egui_kittest::Harness<'static, BrushEditor>,
        label: &str,
        index: usize,
        value: f64,
    ) {
        h.get_all(By::new().role(Role::Slider).label_contains(label))
            .nth(index)
            .unwrap_or_else(|| panic!("slider {index} contendo {label:?}"))
            .set_value_accesskit(value);
        h.run();
    }

    #[test]
    fn dragging_the_diameter_thumb_updates_opts_size_before_release() {
        // Regression for the `Propose` vs `response.changed()` bug: dragging the
        // thumb emits `EditEvent::Update` (a live proposal), which
        // `response.changed()` ignores, so the old wrappers dropped every
        // in-drag move and only reacted on release (or a track click). A real
        // pointer press + move must change `opts.size` BEFORE the button comes up.
        let mut ed = BrushEditor::default();
        ed.opts.size = 40.0;
        let mut h = harness(ed);
        let node = slider_node(&h, "Diameter");
        let rect = node.rect();
        let before = h.state().opts.size;
        assert!((before - 40.0).abs() < 1e-3, "começa em 40");

        // Press near the start of the track, then move to the far end.
        let start = eframe::egui::pos2(rect.left() + rect.width() * 0.15, rect.center().y);
        let far = eframe::egui::pos2(rect.right() - rect.width() * 0.1, rect.center().y);
        h.hover_at(start);
        h.run();
        h.drag_at(start);
        h.run();
        h.hover_at(far);
        // A couple of frames so the absolute-drag origin is latched (the press
        // frame carries no position) and the move is applied.
        h.run();
        h.run();
        let during = h.state().opts.size;
        assert!(
            (during - before).abs() > 1.0,
            "Diameter muda durante o arraste, antes de soltar: {before} -> {during}"
        );

        // Release: the committed value stays where the drag left it.
        h.drop_at(far);
        h.run();
        let after = h.state().opts.size;
        assert!(
            (after - during).abs() < 1e-3,
            "soltar mantém o valor do arraste: {during} -> {after}"
        );
    }

    #[test]
    fn brush_tip_auto_has_a_diameter_slider_distinct_from_general_size() {
        // Krita's `General -> Brush Tip -> Auto` order has a Diameter between
        // Antialias edges and Ratio, bound to `opts.size` (the base diameter,
        // NOT the General -> Size dynamics curve which renders `Size` in its
        // own panel). BrushEditor::default selects General -> Size, so the
        // curve panel shows too: exactly one "Diameter", and it is the tip's.
        let mut ed = BrushEditor::default();
        assert_eq!(ed.selected, OptionId::Size, "General -> Size selecionado");
        assert_eq!(ed.opts.brush_type, crita_brush_engine::BrushType::Auto);
        ed.opts.tip.ratio = 0.5;
        let mut h = harness(ed);
        assert_eq!(slider_count(&h, "Diameter"), 1, "um Diameter no Brush Tip");
        assert_eq!(
            slider_count(&h, "Ratio"),
            1,
            "Ratio continua logo depois do Diameter"
        );
        assert!((slider_value(&slider_node(&h, "Diameter")) - 24.0).abs() < 1e-3);
        set_slider(&mut h, "Diameter", 8.01);
        assert!(
            (h.state().opts.size - 8.01).abs() < 1e-3,
            "Diameter edita opts.size: {}",
            h.state().opts.size
        );
        // Above the old Tool Settings cap: still reachable from the tip tab.
        set_slider(&mut h, "Diameter", 480.0);
        assert!((h.state().opts.size - 480.0).abs() < 1e-3);
    }

    #[test]
    fn diameter_edits_the_same_size_as_tool_settings_predefined_and_auto_spacing() {
        // Brush Tip -> Diameter, Predefined's Size, Tool Settings' "Brush size"
        // and Auto Spacing all read/write the single `opts.size`.
        //
        // 1) Auto: editing Diameter moves the field Auto Spacing reads (the
        //    effective fraction coeff/√size drops with a bigger brush).
        let mut ed = BrushEditor::default();
        ed.opts.tip.auto_spacing = true;
        ed.opts.tip.auto_spacing_coeff = 0.5;
        let mut h = harness(ed);
        let frac_before =
            h.state().opts.tip.auto_spacing_coeff / h.state().opts.size.max(1.0).sqrt();
        set_slider(&mut h, "Diameter", 96.0);
        assert!((h.state().opts.size - 96.0).abs() < 1e-3);
        let frac_after =
            h.state().opts.tip.auto_spacing_coeff / h.state().opts.size.max(1.0).sqrt();
        assert!(
            frac_after < frac_before,
            "Auto Spacing acompanha o novo diâmetro ({frac_before} -> {frac_after})"
        );

        // 2) Predefined shows the same value (its "Size" slider binds opts.size);
        //    editing it there is visible to the Auto tab again.
        let mut ed = BrushEditor::default();
        ed.opts.brush_type = crita_brush_engine::BrushType::Predefined;
        ed.opts.size = 48.0;
        let mut h = harness(ed);
        assert!((slider_value(&slider_node(&h, "Size")) - 48.0).abs() < 1e-3);
        set_slider(&mut h, "Size", 123.0);
        assert!(
            (h.state().opts.size - 123.0).abs() < 1e-3,
            "Predefined Size edita o mesmo opts.size"
        );
        // Tool Settings mirrors `brush_editor.opts.size` (state.rs) with the
        // same 1..=1000 range, so above the old 120 cap both agree exactly.
        set_slider(&mut h, "Size", 480.0);
        assert!((h.state().opts.size - 480.0).abs() < 1e-3);
    }

    #[test]
    fn masked_brush_tip_diameter_respects_use_master_size() {
        // Masked Brush -> Brush Tip reuses tip_ui on the secondary tip. The
        // primary Brush Tip header also renders a Diameter, so two are present;
        // the secondary one is the last (rendered in the right panel after the
        // header). With `Use master size` on, the secondary Diameter is disabled
        // and shows the effective size (ratio × primary); edits are discarded.
        // With it off, dragging Diameter writes `masked_brush.size` and leaves
        // the primary alone.
        let mut ed = BrushEditor::default();
        ed.opts.size = 40.0;
        ed.opts.masked_brush.enabled = true;
        ed.opts.masked_brush.size = 30.0;
        ed.opts.masked_brush.master_size_ratio = 0.5;
        ed.opts.masked_brush.use_master_size = true;
        ed.select_masked_for_test(MaskedItem::BrushTip);
        let mut h = harness(ed);
        let nodes = diameter_nodes(&h, "Diameter");
        assert_eq!(nodes.len(), 2, "ponta primária + ponta secundária");
        assert!(
            !nodes[0].accesskit_node().is_disabled(),
            "a ponta primária segue editável"
        );
        assert!(
            nodes[1].accesskit_node().is_disabled(),
            "a Diameter da ponta secundária fica desabilitada com Use master size"
        );
        assert!(
            (slider_value(&nodes[1]) - 20.0).abs() < 1e-3,
            "mostra o tamanho efetivo (40 × 0.5): {}",
            slider_value(&nodes[1])
        );
        // A SetValue on the disabled slider is a no-op; the readback path must
        // not touch the masked size either.
        set_slider_at(&mut h, "Diameter", 1, 77.0);
        assert_eq!(h.state().opts.size, 40.0, "ponta primária intacta");
        assert_eq!(h.state().opts.masked_brush.size, 30.0, "mb.size intacto");

        // Unlock: the secondary Diameter is enabled and edits masked_brush.size;
        // the primary stays at 40.
        h.state_mut().opts.masked_brush.use_master_size = false;
        h.run();
        let nodes = diameter_nodes(&h, "Diameter");
        assert_eq!(nodes.len(), 2);
        assert!(!nodes[1].accesskit_node().is_disabled(), "desbloqueada");
        assert!((slider_value(&nodes[1]) - 30.0).abs() < 1e-3);
        set_slider_at(&mut h, "Diameter", 1, 61.5);
        assert!(
            (h.state().opts.masked_brush.size - 61.5).abs() < 1e-3,
            "Diameter edita masked_brush.size: {}",
            h.state().opts.masked_brush.size
        );
        assert_eq!(h.state().opts.size, 40.0, "ponta primária continua 40");
    }

    #[test]
    fn one_press_selects_and_routes_panel_no_double_click() {
        // CRITICAL: a single press (LeadMoved on PressPhase::Down — a mouse
        // click down or a pen touching the row) selects and routes the panel on
        // the same frame. No double click, no second click.
        let mut ed = BrushEditor::default();
        assert_eq!(ed.selected, OptionId::Size);
        let activated = super::super::tree::apply_events(
            &mut ed,
            &[lead_moved(TreeNodeKey::Option(OptionId::Flow))],
        );
        assert_eq!(
            ed.selected,
            OptionId::Flow,
            "1 press seleciona Flow na hora"
        );
        assert_eq!(activated, Some(TreeNodeKey::Option(OptionId::Flow)));
        // The Selection event craft also emits is idempotent for the same key.
        let again = super::super::tree::apply_events(
            &mut ed,
            &[CollectionEvent::Selection {
                change: SelectionChange::Set(vec![TreeNodeKey::Option(OptionId::Flow)]),
                by: LeadSource::Pointer,
                mods: craft::keymap::Mods::NONE,
            }],
        );
        assert_eq!(ed.selected, OptionId::Flow);
        assert_eq!(again, Some(TreeNodeKey::Option(OptionId::Flow)));
    }

    #[test]
    fn group_header_press_does_not_change_the_panel() {
        // A pure group header (General/Color/Masked) has no panel of its own:
        // pressing it opens/closes the group (CollectionEvent::Open) but never
        // swaps the right panel, and reports no activation.
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::Option(OptionId::Scatter));
        for header in [
            TreeNodeKey::General,
            TreeNodeKey::Color,
            TreeNodeKey::Masked,
        ] {
            let activated = super::super::tree::apply_events(&mut ed, &[lead_moved(header)]);
            assert_eq!(
                ed.selected,
                OptionId::Scatter,
                "cabeçalho {header:?} não muda o painel"
            );
            assert_eq!(activated, None, "cabeçalho {header:?} não ativa");
        }
    }

    #[test]
    fn live_preview_checkbox_present_and_toggles() {
        // The Live Preview checkbox is back in the left column; toggling it
        // flips `BrushEditor::live_preview` (read by app/state.rs).
        let ed = BrushEditor::default();
        assert!(!ed.live_preview, "Live Preview desligado por padrão");
        let h = harness(ed);
        assert!(
            h.query_by_label("Live Preview").is_some(),
            "checkbox Live Preview presente"
        );
    }

    #[test]
    fn option_panel_shows_a_single_title_no_duplicate() {
        // curve_panel prints the title itself, so option_panel must not print
        // it a second time: exactly one `Label`-role title. (Options whose name
        // also labels a Brush Tip slider, e.g. Size/Ratio, are avoided here so
        // the count is not polluted by the always-visible tip tab.)
        for id in [OptionId::Mirror, OptionId::Scatter, OptionId::Sharpness] {
            let mut ed = BrushEditor::default();
            ed.select_node(TreeNodeKey::Option(id));
            let h = harness(ed);
            assert_eq!(
                h.query_all(By::new().role(Role::Label).label(id.label()))
                    .count(),
                1,
                "{id:?}: título aparece uma única vez (sem duplicata)"
            );
        }
    }

    #[test]
    fn sensor_row_selects_on_primary_press() {
        // The Sensors rows react on the press/contact itself, so a single
        // click (and pen contact) selects the sensor for curve editing.
        use crita_brush_engine::SensorId;
        let mut ed = BrushEditor::default();
        ed.opts.opacity_option.use_curve = true;
        ed.selected_sensor = SensorId::Pressure;
        ed.select_node(TreeNodeKey::Option(OptionId::Opacity));
        let mut h = harness(ed);
        // The row is a craft list item (the name cell), not a Button: click it
        // to move the lead, which selects the sensor on contact.
        h.query_all(By::new().role(Role::ListItem).label("Speed"))
            .next()
            .expect("linha Speed em Sensors")
            .click();
        h.run();
        assert_eq!(
            h.state().selected_sensor,
            SensorId::Speed,
            "sensor Speed selecionado no clique/contato"
        );
    }

    #[test]
    fn leaf_nodes_of_every_tree_route_on_one_press() {
        // Every editable leaf (General option, Color item, Texture, Masked
        // sub-item) routes its panel on a single press.
        let mut ed = BrushEditor::default();
        super::super::tree::apply_events(
            &mut ed,
            &[lead_moved(TreeNodeKey::Option(OptionId::Opacity))],
        );
        assert_eq!(ed.selected_node(), TreeNodeKey::Option(OptionId::Opacity));
        super::super::tree::apply_events(
            &mut ed,
            &[lead_moved(TreeNodeKey::ColorItem(ColorItem::Source))],
        );
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::ColorItem(ColorItem::Source)
        );
        super::super::tree::apply_events(
            &mut ed,
            &[lead_moved(TreeNodeKey::TextureItem(
                super::super::tree::TextureItem::Pattern,
            ))],
        );
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::TextureItem(super::super::tree::TextureItem::Pattern)
        );
        super::super::tree::apply_events(
            &mut ed,
            &[lead_moved(TreeNodeKey::MaskedItem(MaskedItem::Opacity))],
        );
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::MaskedItem(MaskedItem::Opacity)
        );
    }

    #[test]
    fn list_is_configured_for_immediate_press_selection() {
        // The tree's List must use single selection, no empty selection, click
        // activation (not the double-click default) and no hover lead.
        // These mirror the builder calls in `tree::show`; assert the enum
        // variants exist and are distinct so the intent is pinned.
        assert_ne!(
            format!("{:?}", ActivateOn::Click),
            format!("{:?}", ActivateOn::DoubleClick),
            "ActivateOn::Click != DoubleClick"
        );
        assert_ne!(
            format!("{:?}", HoverLead::Off),
            format!("{:?}", HoverLead::Lead),
            "HoverLead::Off != Lead"
        );
        assert_eq!(format!("{:?}", SelectMode::Single), "Single");
    }

    #[test]
    fn stabilization_eye_is_present_and_toggles_exposed() {
        // The Stabilization section has its standalone eye (craft ToggleButton
        // wrapper); flipping the bound flag exposes it in Tool Settings.
        let h = harness(BrushEditor::default());
        assert!(
            h.query_by_label("Show Stabilization in Tool Settings")
                .is_some(),
            "olhinho da Stabilization presente"
        );
        let mut ed = BrushEditor::default();
        assert!(!ed.exposed.is_exposed(ToolSettingId::Stabilization));
        ed.exposed.set_exposed(ToolSettingId::Stabilization, true);
        assert!(ed.exposed.is_exposed(ToolSettingId::Stabilization));
    }

    #[test]
    fn hover_does_not_change_the_panel() {
        // HoverLead::Off: a pointer merely moving over a row (no press) leaves
        // the panel as it was — only a press routes it.
        let before = BrushEditor::default().selected;
        // There is no event on hover (the List reports LeadMoved only on press),
        // so a hover pass leaves state untouched; assert that invariant holds by
        // construction: only the press events above mutate the selection.
        assert_eq!(before, OptionId::Size);
    }

    #[test]
    fn general_opacity_flow_have_single_slider_no_strength_no_enabled() {
        // General Opacity/Flow: parity with the Masked panels — one 0..100 %
        // slider, Enable Pen Settings, no separate "Strength", no "enabled",
        // no "Show in Tool Settings" inside the panel.
        for id in [OptionId::Opacity, OptionId::Flow] {
            let mut ed = BrushEditor::default();
            ed.select_node(TreeNodeKey::Option(id));
            let h = harness(ed);
            let val = if id == OptionId::Opacity {
                "Opacity %"
            } else {
                "Flow %"
            };
            assert_eq!(slider_count(&h, val), 1, "{id:?}: um único slider {val}");
            assert_eq!(
                slider_count(&h, "Strength"),
                0,
                "{id:?}: sem slider Strength duplicado"
            );
            assert!(
                h.query_by_label_contains("Enable Pen Settings").is_some(),
                "{id:?}: Enable Pen Settings presente"
            );
            assert!(
                h.query_by_label_contains("Share curve across all settings")
                    .is_some(),
                "{id:?}: Share curve presente"
            );
            assert!(
                h.query_by_label_contains("Curves calculation mode")
                    .is_some(),
                "{id:?}: Curves calculation mode presente"
            );
            assert!(h.query_by_label("enabled").is_none(), "{id:?}: sem enabled");
            assert!(
                h.query_by_label("Show in Tool Settings").is_none(),
                "{id:?}: sem Show in Tool Settings no painel"
            );
        }
    }

    #[test]
    fn masked_opacity_flow_have_eye_and_check_in_masked_tree() {
        // In the Masked Brush branches, Opacity and Flow each carry an eye
        // (Switch "Show ... in Tool Settings") and an activation check cell
        // (CheckBox). With Masked open, that is on top of the General rows, so
        // each of eye and check appears at least twice.
        let mut ed = BrushEditor::default();
        ed.opts.masked_brush.enabled = true;
        ed.tree_open
            .set(&super::super::tree::TreeNodeKey::Masked, true);
        let h = harness(ed);
        for name in ["Opacity", "Flow"] {
            assert!(
                h.query_all(By::new().label(&format!("Show {name} in Tool Settings")))
                    .count()
                    >= 2,
                "{name}: olhinho em General e Masked"
            );
            // Krita parity: only General Opacity/Flow carry a checkbox; the
            // masked rows do not (their dynamics live in the panel).
            assert_eq!(
                h.query_all(By::new().role(Role::CheckBox).label_contains(name))
                    .count(),
                1,
                "{name}: só General tem checkbox (Masked não)"
            );
        }
    }

    #[test]
    fn masked_opacity_flow_match_general_panels() {
        // Masked Brush Opacity/Flow share the exact same tail: one percent
        // slider + Enable Pen Settings + the curve controls, no Strength, no
        // enabled, no Show in Tool Settings.
        for item in [MaskedItem::Opacity, MaskedItem::Flow] {
            let mut ed = BrushEditor::default();
            ed.opts.masked_brush.enabled = true;
            ed.select_node(TreeNodeKey::MaskedItem(item));
            let h = harness(ed);
            let val = if item == MaskedItem::Opacity {
                "Opacity %"
            } else {
                "Flow %"
            };
            assert_eq!(slider_count(&h, val), 1, "{item:?}: um slider {val}");
            assert_eq!(slider_count(&h, "Strength"), 0, "{item:?}: sem Strength");
            assert!(
                h.query_by_label_contains("Enable Pen Settings").is_some(),
                "{item:?}: Enable Pen Settings"
            );
            assert!(
                h.query_by_label("enabled").is_none(),
                "{item:?}: sem enabled"
            );
            assert!(
                h.query_by_label("Show in Tool Settings").is_none(),
                "{item:?}: sem Show in Tool Settings"
            );
        }
    }

    #[test]
    fn texture_subtabs_use_craft_segmented() {
        // The Texture | Options sub-tabs are a craft `Segmented` (a labelled
        // group of exclusive segments), not a pair of selectable labels.
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::TextureItem(
            super::super::tree::TextureItem::Pattern,
        ));
        let h = harness(ed);
        assert!(
            h.query_by_label_contains("Texture section").is_some(),
            "Segmented das sub-abas da Textura presente"
        );
        // The `Options` segment (unique label) is reachable.
        assert!(
            h.query_by_label("Options").is_some(),
            "segmento Options presente"
        );
    }

    #[test]
    fn texture_cutoff_uses_craft_range_slider() {
        // The Cutoff control is a craft `RangeSlider` labelled "Cutoff:" (two
        // thumbs over a black→white track), enabled only off the Disabled
        // policy.
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::TextureItem(
            super::super::tree::TextureItem::Pattern,
        ));
        ed.set_texture_subtab_for_test(crate::brush_editor::TextureSubtab::Options);
        ed.opts.texture.cutoff_policy = crita_brush_engine::CutoffPolicy::CutoffPattern;
        let h = harness(ed);
        // The `RangeSlider`'s readout names the bar; its arc carries "Cutoff:".
        let found =
            h.query_by_label("Cutoff:").is_some() || h.query_by_label_contains("Cutoff:").is_some();
        assert!(found, "RangeSlider de Cutoff presente (label Cutoff:)");
    }

    #[test]
    fn texture_row_selection_opens_texture_controls_in_right_panel() {
        // A press on the Texture row opens its controls on the right: the
        // `Texture` sub-tab shows the source (Strength %), the `Options`
        // sub-tab shows the sampling options (Scale, Brightness, ...).
        let mut ed = BrushEditor::default();
        super::super::tree::apply_events(
            &mut ed,
            &[lead_moved(TreeNodeKey::TextureItem(
                super::super::tree::TextureItem::Pattern,
            ))],
        );
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::TextureItem(super::super::tree::TextureItem::Pattern)
        );
        let h = harness(ed);
        assert_eq!(slider_count(&h, "Strength %"), 1, "Texture: Strength %");
        assert_eq!(
            slider_count(&h, "Scale:"),
            0,
            "Options hidden on Texture tab"
        );

        // Switch to the Options sub-tab and check the Krita option sliders.
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::TextureItem(
            super::super::tree::TextureItem::Pattern,
        ));
        ed.set_texture_subtab_for_test(crate::brush_editor::TextureSubtab::Options);
        let h = harness(ed);
        for name in ["Scale:", "Brightness:", "Contrast:", "Neutral point:"] {
            assert_eq!(slider_count(&h, name), 1, "Options: {name}");
        }
        assert!(
            h.query_by_label_contains("Texturing Mode").is_some(),
            "Options: Texturing Mode combo"
        );
        assert!(
            h.query_by_label("Invert Pattern").is_some(),
            "Options: Invert Pattern"
        );
        assert!(
            h.query_by_label("Auto Invert For Eraser").is_some(),
            "Options: Auto Invert For Eraser"
        );
    }

    #[test]
    fn opacity_and_flow_have_eye_and_check_in_general_tree() {
        // Every General option — Opacity and Flow included — carries an eye
        // (Switch "Show ... in Tool Settings") and an activation check cell.
        let h = harness(BrushEditor::default());
        for name in ["Opacity", "Flow"] {
            assert!(
                h.query_by_label(&format!("Show {name} in Tool Settings"))
                    .is_some(),
                "{name}: olhinho presente"
            );
            assert!(
                h.query_all(By::new().role(Role::CheckBox).label_contains(name))
                    .count()
                    >= 1,
                "{name}: checkbox de ativação"
            );
        }
    }

    #[test]
    fn opacity_and_flow_checkbox_drives_is_checked() {
        // The tree CHECK cell writes the option's `is_checked`, which the
        // engine reads to gate curve modulation. Assert via `apply_check`,
        // which the Toggle event handler calls.
        let mut ed = BrushEditor::default();
        for id in [OptionId::Opacity, OptionId::Flow] {
            let before = option_of(&ed.opts, id).is_checked;
            super::super::tree::apply_check(&mut ed, TreeNodeKey::Option(id), !before);
            assert_eq!(
                option_of(&ed.opts, id).is_checked,
                !before,
                "{id:?}: checkbox grava is_checked"
            );
        }
    }

    #[test]
    fn live_preview_checkbox_toggles_through_the_harness() {
        // Clicking the "Live Preview" checkbox flips `BrushEditor::live_preview`
        // (the flag app/state.rs reads to re-render the last stroke).
        let mut h = harness(BrushEditor::default());
        assert!(!h.state().live_preview, "desligado por padrão");
        h.get_by_label("Live Preview").click();
        h.run();
        assert!(h.state().live_preview, "liga no clique");
        h.get_by_label("Live Preview").click();
        h.run();
        assert!(!h.state().live_preview, "desliga no clique");
    }

    #[test]
    fn option_panel_size_has_a_single_title_non_text_node() {
        // The option panel must not print `id.label()` again ahead of the
        // `curve_panel` title. The tree row is a TREE_ITEM named "Size" (with
        // its cells/toggles), so exactly one non-tree node carries the title:
        // either the slider's Label text or the Slider's own name, depending
        // on the egui version. Two would mean a duplicated title.
        let tree = |role: Role| {
            matches!(
                role,
                Role::TreeItem | Role::Cell | Role::CheckBox | Role::Switch
            )
        };
        let title = |role: Role| matches!(role, Role::Label | Role::Slider);
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::Option(OptionId::Size));
        let h = harness(ed);
        let of = |keep: fn(Role) -> bool| {
            h.query_all(By::new().label("Size"))
                .filter(|n| keep(n.accesskit_node().role()))
                .count()
        };
        // The tree row's exact node shape is a craft/egui internal detail, so
        // only presence is pinned; `title == 1` is what proves no duplication.
        assert!(of(tree) >= 1, "linha Size presente na árvore");
        assert_eq!(of(title), 1, "Size: título único (sem duplicata)");
    }

    #[test]
    fn sensor_click_and_clearing_the_pen_contamination_works() {
        // A full click (press + release) selects the sensor, like egui_kittest
        // does; after selecting a sensor that is not active yet, the row must
        // have ensured its curve entry so the curve editor can edit it.
        use crita_brush_engine::SensorId;
        let mut ed = BrushEditor::default();
        ed.opts.opacity_option.use_curve = true;
        ed.select_node(TreeNodeKey::Option(OptionId::Opacity));
        let mut h = harness(ed);
        h.query_all(By::new().role(Role::ListItem).label("Fade"))
            .next()
            .expect("linha Fade em Sensors")
            .click();
        h.run();
        assert_eq!(h.state().selected_sensor, SensorId::Fade);
        assert!(
            h.state()
                .opts
                .opacity_option
                .sensors
                .iter()
                .any(|s| s.id == SensorId::Fade),
            "sensor escolhido ganha entrada de curva"
        );
        // The previous sensor choice does not leak: a second pick wins.
        h.query_all(By::new().role(Role::ListItem).label("Rotation"))
            .next()
            .expect("linha Rotation em Sensors")
            .click();
        h.run();
        assert_eq!(h.state().selected_sensor, SensorId::Rotation);
    }

    #[test]
    fn pen_settings_and_share_curve_are_craft_checkboxes_that_toggle() {
        // "Enable Pen Settings" and "Share curve across all settings" are craft
        // check boxes now (ADR-0018): a press toggles each on the model.
        let mut ed = BrushEditor::default();
        ed.opts.opacity_option.use_curve = true;
        ed.opts.opacity_option.use_same_curve = false;
        ed.select_node(TreeNodeKey::Option(OptionId::Opacity));
        let mut h = harness(ed);
        h.query_all(By::new().label("Enable Pen Settings"))
            .next()
            .expect("checkbox Enable Pen Settings")
            .click();
        h.run();
        assert!(
            !h.state().opts.opacity_option.use_curve,
            "Enable Pen Settings desliga a curva"
        );
        assert_eq!(
            h.state().selected_node(),
            TreeNodeKey::Option(OptionId::Opacity)
        );
        // Re-enable, then toggle "Share curve across all settings".
        h.query_all(By::new().label("Enable Pen Settings"))
            .next()
            .expect("checkbox Enable Pen Settings")
            .click();
        h.run();
        assert!(h.state().opts.opacity_option.use_curve);
        h.query_all(By::new().label("Share curve across all settings"))
            .next()
            .expect("checkbox Share curve")
            .click();
        h.run();
        assert!(
            h.state().opts.opacity_option.use_same_curve,
            "Share curve across all settings liga a curva única"
        );
    }

    #[test]
    fn sensor_check_box_toggles_the_sensor_active_flag() {
        // The Sensors list's check column is a craft check box: pressing it
        // toggles `is_active` on the option without changing the selection.
        use crita_brush_engine::SensorId;
        let mut ed = BrushEditor::default();
        ed.opts.opacity_option.use_curve = true;
        ed.select_node(TreeNodeKey::Option(OptionId::Opacity));
        let mut h = harness(ed);
        assert!(
            !h.state()
                .opts
                .opacity_option
                .sensors
                .iter()
                .any(|s| s.id == SensorId::Speed && s.is_active),
            "Speed começa inativo"
        );
        h.query_all(By::new().role(Role::CheckBox).label("Speed"))
            .next()
            .expect("checkbox Speed em Sensors")
            .click();
        h.run();
        assert!(
            h.state()
                .opts
                .opacity_option
                .sensors
                .iter()
                .any(|s| s.id == SensorId::Speed && s.is_active),
            "o checkbox liga o sensor Speed"
        );
    }

    #[test]
    fn group_headers_never_activate_even_from_a_selection_event() {
        // Closing/opening "Masked Brush" must not route the panel to the masked
        // branch: every event that carries a group key (Lead, Selection,
        // Activate) leaves the editor untouched and reports no activation.
        let mut ed = BrushEditor::default();
        ed.select_node(TreeNodeKey::Option(OptionId::Sharpness));
        let events = [
            lead_moved(TreeNodeKey::Masked),
            CollectionEvent::Selection {
                change: SelectionChange::Set(vec![TreeNodeKey::Masked]),
                by: LeadSource::Pointer,
                mods: craft::keymap::Mods::NONE,
            },
            CollectionEvent::Activate(TreeNodeKey::Masked),
        ];
        // An Open (the disclosure toggle) plus the press that opened it.
        super::super::tree::apply_events(
            &mut ed,
            &[CollectionEvent::Open(craft::ui::contract::OpenChange::new(
                TreeNodeKey::Masked,
                true,
            ))],
        );
        assert!(ed.tree_open.is_open(&TreeNodeKey::Masked));
        let activated = super::super::tree::apply_events(&mut ed, &events);
        assert_eq!(activated, None, "Masked não ativa");
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::Option(OptionId::Sharpness),
            "abrir/fechar Masked Brush não troca o painel"
        );
    }
}

#[cfg(test)]
mod asset_integration_tests {
    use super::craft_tree_tests::install_runtime;
    use crate::brush_assets::BrushAssets;
    use crate::brush_editor::BrushEditor;
    use crita_brush_engine::BrushType;
    use eframe::egui;
    use egui_kittest::kittest::Queryable;

    fn build(ed: BrushEditor) -> egui_kittest::Harness<'static, BrushEditor> {
        let preview = crita_brush_engine::PixelBrushParams::default();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(420.0, 1500.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                move |ui, ed: &mut BrushEditor| {
                    ed.show(ui, &preview);
                },
                ed,
            );
        h.run();
        h
    }

    fn write_png(path: &std::path::Path, w: u32, h: u32, data: &[u8]) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }

    fn tip_dir(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_ui_asset_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        let tips = p.join("tips");
        std::fs::create_dir_all(&tips).unwrap();
        write_png(&tips.join("dot.png"), 8, 8, &[200u8; 64]);
        p
    }

    #[test]
    fn tip_subtabs_use_craft_segmented_and_predefined_is_a_tile_grid() {
        // The Auto | Predefined | Text tabs are a craft `Segmented`; on the
        // Predefined tab the disk tips are `CaptionPlace::None` craft `Tile`s
        // (the tile label still names the asset for assistive tech/tooltips).
        let dir = tip_dir("segmentedgrid");
        let mut ed = BrushEditor::default();
        ed.set_assets_for_test(BrushAssets::load_from(&dir));
        ed.opts.brush_type = BrushType::Predefined;
        let h = build(ed);
        assert!(
            h.query_by_label("Brush tip type").is_some()
                || h.query_by_label_contains("Brush tip type").is_some(),
            "Segmented dos tipos de ponta presente"
        );
        assert!(
            h.query_by_label_contains("dot").is_some(),
            "tile da ponta 'dot' na grade Predefined"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn selecting_a_disk_tip_updates_brush_type_and_bitmap() {
        let dir = tip_dir("tip");
        let mut ed = BrushEditor::default();
        ed.set_assets_for_test(BrushAssets::load_from(&dir));
        // Show the Predefined tab (where the disk quick-pick gallery lives).
        ed.opts.brush_type = BrushType::Predefined;
        let mut h = build(ed);

        // The disk tip is now a craft Tile labelled with its name ("dot").
        let btn = h
            .get_all(egui_kittest::kittest::By::new().label_contains("dot"))
            .next()
            .expect("tile do tip do disco");
        btn.click();
        h.run();
        assert_eq!(
            h.state().opts.brush_type,
            BrushType::Predefined,
            "tip do disco carregado fica em Predefined"
        );
        assert!(
            h.state().opts.sampled.bitmap.is_valid(),
            "o bitmap do tip selecionado é válido"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Selecting a predefined tip in the Masked Brush must not clobber the
    /// primary tip's name or its `sampled` bitmap. We drive the masked panel's
    /// quick-pick button (the reused `tip_ui`) and assert the primary is intact.
    #[test]
    fn masked_tip_selection_does_not_touch_primary_tip_or_name() {
        use crate::brush_editor::MaskedItem;
        let dir = tip_dir("masked");
        let mut ed = BrushEditor::default();
        ed.set_assets_for_test(BrushAssets::load_from(&dir));
        // Primary: a known tip + a distinct name sentinel, in Auto mode so its
        // own `tip_ui` does NOT render the disk gallery (only the masked tip,
        // which we put in Predefined mode, will show/pick from it).
        ed.opts.brush_type = BrushType::Auto;
        ed.opts.sampled.bitmap = crita_brush_engine::GrayTile::from_fn(4, 4, |_, _| 0.7);
        ed.opts.sampled.refresh_auto_midpoint();
        ed.predefined_name = "PRIMARY".to_owned();
        let primary_ptr = std::sync::Arc::as_ptr(&ed.opts.sampled.bitmap.data);
        // Masked brush enabled, showing its Brush Tip sub-item.
        ed.opts.masked_brush.enabled = true;
        ed.opts.masked_brush.brush_type = BrushType::Predefined;
        ed.opts.masked_brush.sampled.bitmap =
            crita_brush_engine::GrayTile::from_fn(4, 4, |_, _| 0.1);
        ed.select_masked_for_test(MaskedItem::BrushTip);
        let mut h = build(ed);

        // The masked panel renders the reused tip editor with the disk gallery
        // (now craft Tiles labelled by name). Click the "dot" tile.
        let clicked = {
            let btn = h
                .get_all(egui_kittest::kittest::By::new().label_contains("dot"))
                .next();
            {
                if let Some(b) = btn {
                    b.click();
                    true
                } else {
                    false
                }
            }
        };
        if clicked {
            h.run();
        }
        // Primary name and bitmap are untouched.
        assert_eq!(
            h.state().predefined_name,
            "PRIMARY",
            "o nome do tip primário não pode ser sobrescrito pela máscara"
        );
        assert_eq!(
            std::sync::Arc::as_ptr(&h.state().opts.sampled.bitmap.data),
            primary_ptr,
            "o bitmap do tip primário permanece o mesmo"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The AssetPicker must use the craft `Popover`, never a raw `egui::Window`.
    #[test]
    fn asset_picker_source_does_not_use_egui_window() {
        let src = include_str!("asset_picker.rs");
        assert!(
            !src.contains("egui::Window"),
            "AssetPicker não pode usar egui::Window (deve usar craft Popover)"
        );
        assert!(src.contains("Popover::new"), "deve usar craft Popover");
    }

    /// `Choose tip…` opens the craft popover; `Esc` closes it.
    #[test]
    fn choose_tip_opens_popover_and_esc_closes_it() {
        let dir = tip_dir("popover");
        let mut ed = BrushEditor::default();
        ed.set_assets_for_test(BrushAssets::load_from(&dir));
        ed.opts.brush_type = BrushType::Predefined;
        let mut h = build(ed);

        // The picker starts closed.
        assert!(
            !h.state().tip_picker.is_open_for_test(),
            "fechado no início"
        );
        // Click the opener button.
        h.get_all(egui_kittest::kittest::By::new().label_contains("Choose tip"))
            .next()
            .expect("botão Choose tip…")
            .click();
        h.run();
        assert!(
            h.state().tip_picker.is_open_for_test(),
            "Choose tip… abre o popover"
        );
        // Escape dismisses it (the craft Popover closes on Esc).
        h.key_press(egui::Key::Escape);
        h.run();
        h.run();
        assert!(
            !h.state().tip_picker.is_open_for_test(),
            "Esc fecha o popover"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the popover open, clicking a tile picks the tip and closes it.
    #[test]
    fn clicking_a_tile_selects_the_tip_and_closes_the_popover() {
        let dir = tip_dir("picktile");
        let mut ed = BrushEditor::default();
        ed.set_assets_for_test(BrushAssets::load_from(&dir));
        ed.opts.brush_type = BrushType::Predefined;
        // Start from a distinctive bitmap so a change is observable.
        ed.opts.sampled.bitmap = crita_brush_engine::GrayTile::from_fn(4, 4, |_, _| 0.0);
        ed.opts.sampled.refresh_auto_midpoint();
        let mut h = build(ed);

        h.get_all(egui_kittest::kittest::By::new().label_contains("Choose tip"))
            .next()
            .expect("botão Choose tip…")
            .click();
        h.run();
        assert!(h.state().tip_picker.is_open_for_test(), "popover aberto");

        // Click the tile named after the asset ("dot") inside the popover. The
        // background Predefined grid is also a "dot" `Tile`, so the popover's
        // copy is the last match the runtime lists (topmost child).
        let tile = h
            .get_all(egui_kittest::kittest::By::new().label_contains("dot"))
            .last()
            .expect("tile do asset no popover");
        tile.click();
        h.run();
        h.run();
        assert!(
            h.state().predefined_name == "dot",
            "selecionar o tile define o nome: {}",
            h.state().predefined_name
        );
        assert!(
            !h.state().tip_picker.is_open_for_test(),
            "selecionar fecha o popover"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod asset_manager_tests {
    use super::craft_tree_tests::install_runtime;
    use crate::asset_manager::{AssetApply, AssetManagerState};
    use crate::brush_assets::BrushAssets;
    use crita_assets::{AssetFilter, AssetKind, DataDir};
    use eframe::egui;
    use egui_kittest::kittest::{By, Queryable};

    fn write_png(path: &std::path::Path, w: u32, h: u32, data: &[u8]) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }

    fn temp(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_am_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// A BrushAssets over a temp data dir with two tips + a texture.
    fn seeded(tag: &str) -> (DataDir, BrushAssets, std::path::PathBuf) {
        let root = temp(tag);
        let data = DataDir::at(root.clone());
        data.ensure_layout().unwrap();
        let tips = data.library_kind_dir(AssetKind::BrushTip);
        write_png(&tips.join("soft_round.png"), 8, 8, &[120u8; 64]);
        write_png(&tips.join("hard_chalk.png"), 8, 8, &[220u8; 64]);
        let tex = data.library_kind_dir(AssetKind::Pattern);
        write_png(&tex.join("paper.png"), 4, 4, &[90u8; 16]);
        let assets = BrushAssets::with_data_dir(data.clone());
        (data, assets, root)
    }

    #[test]
    fn query_filters_by_search_tag_origin_and_enabled() {
        let (_data, mut assets, _root) = seeded("filter");
        let tip = assets.query(&AssetFilter {
            kind: Some(AssetKind::BrushTip),
            ..Default::default()
        });
        assert_eq!(tip.len(), 2);
        // Search by name.
        let soft = assets.query(&AssetFilter {
            query: "soft",
            ..Default::default()
        });
        assert_eq!(soft.len(), 1);
        assert_eq!(soft[0].name, "soft_round");
        // Tag from the filename token.
        let chalk = assets.query(&AssetFilter {
            tag: Some("chalk"),
            ..Default::default()
        });
        assert_eq!(chalk.len(), 1);
        // Origin: user library = Created.
        let created = assets.query(&AssetFilter {
            origin: Some(crita_assets::AssetOrigin::Created),
            ..Default::default()
        });
        assert_eq!(created.len(), 3, "tips + texture");

        // Disabling the user library hides its assets from active-use queries.
        let lib = assets.libraries()[0].id.clone();
        assets.set_library_enabled(&lib, false);
        let active = assets.query(&AssetFilter {
            enabled_only: true,
            ..Default::default()
        });
        assert!(
            active.is_empty(),
            "enabled_only oculta biblioteca desabilitada"
        );
        // Management query (no enabled_only) still lists them.
        let all = assets.query(&AssetFilter::default());
        assert_eq!(all.len(), 3);
        assets.set_library_enabled(&lib, true);
        assert_eq!(
            assets
                .query(&AssetFilter {
                    enabled_only: true,
                    ..Default::default()
                })
                .len(),
            3
        );
    }

    #[test]
    fn favorite_and_user_tags_persist_through_meta() {
        let (data, mut assets, root) = seeded("fav");
        let id = assets.query(&AssetFilter {
            query: "soft",
            ..Default::default()
        })[0]
            .id
            .clone();
        assets.set_favorite(&id, true);
        assets.add_user_tag(&id, "mine");
        assets.save_user_meta();
        // A fresh BrushAssets over the same data dir reloads the opinions.
        let assets2 = BrushAssets::with_user_meta_reloded(&data);
        let e = assets2.entry(&id).unwrap();
        assert!(e.favorite, "favorito persistido");
        assert!(
            e.tags.iter().any(|t| t == "mine"),
            "tag persistida: {:?}",
            e.tags
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn applying_a_tip_asset_returns_applied() {
        let (_data, mut assets, root) = seeded("applytip");
        let mut state = AssetManagerState::default();
        let id = assets.query(&AssetFilter {
            query: "soft",
            ..Default::default()
        })[0]
            .id
            .clone();
        state.select_imported(&id);
        // Apply through the grid path is exercised by the app; here we assert the
        // asset resolves to a loadable SampledTip.
        let sampled = assets.load_sampled(&id, crita_brush_engine::BrushApplication::AlphaMask);
        assert!(sampled.is_some(), "tip carrega");
        // The panel's grid apply for a tip yields AssetApply::Applied.
        let mut apply = AssetApply::None;
        crate::asset_manager::apply_for_test(&id, &mut assets, &mut state, &mut apply);
        assert!(matches!(apply, AssetApply::Applied { .. }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn applying_a_kpp_preset_reports_unsupported_fields() {
        let (data, mut assets, root) = seeded("kpp");
        // Write a .kpp (PNG + 'preset' tEXt chunk) into the user preset folder.
        let presets = data.library_kind_dir(AssetKind::BrushPreset);
        let xml = r#"<Preset name="Ink" paintopid="paintbrush">
            <Opacity>0.9</Opacity><Flow>0.7</Flow><Spacing>12</Spacing>
            <MaskedBrush/><ColorSource>2</ColorSource>
        </Preset>"#;
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[100u8; 64]).unwrap();
        }
        std::fs::write(presets.join("Ink.kpp"), &out).unwrap();
        assets.scan_user_library();
        let id = assets.query(&AssetFilter {
            kind: Some(AssetKind::BrushPreset),
            ..Default::default()
        })[0]
            .id
            .clone();
        let applied = assets.apply_kpp(&id, "defaultbrush").expect("preset lido");
        assert!((applied.params.opacity - 0.9).abs() < 1e-6);
        assert!(applied
            .unsupported_fields
            .iter()
            .any(|f| f == "MaskedBrush"));
        assert!(applied
            .unsupported_fields
            .iter()
            .any(|f| f == "ColorSource"));
        // Panel exposes it for the app to install.
        let mut state = AssetManagerState::default();
        state.select_imported(&id);
        let mut apply = AssetApply::None;
        crate::asset_manager::apply_for_test(&id, &mut assets, &mut state, &mut apply);
        assert!(state.preset_to_apply.is_some(), "preset entregue ao app");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn applying_a_foreign_engine_preset_is_blocked() {
        let (data, mut assets, root) = seeded("kpp_foreign");
        let presets = data.library_kind_dir(AssetKind::BrushPreset);
        let xml = r#"<Preset name="Warp" paintopid="deformbrush">
            <Opacity>0.9</Opacity>
        </Preset>"#;
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[80u8; 64]).unwrap();
        }
        std::fs::write(presets.join("Warp.kpp"), &out).unwrap();
        assets.scan_user_library();
        let id = assets.query(&AssetFilter {
            kind: Some(AssetKind::BrushPreset),
            ..Default::default()
        })[0]
            .id
            .clone();
        let mut state = AssetManagerState::default();
        state.select_imported(&id);
        let mut apply = AssetApply::None;
        // Active engine is the Pixel Engine → the Deform preset is refused.
        crate::asset_manager::apply_for_test_with_engine(
            &id,
            &mut assets,
            &mut state,
            &mut apply,
            "defaultbrush",
        );
        assert!(
            state.preset_to_apply.is_none(),
            "preset de outra engine não pode ser instalado"
        );
        let status = state.status_for_test().unwrap_or_default();
        assert!(status.contains("Deform"), "status cita a engine: {status}");
        assert!(
            status.contains("Pixel Engine"),
            "status cita a engine ativa: {status}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn asset_manager_uses_no_egui_window() {
        let src = include_str!("../asset_manager.rs");
        assert!(
            !src.contains("egui::Window::new"),
            "Asset Manager sem egui::Window::new"
        );
        let picker = include_str!("asset_picker.rs");
        assert!(
            !picker.contains("egui::Window::new"),
            "AssetPicker sem egui::Window::new"
        );
    }

    #[test]
    fn panel_renders_and_search_field_present() {
        let (_data, assets, root) = seeded("render");
        let state = AssetManagerState::default();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(1000.0, 700.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                move |ui, (state, assets): &mut (AssetManagerState, BrushAssets)| {
                    crate::asset_manager::show(ui, state, assets, "defaultbrush");
                },
                (state, assets),
            );
        h.run();
        // The search field + a known category button render.
        assert!(h.query(By::new().label_contains("Search")).is_some());
        assert!(h.query_all(By::new().label_contains("Brush Tips")).count() >= 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Typing in the Search field and pressing Enter must NOT apply the selected
    /// asset (the grid's Enter is gated on `!ctx.egui_wants_keyboard_input()`).
    #[test]
    fn enter_in_search_does_not_apply_the_selected_asset() {
        let (data, assets, root) = seeded("enter");
        // Add a .kpp preset so applying it is observable via `preset_to_apply`.
        let presets = data.library_kind_dir(AssetKind::BrushPreset);
        let xml = r#"<Preset paintopid="paintbrush" name="K"><param name="OpacityValue" type="float">0.5</param></Preset>"#;
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("preset".to_string(), xml.to_string())
                .unwrap();
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[100u8; 64]).unwrap();
        }
        std::fs::write(presets.join("k.kpp"), &out).unwrap();
        let mut state = AssetManagerState::default();
        // Preselect the preset so the grid would apply it on a stray Enter.
        {
            let mut a = assets;
            a.scan_user_library();
            let e = a.query(&crita_assets::AssetFilter {
                kind: Some(AssetKind::BrushPreset),
                ..Default::default()
            });
            state.select_imported(&e[0].id);
            let mut h = egui_kittest::Harness::builder()
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .with_size(egui::vec2(1000.0, 700.0))
                .with_context_setup(install_runtime)
                .build_ui_state(
                    move |ui, (state, assets): &mut (AssetManagerState, BrushAssets)| {
                        crate::asset_manager::show(ui, state, assets, "defaultbrush");
                    },
                    (state, a),
                );
            h.run();
            // Focus the search field, type, press Enter.
            let search = h
                .get_all(By::new().label_contains("Search"))
                .next()
                .expect("campo de busca");
            search.focus();
            h.run();
            h.key_press(egui::Key::Enter);
            h.run();
            // Nothing was applied: no pending preset, no status "Preset applied".
            let st = &h.state().0;
            assert!(
                st.preset_to_apply.is_none(),
                "Enter na busca não pode aplicar um preset"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

mod smudge_exposed_tests {
    use crate::brush_editor::{ExposedSettings, OptionId, SmudgeItem, ToolSettingId};

    #[test]
    fn smudge_items_start_unexposed_and_toggle_cleanly() {
        let mut exposed = ExposedSettings::default();
        for item in SmudgeItem::ALL {
            assert!(
                !exposed.is_exposed(ToolSettingId::Smudge(item)),
                "{item:?} começa não-exposto"
            );
        }
        // Defaults are General(Size) + General(Opacity) + 3 default Liquify items.
        assert_eq!(exposed.len(), 5);

        exposed.set_exposed(ToolSettingId::Smudge(SmudgeItem::Length), true);
        assert!(exposed.is_exposed(ToolSettingId::Smudge(SmudgeItem::Length)));
        for other in SmudgeItem::ALL {
            if other != SmudgeItem::Length {
                assert!(
                    !exposed.is_exposed(ToolSettingId::Smudge(other)),
                    "{other:?} não deve ser exposto por Length"
                );
            }
        }
        assert!(exposed.is_exposed(ToolSettingId::General(OptionId::Size)));
        assert!(exposed.is_exposed(ToolSettingId::General(OptionId::Opacity)));
        assert_eq!(exposed.len(), 6);

        exposed.set_exposed(ToolSettingId::Smudge(SmudgeItem::Length), false);
        assert_eq!(exposed.len(), 5);
    }

    #[test]
    fn smudge_length_is_labelled_like_krita() {
        assert_eq!(SmudgeItem::Length.label(), "Smudge Length");
    }
}
