//! Dock panel bodies of `CritaApp` extracted from `state.rs` (mechanical move).

use craft::behavior::kurbo::Size;
use craft::ui::canvas::{
    tool_pass, Canvas, NavigationOptions, PasteboardColor, RasterDisplay, ToolHost,
};
use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use crita_brush_engine::{registry, Rgba};
use eframe::egui;

use crate::canvas::CanvasSource;
use crate::panels::{self, CANVAS};

use super::commands::AppCommand;
use super::state::*;
use super::tool::BrushTool;

impl CritaApp {
    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
        // macOS integrated frame: the native title bar is hidden (full-size
        // content view), so the app's bar IS the title bar. It has to be a
        // window-drag region: drag to move, double-click to maximize/restore.
        // (The previous code only sent StartDrag on the panel's own
        // `drag_started`, which never fired for a drag over the bar's widgets,
        // so the window could not be moved or maximized.)
        let inset = match &self.frame {
            crate::window::Frame::Inset(inset) => Some(*inset),
            _ => None,
        };
        let is_inset = inset.is_some();
        let panel = egui::Panel::top("top_bar").show(ui, |ui| {
            let bar_rect = ui.max_rect();
            // A window-drag surface over the whole bar, registered BEFORE the
            // widgets: egui picks the last (topmost) hit, so the menus and
            // buttons drawn afterwards win the pointer where they sit, and the
            // bar only sees the empty area (icon, title spacing).
            let drag = ui.interact(
                bar_rect,
                ui.scope_id().with("titlebar_drag"),
                egui::Sense::click_and_drag(),
            );
            ui.horizontal(|ui| {
                if let Some(inset) = &inset {
                    ui.add_space(inset.leading);
                }
                ui.strong(if self.doc_io.dirty {
                    "Crita *"
                } else {
                    "Crita"
                });
                ui.separator();
                ui.menu_button(crate::i18n::t("File"), |ui| {
                    if ui.button(crate::i18n::t("New")).clicked() {
                        self.dispatch(AppCommand::NewDocument);
                        ui.close();
                    }
                    if ui.button(crate::i18n::t("Open...")).clicked() {
                        self.dispatch(AppCommand::OpenDocument);
                        ui.close();
                    }
                    if ui.button(crate::i18n::t("Save")).clicked() {
                        self.dispatch(AppCommand::SaveDocument);
                        ui.close();
                    }
                    if ui.button(crate::i18n::t("Save As...")).clicked() {
                        self.dispatch(AppCommand::SaveDocumentAs);
                        ui.close();
                    }
                });
                ui.separator();
                if self.doc_io.pending_discard.is_some() {
                    ui.label(
                        egui::RichText::new(crate::i18n::t("Unsaved changes — discard?"))
                            .color(egui::Color32::from_rgb(215, 110, 20))
                            .strong(),
                    );
                    if ui.button(crate::i18n::t("Discard")).clicked() {
                        self.dispatch(AppCommand::ConfirmDiscard);
                    }
                    if ui.button(crate::i18n::t("Cancel")).clicked() {
                        self.dispatch(AppCommand::CancelDiscard);
                    }
                    ui.separator();
                }
                ui.menu_button(crate::i18n::t("Window"), |ui| {
                    for (id, label) in panels::ALL {
                        if id == CANVAS {
                            continue;
                        }
                        let shown = self.dock.layout().contains(&id.to_string());
                        if ui.selectable_label(shown, crate::i18n::t(label)).clicked() {
                            self.dispatch(AppCommand::TogglePanel(id.to_string()));
                            ui.close();
                        }
                    }
                });
                ui.separator();
                ui.menu_button(crate::i18n::t("Language"), |ui| {
                    for (lang, name) in crate::i18n::languages() {
                        let selected = lang == self.lang;
                        if ui.selectable_label(selected, &name).clicked() {
                            self.language = crate::i18n::code(lang).to_string();
                            ui.close();
                        }
                    }
                });
            });
            if is_inset {
                if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let maximized = ui.ctx().input(|i| i.viewport().maximized).unwrap_or(false);
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
            }
        });
        let _ = panel;
    }

    /// Color panel: composited craft pieces (ADRs 0009) — persistent wheel,
    /// channel rows and swatch palette.
    pub(crate) fn color_panel(&mut self, ui: &mut egui::Ui) {
        self.color_ctx.show(
            ui,
            &mut self.brush_color,
            &self.palette,
            &self.color_history,
        );
        // The core owns the paint state; the UI panel only reflects/edits it.
        self.tools.foreground = Rgba {
            r: self.brush_color.r,
            g: self.brush_color.g,
            b: self.brush_color.b,
            a: 1.0,
        };
        let bg = self.color_ctx.background();
        self.tools.background = Rgba {
            r: bg.r,
            g: bg.g,
            b: bg.b,
            a: 1.0,
        };
        self.tools.transparent_erase = self.color_ctx.no_color();
    }

    pub(crate) fn brush_editor_panel(&mut self, ui: &mut egui::Ui) {
        if self.tools.engine_id == "deformbrush" {
            self.advanced_liquify_panel(ui);
            return;
        }
        // The preview strip is a logical-space thumbnail (1 px ≈ 1 point), so
        // it keeps the logical `brush_size`; the real canvas below paints in
        // physical pixels via `physical_brush_size`.
        //
        // Rebuild the recoloured preview params only when the draft or the paint
        // colour changed (an idle frame reuses the cache, no clone).
        // Compare the cached preview's brush AND colour against the current
        // draft/content. `preview.color` was set to the paint colour, so we must
        // compare against `opts` with that same colour applied (a raw
        // `*brush != opts` always differed because `opts.color` is BLACK — the
        // stroke colour comes from `foreground`/the picker, not `opts.color`).
        // Compare the cached *source* draft + colour against the current ones:
        // no clone when unchanged (an idle frame is a cheap struct compare). The
        // earlier version compared the recoloured preview against `opts` and
        // always differed, rebuilding every frame.
        let need = match &self.preview_cache {
            Some((draft, color, _)) => {
                *draft != self.brush_editor.opts || *color != self.brush_color
            }
            None => true,
        };
        if need {
            let mut preview = self.brush_editor.opts.clone();
            preview.color = Rgba {
                r: self.brush_color.r,
                g: self.brush_color.g,
                b: self.brush_color.b,
                a: 1.0,
            };
            self.preview_cache = Some((self.brush_editor.opts.clone(), self.brush_color, preview));
        }
        let preview = &self.preview_cache.as_ref().expect("built above").2;
        // Color Smudge: the editor renders the smudge section only for that
        // engine, and mirrors `ToolState::colorsmudge` unless it has pending
        // (dirty) edits of its own.
        self.brush_editor.is_colorsmudge = self.tools.engine_id == "colorsmudge";
        if self.brush_editor.is_colorsmudge && !self.brush_editor.colorsmudge_dirty {
            self.brush_editor.colorsmudge =
                self.tools
                    .colorsmudge
                    .unwrap_or(crita_brush_engine::ColorSmudgeParams {
                        ..Default::default()
                    });
        }
        self.brush_editor.show(ui, preview);
        self.flush_brush_editor_colorsmudge();
    }

    /// The CSP-style Asset Manager panel: browse/filter libraries, apply tips /
    /// textures / presets to the active brush. Applies the selection into the
    /// `ToolState` + `BrushEditor` (the same fields the brush editor commits).
    pub(crate) fn asset_manager_panel(&mut self, ui: &mut egui::Ui) {
        let active_engine = self.tools.engine_id.clone();
        let apply = crate::asset_manager::show(
            ui,
            &mut self.asset_manager,
            &mut self.brush_editor.assets,
            &active_engine,
        );
        self.take_pending_engine_switch();

        // A `.kpp` preset mapped by the panel is installed into the active brush.
        if let Some((params, colorsmudge, colorsmudge_curves, unsupported, name)) =
            self.asset_manager.preset_to_apply.take()
        {
            self.preset_strategy_notice =
                super::tool_settings::strategy_fallback_notice(&unsupported);
            // Preserve the current colour (foreground comes from the picker).
            let color = self.brush_editor.opts.color;
            self.brush_editor.opts = params;
            self.brush_editor.opts.color = color;
            // Color Smudge: the preset's smudge-specific params ride alongside
            // the shared brush (size/opacity/spacing/colour/mix/tip/texture).
            self.tools.colorsmudge = colorsmudge;
            self.tools.colorsmudge_curves = colorsmudge_curves;
            self.brush_editor.colorsmudge_dirty = false;
            self.brush_editor.colorsmudge_dirty_flags =
                crate::brush_editor::ColorSmudgeDirty::default();
            // Keep the editor's mirror in step so the panel never shows stale
            // values from the preset applied before this one.
            if let Some(cs) = colorsmudge {
                self.brush_editor.colorsmudge = cs;
            }
            // A preset's texture is resolved by filename inside the engine; the
            // display name is only known for picker/manager selections, so clear
            // it here to avoid showing a stale name.
            self.brush_editor.texture_name.clear();
            // Name the applied preset (or the resolved tip), cleared for Auto.
            self.brush_editor.selected_tip_id = None;
            self.brush_editor.predefined_name =
                if self.brush_editor.opts.brush_type == crita_brush_engine::BrushType::Auto {
                    String::new()
                } else {
                    name
                };
            // The dock's end-of-frame commit (`set_brush`) installs it.
        }

        if let crate::asset_manager::AssetApply::Applied { id } = apply {
            self.apply_asset_to_brush(&id);
        }
    }

    /// The left tool bar (ADR-0026): a frame-responsive palette of `craft` SVG
    /// icons that selects on the primary press, inside the panel's live room.
    pub(crate) fn tools_panel(&mut self, ui: &mut egui::Ui) {
        let items: Vec<_> = Tool::ICONS
            .iter()
            .map(|(tool, _)| (tool.icon_id(), *tool))
            .collect();
        let mut palette = crate::widgets::ToolPalette::new(&items, self.tool);
        if let Some(tool) = palette.show(ui) {
            self.dispatch(AppCommand::SelectTool(tool));
        }
    }

    pub(crate) fn tool_group_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.label(crate::i18n::t("Brushes"));
        ui.separator();
        for factory in registry() {
            if ui
                .selectable_label(self.tools.engine_id == factory.id, factory.name)
                .clicked()
            {
                self.select_brush_engine(factory.id);
            }
        }
    }

    /// Status bar: latency telemetry and the live tablet readout (the
    /// "early tablet debugger" from ADR-0003).
    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(s) = &self.doc_io.status {
                    ui.label(s);
                    ui.separator();
                }
                ui.label(&self.stats);
                ui.separator();
                let tablet_current = *self
                    .tablet
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let tablet_info = match tablet_current {
                    Some(t) => format!(
                        "pen: p={:.4} tilt=({:.2}, {:.2}) rot={:.0}°{}",
                        t.pressure,
                        t.tilt.0,
                        t.tilt.1,
                        t.rotation.to_degrees(),
                        if t.eraser { " [eraser]" } else { "" }
                    ),
                    None => "tablet: mouse".to_string(),
                };
                ui.label(tablet_info);
            });
        });
    }

    /// Re-upload the region touched by the segment `a`→`b`. The pad uses the
    /// slider size (the maximum the engine can dab) inflated by the tip's
    /// rotated support, so rectangle corners are never clipped; accurate
    /// dirty rects come with the compositor.
    pub(crate) fn canvas_body(&mut self, ui: &mut egui::Ui) {
        // craft owns the view/zoom/pan and the display cache; the ToolHost
        // turns the canvas's background press into CanvasTool calls, and the
        // picture is shown after the tool ran, in the same pass (no lag).
        let rect = ui.available_rect_before_wrap();
        let doc = self.physical_size();
        let document = Size::new(doc[0] as f64, doc[1] as f64);
        let ctx = ui.ctx().clone();
        let mut new_view = self.canvas_view;
        {
            let app = &mut *self;
            let canvas = Canvas::new("canvas")
                .view(Bind::bound(&mut new_view))
                .document(document)
                .navigation(NavigationOptions::default())
                .pasteboard(PasteboardColor::Default);
            let _ = canvas.show_at(ui, rect, |ui, body| {
                if let Some(pass) = tool_pass(&body.env) {
                    app.defer_stroke_recompose = true;
                    let mut tool = BrushTool {
                        app,
                        ctx: ctx.clone(),
                    };
                    let _ = ToolHost::new().run(ui, &pass, &mut tool);
                    app.defer_stroke_recompose = false;
                    app.flush_stroke_dirty();
                    app.flush_liquify_preview();
                }
                // Airbrush timer: while the stroke is active, feed the elapsed
                // frame time to the engine, which emits the time-based dabs
                // (even if the pointer is still). The engine computes the dirty
                // bbox; the UI only re-uploads it. Skipped (fast path) unless
                // the active stroke's brush has Airbrush enabled.
                app.airbrush_step(&ctx);
                // The prefilter is derived from the view craft is showing this
                // pass (after any fit/zoom command), so it never lags a frame.
                let space = craft::ui::canvas::canvas_space(&body.env);
                let zoom = space.map_or(app.canvas_view.zoom, |s| s.view.zoom);
                app.update_prefilter(zoom);
                let prefilter = app.prefilter;
                let view_rect = space.map_or(body.rect, |s| s.view.rect);
                let pointer_pos =
                    ui.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));

                if pointer_pos.is_some_and(|p| view_rect.contains(p))
                    && matches!(app.tool, Tool::Brush | Tool::Eraser)
                {
                    if app.document.active_layer().locked {
                        ctx.set_cursor_icon(egui::CursorIcon::NotAllowed);
                    } else {
                        ctx.set_cursor_icon(egui::CursorIcon::None);
                    }
                }
                let outline_plan = match (space, pointer_pos.filter(|p| view_rect.contains(*p))) {
                    (Some(s), Some(pos)) => app.brush_outline_plan(
                        &s.view,
                        view_rect,
                        pos,
                        app.pixels_per_point.max(1.0),
                    ),
                    _ => None,
                };
                // The tool painted into the canvas above: the display reads the
                // same pass's pixels with this pass's prefilter.
                if app.gpu_canvas.gpu_usable_for_doc(&app.document) {
                    let ms = app
                        .gpu_canvas
                        .sync_uploads_for_frame(&app.document, &app.layers_ui);
                    app.comp_ms_window += ms;
                    let doc = &app.document;
                    let gpu = &mut app.gpu_canvas;
                    let gpu_outline = outline_plan.as_ref().map(|plan| {
                        let mut vertices = Vec::with_capacity(plan.segments.len() * 2);
                        for seg in &plan.segments {
                            vertices.push(seg[0]);
                            vertices.push(seg[1]);
                        }
                        crita_render_wgpu::OutlineDrawData {
                            vertices,
                            color: plan.color,
                            viewport_rect: [0.0; 4],
                        }
                    });
                    crate::canvas_wgpu::paint_gpu_canvas_display(
                        ui,
                        body.rect,
                        doc,
                        gpu,
                        app.pixels_per_point.max(1.0),
                        gpu_outline,
                    );
                } else {
                    app.sync_cpu_canvas_mirror();
                    let source = CanvasSource::new(
                        app.canvas.as_ref().expect("synced above"),
                        &app.canvas_damage,
                        prefilter,
                    )
                    .with_paper(app.document.paper);
                    let display = RasterDisplay::new(
                        "canvas-display",
                        &source as &dyn craft::ui::canvas::RasterSource,
                    );
                    let _ = display.show_at(ui, body.rect);
                    if let (Some(plan), Some(s)) = (&outline_plan, space.as_ref()) {
                        let pb = ui.visuals().extreme_bg_color;
                        let pasteboard = [
                            f32::from(pb.r()) / 255.0,
                            f32::from(pb.g()) / 255.0,
                            f32::from(pb.b()) / 255.0,
                        ];
                        app.paint_cpu_brush_outline(ui, body.rect, plan, &s.view, pasteboard);
                    }
                }
            });
        }
        self.canvas_view = new_view;
    }
}
