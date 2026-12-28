//! Layer-stack integration and Layers dock panel body (ADR-0028 S2).
//! Painting targets `document.active` layer's `Image`; `app.canvas` is the
//! display mirror recomposited over dirty rects only (never full frames per
//! segment). Every layer-tree mutation in the widget goes through
//! `AppCommand`/`dispatch` (ADR-0026 rule 3).

use super::commands::AppCommand;
use super::state::dirty_to_rect;
use super::state::CritaApp;
use crate::canvas::DirtyRect;

fn layer_views<'a>(doc: &'a crita_engine::Document) -> Vec<crita_render::LayerView<'a>> {
    doc.layers
        .iter()
        .map(|l| crita_render::LayerView {
            image: &l.image,
            opacity: l.opacity,
            visible: l.visible,
            blend: match l.blend_mode {
                crita_engine::LayerBlendMode::Normal => crita_render::LayerBlend::Normal,
                crita_engine::LayerBlendMode::Multiply => crita_render::LayerBlend::Multiply,
            },
        })
        .collect()
}

impl CritaApp {
    /// Recomposes the display mirror `self.canvas` over `rect` (inclusive,
    /// document pixels) from the current layer stack, and marks that region
    /// damaged for display upload.
    pub(crate) fn recompose_display_rect(&mut self, rect: crita_engine::Rect) {
        let (w, h) = (self.canvas.width as i32, self.canvas.height as i32);
        let x0 = rect.min[0].clamp(0, w);
        let y0 = rect.min[1].clamp(0, h);
        let x1 = (rect.max[0] + 1).clamp(0, w);
        let y1 = (rect.max[1] + 1).clamp(0, h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let views = layer_views(&self.document);
        let t0 = std::time::Instant::now();
        crita_render::composite_layers_rect(
            &views,
            &mut self.canvas,
            crita_render::PixelRect::new(x0, y0, x1, y1),
        );
        self.comp_ms_window += t0.elapsed().as_secs_f64() * 1e3;
        self.canvas_damage.mark(DirtyRect {
            min: [x0 as usize, y0 as usize],
            max: [(x1 - 1) as usize, (y1 - 1) as usize],
        });
    }

    pub(crate) fn recompose_display_dirty(&mut self, rect: DirtyRect) {
        self.recompose_display_rect(dirty_to_rect(rect));
    }

    pub(crate) fn recompose_display_full(&mut self) {
        let (w, h) = (self.canvas.width, self.canvas.height);
        let views = layer_views(&self.document);
        let t0 = std::time::Instant::now();
        crita_render::composite_layers_rect(
            &views,
            &mut self.canvas,
            crita_render::PixelRect::of_size(w, h),
        );
        self.comp_ms_window += t0.elapsed().as_secs_f64() * 1e3;
        self.canvas_damage.mark_all(self.physical_size());
    }

    /// Applies a reversible layer tree edit to `document` and records it in
    /// the unified document `History` (with one full dirty-rect mirror pass).
    pub(crate) fn apply_layer_edit(&mut self, mut edit: crita_engine::LayerTreeEdit) {
        // A new AddLayer layer is always transparent: display pixels don't
        // change, so skip the full-canvas recomposition for that case.
        let transparent_add = matches!(&edit, crita_engine::LayerTreeEdit::AddLayer { .. });
        edit.apply(&mut self.document);
        self.history.record_layer_edit(edit);
        self.live_stroke = None;
        self.stroke = None;
        self.stroke_recorder = None;
        self.stroke_points.clear();
        if !transparent_add {
            self.recompose_display_full();
        }
        self.document_dirty = true;
    }

    pub(crate) fn layers_panel(&mut self, ui: &mut eframe::egui::Ui) {
        let active = self.document.active;
        let count = self.document.layers.len();
        ui.horizontal(|ui| {
            ui.label(crate::i18n::t("Layers"));
            ui.with_layout(
                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                |ui| {
                    if ui
                        .add_enabled(
                            count > 1,
                            eframe::egui::Button::new(crate::i18n::t("Remove")),
                        )
                        .clicked()
                    {
                        self.dispatch(AppCommand::RemoveLayer(active));
                    }
                    if ui.button(crate::i18n::t("Add")).clicked() {
                        self.dispatch(AppCommand::AddLayer);
                    }
                },
            );
        });
        ui.separator();

        // Display top-to-bottom (topmost layer first), while `doc.layers`
        // remains bottom-to-top for compositing.
        let rows: Vec<(crita_engine::LayerId, String, bool, bool)> = self
            .document
            .layers
            .iter()
            .rev()
            .map(|l| (l.id, l.name.clone(), l.visible, l.id == active))
            .collect();
        for (id, name, visible, is_active) in rows {
            ui.horizontal(|ui| {
                let mut vis = visible;
                if ui.checkbox(&mut vis, "").changed() {
                    self.dispatch(AppCommand::SetLayerVisibility(id, vis));
                }
                if ui.selectable_label(is_active, name).clicked() {
                    self.dispatch(AppCommand::SelectLayer(id));
                }
            });
        }

        ui.separator();
        if let Some(l) = self.document.layer(active) {
            let mut opacity = l.opacity;
            if crate::widgets::slider_f32(
                ui,
                &mut opacity,
                0.0..=1.0,
                crate::i18n::t("Layer opacity"),
                false,
                true,
            ) {
                self.dispatch(AppCommand::SetLayerOpacity(active, opacity));
            }
        }
    }
}
