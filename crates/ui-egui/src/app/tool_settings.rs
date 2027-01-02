//! Tool settings panel body (extracted from `state.rs` to keep that file lean).
//! Tool-only UI; no document `History` writes (SetBrush is tool state).

use super::commands::AppCommand;
use craft::ui::buttons::Button;
use craft::ui::contract::{Props as _, Show as _};
use eframe::egui;

use super::{CritaApp, DocPreset};

/// Builds a clear user-facing warning when a `.kpp` ColorSmudge preset fell
/// back from an unported strategy (LightnessMap / ImageStamp / GradientMap).
pub(crate) fn strategy_fallback_notice(unsupported: &[String]) -> Option<String> {
    let entry = unsupported
        .iter()
        .find(|s| s.contains("colorsmudge strategy"))?;
    let after_prefix = entry
        .split_once("colorsmudge strategy")
        .map(|(_, rest)| rest.trim())
        .unwrap_or(entry.as_str());
    let strategy = after_prefix
        .split_once(" (")
        .map(|(name, _)| name)
        .unwrap_or(after_prefix);
    Some(
        crate::i18n::t(
            "Preset strategy runs in fallback (not the Krita strategy) — brush feel differs:",
        ) + &format!(" {strategy}"),
    )
}

/// True when the active ColorSmudge brush deposits ~no new colour (pure
/// smudge/blender mode: curve gate off or scalar Color Rate at 0).
pub(crate) fn is_pure_blender(tools: &crita_engine::ToolState) -> bool {
    if tools.engine_id != "colorsmudge" {
        return false;
    }
    let gated_off = tools
        .colorsmudge_curves
        .as_ref()
        .is_some_and(|c| !c.color_rate.is_checked);
    let scalar_zero = tools
        .colorsmudge
        .map(|p| p.color_rate <= 1e-4)
        .unwrap_or(false);
    gated_off || scalar_zero
}

impl CritaApp {
    pub(crate) fn reactivate_colorsmudge_gates(
        &mut self,
        gates: crate::brush_editor::ColorSmudgeDirty,
    ) {
        if let Some(curves) = self.tools.colorsmudge_curves.as_deref_mut() {
            if gates.length {
                curves.smudge_rate.is_checked = true;
            }
            if gates.color_rate {
                curves.color_rate.is_checked = true;
            }
            if gates.radius {
                curves.smudge_radius.is_checked = true;
            }
        }
    }

    pub(crate) fn commit_tool_colorsmudge(
        &mut self,
        mut cs: crita_brush_engine::ColorSmudgeParams,
        gates: crate::brush_editor::ColorSmudgeDirty,
    ) {
        cs.krita_engine = true;
        self.tools.colorsmudge = Some(cs);
        self.brush_editor.colorsmudge = cs;
        self.brush_editor.colorsmudge_dirty = false;
        self.reactivate_colorsmudge_gates(gates);
    }

    fn liquify_settings_panel(&mut self, ui: &mut egui::Ui) {
        use crate::brush_editor::{liquify_mode_label, LiquifyItem, ToolSettingId};
        use crate::i18n::t;
        use crate::widgets::{checkbox_sm, select, slider_f32_unit, Unit};
        use crita_brush_engine::LiquifyMode;

        ui.add_space(4.0);
        ui.label(t("Liquify"));
        ui.separator();

        let exposed: Vec<LiquifyItem> = LiquifyItem::ALL
            .iter()
            .copied()
            .filter(|item| {
                self.brush_editor
                    .exposed
                    .is_exposed(ToolSettingId::Liquify(*item))
            })
            .collect();
        if exposed.is_empty() {
            ui.small(t("Toggle Liquify options in Advanced Tool Settings"));
        } else {
            let mode_options: Vec<(LiquifyMode, String)> = [
                LiquifyMode::Push,
                LiquifyMode::Expand,
                LiquifyMode::Pinch,
                LiquifyMode::PushLeft,
                LiquifyMode::PushRight,
                LiquifyMode::TwirlCw,
                LiquifyMode::TwirlCcw,
                LiquifyMode::Reconstruct,
                LiquifyMode::Smooth,
            ]
            .into_iter()
            .map(|m| (m, liquify_mode_label(m)))
            .collect();
            for item in exposed {
                match item {
                    LiquifyItem::Size => {
                        slider_f32_unit(
                            ui,
                            &mut self.tools.liquify.size,
                            1.0..=1000.0,
                            t("Size"),
                            Unit::Px,
                            0,
                            false,
                            true,
                        );
                    }
                    LiquifyItem::Mode => {
                        ui.horizontal(|ui| {
                            ui.label(t("Mode"));
                            select(
                                ui,
                                &mut self.tools.liquify.mode,
                                &mode_options,
                                "ts_liquify_mode",
                            );
                        });
                    }
                    LiquifyItem::Strength => {
                        slider_f32_unit(
                            ui,
                            &mut self.tools.liquify.strength,
                            0.0..=100.0,
                            t("Strength"),
                            Unit::Percent,
                            0,
                            false,
                            true,
                        );
                    }
                    LiquifyItem::SizePressure => {
                        checkbox_sm(
                            ui,
                            &mut self.tools.liquify.size_option.is_checked,
                            t(item.label()),
                        );
                    }
                    LiquifyItem::StrengthPressure => {
                        checkbox_sm(
                            ui,
                            &mut self.tools.liquify.strength_option.is_checked,
                            t(item.label()),
                        );
                    }
                    LiquifyItem::Hardness => {
                        slider_f32_unit(
                            ui,
                            &mut self.tools.liquify.hardness,
                            0.0..=100.0,
                            t("Hardness"),
                            Unit::Percent,
                            0,
                            false,
                            true,
                        );
                    }
                    LiquifyItem::AntiAliasing => {
                        checkbox_sm(
                            ui,
                            &mut self.tools.liquify.anti_aliasing,
                            t("Anti-aliasing"),
                        );
                    }
                    LiquifyItem::EditingArea => {
                        checkbox_sm(
                            ui,
                            &mut self.tools.liquify.only_refer_to_editing_area,
                            t("Only refer to editing area"),
                        );
                    }
                }
            }
        }

        if matches!(
            self.tools.liquify.mode,
            LiquifyMode::Smooth | LiquifyMode::Reconstruct
        ) && self.liquify_session.as_ref().is_none_or(|s| s.is_empty())
        {
            ui.small(t(
                "No active deformation to smooth/reconstruct — deform first before Apply.",
            ));
        }

        let session_open = self.liquify_session.is_some();
        ui.horizontal(|ui| {
            if Button::new(t("Apply"))
                .enabled(session_open)
                .show(ui)
                .clicked()
            {
                self.commit_liquify_session();
            }
            if Button::new(t("Reset"))
                .enabled(session_open)
                .show(ui)
                .clicked()
            {
                self.reset_liquify_session();
            }
            if Button::new(t("Cancel"))
                .enabled(session_open)
                .show(ui)
                .clicked()
            {
                self.cancel_liquify_session();
            }
        });
    }

    pub(crate) fn tool_settings_panel(&mut self, ui: &mut egui::Ui) {
        if self.tools.engine_id == "deformbrush" {
            self.liquify_settings_panel(ui);
            return;
        }
        if self.tools.engine_id != "defaultbrush" && self.tools.engine_id != "colorsmudge" {
            ui.label(crate::i18n::t("No editable parameters for this engine yet"));
            return;
        }
        let is_colorsmudge = self.tools.engine_id == "colorsmudge";
        ui.add_space(4.0);
        ui.label(crate::i18n::t("Tool Settings"));
        ui.separator();
        if is_colorsmudge {
            if let Some(notice) = &self.preset_strategy_notice {
                ui.label(
                    egui::RichText::new(notice)
                        .small()
                        .strong()
                        .color(egui::Color32::from_rgb(205, 125, 20)),
                );
            }
            if is_pure_blender(&self.tools) {
                ui.label(
                    egui::RichText::new(crate::i18n::t(
                        "Pure blender: drags existing canvas ink (Color Rate off/0). Raise Color Rate below to deposit new colour.",
                    ))
                    .small()
                    .color(egui::Color32::from_rgb(180, 110, 25)),
                );
            }
        }
        // CSP flow: Advanced Tool Settings marks options with an eye; those
        // appear here, in a fixed order, as compact controls.
        use crate::brush_editor::OptionId;
        let mut opt_changed = false;
        for id in OptionId::ALL {
            if !self
                .brush_editor
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::General(id))
            {
                continue;
            }
            match id {
                OptionId::Size => {
                    // Same range/scale as Brush Tip -> Diameter (both edit
                    // `opts.size`) so the two never disagree above 120 px.
                    crate::widgets::slider_f32_unit(
                        ui,
                        &mut self.brush_editor.opts.size,
                        1.0..=1000.0,
                        crate::i18n::t("Brush size"),
                        crate::widgets::Unit::Px,
                        2,
                        true,
                        true,
                    );
                }
                OptionId::Opacity => {
                    // Both Tool Settings and Advanced Tool Settings -> General ->
                    // Opacity mirror the same `opts.opacity` (0..=1, shown as a
                    // 0..100 % control), exactly like the General panel in
                    // dynamics_tab. `opacity_option.strength` stays at 1.0 (see
                    // params.rs) so the curve never attenuates opacity twice.
                    let mut v = self.brush_editor.opts.opacity * 100.0;
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut v,
                        0.0..=100.0,
                        crate::i18n::t("Opacity %"),
                        crate::widgets::Unit::Percent,
                        0,
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.opacity = (v / 100.0).clamp(0.0, 1.0);
                    }
                }
                OptionId::Flow => {
                    let mut v = (self.brush_editor.opts.flow_option.strength * 100.0) as f32;
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut v,
                        0.0..=100.0,
                        crate::i18n::t("Flow %"),
                        crate::widgets::Unit::Percent,
                        0,
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.flow_option.strength = f64::from(v / 100.0);
                    }
                }
                OptionId::Spacing => {
                    // Same unit as the Brush Tip field and Krita: a decimal
                    // fraction of the diameter (0.02 = 2 %, 1.00 = 100 %).
                    // Non-linear bar (see brush_editor::spacing_slider).
                    crate::brush_editor::spacing_slider(
                        ui,
                        &mut self.brush_editor.opts.spacing,
                        &crate::i18n::t("Spacing"),
                    );
                }
                OptionId::Rotation => {
                    let mut deg = self.brush_editor.opts.tip.angle.to_degrees();
                    if crate::widgets::slider_f32_unit(
                        ui,
                        &mut deg,
                        -180.0..=180.0,
                        crate::i18n::t("Angle °"),
                        crate::widgets::Unit::Degrees,
                        0,
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.tip.angle = deg.to_radians();
                        opt_changed = true;
                    }
                }
                OptionId::Ratio => {
                    let mut v = self.brush_editor.opts.ratio_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=1.0,
                        crate::i18n::t("Ratio"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.ratio_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Softness => {
                    let mut v = self.brush_editor.opts.softness_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=1.0,
                        crate::i18n::t("Softness"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.softness_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Sharpness => {
                    let mut v = self.brush_editor.opts.sharpness_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=1.0,
                        crate::i18n::t("Sharpness"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.sharpness_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Scatter => {
                    let mut v = self.brush_editor.opts.scatter_option.strength as f32;
                    if crate::widgets::slider_f32(
                        ui,
                        &mut v,
                        0.0..=5.0,
                        crate::i18n::t("Scatter"),
                        false,
                        true,
                    ) {
                        self.brush_editor.opts.scatter_option.strength = f64::from(v);
                        opt_changed = true;
                    }
                }
                OptionId::Mirror => {
                    ui.horizontal(|ui| {
                        ui.label(crate::i18n::t("Mirror"));
                        opt_changed |= crate::widgets::checkbox_salted(
                            ui,
                            &mut self.brush_editor.opts.mirror_option.enable_horizontal,
                            "H",
                            Some(craft::theme::ControlSize::Sm),
                            Some("ts-mirror-h"),
                        );
                        opt_changed |= crate::widgets::checkbox_salted(
                            ui,
                            &mut self.brush_editor.opts.mirror_option.enable_vertical,
                            "V",
                            Some(craft::theme::ControlSize::Sm),
                            Some("ts-mirror-v"),
                        );
                    });
                }
            }
        }
        let _ = opt_changed;
        // Color section mirror: items marked with the "eye" in Advanced Tool
        // Settings appear here. Compact enable toggles (the same on/off flag
        // the tree edits), so the eye is functional; mode-only items show a
        // label since they have no enable flag.
        use crate::brush_editor::ColorItem;
        let mut color_changed = false;
        for item in ColorItem::ALL {
            if !self
                .brush_editor
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::Color(item))
            {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(crate::i18n::t(item.label()));
                if item.is_checkable() {
                    let mut on = item.is_enabled(&self.brush_editor.opts);
                    if crate::widgets::checkbox_salted(
                        ui,
                        &mut on,
                        "",
                        Some(craft::theme::ControlSize::Sm),
                        Some(&format!("ts-color-{}", item.label())),
                    ) {
                        item.set_enabled(&mut self.brush_editor.opts, on);
                        color_changed = true;
                    }
                } else {
                    // Mode-only items: real compact selectors (not just text).
                    use crate::brush_editor::ColorItem as CI;
                    use crita_brush_engine::{ColorMixMode, PaintingMode, SourceMode};
                    let cd = &mut self.brush_editor.opts.color_dynamics;
                    match item {
                        CI::PaintingMode => {
                            let locked = self.brush_editor.opts.masked_brush.enabled
                                && self.brush_editor.opts.masked_brush.behavior
                                    == crita_brush_engine::MaskingBehavior::Krita;
                            let mut mode = cd.painting_mode;
                            ui.add_enabled_ui(!locked, |ui| {
                                crate::widgets::select(
                                    ui,
                                    &mut mode,
                                    &[
                                        (PaintingMode::BuildUp, crate::i18n::t("Build up")),
                                        (PaintingMode::Wash, crate::i18n::t("Wash")),
                                    ],
                                    "ts_painting_mode",
                                );
                            });
                            if mode != cd.painting_mode {
                                cd.painting_mode = mode;
                                color_changed = true;
                            }
                        }
                        CI::Source => {
                            let mut sm = cd.source_mode;
                            let src_label = |m: SourceMode| match m {
                                SourceMode::PlainColor => crate::i18n::t("Plain"),
                                SourceMode::Gradient => crate::i18n::t("Gradient"),
                                SourceMode::UniformRandom => crate::i18n::t("Uniform Random"),
                                SourceMode::TotalRandom => crate::i18n::t("Total Random"),
                                SourceMode::Pattern => crate::i18n::t("Pattern"),
                                SourceMode::LockedPattern => crate::i18n::t("Locked Pattern"),
                            };
                            crate::widgets::select(
                                ui,
                                &mut sm,
                                &[
                                    (SourceMode::PlainColor, src_label(SourceMode::PlainColor)),
                                    (SourceMode::Gradient, src_label(SourceMode::Gradient)),
                                    (
                                        SourceMode::UniformRandom,
                                        src_label(SourceMode::UniformRandom),
                                    ),
                                    (SourceMode::TotalRandom, src_label(SourceMode::TotalRandom)),
                                    (SourceMode::Pattern, src_label(SourceMode::Pattern)),
                                    (
                                        SourceMode::LockedPattern,
                                        src_label(SourceMode::LockedPattern),
                                    ),
                                ],
                                "ts_source_mode",
                            );
                            if sm != cd.source_mode {
                                cd.source_mode = sm;
                                color_changed = true;
                            }
                        }
                        CI::ColorMixing => {
                            let mut cm = self.brush_editor.opts.color_mix_mode;
                            crate::widgets::select(
                                ui,
                                &mut cm,
                                &[
                                    (ColorMixMode::None, crate::i18n::t("None")),
                                    (ColorMixMode::Spectral, crate::i18n::t("Spectral (K-M)")),
                                    (ColorMixMode::Pbm, crate::i18n::t("Pigment-Based Mixing")),
                                ],
                                "ts_color_mix",
                            );
                            self.brush_editor.opts.color_mix_mode = cm;
                            color_changed = true;
                        }
                        _ => {
                            ui.small(crate::i18n::t("(mode)"));
                        }
                    }
                }
            });
        }
        if color_changed {
            opt_changed = true;
        }
        // Masked Brush mirror: the `Enabled` toggle + any sub-items marked with
        // the "eye" in Advanced Tool Settings. Compact controls edit
        // `opts.masked_brush` exactly like the tree, so live preview still works
        // through the normal set_brush flow.
        {
            use crate::brush_editor::MaskedItem;
            use crita_brush_engine::MaskingCompositeOp;
            let mut masked_changed = false;
            if self
                .brush_editor
                .exposed
                .is_exposed(crate::brush_editor::ToolSettingId::MaskedEnabled)
            {
                ui.horizontal(|ui| {
                    if crate::widgets::checkbox_sm(
                        ui,
                        &mut self.brush_editor.opts.masked_brush.enabled,
                        crate::i18n::t("Masked Brush"),
                    ) {
                        masked_changed = true;
                    }
                });
            }
            for item in MaskedItem::ALL {
                if !self
                    .brush_editor
                    .exposed
                    .is_exposed(crate::brush_editor::ToolSettingId::Masked(item))
                {
                    continue;
                }
                let mb = &mut self.brush_editor.opts.masked_brush;
                match item {
                    MaskedItem::BrushTip => {
                        // Behavior (Krita vs CSP/Photoshop) — compact.
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::t("Behavior"));
                            let mut beh = mb.behavior;
                            crate::widgets::select(
                                ui,
                                &mut beh,
                                &[
                                    (
                                        crita_brush_engine::MaskingBehavior::Krita,
                                        crate::i18n::t("Krita (Mask)"),
                                    ),
                                    (
                                        crita_brush_engine::MaskingBehavior::CspPhotoshop,
                                        crate::i18n::t("CSP / Photoshop (Dual)"),
                                    ),
                                ],
                                "ts_masked_behavior",
                            );
                            if beh != mb.behavior {
                                mb.behavior = beh;
                                masked_changed = true;
                            }
                        });
                        // Masked spacing.
                        if crate::widgets::slider_f32(
                            ui,
                            &mut mb.spacing,
                            0.02..=10.0,
                            crate::i18n::t("Masked Spacing"),
                            false,
                            true,
                        ) {
                            masked_changed = true;
                        }
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::t("Masked Blending"));
                            let mut op = mb.composite_op;
                            let options: Vec<_> = MaskingCompositeOp::ALL
                                .iter()
                                .map(|m| (*m, crate::i18n::t(m.label())))
                                .collect();
                            crate::widgets::select(ui, &mut op, &options, "ts_masked_op");
                            if op != mb.composite_op {
                                mb.composite_op = op;
                                masked_changed = true;
                            }
                        });
                    }
                    MaskedItem::Opacity => {
                        // Single control = the option Strength (the same value
                        // the editor edits). No separate base opacity field.
                        let mut pct = mb.opacity * 100.0;
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut pct,
                            0.0..=100.0,
                            crate::i18n::t("Masked Opacity %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            mb.opacity = pct / 100.0;
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Flow => {
                        let mut pct = mb.flow * 100.0;
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut pct,
                            0.0..=100.0,
                            crate::i18n::t("Masked Flow %"),
                            crate::widgets::Unit::Percent,
                            0,
                            false,
                            true,
                        ) {
                            mb.flow = pct / 100.0;
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Size => {
                        if crate::widgets::checkbox_sm(
                            ui,
                            &mut mb.use_master_size,
                            crate::i18n::t("Use master size"),
                        ) {
                            masked_changed = true;
                        }
                        // Own vertical block, disabled while the master size wins.
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut mb.size,
                            1.0..=500.0,
                            crate::i18n::t("Masked Size"),
                            crate::widgets::Unit::Px,
                            2,
                            false,
                            !mb.use_master_size,
                        ) {
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Ratio => {
                        if crate::widgets::slider_f32(
                            ui,
                            &mut mb.tip.ratio,
                            0.0..=1.0,
                            crate::i18n::t("Masked Ratio"),
                            false,
                            true,
                        ) {
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Rotation => {
                        let mut deg = mb.tip.angle.to_degrees();
                        if crate::widgets::slider_f32_unit(
                            ui,
                            &mut deg,
                            -180.0..=180.0,
                            crate::i18n::t("Masked Angle °"),
                            crate::widgets::Unit::Degrees,
                            0,
                            false,
                            true,
                        ) {
                            mb.tip.angle = deg.to_radians();
                            masked_changed = true;
                        }
                    }
                    MaskedItem::Mirror => {
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::t("Masked Mirror"));
                            if crate::widgets::checkbox_salted(
                                ui,
                                &mut mb.mirror_option.enable_horizontal,
                                "H",
                                Some(craft::theme::ControlSize::Sm),
                                Some("ts-masked-mirror-h"),
                            ) {
                                masked_changed = true;
                            }
                            if crate::widgets::checkbox_salted(
                                ui,
                                &mut mb.mirror_option.enable_vertical,
                                "V",
                                Some(craft::theme::ControlSize::Sm),
                                Some("ts-masked-mirror-v"),
                            ) {
                                masked_changed = true;
                            }
                        });
                    }
                    MaskedItem::Scatter => {
                        let mut amt = mb.scatter_option.strength as f32;
                        if crate::widgets::slider_f32(
                            ui,
                            &mut amt,
                            0.0..=5.0,
                            crate::i18n::t("Masked Scatter"),
                            false,
                            true,
                        ) {
                            mb.scatter_option.strength = amt as f64;
                            masked_changed = true;
                        }
                    }
                }
            }
            if masked_changed {
                // Behavior/Enabled edits from Tool Settings must re-evaluate the
                // Painting Mode lock (Krita → Wash).
                self.brush_editor.sync_painting_mode_lock();
                opt_changed = true;
            }
        }
        // Texture mirror (eye in the Texture section).
        if self
            .brush_editor
            .exposed
            .is_exposed(crate::brush_editor::ToolSettingId::Texture)
        {
            use crita_brush_engine::TexturePattern;
            let tex = &mut self.brush_editor.opts.texture;
            let mut tex_changed = false;
            ui.horizontal(|ui| {
                if crate::widgets::checkbox_sm(ui, &mut tex.enabled, crate::i18n::t("Texture")) {
                    tex_changed = true;
                }
            });
            ui.add_enabled_ui(tex.enabled, |ui| {
                let mut pat = tex.pattern;
                let p_label = |m: TexturePattern| match m {
                    TexturePattern::Checker => crate::i18n::t("Checker"),
                    TexturePattern::Dots => crate::i18n::t("Dots"),
                    TexturePattern::Noise => crate::i18n::t("Noise"),
                };
                crate::widgets::select(
                    ui,
                    &mut pat,
                    &[
                        (TexturePattern::Checker, p_label(TexturePattern::Checker)),
                        (TexturePattern::Dots, p_label(TexturePattern::Dots)),
                        (TexturePattern::Noise, p_label(TexturePattern::Noise)),
                    ],
                    "ts_texture_pattern",
                );
                if pat != tex.pattern {
                    tex.pattern = pat;
                    tex_changed = true;
                }
                let mut strength = tex.strength * 100.0;
                if crate::widgets::slider_f32_unit(
                    ui,
                    &mut strength,
                    0.0..=100.0,
                    crate::i18n::t("Strength %"),
                    crate::widgets::Unit::Percent,
                    0,
                    false,
                    true,
                ) {
                    tex.strength = strength / 100.0;
                    tex_changed = true;
                }
            });
            if tex_changed {
                opt_changed = true;
            }
        }
        // Stabilization mirror (eye in the Stabilization section).
        if self
            .brush_editor
            .exposed
            .is_exposed(crate::brush_editor::ToolSettingId::Stabilization)
        {
            use crita_brush_engine::StabilizationMode;
            let st = &mut self.brush_editor.opts.stabilization;
            let mut st_changed = false;
            let options: Vec<_> = [
                StabilizationMode::None,
                StabilizationMode::Basic,
                StabilizationMode::Weighted,
                StabilizationMode::Stabilizer,
                StabilizationMode::Pixel,
            ]
            .into_iter()
            .map(|mode| (mode, mode.name().to_string()))
            .collect();
            if crate::widgets::select(ui, &mut st.mode, &options, "ts_stabilization_mode") {
                st_changed = true;
            }
            if st_changed {
                opt_changed = true;
            }
        }
        // Color Smudge mirrors: only the rows whose eye is on in Advanced Tool
        // Settings appear here, so the panel stays clean (by default just Size
        // and Opacity from the General section).
        if is_colorsmudge {
            let exposed: Vec<_> = crate::brush_editor::SmudgeItem::ALL
                .iter()
                .copied()
                .filter(|item| {
                    self.brush_editor
                        .exposed
                        .is_exposed(crate::brush_editor::ToolSettingId::Smudge(*item))
                })
                .collect();
            if exposed.is_empty() {
                ui.small(crate::i18n::t(
                    "Toggle Color Smudge options in Advanced Tool Settings",
                ));
            } else {
                use crita_brush_engine::SmudgeMode;
                let text = ui.visuals().text_color();
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(crate::i18n::t("Color Smudge"))
                        .color(text)
                        .strong(),
                );
                let mut cs =
                    self.tools
                        .colorsmudge
                        .unwrap_or(crita_brush_engine::ColorSmudgeParams {
                            krita_engine: true,
                            ..Default::default()
                        });
                let mut changed = false;
                let mut gates = crate::brush_editor::ColorSmudgeDirty::default();
                for item in exposed {
                    match item {
                        crate::brush_editor::SmudgeItem::Mode => {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(crate::i18n::t("Mode")).color(text));
                                let mut mode = cs.mode;
                                crate::widgets::select(
                                    ui,
                                    &mut mode,
                                    &[
                                        (SmudgeMode::Smearing, crate::i18n::t("Smearing")),
                                        (SmudgeMode::Dulling, crate::i18n::t("Dulling")),
                                    ],
                                    "ts_cs_mode",
                                );
                                if mode != cs.mode {
                                    cs.mode = mode;
                                    changed = true;
                                }
                            });
                        }
                        crate::brush_editor::SmudgeItem::Engine => {
                            changed |= crate::widgets::checkbox_sm(
                                ui,
                                &mut cs.use_new_engine,
                                crate::i18n::t("Use New Engine"),
                            );
                        }
                        crate::brush_editor::SmudgeItem::SmearAlpha => {
                            changed |= crate::widgets::checkbox_sm(
                                ui,
                                &mut cs.smear_alpha,
                                crate::i18n::t("Smear Alpha"),
                            );
                        }
                        crate::brush_editor::SmudgeItem::Length => {
                            if crate::widgets::slider_f32(
                                ui,
                                &mut cs.smudge_rate,
                                0.0..=1.0,
                                crate::i18n::t("Smudge Length"),
                                false,
                                true,
                            ) {
                                cs.max_smudge_rate = cs.smudge_rate;
                                gates.length = true;
                                changed = true;
                            }
                        }
                        crate::brush_editor::SmudgeItem::ColorRate => {
                            if crate::widgets::slider_f32(
                                ui,
                                &mut cs.color_rate,
                                0.0..=1.0,
                                crate::i18n::t("Color Rate"),
                                false,
                                true,
                            ) {
                                gates.color_rate = true;
                                changed = true;
                            }
                        }
                        crate::brush_editor::SmudgeItem::Radius => {
                            let max = if cs.use_new_engine { 1.0 } else { 3.0 };
                            if crate::widgets::slider_f32(
                                ui,
                                &mut cs.smudge_radius,
                                0.0..=max,
                                crate::i18n::t("Smudge Radius"),
                                false,
                                true,
                            ) {
                                gates.radius = true;
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    self.commit_tool_colorsmudge(cs, gates);
                }
            }
        }
        let _ = opt_changed;
        ui.add_space(6.0);
        ui.label(crate::i18n::t(
            "More options in the Advanced Tool Settings tab",
        ));
        ui.add_space(6.0);

        // Document: a separate, visually delimited block below the tool
        // settings (preset + history).
        ui.add_space(8.0);
        ui.separator();
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.label(egui::RichText::new(crate::i18n::t("Document")).strong());
            let mut chosen = self.doc;
            let options: Vec<_> = DocPreset::ALL
                .iter()
                .map(|p| (*p, p.label().to_string()))
                .collect();
            crate::widgets::select(ui, &mut chosen, &options, "doc_preset");
            if chosen != self.doc {
                self.dispatch(AppCommand::SetDocPreset(chosen));
            }
            ui.horizontal(|ui| {
                if ui.button(crate::i18n::t("Undo")).clicked() {
                    self.dispatch(AppCommand::Undo);
                }
                if ui.button(crate::i18n::t("Redo")).clicked() {
                    self.dispatch(AppCommand::Redo);
                }
                if ui.button(crate::i18n::t("Clear")).clicked() {
                    self.dispatch(AppCommand::ClearCanvas);
                }
            });
        });

        // Diagnostics: tucked away so it does not clutter the artist's flow.
        ui.add_space(4.0);
        egui::CollapsingHeader::new(crate::i18n::t("Diagnostics"))
            .default_open(false)
            .show(ui, |ui| {
                if ui
                    .button(crate::i18n::t("Save diagnostic dump"))
                    .on_hover_text(crate::i18n::t(
                        "Writes the canvas and window pixels to target/tmp",
                    ))
                    .clicked()
                {
                    self.dispatch(AppCommand::SaveDiagnosticDump);
                }
            });
    }
}
