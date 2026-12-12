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

use crita_brush_engine::{PixelBrushParams, StrokeCommand};

/// O estado da ferramenta ativa: engine e preset do brush. A estabilização de
/// traço é propriedade do brush (`brush.stabilization`), estilo CSP — não é
/// mais uma opção global separada.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolState {
    pub engine_id: String,
    pub brush: PixelBrushParams,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            engine_id: "defaultbrush".to_string(),
            brush: PixelBrushParams::default(),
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
}
