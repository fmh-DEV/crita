//! Layer-stack integration and Layers dock panel body (ADR-0028 S2).
//! Painting targets `document.active` layer's `Image`; `app.canvas` is the
//! display mirror recomposited over dirty rects only (never full frames per
//! segment). Every layer-tree mutation in the widget goes through
//! `AppCommand`/`dispatch` (ADR-0026 rule 3).

use crita_brush_engine::{Image, Rgba};
use eframe::egui;

use super::commands::AppCommand;
use super::state::dirty_to_rect;
use super::state::CritaApp;
use crate::canvas::DirtyRect;

const THUMB_SIDE: usize = 48;
const THUMB_UPDATES_PER_FRAME: usize = 2;

/// Layer panel UI state: per-layer thumbnail textures and pixel revisions
/// (revisions bump ONLY when that layer's raw pixels change), plus rename draft.
#[derive(Default)]
pub(crate) struct LayersUiState {
    pub thumb_cache: std::collections::HashMap<crita_engine::LayerId, (u64, egui::TextureHandle)>,
    pub thumb_revs: std::collections::HashMap<crita_engine::LayerId, u64>,
    pub name_draft: String,
    pub rename_sync_id: Option<crita_engine::LayerId>,
}

impl LayersUiState {
    pub fn thumb_rev(&self, id: crita_engine::LayerId) -> u64 {
        self.thumb_revs.get(&id).copied().unwrap_or(0)
    }

    pub fn mark_thumb_dirty(&mut self, id: crita_engine::LayerId) {
        let entry = self.thumb_revs.entry(id).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    pub fn clear_thumbs(&mut self) {
        self.thumb_cache.clear();
        self.thumb_revs.clear();
        self.rename_sync_id = None;
    }
}

pub(crate) fn layer_blend_to_render(b: crita_engine::LayerBlendMode) -> crita_render::LayerBlend {
    match b {
        crita_engine::LayerBlendMode::Normal => crita_render::LayerBlend::Normal,
        crita_engine::LayerBlendMode::Erase => crita_render::LayerBlend::Erase,
        crita_engine::LayerBlendMode::Multiply => crita_render::LayerBlend::Multiply,
        crita_engine::LayerBlendMode::Screen => crita_render::LayerBlend::Screen,
        crita_engine::LayerBlendMode::Overlay => crita_render::LayerBlend::Overlay,
        crita_engine::LayerBlendMode::Darken => crita_render::LayerBlend::Darken,
        crita_engine::LayerBlendMode::Lighten => crita_render::LayerBlend::Lighten,
        crita_engine::LayerBlendMode::ColorDodge => crita_render::LayerBlend::ColorDodge,
        crita_engine::LayerBlendMode::Burn => crita_render::LayerBlend::Burn,
        crita_engine::LayerBlendMode::Addition => crita_render::LayerBlend::Addition,
        crita_engine::LayerBlendMode::Divide => crita_render::LayerBlend::Divide,
        crita_engine::LayerBlendMode::Color => crita_render::LayerBlend::Color,
        crita_engine::LayerBlendMode::Luminosity => crita_render::LayerBlend::Luminosity,
        crita_engine::LayerBlendMode::Hue => crita_render::LayerBlend::Hue,
        crita_engine::LayerBlendMode::Saturation => crita_render::LayerBlend::Saturation,
        crita_engine::LayerBlendMode::SoftLightSvg => crita_render::LayerBlend::SoftLightSvg,
        crita_engine::LayerBlendMode::LinearBurn => crita_render::LayerBlend::LinearBurn,
        crita_engine::LayerBlendMode::LinearDodge => crita_render::LayerBlend::LinearDodge,
        crita_engine::LayerBlendMode::HardLight => crita_render::LayerBlend::HardLight,
        crita_engine::LayerBlendMode::Subtract => crita_render::LayerBlend::Subtract,
        crita_engine::LayerBlendMode::Difference => crita_render::LayerBlend::Difference,
        crita_engine::LayerBlendMode::Exclusion => crita_render::LayerBlend::Exclusion,
        crita_engine::LayerBlendMode::Parallel => crita_render::LayerBlend::Parallel,
    }
}

pub(crate) fn layer_views_src<'a>(
    doc: &'a crita_engine::Document,
) -> Vec<crita_render::LayerViewSrc<'a>> {
    doc.layers
        .iter()
        .map(|l| crita_render::LayerViewSrc {
            image: crita_render::LayerSource::Sparse(&l.image),
            opacity: l.opacity,
            visible: l.visible,
            blend: layer_blend_to_render(l.blend_mode),
        })
        .collect()
}

fn layer_thumbnail_image(layer: &crita_engine::Layer) -> egui::ColorImage {
    let (w, h) = (layer.image.width(), layer.image.height());
    let mut pixels = Vec::with_capacity(THUMB_SIDE * THUMB_SIDE);
    for y in 0..THUMB_SIDE {
        let sy = (y * h / THUMB_SIDE).min(h.saturating_sub(1));
        for x in 0..THUMB_SIDE {
            let sx = (x * w / THUMB_SIDE).min(w.saturating_sub(1));
            let p = if w > 0 && h > 0 {
                layer.image.get(sx, sy)
            } else {
                crita_brush_engine::Rgba::TRANSPARENT
            };
            let bg = if (x / 8 + y / 8).is_multiple_of(2) {
                0.88
            } else {
                0.78
            };
            let ch = |c: f32| {
                ((c.clamp(0.0, 1.0) * p.a + bg * (1.0 - p.a)).clamp(0.0, 1.0) * 255.0).round() as u8
            };
            pixels.push(egui::Color32::from_rgba_unmultiplied(
                ch(p.r),
                ch(p.g),
                ch(p.b),
                255,
            ));
        }
    }
    egui::ColorImage::new([THUMB_SIDE, THUMB_SIDE], pixels)
}

impl CritaApp {
    /// Recomposes the display mirror `self.canvas` over `rect` (inclusive,
    /// document pixels) from the current layer stack, and marks that region
    /// damaged for display upload.
    pub(crate) fn recompose_display_rect(&mut self, rect: crita_engine::Rect) {
        if self.gpu_canvas.is_gpu_enabled() {
            let t0 = std::time::Instant::now();
            let (w, h) = (self.document.width as i32, self.document.height as i32);
            let x0 = rect.min[0].clamp(0, w);
            let y0 = rect.min[1].clamp(0, h);
            let x1 = (rect.max[0] + 1).clamp(0, w);
            let y1 = (rect.max[1] + 1).clamp(0, h);
            if x1 > x0 && y1 > y0 {
                let d = DirtyRect {
                    min: [x0 as usize, y0 as usize],
                    max: [(x1 - 1) as usize, (y1 - 1) as usize],
                };
                self.canvas_damage.mark(d);
                self.gpu_canvas.mark_rect(d);
                self.comp_ms_window += t0.elapsed().as_secs_f64() * 1e3;
            }
            return;
        }
        self.recompose_cpu_mirror_rect(rect);
    }

    /// Lazily allocates and re-synchronizes `self.canvas` from current document
    /// layers when CPU display or diagnostics need it. Zero work when mirror is
    /// already allocated at document size and fresh.
    pub(crate) fn sync_cpu_canvas_mirror(&mut self) {
        let (w, h) = (self.document.width.max(1), self.document.height.max(1));
        let need_alloc = self
            .canvas
            .as_ref()
            .is_none_or(|c| c.width != w || c.height != h);
        if !self.gpu_canvas.cpu_stale && !need_alloc {
            return;
        }
        // First allocation (or after resize) MUST recomposite the full document
        // even if only a partial `cpu_stale_rect` was recorded.
        let full = self.gpu_canvas.cpu_stale_full || need_alloc;
        let rect = self.gpu_canvas.cpu_stale_rect;
        self.gpu_canvas.cpu_stale = false;
        self.gpu_canvas.cpu_stale_full = false;
        self.gpu_canvas.cpu_stale_rect = None;
        if full {
            self.recompose_cpu_mirror_full();
        } else if let Some(d) = rect {
            self.recompose_cpu_mirror_rect(dirty_to_rect(d));
        }
    }

    /// Fresh CPU composite of all layers into a new `Image` (does not mutate
    /// `self.canvas`; used by `&self` readers such as OverlayMode snapshot).
    #[cfg(test)]
    pub(crate) fn compute_cpu_projection(&self) -> Image {
        let (w, h) = (self.document.width.max(1), self.document.height.max(1));
        let views = layer_views_src(&self.document);
        let mut out = Image::new(w, h, Rgba::TRANSPARENT);
        crita_render::composite_layers_rect_src_with_base(
            &views,
            &mut out,
            crita_render::PixelRect::of_size(w, h),
            self.document.paper.unwrap_or(Rgba::TRANSPARENT),
        );
        out
    }

    fn recompose_cpu_mirror_rect(&mut self, rect: crita_engine::Rect) {
        let (doc_w, doc_h) = (self.document.width.max(1), self.document.height.max(1));
        if self
            .canvas
            .as_ref()
            .is_none_or(|c| c.width != doc_w || c.height != doc_h)
        {
            self.recompose_cpu_mirror_full();
            return;
        }
        let (w, h) = (doc_w as i32, doc_h as i32);
        let x0 = rect.min[0].clamp(0, w);
        let y0 = rect.min[1].clamp(0, h);
        let x1 = (rect.max[0] + 1).clamp(0, w);
        let y1 = (rect.max[1] + 1).clamp(0, h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let views = layer_views_src(&self.document);
        let t0 = std::time::Instant::now();
        crita_render::composite_layers_rect_src(
            &views,
            self.canvas.as_mut().expect("ensured above"),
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
        if self.gpu_canvas.is_gpu_enabled() {
            self.canvas_damage.mark_all(self.physical_size());
            self.gpu_canvas.mark_full();
            return;
        }
        self.recompose_cpu_mirror_full();
    }

    fn recompose_cpu_mirror_full(&mut self) {
        let (w, h) = (self.document.width.max(1), self.document.height.max(1));
        if self
            .canvas
            .as_ref()
            .is_none_or(|c| c.width != w || c.height != h)
        {
            self.canvas = Some(Image::new(w, h, Rgba::TRANSPARENT));
        }
        let views = layer_views_src(&self.document);
        let t0 = std::time::Instant::now();
        crita_render::composite_layers_rect_src(
            &views,
            self.canvas.as_mut().expect("just ensured"),
            crita_render::PixelRect::of_size(w, h),
        );
        self.comp_ms_window += t0.elapsed().as_secs_f64() * 1e3;
        self.canvas_damage.mark_all(self.physical_size());
    }

    /// Applies a reversible layer tree edit to `document` and records it in
    /// the unified document `History` (with one full dirty-rect mirror pass).
    pub(crate) fn apply_layer_edit(&mut self, mut edit: crita_engine::LayerTreeEdit) {
        // Metadata-only edits (new transparent layer, rename) never change
        // display pixels: skip the full-canvas recomposition.
        let no_pixel_change = matches!(
            &edit,
            crita_engine::LayerTreeEdit::AddLayer { .. }
                | crita_engine::LayerTreeEdit::SetLayerName { .. }
                | crita_engine::LayerTreeEdit::SetLayerLocked { .. }
        );
        if let crita_engine::LayerTreeEdit::MergeDown { target_id, .. } = &edit {
            self.layers_ui.mark_thumb_dirty(*target_id);
        }
        edit.apply(&mut self.document);
        self.history.record_layer_edit(edit);
        self.live_stroke = None;
        self.stroke = None;
        self.stroke_recorder = None;
        self.stroke_band = None;
        self.stroke_points.clear();
        if !no_pixel_change {
            self.recompose_display_full();
        }
        self.doc_io.dirty = true;
    }

    pub(crate) fn layers_panel(&mut self, ui: &mut egui::Ui) {
        let active = self.document.active;
        let count = self.document.layers.len();
        ui.horizontal(|ui| {
            ui.label(crate::i18n::t("Layers"));
            let mb = self.document.pixel_bytes() as f64 / (1024.0 * 1024.0);
            let ram_text = format!("({count} · {mb:.0} MB)");
            if self.document.pixel_bytes().saturating_mul(2)
                > crita_engine::DEFAULT_MAX_DOCUMENT_BYTES
            {
                ui.label(
                    egui::RichText::new(ram_text).color(egui::Color32::from_rgb(215, 140, 30)),
                );
            } else {
                ui.weak(ram_text);
            }
        });

        // Keep cache bounded to live layer ids (no per-frame HashSet alloc).
        let layers = &self.document.layers;
        self.layers_ui
            .thumb_cache
            .retain(|id, _| layers.iter().any(|l| l.id == *id));
        self.layers_ui
            .thumb_revs
            .retain(|id, _| layers.iter().any(|l| l.id == *id));

        // Display top-to-bottom (topmost layer first), while `doc.layers`
        // remains bottom-to-top for compositing.
        let rows: Vec<(crita_engine::LayerId, String, bool, bool)> = self
            .document
            .layers
            .iter()
            .rev()
            .map(|l| (l.id, l.name.clone(), l.visible, l.id == active))
            .collect();
        let mut updates = 0usize;
        let mut stale_left = false;
        let mut clicked: Option<crita_engine::LayerId> = None;
        let mut toggled_vis: Option<(crita_engine::LayerId, bool)> = None;

        // Reserve the footer (Paper row + separator + wrapped action bar) so a
        // short dock panel scrolls the properties/layers list instead of pushing
        // Paper or the action bar below the panel clip. The last frame's measured
        // footer height refines the estimate for the current width.
        let footer_h_id = ui.scope_id().with("layers_panel_footer_h");
        let footer_est = footer_reserve_estimate(ui.available_width());
        let footer_h = ui
            .ctx()
            .data(|d| d.get_temp::<f32>(footer_h_id))
            .map_or(footer_est, |m| m.max(footer_est));
        let footer_reserve = footer_h + ui.spacing().item_spacing.y;
        let list_max_h = (ui.available_height() - footer_reserve).max(60.0);
        egui::ScrollArea::vertical()
            .id_salt("layers_list_scroll")
            .max_height(list_max_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // Active-layer properties: blend mode, opacity, rename (committed on
                // Enter/focus loss so typing never floods History).
                let active_props = self
                    .document
                    .layer(active)
                    .map(|l| (l.blend_mode, l.opacity, l.name.clone()));
                if let Some((cur_mode, cur_opacity, cur_name)) = active_props {
                    let mut mode = cur_mode;
                    let mut entries: Vec<craft::ui::contract::Entry<crita_engine::LayerBlendMode>> =
                        Vec::new();
                    for (gi, cat) in crita_brush_engine::BlendCategory::ALL.iter().enumerate() {
                        let modes: Vec<_> = crita_engine::LayerBlendMode::ALL
                            .into_iter()
                            .filter(|m| m.category() == *cat)
                            .collect();
                        if modes.is_empty() {
                            continue;
                        }
                        if gi > 0 {
                            entries.push(craft::ui::contract::Entry::separator());
                        }
                        entries.push(craft::ui::contract::Entry::heading(crate::i18n::t(
                            cat.label(),
                        )));
                        for m in modes {
                            entries.push(craft::ui::contract::Entry::new(
                                m,
                                crate::i18n::t(m.label()),
                            ));
                        }
                    }
                    crate::widgets::select_entries(ui, &mut mode, &entries, "layer_blend_mode");
                    if mode != cur_mode {
                        self.dispatch(AppCommand::SetLayerBlendMode(active, mode));
                    }

                    let mut opacity = cur_opacity;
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

                    if self.layers_ui.rename_sync_id != Some(active) {
                        self.layers_ui.name_draft = cur_name.clone();
                        self.layers_ui.rename_sync_id = Some(active);
                    }
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.layers_ui.name_draft)
                            .hint_text(crate::i18n::t("Layer name"))
                            .desired_width(f32::INFINITY),
                    );
                    if resp.lost_focus() {
                        let next = self.layers_ui.name_draft.trim().to_owned();
                        if !next.is_empty() && next != cur_name {
                            self.dispatch(AppCommand::SetLayerName(active, next));
                        }
                    }
                    if !resp.has_focus() {
                        self.layers_ui.name_draft = self
                            .document
                            .layer(active)
                            .map(|l| l.name.clone())
                            .unwrap_or_default();
                    }
                }

                ui.separator();
                for (id, name, visible, is_active) in &rows {
                    let want_rev = self.layers_ui.thumb_rev(*id);
                    let needs_thumb = self
                        .layers_ui
                        .thumb_cache
                        .get(id)
                        .map(|(rev, _)| *rev != want_rev)
                        .unwrap_or(true);
                    if needs_thumb {
                        if updates < THUMB_UPDATES_PER_FRAME {
                            if let Some(layer) = self.document.layer(*id) {
                                let image = layer_thumbnail_image(layer);
                                if let Some((rev, h)) = self.layers_ui.thumb_cache.get_mut(id) {
                                    *rev = want_rev;
                                    h.set(image, egui::TextureOptions::LINEAR);
                                } else {
                                    let handle = ui.ctx().load_texture(
                                        format!("layer-thumb-{}", id.0),
                                        image,
                                        egui::TextureOptions::LINEAR,
                                    );
                                    self.layers_ui.thumb_cache.insert(*id, (want_rev, handle));
                                }
                                updates += 1;
                            }
                        } else {
                            stale_left = true;
                        }
                    }

                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            let mut vis = *visible;
                            if ui.checkbox(&mut vis, "").changed() {
                                toggled_vis = Some((*id, vis));
                            }
                            if let Some((_, tex)) = self.layers_ui.thumb_cache.get(id) {
                                let img = ui.add(
                                    egui::Image::new(tex)
                                        .fit_to_exact_size(egui::vec2(48.0, 48.0))
                                        .sense(egui::Sense::click()),
                                );
                                if *is_active {
                                    ui.painter().rect_stroke(
                                        img.rect.expand(1.0),
                                        3.0,
                                        egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                                        egui::StrokeKind::Outside,
                                    );
                                }
                                if img.clicked() {
                                    clicked = Some(*id);
                                }
                            } else {
                                ui.allocate_space(egui::vec2(48.0, 48.0));
                            }
                            if ui
                                .add_sized(
                                    [ui.available_width().max(40.0), 28.0],
                                    egui::Button::selectable(*is_active, name),
                                )
                                .clicked()
                            {
                                clicked = Some(*id);
                            }
                        });
                    });
                }
            });
        if stale_left {
            ui.ctx().request_repaint();
        }
        if let Some((id, vis)) = toggled_vis {
            self.dispatch(AppCommand::SetLayerVisibility(id, vis));
        }
        if let Some(id) = clicked {
            self.dispatch(AppCommand::SelectLayer(id));
        }

        let footer_cursor_top = ui.cursor().min.y;
        // Zero-buffer paper row at bottom of stack (no layer image, 0 MB RAM).
        ui.group(|ui| {
            ui.horizontal(|ui| {
                let mut has_paper = self.document.paper.is_some();
                let label = crate::i18n::t("Paper");
                if ui.checkbox(&mut has_paper, label).changed() {
                    let next = if has_paper {
                        Some(crita_brush_engine::Rgba::WHITE)
                    } else {
                        None
                    };
                    self.dispatch(AppCommand::SetPaper(next));
                }
                ui.weak("0 MB");
            });
        });

        ui.separator();

        // Touch-friendly action bar (ADR-0026: ~28 px min height, all actions
        // go through AppCommand::dispatch).
        let active_index = self.document.active_index();
        let can_up = active_index + 1 < count;
        let can_down = active_index > 0;
        let active_locked = self
            .document
            .layer(active)
            .map(|l| l.locked)
            .unwrap_or(false);
        let can_merge = if active_index > 0 {
            let source_ok = self
                .document
                .layer(active)
                .is_some_and(|l| l.visible && !l.locked);
            let below_id = self.document.layers[active_index - 1].id;
            let target_ok = self.document.layer(below_id).is_some_and(|l| !l.locked);
            source_ok && target_ok
        } else {
            false
        };
        ui.horizontal_wrapped(|ui| {
            let btn = |ui: &mut egui::Ui, label: String, tip: &str, enabled: bool| {
                ui.add_enabled(
                    enabled,
                    egui::Button::new(label).min_size(egui::vec2(44.0, 28.0)),
                )
                .on_hover_text(tip)
            };
            if btn(ui, crate::i18n::t("Add"), "Add layer", true).clicked() {
                self.dispatch(AppCommand::AddLayer);
            }
            if btn(
                ui,
                crate::i18n::t("Duplicate"),
                "Duplicate layer (Ctrl/Cmd+J)",
                true,
            )
            .clicked()
            {
                self.dispatch(AppCommand::DuplicateLayer(active));
            }
            if btn(
                ui,
                crate::i18n::t("Merge Down"),
                "Merge active layer into layer below (Ctrl/Cmd+E)",
                can_merge,
            )
            .clicked()
            {
                self.dispatch(AppCommand::MergeDown);
            }
            let lock_label = if active_locked {
                crate::i18n::t("Unlock")
            } else {
                crate::i18n::t("Lock")
            };
            if btn(
                ui,
                lock_label,
                "Lock layer pixels against painting and merge",
                true,
            )
            .clicked()
            {
                self.dispatch(AppCommand::SetLayerLocked(active, !active_locked));
            }
            if btn(
                ui,
                crate::i18n::t("Up"),
                "Move layer up (Ctrl/Cmd+])",
                can_up,
            )
            .clicked()
            {
                self.dispatch(AppCommand::MoveLayerUp(active));
            }
            if btn(
                ui,
                crate::i18n::t("Down"),
                "Move layer down (Ctrl/Cmd+[)",
                can_down,
            )
            .clicked()
            {
                self.dispatch(AppCommand::MoveLayerDown(active));
            }
            if btn(ui, crate::i18n::t("Remove"), "Remove layer", count > 1).clicked() {
                self.dispatch(AppCommand::RemoveLayer(active));
            }
        });
        let measured_footer_h = ui.cursor().min.y - footer_cursor_top;
        ui.ctx()
            .data_mut(|d| d.insert_temp(footer_h_id, measured_footer_h));
    }
}

/// First-frame estimate of the wrapped action bar height at `width` (refined by
/// the measured cursor delta stored in egui temp memory on subsequent frames).
fn footer_reserve_estimate(width: f32) -> f32 {
    // Rough button advance widths at default body font + horizontal padding;
    // Paper group + separator + spacing ≈ 46 px, each wrapped button row ≈ 32 px.
    let labels = [
        "Add",
        "Duplicate",
        "Merge Down",
        "Lock",
        "Up",
        "Down",
        "Remove",
    ];
    let total_w: f32 = labels
        .iter()
        .map(|l| l.len() as f32 * 7.5 + 24.0)
        .sum::<f32>()
        + (labels.len() as f32 - 1.0) * 8.0;
    let rows = (total_w / width.max(80.0)).ceil().max(1.0);
    46.0 + rows * 32.0
}
