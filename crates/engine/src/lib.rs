//! Tool and document state between the UI and the brush engine
//! (PhotoCraft `engine-core` shape, ADR-0024/0028).
//!
//! Brush edits are tool state: the UI commits drafts via `ToolState::set_brush`,
//! which never enters document Ctrl/Cmd+Z. Document `History` (undo + redo)
//! holds only document edits (`TilePatch` before/after over layer `SparseImage`s, plus
//! reversible layer tree edits in S2); redo restores `after` tiles and never
//! replays ColorSmudge strokes (ADR-0028).

mod history;
pub use history::{History, HistoryDirty, DEFAULT_HISTORY_CAP, DEFAULT_HISTORY_MAX_BYTES};
mod document;
pub mod io;
pub use document::{
    clamp_utf8_bytes, Document, Layer, LayerBlendMode, LayerId, LayerMeta, LayerTreeEdit,
    DEFAULT_MAX_DOCUMENT_BYTES, MAX_LAYER_NAME_BYTES,
};
mod liquify;
mod live_stroke;
pub mod sparse_image;
pub use crita_brush_engine::{LiquifyMode, LiquifyParams, ResampleFilter};
pub use liquify::LiquifySession;
pub use live_stroke::LiveStroke;
pub use sparse_image::SparseImage;
mod tile_patch;
pub use tile_patch::{
    max_scatter_reach_px, Rect, Rect as UndoRect, SparseTileCapture, Tile, TileCapture, TilePatch,
    TILE,
};

use crita_brush_engine::{
    factory_for, ColorSmudgeBrush, ColorSmudgeCurves, ColorSmudgeParams, DeformBrush,
    MaskingBehavior, PaintOp, PaintingMode, PixelBrush, PixelBrushParams, Rgba, SampledTip,
    Stabilization,
};

/// Where a texture comes from: a procedural pattern (built-in, no asset) or a
/// prepared bitmap (`GrayTile`). This is the engine-facing, GUI-free binding
/// the UI produces from a `crita_assets::PreparedTexture` (ADR-0022: the asset
/// crate prepares, the engine consumes an immutable bitmap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureSource {
    /// Use the brush's procedural `TexturePattern` (no imported asset).
    Procedural,
    /// Use an imported texture bitmap bound in `Texture::bitmap`.
    Bitmap,
}

/// O estado da ferramenta ativa: engine e preset do brush. A estabilização de
/// traço é propriedade do brush (`brush.stabilization`), estilo CSP — não é
/// mais uma opção global separada.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolState {
    pub engine_id: String,
    pub brush: PixelBrushParams,
    /// Foreground paint colour (the colour well's primary, sRGB 0..1).
    pub foreground: Rgba,
    /// Background colour (feeds the Color dynamics Mix/Gradient source).
    pub background: Rgba,
    /// "Transparent color" (CSP): when true the brush erases (destination-out,
    /// `PaintingMode::Erase`) instead of painting. The active colour is ignored.
    pub transparent_erase: bool,
    /// Optional Krita 6.0.2.1 Color Smudge parameters used when
    /// `engine_id == "colorsmudge"`. Shared size/opacity/spacing/color/mix/tip/
    /// texture/composite_op continue to come from `physical_brush_params`.
    pub colorsmudge: Option<ColorSmudgeParams>,
    /// Pressure/sensor curves for `SmudgeRate`/`ColorRate`/`SmudgeRadius` from
    /// the applied `.kpp`. `None` keeps the scalar sliders authoritative.
    pub colorsmudge_curves: Option<Box<ColorSmudgeCurves>>,
    /// Liquify / Deform parameters used when `engine_id == "deformbrush"`.
    pub liquify: LiquifyParams,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            engine_id: "defaultbrush".to_string(),
            brush: PixelBrushParams::default(),
            foreground: Rgba::rgb(0.078, 0.078, 0.102),
            background: Rgba::rgb(1.0, 1.0, 1.0),
            transparent_erase: false,
            colorsmudge: None,
            colorsmudge_curves: None,
            liquify: LiquifyParams::default(),
        }
    }
}

impl ToolState {
    /// Valida e clampa um draft antes de aplicá-lo. Retorna o brush aplicado.
    pub fn validate_brush(mut brush: PixelBrushParams) -> PixelBrushParams {
        brush.size = brush.size.clamp(1.0, 1000.0);
        brush.opacity = brush.opacity.clamp(0.0, 1.0);
        brush.spacing = brush.spacing.clamp(0.02, 10.0);
        brush.tip.ratio = brush.tip.ratio.clamp(0.0, 1.0);
        brush.tip.fade_h = brush.tip.fade_h.clamp(0.0, 1.0);
        brush.tip.fade_v = brush.tip.fade_v.clamp(0.0, 1.0);
        brush.tip.auto_spacing_coeff = brush.tip.auto_spacing_coeff.clamp(0.05, 5.0);
        // General Opacity: strength fixed at 1.0 (the slider is brush.opacity);
        // the tree checkbox toggles the curve.
        brush.opacity_option.strength = 1.0;
        // Estabilização por brush (estilo CSP): clamp dos campos do preset.
        let st = &mut brush.stabilization;
        st.smoothness_distance_min = st.smoothness_distance_min.clamp(0.0, 500.0);
        st.smoothness_distance_max = st.smoothness_distance_max.clamp(0.0, 500.0);
        st.delay_distance = st.delay_distance.clamp(0.0, 500.0);
        st.tail_aggressiveness = st.tail_aggressiveness.clamp(0.0, 1.0);
        st.stabilizer_samples_min = st.stabilizer_samples_min.clamp(1, 1000);
        st.stabilizer_samples_max = st.stabilizer_samples_max.clamp(1, 1000);
        // Linked pair, or min above max: keep min <= max (and equal when linked).
        if st.keep_stabilizer_aspect || st.stabilizer_samples_min > st.stabilizer_samples_max {
            st.stabilizer_samples_min = st.stabilizer_samples_max;
        }
        st.zoom = if st.zoom.is_finite() {
            st.zoom.max(0.01)
        } else {
            1.0
        };
        // Masked Brush: clamp the secondary-tip fields to sane ranges.
        let mb = &mut brush.masked_brush;
        mb.size = mb.size.clamp(0.5, 1000.0);
        mb.master_size_ratio = mb.master_size_ratio.clamp(0.05, 10.0);
        mb.spacing = mb.spacing.clamp(0.02, 10.0);
        mb.opacity = mb.opacity.clamp(0.0, 1.0);
        mb.flow = mb.flow.clamp(0.0, 1.0);
        // Opacity/Flow are Krita "not checkable": always applied, strength 1.0.
        // Masked Opacity/Flow: strength stays 1.0 (the slider is mb.opacity /
        // mb.flow); the checkbox toggles the curve.
        mb.opacity_option.strength = 1.0;
        mb.flow_option.strength = 1.0;
        mb.tip.ratio = mb.tip.ratio.clamp(0.0, 1.0);
        mb.tip.auto_spacing_coeff = mb.tip.auto_spacing_coeff.clamp(0.05, 5.0);
        // Krita Masked Brush forces Wash (unless the art is erased) — normalize
        // non-destructively so a BuildUp preset painted with the mask behaves
        // like Krita.
        if mb.enabled
            && mb.behavior == MaskingBehavior::Krita
            && brush.color_dynamics.painting_mode == PaintingMode::BuildUp
        {
            brush.color_dynamics.painting_mode = PaintingMode::Wash;
        }
        brush
    }

    /// `tools.setBrush`: valida e aplica o draft editado pela UI ao preset da
    /// ferramenta. Edições de pincel são estado da ferramenta, NÃO entradas no
    /// undo de documento (Ctrl/Cmd+Z no Krita/CSP só desfaz traços e operações
    /// de camada — ADR-0028 §3).
    pub fn set_brush(&mut self, draft: PixelBrushParams) {
        let after = Self::validate_brush(draft);
        if after != self.brush {
            self.brush = after;
        }
    }

    /// Stabilization in physical units. `dpi_scale` scales the smoothing
    /// distances (the backing buffer is the physical document, so at
    /// `dpi_scale = 1` this is the preset's own stabilization).
    pub fn physical_smoothing(&self, dpi_scale: f32) -> Stabilization {
        let mut opts = self.brush.stabilization.clone();
        opts.zoom = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        opts
    }

    /// The brush exactly as the canvas paints with it: physical size, DPI scale
    /// on `device_scale = 1`, foreground/background colours, `PaintingMode::Erase`
    /// when `transparent_erase` is set, and the stabilization in physical units.
    /// Used both to build the live paint op and to record `StrokeCommand.brush`,
    /// so a replay reproduces the same dabs. Does not mutate `self.brush`.
    /// `liquify` parameters scaled to document pixels (physical size by `dpi_scale`).
    pub fn physical_liquify_params(&self, dpi_scale: f32) -> LiquifyParams {
        let mut params = self.liquify.clone();
        params.size = self.liquify.size * dpi_scale.max(0.01);
        params
    }

    pub fn physical_brush_params(&self, dpi_scale: f32) -> PixelBrushParams {
        let mut params = self.brush.clone();
        let scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        params.size = self.brush.size * scale;
        // The canvas buffer IS the physical document: `device_scale = 1` keeps
        // the dab's AA at 1 document px (no spurious 2x).
        params.device_scale = 1.0;
        params.color = Rgba {
            r: self.foreground.r,
            g: self.foreground.g,
            b: self.foreground.b,
            a: 1.0,
        };
        // "Transparent color": erase (destination-out) instead of painting.
        if self.transparent_erase {
            params.color_dynamics.painting_mode = PaintingMode::Erase;
        }
        params.background = Rgba {
            r: self.background.r,
            g: self.background.g,
            b: self.background.b,
            a: 1.0,
        };
        params.stabilization = self.physical_smoothing(scale);
        params
    }

    /// Builds the live `PaintOp` for the selected engine (typed per engine,
    /// ADR-0006). Non-`defaultbrush` engines use their factory; the Pixel
    /// engine uses [`physical_brush_params`](Self::physical_brush_params).
    pub fn build_paint_op(&self, dpi_scale: f32) -> Box<dyn PaintOp> {
        self.build_paint_op_with_overlay(dpi_scale, None)
    }

    /// `build_paint_op` with an optional snapshot of the composited projection
    /// (`image->projection()`) for ColorSmudge `OverlayMode` (`MergedPaint`).
    /// The projection is attached only when `overlay_mode` is true, so normal
    /// strokes pay zero snapshot/clone cost.
    pub fn build_paint_op_with_overlay(
        &self,
        dpi_scale: f32,
        overlay_projection: Option<crita_brush_engine::Image>,
    ) -> Box<dyn PaintOp> {
        if self.engine_id == "colorsmudge" {
            let (brush, overlay_on) = self.build_colorsmudge_brush(dpi_scale);
            let mut brush = brush;
            if overlay_on {
                if let Some(proj) = overlay_projection {
                    brush = brush.with_overlay_source(proj);
                }
            }
            return Box::new(brush);
        }
        self.build_non_colorsmudge_paint_op(dpi_scale)
    }

    /// `build_paint_op` variant that attaches a lazy
    /// `OverlayProjectionProvider` for ColorSmudge `OverlayMode` instead of a
    /// full-canvas dense snapshot. The provider is attached only when
    /// `overlay_mode` is true.
    pub fn build_paint_op_with_overlay_provider(
        &self,
        dpi_scale: f32,
        overlay_provider: Option<std::sync::Arc<dyn crita_brush_engine::OverlayProjectionProvider>>,
    ) -> Box<dyn PaintOp> {
        if self.engine_id == "colorsmudge" {
            let (mut brush, overlay_on) = self.build_colorsmudge_brush(dpi_scale);
            if overlay_on {
                if let Some(provider) = overlay_provider {
                    brush = brush.with_overlay_provider(provider);
                }
            }
            return Box::new(brush);
        }
        self.build_non_colorsmudge_paint_op(dpi_scale)
    }

    fn build_colorsmudge_brush(&self, dpi_scale: f32) -> (ColorSmudgeBrush, bool) {
        // Krita `KisColorSmudgeOp`: the smudge-specific params come from the
        // preset (`colorsmudge`), while size/opacity/spacing/colour/mix and
        // the real brush tip (`.kpp` `base`) come from the shared brush.
        let phys = self.physical_brush_params(dpi_scale);
        let mut cs = self.colorsmudge.unwrap_or(ColorSmudgeParams {
            krita_engine: true,
            ..ColorSmudgeParams::default()
        });
        cs.krita_engine = true;
        cs.size = phys.size;
        cs.opacity = phys.opacity;
        cs.spacing = phys.spacing;
        cs.color = phys.color;
        cs.color_mix_mode = phys.color_mix_mode;
        let mut brush = ColorSmudgeBrush::new(cs).with_base(Box::new(phys));
        if let Some(curves) = self.colorsmudge_curves.clone() {
            brush = brush.with_curves(curves);
        }
        (brush, cs.overlay_mode)
    }

    fn build_non_colorsmudge_paint_op(&self, dpi_scale: f32) -> Box<dyn PaintOp> {
        if self.engine_id == "deformbrush" {
            return Box::new(DeformBrush::new(self.physical_liquify_params(dpi_scale)));
        }
        if self.engine_id != "defaultbrush" {
            return factory_for(&self.engine_id)
                .map(|f| (f.create)())
                .unwrap_or_else(|| Box::new(PixelBrush::new(PixelBrushParams::default())));
        }
        Box::new(PixelBrush::new(self.physical_brush_params(dpi_scale)))
    }

    /// Binds a prepared brush tip to the primary Predefined slot (ADR-0022).
    ///
    /// The UI decodes a `crita_assets::PreparedBrushTip` and passes the
    /// engine-ready `SampledTip` here; the engine never sees the asset crate.
    /// Selecting a tip switches `brush_type` to `Predefined` (the Auto tip is
    /// kept so "reset to procedural" only needs to switch back).
    pub fn set_predefined_tip(&mut self, sampled: SampledTip) {
        self.brush.sampled = sampled;
        self.brush.brush_type = crita_brush_engine::BrushType::Predefined;
    }

    /// Binds a prepared texture bitmap to the brush texture (Krita `textureData`),
    /// `None` reverts to the procedural pattern. Keeps `strength`/`scale`.
    pub fn set_texture_bitmap(&mut self, bitmap: Option<crita_brush_engine::GrayTile>) {
        if bitmap.is_some() {
            self.brush.texture.enabled = true;
        }
        self.brush.texture.bitmap = bitmap;
    }

    /// Whether the current texture is a bound bitmap or the procedural pattern.
    pub fn texture_source(&self) -> TextureSource {
        if self.brush.texture.bitmap.is_some() {
            TextureSource::Bitmap
        } else {
            TextureSource::Procedural
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_brush_applies_validated_without_document_history() {
        let mut tool = ToolState::default();
        let mut draft = tool.brush.clone();
        draft.size = 5000.0;
        draft.spacing = 0.001;
        tool.set_brush(draft);
        assert_eq!(tool.brush.size, 1000.0, "validated/clamped");
        assert_eq!(tool.brush.spacing, 0.02);
    }

    #[test]
    fn validate_clamps_ranges() {
        let b = PixelBrushParams {
            size: 5000.0,
            spacing: 0.001,
            opacity: 3.0,
            ..Default::default()
        };
        let b = ToolState::validate_brush(b);
        assert_eq!(b.size, 1000.0);
        assert_eq!(b.spacing, 0.02);
        assert_eq!(b.opacity, 1.0);
    }

    #[test]
    fn tool_state_builds_deformbrush_with_scaled_liquify_params() {
        let mut tool = ToolState {
            engine_id: "deformbrush".to_string(),
            ..Default::default()
        };
        tool.liquify.size = 100.0;
        let params = tool.physical_liquify_params(2.0);
        assert_eq!(params.size, 200.0);
        assert_eq!(tool.physical_liquify_params(0.0).size, 1.0);
        let op = tool.build_paint_op(2.0);
        assert_eq!(op.id(), "deformbrush");
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;
    use crate::tile_patch::TileCapture;
    use crita_brush_engine::{Image, PenSample, StrokeCommand, StrokeSample};

    #[test]
    fn brush_edit_does_not_enter_document_history_but_paint_does() {
        let mut tool = ToolState::default();
        let mut hist = History::default();
        let mut doc = crate::Document::new(128, 128, 300);
        let lid = doc.active;

        let mut draft = tool.brush.clone();
        draft.size = 52.0;
        tool.set_brush(draft);
        assert_eq!(tool.brush.size, 52.0);
        assert!(hist.is_empty(), "SetBrush never enters document History");

        let mut cap = TileCapture::new();
        let mut dense = doc.active_layer().image.to_dense();
        cap.capture(&dense, Rect::new([0, 0], [127, 127]));
        {
            let mut op = tool.build_paint_op(1.0);
            op.line_to(&mut dense, &PenSample::mouse(40.0, 64.0));
            op.line_to(&mut dense, &PenSample::mouse(80.0, 64.0));
        }
        let patch = cap.finish_patch(&dense).unwrap();
        doc.active_layer_mut().image = crita_brush_engine::SparseImage::from_dense(&dense);
        hist.record_paint(lid, patch);

        assert_eq!(tool.brush.size, 52.0);
        assert!(hist.undo(&mut doc).is_some());
        assert_eq!(doc.active_layer().image.get(60, 64), Rgba::TRANSPARENT);
        assert!(hist.redo(&mut doc).is_some());
        assert_ne!(doc.active_layer().image.get(60, 64), Rgba::TRANSPARENT);
    }

    #[test]
    fn transparent_erase_sets_painting_mode_erase_without_mutating_preset() {
        let mut tool = ToolState::default();
        let original = tool.brush.clone();
        tool.transparent_erase = false;
        let normal = tool.physical_brush_params(1.0);
        assert!(!normal.color_dynamics.painting_mode.is_erase());
        tool.transparent_erase = true;
        let erase = tool.physical_brush_params(1.0);
        assert!(erase.color_dynamics.painting_mode.is_erase());
        assert_eq!(tool.brush, original, "preset não é mutado");
    }

    #[test]
    fn physical_params_scale_size_and_smoothing_by_dpi() {
        let mut tool = ToolState::default();
        tool.brush.size = 30.0;
        tool.brush.stabilization.zoom = 1.0;
        let p1 = tool.physical_brush_params(1.0);
        assert_eq!(p1.size, 30.0);
        assert_eq!(p1.device_scale, 1.0);
        assert_eq!(p1.stabilization.zoom, 1.0);
        let p2 = tool.physical_brush_params(2.0);
        assert_eq!(p2.size, 60.0, "tamanho escala com dpi");
        assert_eq!(p2.device_scale, 1.0, "device_scale fixo em 1");
        assert_eq!(p2.stabilization.zoom, 2.0, "estabilização escala com dpi");
        tool.foreground = Rgba::rgb(0.1, 0.2, 0.3);
        tool.background = Rgba::rgb(0.9, 0.8, 0.7);
        let p3 = tool.physical_brush_params(1.0);
        assert!((p3.color.r - 0.1).abs() < 1e-6 && (p3.color.g - 0.2).abs() < 1e-6);
        assert!((p3.background.r - 0.9).abs() < 1e-6);
        assert_eq!(p3.color.a, 1.0);
    }

    fn stroke_into(
        canvas: &mut Image,
        points: &[StrokeSample],
        params: PixelBrushParams,
    ) -> LiveStroke {
        let mut rec = TileCapture::new();
        rec.capture(
            canvas,
            Rect::new([0, 0], [canvas.width as i32 - 1, canvas.height as i32 - 1]),
        );
        StrokeCommand {
            points: points.to_vec(),
            brush: params.clone(),
        }
        .play_from_brush(canvas);
        LiveStroke::new(rec.finish_patch(canvas).unwrap(), points.to_vec())
    }

    #[test]
    fn live_stroke_restores_originals_and_rerenders_deterministically() {
        let mut canvas = Image::new(80, 40, Rgba::rgb(0.9, 0.1, 0.1));
        let points: Vec<StrokeSample> = (0..=10)
            .map(|i| {
                StrokeSample::new(
                    PenSample::mouse(10.0 + i as f32 * 5.0, 20.0),
                    0.0,
                    i as f64 * 16.0,
                )
            })
            .collect();
        let mut brush = ToolState::default();
        brush.brush.size = 12.0;
        brush.brush.stabilization = Stabilization::off();
        let params = brush.physical_brush_params(1.0);

        let mut live = stroke_into(&mut canvas, &points, params.clone());
        let first = canvas.data.clone();
        let mut bigger = params.clone();
        bigger.size = 40.0;
        live.rerender(&mut canvas, bigger, 60.0);
        assert_ne!(canvas.data, first);
        live.rerender(&mut canvas, params.clone(), 30.0);
        assert_eq!(canvas.data, first);
        live.rerender(&mut canvas, params, 30.0);
        assert_eq!(canvas.data, first);
    }

    #[test]
    fn live_stroke_size_grow_then_shrink_leaves_no_smearing() {
        let mut canvas = Image::new(160, 80, Rgba::TRANSPARENT);
        let points: Vec<StrokeSample> = (0..=8)
            .map(|i| {
                StrokeSample::new(
                    PenSample::mouse(20.0 + i as f32 * 8.0, 40.0),
                    0.0,
                    i as f64 * 16.0,
                )
            })
            .collect();
        let mut brush = ToolState::default();
        brush.brush.size = 10.0;
        brush.brush.stabilization = Stabilization::off();
        let small = brush.physical_brush_params(1.0);
        let mut big = small.clone();
        big.size = 48.0;

        let mut reference = Image::new(160, 80, Rgba::TRANSPARENT);
        StrokeCommand {
            points: points.clone(),
            brush: small.clone(),
        }
        .play_from_brush(&mut reference);

        let mut live = stroke_into(&mut canvas, &points, small.clone());
        live.rerender(&mut canvas, big, 40.0);
        live.rerender(&mut canvas, small, 30.0);
        assert_eq!(canvas.data, reference.data);
    }
}

#[cfg(test)]
mod asset_binding_tests {
    use super::*;
    use crita_brush_engine::{BrushApplication, BrushType, GrayTile};

    #[test]
    fn set_predefined_tip_switches_type_and_shares_bitmap() {
        let mut st = ToolState::default();
        assert_eq!(st.brush.brush_type, BrushType::Auto);
        let tile = GrayTile::from_fn(8, 8, |x, y| if x == y { 1.0 } else { 0.0 });
        let mut sampled = crita_brush_engine::SampledTip {
            bitmap: tile.clone(),
            ..Default::default()
        };
        sampled.application = BrushApplication::AlphaMask;
        st.set_predefined_tip(sampled);
        assert_eq!(st.brush.brush_type, BrushType::Predefined);
        assert!(std::sync::Arc::ptr_eq(
            &st.brush.sampled.bitmap.data,
            &tile.data
        ));
    }

    #[test]
    fn set_texture_bitmap_enables_and_reports_source() {
        let mut st = ToolState::default();
        assert_eq!(st.texture_source(), TextureSource::Procedural);
        let tile = GrayTile::from_fn(4, 4, |_, _| 0.5);
        st.set_texture_bitmap(Some(tile.clone()));
        assert_eq!(st.texture_source(), TextureSource::Bitmap);
        assert!(st.brush.texture.enabled);
        assert!(std::sync::Arc::ptr_eq(
            &st.brush.texture.bitmap.as_ref().unwrap().data,
            &tile.data
        ));
        // Reverting to procedural clears the bitmap.
        st.set_texture_bitmap(None);
        assert_eq!(st.texture_source(), TextureSource::Procedural);
    }
}

#[cfg(test)]
mod colorsmudge_engine_tests {
    use super::*;
    use crita_brush_engine::{ColorMixMode, Image, PenSample, SmudgeMode, Surface};

    #[test]
    fn tool_state_builds_colorsmudge_op_with_foreground_and_mix() {
        let mut st = ToolState {
            engine_id: "colorsmudge".to_string(),
            foreground: Rgba::rgb(0.0, 0.0, 1.0),
            colorsmudge: Some(ColorSmudgeParams {
                krita_engine: true,
                mode: SmudgeMode::Dulling,
                use_new_engine: true,
                smudge_rate: 0.0,
                color_rate: 0.8,
                ..ColorSmudgeParams::default()
            }),
            ..ToolState::default()
        };
        st.brush.size = 20.0;
        // Scalar step 20*0.03 = 0.6 px: above Krita's 0.5 px min floor and below
        // 1 px so the 1 px move emits exactly one painted dab (the first dab only
        // anchors, `m_firstRun`). `useAutoSpacing = 0` so auto-spacing doesn't apply.
        st.brush.tip.auto_spacing = false;
        st.brush.spacing = 0.03;
        st.brush.color_mix_mode = ColorMixMode::Pbm;

        let mut op = st.build_paint_op(1.0);
        assert_eq!(op.id(), "colorsmudge");

        // Yellow canvas, blue foreground: PBM mixing turns the dab green.
        let mut canvas = Image::new(48, 48, Rgba::rgb(1.0, 1.0, 0.0));
        op.reset_stroke();
        op.line_to(&mut canvas, &PenSample::mouse(24.0, 24.0));
        op.line_to(&mut canvas, &PenSample::mouse(25.0, 24.0));
        let px = canvas.get(25, 24);
        assert!(
            px.g > px.r && px.g > px.b,
            "azul (foreground) + amarelo (canvas) com PBM deve dar verde: {px:?}"
        );
    }
}
