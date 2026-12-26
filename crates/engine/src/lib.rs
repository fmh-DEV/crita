//! Estado de ferramenta e comandos — a camada entre a UI e o brush engine,
//! no formato do `engine-core` do PhotoCraft.
//!
//! A UI nunca escreve o brush direto no engine: ela edita um **draft** e
//! commita um comando [`SetBrush`] (com coalescing por gesto), ou fecha um
//! traço como [`StrokeCommand`]. O `Journal` guarda a sequência e é o que o
//! undo/MCP vão ler.
//!
//! Por enquanto o brush é [`PixelBrushParams`] (o preset que o Pixel Brush
//! consome). `BrushOptions` da UI some; o editor passa a editar um draft deste
//! tipo e o comando valida/clampa antes de aplicar.

mod live_stroke;
pub use live_stroke::LiveStroke;
mod tile_patch;
pub use tile_patch::{PaintRecorder, Rect as UndoRect, UndoTilePatch, TILE as UNDO_TILE};

use crita_brush_engine::{
    factory_for, ColorSmudgeBrush, ColorSmudgeCurves, ColorSmudgeParams, MaskingBehavior, PaintOp,
    PaintingMode, PixelBrush, PixelBrushParams, Rgba, SampledTip, Stabilization, StrokeCommand,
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

    /// `tools.setBrush`: aplica o draft editado pela UI e registra no journal.
    /// Um `coalesce` igual ao do último `SetBrush` funde o arrasto num único
    /// comando (como o PhotoCraft faz por slider).
    pub fn set_brush(
        &mut self,
        journal: &mut Journal,
        draft: PixelBrushParams,
        coalesce: Option<&str>,
    ) {
        let after = Self::validate_brush(draft);
        if after == self.brush {
            return;
        }
        let before = std::mem::replace(&mut self.brush, after.clone());
        journal.set_brush(before, after, coalesce);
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
        if self.engine_id == "colorsmudge" {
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
            return Box::new(brush);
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

/// Um `tools.setBrush` concluído.
#[derive(Clone, Debug, PartialEq)]
pub struct BrushEdit {
    pub before: PixelBrushParams,
    pub after: PixelBrushParams,
    pub coalesce: Option<String>,
}

/// O journal de comandos do documento/tool (o que o undo e o MCP leem).
#[derive(Clone, Debug, Default)]
pub struct Journal {
    entries: Vec<Entry>,
}

#[derive(Clone, Debug)]
pub enum Entry {
    SetBrush(Box<BrushEdit>),
    /// `paint.stroke`: um traço inteiro, replayável. Boxed because a stroke
    /// carries its full sample list and is much larger than a brush edit;
    /// journal entries are not hot, but the enum stays small in memory.
    PaintStroke(Box<StrokeCommand>),
}

impl Journal {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn set_brush(
        &mut self,
        before: PixelBrushParams,
        after: PixelBrushParams,
        coalesce: Option<&str>,
    ) {
        // Coalesce a drag: the same key replaces the pending after-state.
        if let (Some(key), Some(Entry::SetBrush(last))) = (coalesce, self.entries.last_mut()) {
            if last.coalesce.as_deref() == Some(key) {
                last.after = after;
                return;
            }
        }
        self.entries.push(Entry::SetBrush(Box::new(BrushEdit {
            before,
            after,
            coalesce: coalesce.map(str::to_string),
        })));
        self.trim();
    }

    pub fn paint_stroke(&mut self, stroke: StrokeCommand) {
        self.entries.push(Entry::PaintStroke(Box::new(stroke)));
        self.trim();
    }

    fn trim(&mut self) {
        const MAX: usize = 200;
        if self.entries.len() > MAX {
            self.entries.remove(0);
        }
    }

    /// O brush que a sessão tinha no começo do journal (undo do primeiro
    /// SetBrush; ainda não há undo/redo completo).
    pub fn initial_brush(&self) -> Option<&PixelBrushParams> {
        match self.entries.first() {
            Some(Entry::SetBrush(edit)) => Some(&edit.before),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_brush_coalesces_one_drag() {
        let mut tool = ToolState::default();
        let mut journal = Journal::default();
        let mut draft = tool.brush.clone();
        draft.size = 40.0;
        tool.set_brush(&mut journal, draft.clone(), Some("size"));
        draft.size = 50.0;
        tool.set_brush(&mut journal, draft, Some("size"));
        assert_eq!(journal.entries().len(), 1, "um arrasto = um comando");
        let Entry::SetBrush(edit) = &journal.entries()[0] else {
            panic!()
        };
        assert_eq!(edit.after.size, 50.0);
        assert_eq!(
            edit.before.size,
            PixelBrushParams::default().size,
            "before é o brush inicial"
        );
    }

    #[test]
    fn set_brush_without_coalesce_is_a_new_command() {
        let mut tool = ToolState::default();
        let mut journal = Journal::default();
        let mut draft = tool.brush.clone();
        draft.size = 40.0;
        tool.set_brush(&mut journal, draft.clone(), None);
        draft.size = 50.0;
        tool.set_brush(&mut journal, draft, None);
        assert_eq!(journal.entries().len(), 2);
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
    fn stroke_is_journaled() {
        let mut journal = Journal::default();
        let stroke = StrokeCommand {
            points: Vec::new(),
            brush: PixelBrushParams::default(),
        };
        journal.paint_stroke(stroke);
        assert!(matches!(journal.entries()[0], Entry::PaintStroke(_)));
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;
    use crita_brush_engine::{PenSample, StrokeSample};

    /// A UI drag edits the draft; the command coalesces it into one entry and
    /// the stroke then captures that brush, so the journal tells the whole
    /// story: brush edit, then stroke.
    #[test]
    fn ui_drag_then_stroke_leaves_two_entries() {
        let mut tool = ToolState::default();
        let mut journal = Journal::default();

        // Three frames of a slider drag, same gesture key.
        for size in [30.0, 40.0, 52.0] {
            let mut draft = tool.brush.clone();
            draft.size = size;
            tool.set_brush(&mut journal, draft, Some("brush.size"));
        }
        assert_eq!(
            journal.entries().len(),
            1,
            "o arrasto inteiro é um tools.setBrush"
        );
        assert_eq!(tool.brush.size, 52.0);

        // The stroke captures the committed brush, not the draft's origin.
        let mut brush = tool.brush.clone();
        brush.color = crita_brush_engine::Rgba::BLACK;
        journal.paint_stroke(StrokeCommand {
            points: vec![
                StrokeSample::new(PenSample::mouse(0.0, 0.0), 0.0, 0.0),
                StrokeSample::new(PenSample::mouse(10.0, 0.0), 0.0, 10.0),
            ],
            brush,
        });

        let entries = journal.entries();
        assert_eq!(entries.len(), 2);
        let Entry::SetBrush(edit) = &entries[0] else {
            panic!("primeiro é tools.setBrush")
        };
        assert_eq!(
            (edit.before.size, edit.after.size),
            (PixelBrushParams::default().size, 52.0)
        );
        let Entry::PaintStroke(stroke) = &entries[1] else {
            panic!("segundo é paint.stroke")
        };
        assert_eq!(stroke.brush.size, 52.0, "o traço carrega o brush commitado");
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
        // foreground/background flow into the params
        tool.foreground = Rgba::rgb(0.1, 0.2, 0.3);
        tool.background = Rgba::rgb(0.9, 0.8, 0.7);
        let p3 = tool.physical_brush_params(1.0);
        assert!((p3.color.r - 0.1).abs() < 1e-6 && (p3.color.g - 0.2).abs() < 1e-6);
        assert!((p3.background.r - 0.9).abs() < 1e-6);
        assert_eq!(p3.color.a, 1.0);
    }

    /// Captures a stroke's original tiles (as `end_stroke` does) by painting
    /// the recorded path once into `canvas`, then returning the `LiveStroke`
    /// over the captured originals. Returns the live stroke and the rendered
    /// canvas.
    fn stroke_into(
        canvas: &mut crita_brush_engine::Image,
        points: &[crita_brush_engine::StrokeSample],
        params: crita_brush_engine::PixelBrushParams,
    ) -> LiveStroke {
        use crate::tile_patch::{PaintRecorder, Rect};
        use crita_brush_engine::StrokeCommand;
        // Capture the whole area the stroke can reach, before painting.
        let reach = (params.size * 0.5 + 2.0).ceil() as i32;
        let (mut minx, mut miny, mut maxx, mut maxy) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for s in points {
            let (x, y) = (s.pen.pos.0, s.pen.pos.1);
            minx = minx.min(x.floor() as i32);
            miny = miny.min(y.floor() as i32);
            maxx = maxx.max(x.ceil() as i32);
            maxy = maxy.max(y.ceil() as i32);
        }
        let rect = Rect::new([minx - reach, miny - reach], [maxx + reach, maxy + reach]);
        let mut rec = PaintRecorder::new();
        rec.capture(canvas, rect);
        StrokeCommand {
            points: points.to_vec(),
            brush: params.clone(),
        }
        .play_from_brush(canvas);
        let patch = rec.finish().expect("stroke captured tiles");
        let dirty = Rect::new([minx - reach, miny - reach], [maxx + reach, maxy + reach]);
        LiveStroke::new(patch, points.to_vec(), dirty)
    }

    #[test]
    fn live_stroke_restores_originals_and_rerenders_deterministically() {
        use crita_brush_engine::{Image, PenSample, Rgba, StrokeSample, Surface};
        let mut canvas = Image::new(80, 40, Rgba::TRANSPARENT);
        // Pre-stroke state: a red filled canvas.
        for y in 0..40 {
            for x in 0..80 {
                canvas.set_pixel(x, y, Rgba::rgb(0.9, 0.1, 0.1));
            }
        }
        let original = canvas.data.clone();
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

        // Render the stroke once, capturing its original tiles.
        let mut live = stroke_into(&mut canvas, &points, params.clone());
        let first = canvas.data.clone();
        assert!(
            canvas.data != original,
            "o traço foi pintado sobre o canvas"
        );

        // A bigger brush: re-render restores originals then replays larger.
        let mut bigger = params.clone();
        bigger.size = 40.0;
        live.rerender(&mut canvas, bigger.clone());
        let big = canvas.data.clone();
        assert!(big != first, "brush maior re-renderiza diferente");

        // Back to the small brush: must match the first render exactly (extra
        // tiles captured for the big pass are restored to their clean originals,
        // then the small stroke is replayed).
        live.rerender(&mut canvas, params.clone());
        assert_eq!(
            canvas.data, first,
            "voltar ao brush pequeno é idêntico ao 1º render"
        );

        // Re-rendering again from the same originals is deterministic.
        live.rerender(&mut canvas, params.clone());
        assert_eq!(canvas.data, first, "replay determinístico");
    }

    #[test]
    fn live_stroke_size_grow_then_shrink_leaves_no_smearing() {
        // Paint a stroke, grow the brush (reaches new tiles), shrink back, and
        // assert the shrunk result equals a fresh small render — no leftover ink
        // from the big pass.
        use crita_brush_engine::{Image, PenSample, Rgba, StrokeSample};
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

        // Reference: fresh small render on a clean canvas.
        let mut reference = Image::new(160, 80, Rgba::TRANSPARENT);
        crita_brush_engine::StrokeCommand {
            points: points.clone(),
            brush: small.clone(),
        }
        .play_from_brush(&mut reference);

        // Live: paint small (captures tiles), grow, shrink.
        let mut live = stroke_into(&mut canvas, &points, small.clone());
        live.rerender(&mut canvas, big);
        live.rerender(&mut canvas, small);
        assert_eq!(
            canvas.data, reference.data,
            "após crescer e encolher, igual a um render pequeno limpo (sem borrão)"
        );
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
        // Dense spacing so the 1 px move emits exactly one painted dab (the
        // stroke's first dab only anchors, Krita `m_firstRun`).
        st.brush.spacing = 0.02;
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
