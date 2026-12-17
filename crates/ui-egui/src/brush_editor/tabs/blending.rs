//! The `Blending Mode` panel of the brush editor (Krita's `CompositeOp`
//! selector), rendered with `craft` widgets.
//!
//! Layout (Krita's Brush Editor, below Brush Tip):
//! - header: `Selected: <mode>` and an `Eraser` toggle (restores the previous
//!   non-Erase mode when switched off);
//! - a compact search field over the mode names;
//! - `Available Blending Modes`, grouped by [`BlendCategory`]: `Favorites` open
//!   by default and the others collapsible, each a list of selectable rows.

use craft::theme::ControlSize;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props as _, Show as _, Sizing};
use craft::ui::text::TextField;
use crita_brush_engine::{BlendCategory, BrushCompositeOp, PaintingMode};
use eframe::egui;

use crate::brush_editor::BrushEditor;
use crate::i18n::t;

impl BrushEditor {
    pub(crate) fn blending_mode_panel(&mut self, ui: &mut egui::Ui) {
        let current = self.opts.composite_op;
        ui.horizontal(|ui| {
            ui.label(format!("{}: {}", t("Selected"), t(current.label())));
            // The Eraser toggle: toggles between `Erase` and the last non-Erase
            // mode (Krita keeps the previous mode for a one-click restore).
            let is_erase = current == BrushCompositeOp::Erase;
            let out = Button::new(t("Eraser"))
                .selected(is_erase)
                .size(ControlSize::Sm)
                .show(ui);
            if out.clicked() {
                if is_erase {
                    self.opts.composite_op = self.last_non_erase_blend;
                } else {
                    self.last_non_erase_blend = current;
                    self.opts.composite_op = BrushCompositeOp::Erase;
                }
                self.sync_painting_mode_to_blend();
            }
        });
        // Compact search over the mode names.
        let mut filter = std::mem::take(&mut self.blend_filter);
        TextField::search(t("Search blending modes"), Bind::bound(&mut filter))
            .sizing(Sizing::FillWidth)
            .show(ui);
        self.blend_filter = filter;
        ui.separator();
        ui.label(egui::RichText::new(t("Available Blending Modes")).strong());

        let filter = self.blend_filter.trim().to_ascii_lowercase();
        let matches = |op: BrushCompositeOp| {
            filter.is_empty() || op.label().to_ascii_lowercase().contains(&filter)
        };
        let mut chosen: Option<BrushCompositeOp> = None;
        egui::ScrollArea::vertical()
            .id_salt("blend-modes-scroll")
            .max_height(340.0)
            .show(ui, |ui| {
                for cat in BlendCategory::ALL {
                    let mut ops: Vec<BrushCompositeOp> = BrushCompositeOp::ALL
                        .iter()
                        .copied()
                        .filter(|op| op.category() == cat && matches(*op))
                        .collect();
                    if ops.is_empty() {
                        continue;
                    }
                    // Favourites list alphabetically, like Krita's panel.
                    ops.sort_by_key(|op| op.label());
                    let open = self.blend_open.contains(&cat);
                    // A filter makes every matching group visible.
                    let header_open = if filter.is_empty() { open } else { true };
                    if ui
                        .selectable_label(
                            header_open,
                            format!("{} ({})", t(cat.label()), ops.len()),
                        )
                        .clicked()
                    {
                        if open {
                            self.blend_open.remove(&cat);
                        } else {
                            self.blend_open.insert(cat);
                        }
                    }
                    if !header_open {
                        continue;
                    }
                    for op in ops {
                        if ui.selectable_label(op == current, t(op.label())).clicked() {
                            chosen = Some(op);
                        }
                    }
                }
            });
        if let Some(op) = chosen {
            self.opts.composite_op = op;
            if op != BrushCompositeOp::Erase {
                self.last_non_erase_blend = op;
            }
            self.sync_painting_mode_to_blend();
        }
    }

    /// Keeps the painting mode coherent with the blending mode: choosing a
    /// visible blend while `PaintingMode::Erase` was active (e.g. from a preset)
    /// switches back to the previous painting mode so the new blend shows;
    /// choosing `Erase` keeps the erase path.
    fn sync_painting_mode_to_blend(&mut self) {
        let erase_blend = self.opts.composite_op == BrushCompositeOp::Erase;
        let erasing = self.opts.color_dynamics.painting_mode.is_erase();
        if !erase_blend && erasing {
            self.opts.color_dynamics.painting_mode =
                self.saved_painting_mode.unwrap_or(PaintingMode::BuildUp);
        }
    }
}
