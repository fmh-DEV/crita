//! Asset import, engine switch and `.kpp` application helpers of `CritaApp`.

use super::state::*;

impl CritaApp {
    /// Runs any native-import request the brush editor queued this frame (its
    /// pickers' Import buttons, the Predefined tab's Import…) through the
    /// craft::dialogs service, recording the ticket to collect later.
    pub(crate) fn service_import_requests(&mut self) {
        use crate::app::file_import::{queue_pick, ImportTarget};
        // Requests raised by the brush editor's pickers (a tip/texture import).
        if let Some(req) = self.brush_editor.pending_import.take() {
            let target = ImportTarget::BrushPicker(req.kind);
            let id = queue_pick(self.file_service.as_ref(), target);
            self.import_picks.push((id, target));
        }
        // Requests raised by the Asset Manager panel.
        for target in self.asset_manager.take_import_requests() {
            let id = queue_pick(self.file_service.as_ref(), target);
            self.import_picks.push((id, target));
        }
    }

    /// Collects answered import picks: indexes each file with the catalog and
    /// selects it in the editor (or shows the failure inline on its picker).
    pub(crate) fn collect_import_answers(&mut self) {
        if self.import_picks.is_empty() {
            return;
        }
        use crate::app::file_import::ImportTarget;
        let answers =
            crate::app::file_import::collect(self.file_service.as_ref(), &mut self.import_picks);
        for (target, result) in answers {
            match (target, result) {
                (ImportTarget::File, Ok(path)) => match self.brush_editor.assets.import_file(&path)
                {
                    Some(id) => {
                        self.asset_manager.select_imported(&id);
                        self.asset_manager.refresh(&self.brush_editor.assets);
                    }
                    None => self
                        .asset_manager
                        .set_status(format!("Could not read {}", path.display())),
                },
                (ImportTarget::BrushPicker(kind), Ok(path)) => {
                    // Force the picked kind so a tip/texture import classifies
                    // correctly regardless of its folder.
                    let hint = match kind {
                        crita_assets::AssetKind::Pattern
                        | crita_assets::AssetKind::PaperTexture => {
                            crate::brush_assets::CatalogKind::Pattern
                        }
                        _ => kind,
                    };
                    match self.brush_editor.assets.import_file_as(&path, Some(hint)) {
                        Some(id) => {
                            // Apply to the active brush immediately + select in
                            // the Asset Manager.
                            self.apply_brush_picker_import(kind, &id);
                            self.asset_manager.select_imported(&id);
                            self.asset_manager.refresh(&self.brush_editor.assets);
                        }
                        None => self.brush_editor.report_picker_import_error(
                            kind,
                            format!("Could not read {}", path.display()),
                        ),
                    }
                }
                (ImportTarget::Bundle, Ok(path)) => {
                    match self.brush_editor.assets.import_bundle(&path) {
                        Ok(slug) => {
                            self.asset_manager
                                .set_status(format!("Imported pack '{slug}'"));
                            self.asset_manager.refresh(&self.brush_editor.assets);
                        }
                        Err(e) => self
                            .asset_manager
                            .set_status(format!("Bundle import failed: {e}")),
                    }
                }
                (ImportTarget::BrushPicker(kind), Err(msg)) => {
                    self.brush_editor.report_picker_import_error(kind, msg)
                }
                (_, Err(msg)) => self.asset_manager.set_status(msg),
            }
        }
    }

    /// Applies a freshly imported (picker) file to the active brush: a tip is
    /// bound as the sampled tip, a texture as the texture bitmap.
    pub(super) fn apply_brush_picker_import(
        &mut self,
        kind: crita_assets::AssetKind,
        id: &crita_assets::AssetId,
    ) {
        match kind {
            crita_assets::AssetKind::Gradient => {
                if let Some(grad) = self.brush_editor.assets.load_gradient(id) {
                    self.brush_editor.opts.gradient = Some(grad);
                }
            }
            crita_assets::AssetKind::Pattern
            | crita_assets::AssetKind::PaperTexture
            | crita_assets::AssetKind::Tone => {
                if let Some(tile) = self.brush_editor.assets.load_texture(id) {
                    self.brush_editor.opts.texture.bitmap = Some(tile);
                    self.brush_editor.opts.texture.enabled = true;
                    if let Some(name) = self.brush_editor.assets.name_of(id) {
                        self.brush_editor.texture_name = name;
                    }
                }
            }
            _ => {
                let spacing = self.brush_editor.assets.suggested_spacing(id);
                let name = self
                    .brush_editor
                    .assets
                    .name_of(id)
                    .unwrap_or_else(|| "Imported".to_owned());
                self.brush_editor.apply_picked_tip(id, &name, spacing);
            }
        }
    }

    /// Applies an asset id from the Asset Manager to the active brush: a tip
    /// becomes the sampled tip, a texture becomes the texture bitmap, a
    /// `.ggr` gradient becomes `PixelBrushParams::gradient` (Krita `CurrentGradient`
    /// binding for `GradientMap` / gradient texturing; `.kpp` presets never
    /// store a gradient name — `kis_brush_option.cpp:50-58`).
    pub(crate) fn apply_asset_to_brush(&mut self, id: &crita_assets::AssetId) {
        let Some(entry) = self.brush_editor.assets.entry(id) else {
            return;
        };
        match entry.kind {
            crita_assets::AssetKind::Gradient => {
                if let Some(grad) = self.brush_editor.assets.load_gradient(id) {
                    self.brush_editor.opts.gradient = Some(grad);
                    let name = entry.name.clone();
                    self.asset_manager
                        .set_status(format!("Gradient applied: {name}"));
                } else {
                    self.asset_manager
                        .set_status(format!("Could not load gradient '{}'", entry.name));
                }
            }
            crita_assets::AssetKind::BrushTip => {
                let spacing = self.brush_editor.assets.suggested_spacing(id);
                let name = entry.name.clone();
                self.brush_editor.apply_picked_tip(id, &name, spacing);
                // `brush_editor.opts.sampled` is committed by the dock next frame.
            }
            crita_assets::AssetKind::PaperTexture | crita_assets::AssetKind::Pattern => {
                if let Some(tile) = self.brush_editor.assets.load_texture(id) {
                    self.brush_editor.opts.texture.bitmap = Some(tile);
                    self.brush_editor.opts.texture.enabled = true;
                    if let Some(name) = self.brush_editor.assets.name_of(id) {
                        self.brush_editor.texture_name = name;
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn take_pending_engine_switch(&mut self) {
        let Some((target_engine, preset_id)) = self.asset_manager.take_engine_switch_request()
        else {
            return;
        };
        self.tools.engine_id = target_engine.clone();
        let mut apply = crate::asset_manager::AssetApply::None;
        crate::asset_manager::apply_asset(
            &preset_id,
            &mut self.brush_editor.assets,
            &mut self.asset_manager,
            &mut apply,
            &target_engine,
        );
        if let crate::asset_manager::AssetApply::Applied { id } = apply {
            self.apply_asset_to_brush(&id);
        }
    }

    pub(crate) fn select_brush_engine(&mut self, engine_id: &str) {
        if self.liquify_session.is_some() && engine_id != "deformbrush" {
            self.commit_liquify_session();
        }
        self.tools.engine_id = engine_id.to_string();
        if engine_id == "colorsmudge" {
            // Entering Color Smudge without ever applying a `.kpp` must already
            // paint (scalars apply directly when `colorsmudge_curves` is None),
            // and re-entering must keep the user's last smudge preset.
            if self.tools.colorsmudge.is_none() {
                self.tools.colorsmudge = Some(crita_brush_engine::ColorSmudgeParams {
                    krita_engine: true,
                    ..Default::default()
                });
                self.tools.colorsmudge_curves = None;
            }
            if let Some(cs) = self.tools.colorsmudge {
                self.brush_editor.colorsmudge = cs;
                self.brush_editor.colorsmudge_dirty = false;
                self.brush_editor.colorsmudge_dirty_flags =
                    crate::brush_editor::ColorSmudgeDirty::default();
            }
        }
    }
}
