//! Document and layer tree model (ADR-0024/0028 S2, ADR-0029 Phase 2). GUI-free,
//! sparse copy-on-write tile layer buffers (`SparseImage`). Brush kernels still
//! paint on dense `Image` staging scratch in the UI, copied back over dirty
//! rects. `layers` order is bottom-to-top (`layers[0]` is bottom-most).

use crita_brush_engine::{BrushCompositeOp, Rgba, SparseImage};

use crate::tile_patch::{Rect, TilePatch};

/// Default RAM ceiling for a document's layer pixel buffers (4 GiB).
pub const DEFAULT_MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024 * 1024;
/// Maximum UTF-8 byte length of a layer name in `.crita` and layer commands.
pub const MAX_LAYER_NAME_BYTES: usize = 65_536;

/// Truncates `s` to at most `max_bytes` on a valid UTF-8 char boundary.
pub fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LayerBlendMode {
    #[default]
    Normal,
    Erase,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    Burn,
    Addition,
    Divide,
    Color,
    Luminosity,
    Hue,
    Saturation,
    SoftLightSvg,
    LinearBurn,
    LinearDodge,
    HardLight,
    Subtract,
    Difference,
    Exclusion,
    Parallel,
}

impl LayerBlendMode {
    pub const ALL: [LayerBlendMode; 23] = [
        LayerBlendMode::Normal,
        LayerBlendMode::Erase,
        LayerBlendMode::Multiply,
        LayerBlendMode::Screen,
        LayerBlendMode::Overlay,
        LayerBlendMode::Darken,
        LayerBlendMode::Lighten,
        LayerBlendMode::ColorDodge,
        LayerBlendMode::Burn,
        LayerBlendMode::Addition,
        LayerBlendMode::Divide,
        LayerBlendMode::Color,
        LayerBlendMode::Luminosity,
        LayerBlendMode::Hue,
        LayerBlendMode::Saturation,
        LayerBlendMode::SoftLightSvg,
        LayerBlendMode::LinearBurn,
        LayerBlendMode::LinearDodge,
        LayerBlendMode::HardLight,
        LayerBlendMode::Subtract,
        LayerBlendMode::Difference,
        LayerBlendMode::Exclusion,
        LayerBlendMode::Parallel,
    ];

    pub fn label(self) -> &'static str {
        self.brush_op().label()
    }

    /// Krita composite id stored in `.crita` `manifest.json` (`format_version: 1`).
    pub fn as_str(self) -> &'static str {
        self.brush_op().krita_id()
    }

    pub fn category(self) -> crita_brush_engine::BlendCategory {
        self.brush_op().category()
    }

    pub fn brush_op(self) -> BrushCompositeOp {
        match self {
            LayerBlendMode::Normal => BrushCompositeOp::Normal,
            LayerBlendMode::Erase => BrushCompositeOp::Erase,
            LayerBlendMode::Multiply => BrushCompositeOp::Multiply,
            LayerBlendMode::Screen => BrushCompositeOp::Screen,
            LayerBlendMode::Overlay => BrushCompositeOp::Overlay,
            LayerBlendMode::Darken => BrushCompositeOp::Darken,
            LayerBlendMode::Lighten => BrushCompositeOp::Lighten,
            LayerBlendMode::ColorDodge => BrushCompositeOp::ColorDodge,
            LayerBlendMode::Burn => BrushCompositeOp::Burn,
            LayerBlendMode::Addition => BrushCompositeOp::Addition,
            LayerBlendMode::Divide => BrushCompositeOp::Divide,
            LayerBlendMode::Color => BrushCompositeOp::Color,
            LayerBlendMode::Luminosity => BrushCompositeOp::Luminosity,
            LayerBlendMode::Hue => BrushCompositeOp::Hue,
            LayerBlendMode::Saturation => BrushCompositeOp::Saturation,
            LayerBlendMode::SoftLightSvg => BrushCompositeOp::SoftLightSvg,
            LayerBlendMode::LinearBurn => BrushCompositeOp::LinearBurn,
            LayerBlendMode::LinearDodge => BrushCompositeOp::LinearDodge,
            LayerBlendMode::HardLight => BrushCompositeOp::HardLight,
            LayerBlendMode::Subtract => BrushCompositeOp::Subtract,
            LayerBlendMode::Difference => BrushCompositeOp::Difference,
            LayerBlendMode::Exclusion => BrushCompositeOp::Exclusion,
            LayerBlendMode::Parallel => BrushCompositeOp::Parallel,
        }
    }
}

pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend_mode: LayerBlendMode,
    /// Locks pixel edits (painting, erasing, Clear, Merge Down) on this layer.
    pub locked: bool,
    pub image: SparseImage,
}

impl Layer {
    /// Copies pixels (CoW `Arc` tile refcount bump, zero pixel memcpy) and
    /// properties into a fresh layer with a new identity.
    pub fn duplicated_with(&self, new_id: LayerId, name: String) -> Layer {
        let image = self.image.clone_cow();
        Layer {
            id: new_id,
            name,
            visible: self.visible,
            opacity: self.opacity,
            blend_mode: self.blend_mode,
            locked: self.locked,
            image,
        }
    }
}

/// Lightweight layer metadata without pixel storage (used by `AddLayer`).
#[derive(Clone, Debug, PartialEq)]
pub struct LayerMeta {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend_mode: LayerBlendMode,
    pub locked: bool,
}

impl LayerMeta {
    pub fn from_layer(l: &Layer) -> Self {
        Self {
            id: l.id,
            name: l.name.clone(),
            visible: l.visible,
            opacity: l.opacity,
            blend_mode: l.blend_mode,
            locked: l.locked,
        }
    }

    pub fn to_layer(&self, width: usize, height: usize) -> Layer {
        Layer {
            id: self.id,
            name: self.name.clone(),
            visible: self.visible,
            opacity: self.opacity,
            blend_mode: self.blend_mode,
            locked: self.locked,
            image: SparseImage::new(width, height),
        }
    }
}

pub struct Document {
    pub width: usize,
    pub height: usize,
    pub dpi: u32,
    /// Bottom-to-top layer stack (`layers[0]` is bottom-most).
    pub layers: Vec<Layer>,
    pub active: LayerId,
    pub(crate) next_layer_id: u64,
    /// Zero-buffer background paper: `Some(color)` paints an opaque paper fill,
    /// `None` keeps the document transparent. Defaults to `Some(Rgba::WHITE)`;
    /// never allocates a pixel layer buffer.
    pub paper: Option<Rgba>,
}

impl Document {
    pub fn new(width: usize, height: usize, dpi: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let first = Layer {
            locked: false,
            id: LayerId(1),
            name: "Layer 1".to_owned(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: SparseImage::new(w, h),
        };
        Self {
            width: w,
            height: h,
            dpi: dpi.max(1),
            layers: vec![first],
            active: LayerId(1),
            next_layer_id: 2,
            paper: Some(Rgba::WHITE),
        }
    }

    pub fn active_layer(&self) -> &Layer {
        let idx = self.active_index();
        &self.layers[idx]
    }

    pub fn active_layer_mut(&mut self) -> &mut Layer {
        let idx = self.active_index();
        &mut self.layers[idx]
    }

    pub fn active_index(&self) -> usize {
        self.layer_index(self.active).unwrap_or(0)
    }

    pub fn layer(&self, id: LayerId) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    pub fn layer_mut(&mut self, id: LayerId) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }

    pub fn layer_index(&self, id: LayerId) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    pub fn allocate_layer_id(&mut self) -> LayerId {
        loop {
            let next = self.next_layer_id.max(1);
            self.next_layer_id = next.saturating_add(1).max(1);
            if self.layer_index(LayerId(next)).is_none() {
                return LayerId(next);
            }
        }
    }

    /// Rebuilds a document from validated saved parts preserving layer IDs.
    pub(crate) fn from_loaded_parts(
        width: usize,
        height: usize,
        dpi: u32,
        layers: Vec<Layer>,
        active: LayerId,
    ) -> Result<Self, String> {
        if layers.is_empty() {
            return Err("document must have at least one layer".into());
        }
        if layers.iter().all(|l| l.id != active) {
            return Err("active_layer does not match any saved layer".into());
        }
        let max_id = layers.iter().map(|l| l.id.0).max().unwrap_or(0);
        Ok(Self {
            width: width.max(1),
            height: height.max(1),
            dpi: dpi.max(1),
            layers,
            active,
            next_layer_id: max_id.saturating_add(1).max(1),
            paper: Some(Rgba::WHITE),
        })
    }

    pub fn full_rect(&self) -> Rect {
        Rect::new([0, 0], [self.width as i32 - 1, self.height as i32 - 1])
    }

    /// Total bytes of resident sparse tile pixel storage across all layers.
    pub fn pixel_bytes(&self) -> usize {
        self.layers.iter().fold(0usize, |acc, l| {
            acc.saturating_add(l.image.allocated_bytes())
        })
    }

    /// Pixel bytes one newly allocated layer of this document size would take.
    pub fn layer_pixel_bytes(&self) -> usize {
        self.width
            .saturating_mul(self.height)
            .saturating_mul(std::mem::size_of::<Rgba>())
    }

    /// Whether adding one more full layer buffer keeps pixel storage <= `max_bytes`.
    pub fn can_add_layer_within(&self, max_bytes: usize) -> bool {
        self.pixel_bytes().saturating_add(self.layer_pixel_bytes()) <= max_bytes
    }
}

/// Reversible layer-tree mutations stored in the unified document `History`.
/// `apply` performs the forward (redo) mutation; `revert` undoes it.
/// Both take `&mut self` because `RemoveLayer` moves pixel ownership between
/// `doc` and the `History` slot instead of cloning pixel buffers.
pub enum LayerTreeEdit {
    AddLayer {
        meta: LayerMeta,
        index: usize,
        prev_active: LayerId,
    },
    RemoveLayer {
        layer_id: LayerId,
        /// Pixel owner while removed from `doc`: `Some` when pixels live in
        /// the History slot, `None` when pixels live in `doc.layers`.
        layer: Option<Layer>,
        index: usize,
        prev_active: LayerId,
        next_active: LayerId,
    },
    SetLayerVisibility {
        layer_id: LayerId,
        before: bool,
        after: bool,
    },
    SetLayerOpacity {
        layer_id: LayerId,
        before: f32,
        after: f32,
    },
    /// Reorders one layer within the bottom-to-top stack (`active` by ID is
    /// unaffected).
    MoveLayer {
        layer_id: LayerId,
        from_index: usize,
        to_index: usize,
    },
    /// Inserts a duplicated layer. Like `RemoveLayer`, pixel ownership moves
    /// between `doc` and the `layer` slot instead of cloning on redo.
    DuplicateLayer {
        layer_id: LayerId,
        layer: Option<Layer>,
        index: usize,
        prev_active: LayerId,
    },
    SetLayerBlendMode {
        layer_id: LayerId,
        before: LayerBlendMode,
        after: LayerBlendMode,
    },
    SetLayerName {
        layer_id: LayerId,
        before: String,
        after: String,
    },
    SetLayerLocked {
        layer_id: LayerId,
        before: bool,
        after: bool,
    },
    SetPaper {
        before: Option<Rgba>,
        after: Option<Rgba>,
    },
    /// Merges `source_id` into `target_id` and removes `source_id` from the
    /// stack. Target keeps its name/opacity/blend/visibility; merged pixels
    /// blend source onto target pixels using source's opacity/blend mode.
    /// Target undo uses a sparse `TilePatch` (only tiles touched by source),
    /// and the source `Layer` moves between `doc` and slot without cloning.
    MergeDown {
        target_id: LayerId,
        source_id: LayerId,
        target_patch: Option<TilePatch>,
        source: Option<Layer>,
        source_index: usize,
        prev_active: LayerId,
    },
}

fn move_layer_to(doc: &mut Document, layer_id: LayerId, target: usize) {
    let len = doc.layers.len();
    if len < 2 {
        return;
    }
    if let Some(cur) = doc.layer_index(layer_id) {
        let dst = target.min(len - 1);
        if cur != dst {
            let l = doc.layers.remove(cur);
            doc.layers.insert(dst, l);
        }
    }
}

impl LayerTreeEdit {
    pub fn apply(&mut self, doc: &mut Document) {
        match self {
            LayerTreeEdit::AddLayer { meta, index, .. } => {
                if doc.layer_index(meta.id).is_none() {
                    let l = meta.to_layer(doc.width, doc.height);
                    let idx = (*index).min(doc.layers.len());
                    doc.layers.insert(idx, l);
                }
                doc.active = meta.id;
            }
            LayerTreeEdit::RemoveLayer {
                layer_id,
                layer,
                next_active,
                ..
            } => {
                // Move `Layer` (Vec pointer) from `doc` into the History slot.
                if doc.layers.len() > 1 {
                    if let Some(pos) = doc.layer_index(*layer_id) {
                        *layer = Some(doc.layers.remove(pos));
                    }
                }
                if !doc.layers.is_empty() {
                    doc.active = if doc.layer_index(*next_active).is_some() {
                        *next_active
                    } else {
                        doc.active_layer().id
                    };
                }
            }
            LayerTreeEdit::SetLayerVisibility {
                layer_id, after, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.visible = *after;
                }
            }
            LayerTreeEdit::SetLayerOpacity {
                layer_id, after, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.opacity = after.clamp(0.0, 1.0);
                }
            }
            LayerTreeEdit::MoveLayer {
                layer_id, to_index, ..
            } => {
                move_layer_to(doc, *layer_id, *to_index);
            }
            LayerTreeEdit::DuplicateLayer {
                layer_id,
                layer,
                index,
                ..
            } => {
                if doc.layer_index(*layer_id).is_none() {
                    if let Some(owned) = layer.take() {
                        let pos = (*index).min(doc.layers.len());
                        doc.layers.insert(pos, owned);
                    }
                }
                if doc.layer_index(*layer_id).is_some() {
                    doc.active = *layer_id;
                }
            }
            LayerTreeEdit::SetLayerBlendMode {
                layer_id, after, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.blend_mode = *after;
                }
            }
            LayerTreeEdit::SetLayerName {
                layer_id, after, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.name = after.clone();
                }
            }
            LayerTreeEdit::SetLayerLocked {
                layer_id, after, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.locked = *after;
                }
            }
            LayerTreeEdit::SetPaper { after, .. } => {
                doc.paper = *after;
            }
            LayerTreeEdit::MergeDown {
                target_id,
                source_id,
                target_patch,
                source,
                ..
            } => {
                if doc.layer_index(*target_id).is_none() {
                    return;
                }
                if target_patch.is_none() {
                    if let Some(pos) = doc.layer_index(*source_id) {
                        let removed = doc.layers.remove(pos);
                        if let Some(t) = doc.layer_mut(*target_id) {
                            *target_patch = Some(TilePatch::merge_sparse_layers_patch(
                                &mut t.image,
                                &removed.image,
                                removed.opacity,
                                removed.visible,
                                removed.blend_mode.brush_op(),
                            ));
                        }
                        *source = Some(removed);
                    }
                } else if let Some(patch) = target_patch.as_ref() {
                    if let Some(t) = doc.layer_mut(*target_id) {
                        patch.restore_after_sparse(&mut t.image);
                    }
                }
                if let Some(pos) = doc.layer_index(*source_id) {
                    *source = Some(doc.layers.remove(pos));
                }
                if doc.layer_index(*target_id).is_some() {
                    doc.active = *target_id;
                }
            }
        }
    }

    pub fn revert(&mut self, doc: &mut Document) {
        match self {
            LayerTreeEdit::AddLayer {
                meta, prev_active, ..
            } => {
                if let Some(pos) = doc.layer_index(meta.id) {
                    doc.layers.remove(pos);
                }
                if !doc.layers.is_empty() {
                    doc.active = if doc.layer_index(*prev_active).is_some() {
                        *prev_active
                    } else {
                        doc.active_layer().id
                    };
                }
            }
            LayerTreeEdit::RemoveLayer {
                layer_id,
                layer,
                index,
                prev_active,
                ..
            } => {
                // Move `Layer` from History slot back into `doc` (no clone).
                if doc.layer_index(*layer_id).is_none() {
                    if let Some(owned) = layer.take() {
                        let pos = (*index).min(doc.layers.len());
                        doc.layers.insert(pos, owned);
                    }
                }
                if !doc.layers.is_empty() {
                    doc.active = if doc.layer_index(*prev_active).is_some() {
                        *prev_active
                    } else {
                        doc.active_layer().id
                    };
                }
            }
            LayerTreeEdit::SetLayerVisibility {
                layer_id, before, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.visible = *before;
                }
            }
            LayerTreeEdit::SetLayerOpacity {
                layer_id, before, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.opacity = before.clamp(0.0, 1.0);
                }
            }
            LayerTreeEdit::MoveLayer {
                layer_id,
                from_index,
                ..
            } => {
                move_layer_to(doc, *layer_id, *from_index);
            }
            LayerTreeEdit::DuplicateLayer {
                layer_id,
                layer,
                prev_active,
                ..
            } => {
                if let Some(pos) = doc.layer_index(*layer_id) {
                    let removed = doc.layers.remove(pos);
                    *layer = Some(removed);
                }
                if !doc.layers.is_empty() {
                    doc.active = if doc.layer_index(*prev_active).is_some() {
                        *prev_active
                    } else {
                        doc.active_layer().id
                    };
                }
            }
            LayerTreeEdit::SetLayerBlendMode {
                layer_id, before, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.blend_mode = *before;
                }
            }
            LayerTreeEdit::SetLayerName {
                layer_id, before, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.name = before.clone();
                }
            }
            LayerTreeEdit::SetLayerLocked {
                layer_id, before, ..
            } => {
                if let Some(l) = doc.layer_mut(*layer_id) {
                    l.locked = *before;
                }
            }
            LayerTreeEdit::SetPaper { before, .. } => {
                doc.paper = *before;
            }
            LayerTreeEdit::MergeDown {
                target_id,
                source_id,
                target_patch,
                source,
                source_index,
                prev_active,
            } => {
                if let Some(patch) = target_patch.as_ref() {
                    if let Some(t) = doc.layer_mut(*target_id) {
                        patch.restore_before_sparse(&mut t.image);
                    }
                }
                if doc.layer_index(*source_id).is_none() {
                    if let Some(owned) = source.take() {
                        let pos = (*source_index).min(doc.layers.len());
                        doc.layers.insert(pos, owned);
                    }
                }
                if !doc.layers.is_empty() {
                    doc.active = if doc.layer_index(*prev_active).is_some() {
                        *prev_active
                    } else if doc.layer_index(*target_id).is_some() {
                        *target_id
                    } else {
                        doc.active_layer().id
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crita_brush_engine::Image;

    fn tile0_ptr(img: &SparseImage) -> *const Rgba {
        img.tile(0, 0).expect("tile (0,0) resident").as_ptr()
    }

    #[test]
    fn layer_ids_monotonic_and_layer_order_bottom_to_top() {
        let mut doc = Document::new(10, 10, 300);
        let a = doc.active;
        let id_b = doc.allocate_layer_id();
        let meta = LayerMeta {
            locked: false,
            id: id_b,
            name: "Top".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
        };
        LayerTreeEdit::AddLayer {
            meta,
            index: 1,
            prev_active: a,
        }
        .apply(&mut doc);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.layers[1].id, id_b);
        assert_eq!(doc.active, id_b);
        assert_ne!(doc.allocate_layer_id(), id_b);
    }

    #[test]
    fn remove_layer_edit_moves_ownership_without_pixel_clones_and_restores() {
        let mut doc = Document::new(16, 16, 300);
        let bottom = doc.active;
        doc.active_layer_mut()
            .image
            .set_pixel(3, 3, Rgba::rgb(1.0, 0.0, 0.0));
        let top_id = doc.allocate_layer_id();
        doc.layers.push(Layer {
            locked: false,
            id: top_id,
            name: "L2".into(),
            visible: true,
            opacity: 0.7,
            blend_mode: LayerBlendMode::Multiply,
            image: SparseImage::new(16, 16),
        });
        doc.active = top_id;
        doc.active_layer_mut()
            .image
            .set_pixel(8, 8, Rgba::rgb(0.0, 1.0, 0.0));

        let ptr_in_doc = tile0_ptr(&doc.layers[1].image);
        let mut edit = LayerTreeEdit::RemoveLayer {
            layer_id: top_id,
            layer: None,
            index: 1,
            prev_active: top_id,
            next_active: bottom,
        };
        edit.apply(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.active, bottom);
        assert_eq!(
            edit_ptr(&edit),
            ptr_in_doc,
            "pixel Vec moved to History slot without cloning"
        );

        edit.revert(&mut doc);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.active, top_id);
        assert_eq!(
            tile0_ptr(&doc.layers[1].image),
            ptr_in_doc,
            "same Vec pointer back in doc"
        );
        assert_eq!(doc.layers[1].image.get(8, 8), Rgba::rgb(0.0, 1.0, 0.0));
        assert_eq!(doc.layers[1].opacity, 0.7);
        edit.apply(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.active, bottom);
    }

    fn edit_ptr(e: &LayerTreeEdit) -> *const Rgba {
        match e {
            LayerTreeEdit::RemoveLayer { layer: Some(l), .. }
            | LayerTreeEdit::DuplicateLayer { layer: Some(l), .. }
            | LayerTreeEdit::MergeDown {
                source: Some(l), ..
            } => tile0_ptr(&l.image),
            _ => std::ptr::null(),
        }
    }

    #[test]
    fn move_layer_reorders_bottom_to_top_and_keeps_active_id() {
        let mut doc = Document::new(8, 8, 300);
        let bottom = doc.active;
        let mid = doc.allocate_layer_id();
        let top = doc.allocate_layer_id();
        for (id, name) in [(mid, "Mid"), (top, "Top")] {
            doc.layers.push(Layer {
                locked: false,
                id,
                name: name.into(),
                visible: true,
                opacity: 1.0,
                blend_mode: LayerBlendMode::Normal,
                image: SparseImage::new(8, 8),
            });
        }
        doc.active = top;

        let mut edit = LayerTreeEdit::MoveLayer {
            layer_id: top,
            from_index: 2,
            to_index: 0,
        };
        edit.apply(&mut doc);
        assert_eq!(
            doc.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![top, bottom, mid]
        );
        assert_eq!(doc.active, top, "active tracked by LayerId, not index");

        edit.revert(&mut doc);
        assert_eq!(
            doc.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![bottom, mid, top]
        );
        edit.apply(&mut doc);
        assert_eq!(doc.layers[0].id, top);
    }

    #[test]
    fn duplicate_layer_moves_slot_ownership_and_restores_active() {
        let mut doc = Document::new(8, 8, 300);
        let base_id = doc.active;
        doc.active_layer_mut()
            .image
            .set_pixel(2, 3, Rgba::rgb(0.25, 0.5, 0.75));
        let new_id = doc.allocate_layer_id();
        let dup = doc
            .layer(base_id)
            .unwrap()
            .duplicated_with(new_id, "Layer 1 copy".into());
        let mut edit = LayerTreeEdit::DuplicateLayer {
            layer_id: new_id,
            layer: Some(dup),
            index: 1,
            prev_active: base_id,
        };
        edit.apply(&mut doc);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.active, new_id);
        assert_eq!(doc.layers[1].image.get(2, 3), Rgba::rgb(0.25, 0.5, 0.75));

        // Mutating the duplicate leaves the original untouched (CoW tile split).
        doc.layer_mut(new_id)
            .unwrap()
            .image
            .set_pixel(2, 3, Rgba::TRANSPARENT);
        assert_eq!(
            doc.layer(base_id).unwrap().image.get(2, 3),
            Rgba::rgb(0.25, 0.5, 0.75)
        );
        doc.layer_mut(new_id)
            .unwrap()
            .image
            .set_pixel(2, 3, Rgba::rgb(0.25, 0.5, 0.75));
        let dup_ptr = tile0_ptr(&doc.layer(new_id).unwrap().image);

        edit.revert(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.active, base_id);
        assert_eq!(
            edit_ptr(&edit),
            dup_ptr,
            "undo parks same pixel Vec in slot"
        );
        edit.apply(&mut doc);
        assert_eq!(
            tile0_ptr(&doc.layers[1].image),
            dup_ptr,
            "redo reuses slot Vec"
        );
        assert_eq!(doc.active, new_id);
    }

    #[test]
    fn set_name_and_blend_mode_edits_round_trip() {
        let mut doc = Document::new(4, 4, 300);
        let id = doc.active;
        let mut name_edit = LayerTreeEdit::SetLayerName {
            layer_id: id,
            before: doc.layer(id).unwrap().name.clone(),
            after: "Inks".into(),
        };
        name_edit.apply(&mut doc);
        assert_eq!(doc.layer(id).unwrap().name, "Inks");
        name_edit.revert(&mut doc);
        assert_eq!(doc.layer(id).unwrap().name, "Layer 1");

        let mut blend_edit = LayerTreeEdit::SetLayerBlendMode {
            layer_id: id,
            before: LayerBlendMode::Normal,
            after: LayerBlendMode::Screen,
        };
        blend_edit.apply(&mut doc);
        assert_eq!(doc.layer(id).unwrap().blend_mode, LayerBlendMode::Screen);
        blend_edit.revert(&mut doc);
        assert_eq!(doc.layer(id).unwrap().blend_mode, LayerBlendMode::Normal);
    }

    #[test]
    fn layer_pixel_budget_helpers_track_exact_bytes() {
        let mut doc = Document::new(10, 10, 300);
        let one_layer = 10 * 10 * std::mem::size_of::<Rgba>();
        assert_eq!(doc.layer_pixel_bytes(), one_layer);
        assert_eq!(
            doc.pixel_bytes(),
            0,
            "empty sparse layer allocates 0 pixel bytes"
        );
        assert!(doc.can_add_layer_within(one_layer));
        assert!(!doc.can_add_layer_within(one_layer - 1));

        let top = doc.allocate_layer_id();
        doc.layers.push(Layer {
            locked: false,
            id: top,
            name: "two".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: SparseImage::new(10, 10),
        });
        assert_eq!(doc.pixel_bytes(), 0);
        assert!(doc.can_add_layer_within(one_layer));
        assert!(!doc.can_add_layer_within(one_layer - 1));

        let one_tile_bytes = 128 * 128 * std::mem::size_of::<Rgba>();
        doc.layers[0].image.set_pixel(1, 1, Rgba::WHITE);
        assert_eq!(doc.pixel_bytes(), one_tile_bytes);
    }

    fn copy_test_image(img: &SparseImage) -> Image {
        img.to_dense()
    }

    fn assert_image_bits_eq(a: &SparseImage, b: &Image) {
        let ad = a.to_dense();
        assert_eq!(ad.data.len(), b.data.len());
        for (i, (x, y)) in ad.data.iter().zip(&b.data).enumerate() {
            assert_eq!(x.r.to_bits(), y.r.to_bits(), "r at px {i}");
            assert_eq!(x.g.to_bits(), y.g.to_bits(), "g at px {i}");
            assert_eq!(x.b.to_bits(), y.b.to_bits(), "b at px {i}");
            assert_eq!(x.a.to_bits(), y.a.to_bits(), "a at px {i}");
        }
    }

    #[test]
    fn merge_down_sparse_patch_is_small_and_bit_exact_multi_step() {
        let mut doc = Document::new(512, 512, 300);
        let a = doc.active;
        let fill_a = Image::new(
            512,
            512,
            Rgba {
                r: 0.1,
                g: 0.2,
                b: 0.3,
                a: 0.5,
            },
        );
        doc.layer_mut(a).unwrap().image = SparseImage::from_dense(&fill_a);
        let special_rgb = Rgba {
            r: 0.7,
            g: 0.3,
            b: 0.9,
            a: 0.0,
        };
        doc.layer_mut(a).unwrap().image.set_pixel(5, 5, special_rgb);
        doc.layer_mut(a)
            .unwrap()
            .image
            .set_pixel(400, 400, special_rgb);

        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            id: b,
            name: "Corner Ink".into(),
            visible: true,
            opacity: 0.8,
            blend_mode: LayerBlendMode::Normal,
            locked: false,
            image: SparseImage::new(512, 512),
        });
        for y in 10..26 {
            for x in 10..26 {
                doc.layer_mut(b).unwrap().image.set_pixel(
                    x,
                    y,
                    Rgba {
                        r: 0.9,
                        g: 0.4,
                        b: 0.2,
                        a: 0.9,
                    },
                );
            }
        }
        // Source tile (2,2) containing ONLY alpha=0 non-zero RGB pixels must be skipped.
        for y in 300..304 {
            for x in 300..304 {
                doc.layer_mut(b).unwrap().image.set_pixel(x, y, special_rgb);
            }
        }
        doc.active = b;

        let before_target = copy_test_image(&doc.layer(a).unwrap().image);
        let source_ptr0 = tile0_ptr(&doc.layer(b).unwrap().image);
        let mut edit = LayerTreeEdit::MergeDown {
            target_id: a,
            source_id: b,
            target_patch: None,
            source: None,
            source_index: 1,
            prev_active: b,
        };
        edit.apply(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.active, a);
        let after_target = copy_test_image(&doc.layer(a).unwrap().image);
        // Untouched region outside tile (0,0) stays identical (e.g. pixel 400,400 ghost).
        assert_eq!(
            doc.layer(a).unwrap().image.get(400, 400).r.to_bits(),
            special_rgb.r.to_bits()
        );

        let patch_bytes = match &edit {
            LayerTreeEdit::MergeDown {
                target_patch: Some(p),
                ..
            } => {
                assert_eq!(p.touched_tile_count(), 1, "only tile (0,0) backed up");
                p.byte_size()
            }
            _ => panic!("expected target_patch to be Some after apply"),
        };
        let full_target_bytes = 512 * 512 * std::mem::size_of::<Rgba>();
        let saved_pct = (1.0 - patch_bytes as f64 / full_target_bytes as f64) * 100.0;
        eprintln!(
            "MEASURE sparse MergeDown (filled target, 512x512, 1 touched tile): patch_bytes={patch_bytes} full_target_bytes={full_target_bytes} target_backup_savings={saved_pct:.2}%"
        );
        assert!(patch_bytes < full_target_bytes / 4);

        // Multi-step MergeDown -> undo -> redo -> undo bit-exact.
        edit.revert(&mut doc);
        assert_image_bits_eq(&doc.layer(a).unwrap().image, &before_target);
        assert_eq!(tile0_ptr(&doc.layer(b).unwrap().image), source_ptr0);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.active, b);

        edit.apply(&mut doc);
        assert_image_bits_eq(&doc.layer(a).unwrap().image, &after_target);
        assert_eq!(doc.layers.len(), 1);

        edit.revert(&mut doc);
        assert_image_bits_eq(&doc.layer(a).unwrap().image, &before_target);
        assert_eq!(doc.layers.len(), 2);
    }

    #[test]
    fn merge_down_restores_nonzero_rgb_alpha_zero_in_touched_tile() {
        let mut doc = Document::new(300, 200, 300);
        let a = doc.active;
        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            id: b,
            name: "touch".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            locked: false,
            image: SparseImage::new(300, 200),
        });
        let ghost = Rgba {
            r: 0.8,
            g: 0.1,
            b: 0.6,
            a: 0.0,
        };
        // Target ghost pixel at (20,20) is inside tile (0,0) which source touches at (40,40).
        doc.layer_mut(a).unwrap().image.set_pixel(20, 20, ghost);
        doc.layer_mut(b)
            .unwrap()
            .image
            .set_pixel(40, 40, Rgba::rgb(1.0, 0.0, 0.0));

        let mut edit = LayerTreeEdit::MergeDown {
            target_id: a,
            source_id: b,
            target_patch: None,
            source: None,
            source_index: 1,
            prev_active: b,
        };
        edit.apply(&mut doc);
        assert_ne!(doc.layer(a).unwrap().image.get(40, 40).a, 0.0);
        edit.revert(&mut doc);
        let got_ghost = doc.layer(a).unwrap().image.get(20, 20);
        assert_eq!(got_ghost.r.to_bits(), ghost.r.to_bits());
        assert_eq!(got_ghost.g.to_bits(), ghost.g.to_bits());
        assert_eq!(got_ghost.b.to_bits(), ghost.b.to_bits());
        assert_eq!(got_ghost.a.to_bits(), ghost.a.to_bits());
    }
}
