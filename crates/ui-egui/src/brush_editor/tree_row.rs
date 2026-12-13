//! A reusable tree row for the brush editor's General / Color / Masked Brush
//! sections: (1) an eye-icon visibility toggle (show in Tool Settings), (2) an
//! on/off checkbox (or an aligned empty gap for non-checkable rows), and (3) a
//! selectable label. One helper keeps every section visually identical.

use eframe::egui;

/// What the row did this frame.
#[derive(Default)]
pub struct TreeRowOut {
    pub exposed_changed: bool,
    pub toggle_changed: bool,
    pub clicked: bool,
}

/// Draws one tree row.
///
/// - `exposed`: the "show in Tool Settings" eye (column 1). A small button
///   painted as an eye icon (CSP-style), with an AccessKit label
///   `"Show <item> in Tool Settings"`. ALWAYS clickable, even when the row's
///   dynamics are disabled (like the Color section).
/// - `checkable`: `Some(&mut on)` for rows with a real on/off flag, `None` for
///   mode-only rows (reserves the exact checkbox width with empty space — no
///   misleading greyed `[✓]`).
/// - `checked`: whether the row is currently enabled (drives label contrast).
/// - `selected`: whether this row is the active editor target.
#[allow(clippy::too_many_arguments)] // a row needs eye + toggle + label state together
pub fn tree_row(
    ui: &mut egui::Ui,
    exposed: &mut bool,
    checkable: Option<&mut bool>,
    checked: bool,
    label: &str,
    selected: bool,
    item_name: &str,
    toggle_enabled: bool,
) -> TreeRowOut {
    let mut out = TreeRowOut::default();
    ui.horizontal(|ui| {
        // Column 1: eye icon (vector, not a font glyph).
        let side = ui.spacing().interact_size.y;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
        let active = *exposed;
        let painter = ui.painter();
        let ink = ui.visuals().text_color();
        let col = if active {
            ui.visuals().selection.stroke.color
        } else {
            ink.gamma_multiply(0.55)
        };
        // Eye outline: two arcs approximated by a lens shape + a pupil dot.
        let c = rect.center();
        let w = side * 0.36;
        let h = side * 0.22;
        let lt = egui::pos2(c.x - w, c.y);
        let rt = egui::pos2(c.x + w, c.y);
        let top = egui::pos2(c.x, c.y - h);
        let bot = egui::pos2(c.x, c.y + h);
        let stroke = egui::Stroke::new(1.4, col);
        // Simple almond: two quadratic-ish strokes drawn as short polylines.
        let mut upper = Vec::new();
        let mut lower = Vec::new();
        for i in 0..=8 {
            let t = i as f32 / 8.0;
            let x = lt.x + (rt.x - lt.x) * t;
            let y_arc = 4.0 * h * t * (1.0 - t); // parabola through top
            upper.push(egui::pos2(x, c.y - y_arc));
            lower.push(egui::pos2(x, c.y + y_arc));
        }
        painter.add(egui::Shape::line(upper, stroke));
        painter.add(egui::Shape::line(lower, stroke));
        if active {
            painter.circle_filled(c, side * 0.11, col);
        } else {
            // Hidden: a subtle slash across the eye.
            painter.line_segment(
                [egui::pos2(lt.x, bot.y), egui::pos2(rt.x, top.y)],
                egui::Stroke::new(1.2, ink.gamma_multiply(0.45)),
            );
        }
        if resp.clicked() {
            *exposed = !*exposed;
            out.exposed_changed = true;
        }
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::CheckBox,
                true,
                format!("Show {item_name} in Tool Settings"),
            )
        });
        resp.on_hover_text(crate::i18n::t("Show in Tool Settings"));

        // Column 2: on/off toggle or an aligned empty gap.
        match checkable {
            Some(on) => {
                let mut v = *on;
                let changed = ui
                    .add_enabled_ui(toggle_enabled, |ui| ui.checkbox(&mut v, "").changed())
                    .inner;
                if changed {
                    *on = v;
                    out.toggle_changed = true;
                }
            }
            None => {
                let gap = ui.spacing().interact_size.y + ui.spacing().item_spacing.x;
                ui.add_space(gap);
            }
        }

        // Column 3: selectable label with readable contrast.
        let ink = ui.visuals().text_color();
        let text = if checked {
            egui::RichText::new(label).color(ink)
        } else {
            egui::RichText::new(label).color(ink.gamma_multiply(0.65))
        };
        if ui.selectable_label(selected, text).clicked() {
            out.clicked = true;
        }
    });
    out
}
