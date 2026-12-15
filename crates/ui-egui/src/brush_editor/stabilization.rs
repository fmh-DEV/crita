//! Stabilization section of the brush editor (Basic/Weighted/Stabilizer modes).
use crita_brush_engine::Stabilization;
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::i18n::t;

impl BrushEditor {
    pub(crate) fn stabilization_ui(&mut self, ui: &mut egui::Ui) {
        // Estabilização POR BRUSH (estilo CSP): cada preset carrega a sua.
        // O modelo vive no engine (`crita_brush_engine::Stabilization`); aqui
        // só editamos o draft, com um grupo de controles por modo.
        use crita_brush_engine::StabilizationMode;
        ui.horizontal(|ui| {
            crate::widgets::EyeToggle::setting(
                &mut self.exposed,
                crate::brush_editor::ToolSettingId::Stabilization,
                "Stabilization",
            )
            .show(ui);
            ui.label(
                egui::RichText::new(t("Stroke stabilization (this brush)"))
                    .small()
                    .weak(),
            );
        });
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
    pub(crate) fn stabilization_basic_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
        crate::widgets::checkbox_sm(ui, &mut st.snap_to_assistants, t("Snap to Assistants"));
    }

    /// Weighted: distância em velocidade máx/mín (com link), cauda, suavizar
    /// pressão e distância escalável. Todos ligados no `Weighted` do engine.
    pub(crate) fn stabilization_weighted_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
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
        if crate::widgets::slider_f32(
            ui,
            &mut max,
            0.0..=200.0,
            t("Distance at Max Speed"),
            false,
            true,
        ) {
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
        // Disabled while linked: a tooltip carries the reason on the slider
        // itself (the field shows it enabled and disabled alike).
        let tip = linked
            .then(|| craft::ui::contract::Tooltip::from(t("Linked to Distance at Max Speed")));
        let changed = crate::widgets::slider_f32_tip(
            ui,
            &mut min,
            0.0..=200.0,
            t("Distance at Min Speed"),
            crate::widgets::Unit::None,
            2,
            false,
            !linked,
            tip,
        );
        if changed && !linked {
            st.smoothness_distance_min = min;
        }
        let mut tail = st.tail_aggressiveness * 100.0;
        if crate::widgets::slider_f32_unit(
            ui,
            &mut tail,
            0.0..=100.0,
            t("Stroke Ending"),
            crate::widgets::Unit::Percent,
            0,
            false,
            true,
        ) {
            st.tail_aggressiveness = tail / 100.0;
        }
        crate::widgets::checkbox_sm(ui, &mut st.smooth_pressure, t("Smooth pressure"));
        crate::widgets::checkbox_sm(ui, &mut st.scalable_distance, t("Scalable distance"));
    }

    /// Stabilizer: contagem de amostras (velocidade máx/mín, com link),
    /// delay (px), fechar a curva no fim e estabilizar sensores.
    pub(crate) fn stabilization_stabilizer_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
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
        let mut max = st.stabilizer_samples_max as i32;
        if crate::widgets::slider_i32(ui, &mut max, 1..=200, t("Sample Count at Max Speed"), true) {
            st.stabilizer_samples_max = max as u32;
            st.stabilizer_use_samples = true;
            if linked {
                st.stabilizer_samples_min = max as u32;
            }
        }
        let mut min = if linked {
            st.stabilizer_samples_max as i32
        } else {
            st.stabilizer_samples_min as i32
        };
        let tip = linked
            .then(|| craft::ui::contract::Tooltip::from(t("Linked to Sample Count at Max Speed")));
        let changed = crate::widgets::slider_i32_tip(
            ui,
            &mut min,
            1..=200,
            t("Sample Count at Min Speed"),
            !linked,
            tip,
        );
        if changed && !linked {
            st.stabilizer_samples_min = (min as u32).min(st.stabilizer_samples_max);
            st.stabilizer_use_samples = true;
        }
        crate::widgets::checkbox_sm(ui, &mut st.use_delay_distance, t("Delay"));
        let _ = crate::widgets::slider_f32_unit(
            ui,
            &mut st.delay_distance,
            0.0..=200.0,
            t("Delay distance"),
            crate::widgets::Unit::Px,
            0,
            false,
            st.use_delay_distance,
        );
        crate::widgets::checkbox_sm(ui, &mut st.finish_stabilized_curve, t("Finish line"));
        crate::widgets::checkbox_sm(ui, &mut st.stabilize_sensors, t("Stabilize sensors"));
    }

    /// Pixel: só o "Snap to Assistants" (Krita).
    pub(crate) fn stabilization_pixel_ui(ui: &mut egui::Ui, st: &mut Stabilization) {
        crate::widgets::checkbox_sm(ui, &mut st.snap_to_assistants, t("Snap to Assistants"));
    }

    /// A compact chain/link toggle (icon + tooltip) for a min/max pair, on its
    /// own row so it is always visible in a narrow panel.
    pub(crate) fn link_toggle(ui: &mut egui::Ui, linked: &mut bool, id: &str) {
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
    pub(crate) fn apply_stabilizer_link(st: &mut Stabilization) {
        if st.keep_stabilizer_aspect {
            st.stabilizer_samples_min = st.stabilizer_samples_max;
        }
    }
}
