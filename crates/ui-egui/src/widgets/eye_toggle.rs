//! `EyeToggle`: a compact, vector eye button that toggles whether a setting is
//! mirrored into the Tool Settings panel (CSP-style "eye"). It is always
//! clickable regardless of the option's enabled state, and exposes itself to
//! AccessKit as a checkbox labelled `"Show <item> in Tool Settings"` so headless
//! tests can find and click it.
//!
//! Used by every brush-editor tree row (General/Color/Masked), the Masked Brush
//! `Enabled` row, and the Texture / Stabilization section headers — one
//! component, no duplicated drawing.

use eframe::egui;

use crate::brush_editor::options::{ExposedSettings, ToolSettingId};

/// Where the eye's boolean lives.
enum EyeSrc<'a> {
    /// A loose `&mut bool`.
    Flag(&'a mut bool),
    /// A key into the shared [`ExposedSettings`] registry.
    Setting(&'a mut ExposedSettings, ToolSettingId),
}

/// A toggle button (true = exposed in Tool Settings).
pub struct EyeToggle<'a> {
    src: EyeSrc<'a>,
    item_name: &'a str,
}

impl<'a> EyeToggle<'a> {
    /// Bind to a loose boolean (used for ad-hoc flags).
    pub fn new(flag: &'a mut bool, item_name: &'a str) -> Self {
        EyeToggle {
            src: EyeSrc::Flag(flag),
            item_name,
        }
    }

    /// Bind to the shared visibility registry by id.
    pub fn setting(set: &'a mut ExposedSettings, id: ToolSettingId, item_name: &'a str) -> Self {
        EyeToggle {
            src: EyeSrc::Setting(set, id),
            item_name,
        }
    }
}

impl egui::Widget for EyeToggle<'_> {
    fn ui(mut self, ui: &mut egui::Ui) -> egui::Response {
        let side = ui.spacing().interact_size.y;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
        let active = match &self.src {
            EyeSrc::Flag(f) => **f,
            EyeSrc::Setting(s, id) => s.is_exposed(*id),
        };
        let painter = ui.painter();
        let ink = ui.visuals().text_color();
        let col = if active {
            ui.visuals().selection.stroke.color
        } else {
            ink.gamma_multiply(0.55)
        };
        // Eye outline: an almond (two parabola arcs) + a pupil dot when active,
        // a slash when hidden.
        let c = rect.center();
        let w = side * 0.36;
        let h = side * 0.22;
        let lt = egui::pos2(c.x - w, c.y);
        let rt = egui::pos2(c.x + w, c.y);
        let top = egui::pos2(c.x, c.y - h);
        let bot = egui::pos2(c.x, c.y + h);
        let stroke = egui::Stroke::new(1.4, col);
        let mut upper = Vec::new();
        let mut lower = Vec::new();
        for i in 0..=8 {
            let t = i as f32 / 8.0;
            let x = lt.x + (rt.x - lt.x) * t;
            let y_arc = 4.0 * h * t * (1.0 - t);
            upper.push(egui::pos2(x, c.y - y_arc));
            lower.push(egui::pos2(x, c.y + y_arc));
        }
        painter.add(egui::Shape::line(upper, stroke));
        painter.add(egui::Shape::line(lower, stroke));
        if active {
            painter.circle_filled(c, side * 0.11, col);
        } else {
            painter.line_segment(
                [egui::pos2(lt.x, bot.y), egui::pos2(rt.x, top.y)],
                egui::Stroke::new(1.2, ink.gamma_multiply(0.45)),
            );
        }
        if resp.clicked() {
            match &mut self.src {
                EyeSrc::Flag(f) => **f = !**f,
                EyeSrc::Setting(s, id) => s.toggle(*id),
            }
        }
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::CheckBox,
                true,
                format!("Show {} in Tool Settings", self.item_name),
            )
        });
        resp.on_hover_text(crate::i18n::t("Show in Tool Settings"))
    }
}
