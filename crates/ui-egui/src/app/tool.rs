//! The brush tool as craft's `CanvasTool` (press/drag/release back to `CritaApp`).

use eframe::egui;

use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};

use crate::app::state::Tool;
use crate::app::CritaApp;

/// The selected tool as craft's `CanvasTool`: the host calls it for the
/// background presses/drags/releases the canvas controls did not claim, and
/// the picture is shown after it in the same pass.
pub(crate) struct BrushTool<'a> {
    pub(crate) app: &'a mut CritaApp,
    pub(crate) ctx: egui::Context,
}

impl BrushTool<'_> {
    fn pos(&self, cx: &ToolContext<'_>, pointer: &ToolPointer) -> Option<(f32, f32)> {
        let space = cx.space()?;
        // Document = physical buffer: `to_doc` returns physical pixels.
        let p = space.view.to_doc(pointer.pos);
        Some((p.x as f32, p.y as f32))
    }
}

impl CanvasTool for BrushTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        let Some(pos) = self.pos(cx, pointer) else {
            return ToolAction::Ignored;
        };
        if self.app.tool == Tool::Brush && self.app.is_liquify_active() {
            if self.app.document.active_layer().locked {
                self.app.doc_io.status = Some(crate::i18n::t("Layer is locked"));
                return ToolAction::Ignored;
            }
            self.app.begin_liquify_drag(pos);
            return ToolAction::Claimed;
        }
        match self.app.tool {
            Tool::Eyedropper => {
                self.app.pick_at(pos);
                ToolAction::Done
            }
            Tool::Brush | Tool::Eraser => {
                if self.app.document.active_layer().locked {
                    self.app.doc_io.status = Some(crate::i18n::t("Layer is locked"));
                    return ToolAction::Ignored;
                }
                self.app.begin_stroke(pos, pointer.time);
                ToolAction::Claimed
            }
        }
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        if let Some(pos) = self.pos(cx, pointer) {
            if self.app.tool == Tool::Brush && self.app.is_liquify_active() {
                self.app.continue_liquify_drag(pos);
            } else {
                self.app.continue_stroke(pos, pointer.time);
            }
        }
    }

    /// The brush is a freehand tool: it needs EVERY pointer move of the pass,
    /// not just the latest position. With the default (`false`) the host hands
    /// the tool one sample per frame, so a fast stroke degenerates into a
    /// polyline (straight chords between sparse samples). Taking every move
    /// feeds the real high-rate samples, so fast curves stay smooth.
    fn takes_every_move(&self) -> bool {
        matches!(self.app.tool, Tool::Brush | Tool::Eraser)
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        if self.app.tool == Tool::Brush && self.app.is_liquify_active() {
            if let Some(pos) = self.pos(cx, pointer) {
                self.app.continue_liquify_drag(pos);
            }
            self.app.end_liquify_drag();
            return;
        }
        if let Some(pos) = self.pos(cx, pointer) {
            // The release sample is the final point of the stroke.
            self.app.continue_stroke(pos, pointer.time);
        }
        if self.app.stroke.is_some() {
            self.app.end_stroke(&self.ctx);
        }
    }

    fn cancel(&mut self, _reason: craft::behavior::CancelReason, _cx: &mut ToolContext<'_>) {
        if self.app.tool == Tool::Brush && self.app.is_liquify_active() {
            self.app.end_liquify_drag();
            return;
        }
        if self.app.stroke.is_some() {
            self.app.end_stroke(&self.ctx);
        }
    }

    fn paint(&self, draw: &craft::ui::primitives::Draw<'_>, cx: &ToolContext<'_>) {
        if !matches!(self.app.tool, Tool::Brush | Tool::Eraser) {
            return;
        }
        let (Some(pointer), Some(space)) = (cx.pointer.as_ref(), cx.space()) else {
            return;
        };
        // Document = physical buffer: the brush's radius is `size × ppp / 2`
        // physical px; `view.zoom` is points per document unit.
        let radius = (self.app.physical_brush_size() * 0.5 * space.view.zoom as f32).max(0.5);
        let circle = craft::ui::primitives::PaintShape::Circle(pointer.pos, radius);
        draw.stroke(
            &circle,
            craft::ui::primitives::DataWidth::points(1.0),
            craft::ui::style::DataColor::new(egui::Color32::from_rgba_unmultiplied(
                255, 255, 255, 170,
            )),
        );
        draw.stroke(
            &craft::ui::primitives::PaintShape::Circle(pointer.pos, radius + 1.0),
            craft::ui::primitives::DataWidth::points(1.0),
            craft::ui::style::DataColor::new(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 120)),
        );
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Freehand("no keyboard path: a brush stroke is pointer only")
    }
}
