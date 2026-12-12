//! Texture and Masked Brush sections of the brush editor.

use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::i18n::t;

impl BrushEditor {
    pub(crate) fn texture_ui(&mut self, ui: &mut egui::Ui) {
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

    pub(crate) fn masked_ui(&mut self, ui: &mut egui::Ui) {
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
}
