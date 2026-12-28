//! Document and layer tree model (ADR-0024/0028 S2). GUI-free, dense `Image`
//! layer buffers painted directly (native slice fast path). `layers` order is
//! bottom-to-top (`layers[0]` is the bottom-most layer).

use crita_brush_engine::{blend_pixel_with_op, BrushCompositeOp, Image, Rgba};

use crate::tile_patch::Rect;

/// Default RAM ceiling for a document's dense layer pixel buffers (4 GiB).
pub const DEFAULT_MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024 * 1024;
/// Maximum UTF-8 byte length of a layer name in `.crita` and layer commands.
pub const MAX_LAYER_NAME_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LayerBlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
}

impl LayerBlendMode {
    pub const ALL: [LayerBlendMode; 6] = [
        LayerBlendMode::Normal,
        LayerBlendMode::Multiply,
        LayerBlendMode::Screen,
        LayerBlendMode::Overlay,
        LayerBlendMode::Darken,
        LayerBlendMode::Lighten,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LayerBlendMode::Normal => "Normal",
            LayerBlendMode::Multiply => "Multiply",
            LayerBlendMode::Screen => "Screen",
            LayerBlendMode::Overlay => "Overlay",
            LayerBlendMode::Darken => "Darken",
            LayerBlendMode::Lighten => "Lighten",
        }
    }

    /// Lowercase token stored in `.crita` `manifest.json` (`format_version: 1`).
    pub fn as_str(self) -> &'static str {
        match self {
            LayerBlendMode::Normal => "normal",
            LayerBlendMode::Multiply => "multiply",
            LayerBlendMode::Screen => "screen",
            LayerBlendMode::Overlay => "overlay",
            LayerBlendMode::Darken => "darken",
            LayerBlendMode::Lighten => "lighten",
        }
    }

    pub fn brush_op(self) -> BrushCompositeOp {
        match self {
            LayerBlendMode::Normal => BrushCompositeOp::Normal,
            LayerBlendMode::Multiply => BrushCompositeOp::Multiply,
            LayerBlendMode::Screen => BrushCompositeOp::Screen,
            LayerBlendMode::Overlay => BrushCompositeOp::Overlay,
            LayerBlendMode::Darken => BrushCompositeOp::Darken,
            LayerBlendMode::Lighten => BrushCompositeOp::Lighten,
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
    pub image: Image,
}

impl Layer {
    /// Copies pixels and properties into a fresh layer with a new identity
    /// (pixel buffer copied once at command time, never during undo/redo).
    pub fn duplicated_with(&self, new_id: LayerId, name: String) -> Layer {
        let mut image = Image::new(self.image.width, self.image.height, Rgba::TRANSPARENT);
        image.data.copy_from_slice(&self.image.data);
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
            image: Image::new(width, height, Rgba::TRANSPARENT),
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
            image: Image::new(w, h, Rgba::TRANSPARENT),
        };
        Self {
            width: w,
            height: h,
            dpi: dpi.max(1),
            layers: vec![first],
            active: LayerId(1),
            next_layer_id: 2,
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
        })
    }

    pub fn full_rect(&self) -> Rect {
        Rect::new([0, 0], [self.width as i32 - 1, self.height as i32 - 1])
    }

    /// Total bytes of dense pixel storage across all layers (`Rgba` = 16 B/px).
    pub fn pixel_bytes(&self) -> usize {
        self.layers.iter().fold(0usize, |acc, l| {
            acc.saturating_add(
                l.image
                    .data
                    .len()
                    .saturating_mul(std::mem::size_of::<Rgba>()),
            )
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
    /// Merges `source_id` into `target_id` and removes `source_id` from the
    /// stack. Target keeps its name/opacity/blend/visibility; merged pixels
    /// blend source onto target pixels using source's opacity/blend mode.
    /// Pixel `Vec`s swap by pointer between `doc` and slots on undo/redo.
    MergeDown {
        target_id: LayerId,
        source_id: LayerId,
        target_before: Option<Vec<Rgba>>,
        target_after: Option<Vec<Rgba>>,
        source: Option<Layer>,
        source_index: usize,
        prev_active: LayerId,
    },
}

fn merged_target_pixels(target: &Layer, source: &Layer) -> Vec<Rgba> {
    let mut out = target.image.data.clone();
    if !source.visible {
        return out;
    }
    let op = source.blend_mode.brush_op();
    for (dst, &src) in out.iter_mut().zip(source.image.data.iter()) {
        let sa = (src.a * source.opacity.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        if sa <= 0.0 {
            continue;
        }
        *dst = blend_pixel_with_op(op, *dst, src, sa);
    }
    out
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
            LayerTreeEdit::MergeDown {
                target_id,
                source_id,
                target_before,
                target_after,
                source,
                ..
            } => {
                if let Some(after_vec) = target_after.take() {
                    if let Some(t) = doc.layer_mut(*target_id) {
                        let mut a = after_vec;
                        std::mem::swap(&mut t.image.data, &mut a);
                        *target_before = Some(a);
                    } else {
                        *target_after = Some(after_vec);
                    }
                } else {
                    let merged = match (doc.layer(*target_id), doc.layer(*source_id)) {
                        (Some(t), Some(s)) => Some(merged_target_pixels(t, s)),
                        _ => None,
                    };
                    if let Some(merged) = merged {
                        if let Some(tm) = doc.layer_mut(*target_id) {
                            let old = std::mem::replace(&mut tm.image.data, merged);
                            *target_before = Some(old);
                        }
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
            LayerTreeEdit::MergeDown {
                target_id,
                source_id,
                target_before,
                target_after,
                source,
                source_index,
                prev_active,
            } => {
                if let Some(before_vec) = target_before.take() {
                    if let Some(t) = doc.layer_mut(*target_id) {
                        let mut b = before_vec;
                        std::mem::swap(&mut t.image.data, &mut b);
                        *target_after = Some(b);
                    } else {
                        *target_before = Some(before_vec);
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
    use crita_brush_engine::Surface;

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
            image: Image::new(16, 16, Rgba::TRANSPARENT),
        });
        doc.active = top_id;
        doc.active_layer_mut()
            .image
            .set_pixel(8, 8, Rgba::rgb(0.0, 1.0, 0.0));

        let ptr_in_doc = doc.layers[1].image.data.as_ptr();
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
            doc.layers[1].image.data.as_ptr(),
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
            } => l.image.data.as_ptr(),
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
                image: Image::new(8, 8, Rgba::TRANSPARENT),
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
        let dup_ptr = dup.image.data.as_ptr();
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

        // Mutating the duplicate leaves the original untouched.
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
            doc.layers[1].image.data.as_ptr(),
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
        assert_eq!(doc.pixel_bytes(), one_layer);
        assert!(doc.can_add_layer_within(one_layer * 2));
        assert!(!doc.can_add_layer_within(one_layer * 2 - 1));

        let top = doc.allocate_layer_id();
        doc.layers.push(Layer {
            locked: false,
            id: top,
            name: "two".into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            image: Image::new(10, 10, Rgba::TRANSPARENT),
        });
        assert_eq!(doc.pixel_bytes(), one_layer * 2);
        assert!(doc.can_add_layer_within(one_layer * 3));
        assert!(!doc.can_add_layer_within(one_layer * 3 - 1));
    }

    #[test]
    fn merge_down_swaps_vecs_by_pointer_and_restores_pixels_exactly() {
        let mut doc = Document::new(16, 16, 300);
        let a = doc.active;
        doc.layer_mut(a).unwrap().image.data.fill(Rgba {
            r: 0.2,
            g: 0.4,
            b: 0.6,
            a: 0.5,
        });
        let b = doc.allocate_layer_id();
        doc.layers.push(Layer {
            id: b,
            name: "Upper".into(),
            visible: true,
            opacity: 0.7,
            blend_mode: LayerBlendMode::Screen,
            locked: false,
            image: Image::new(16, 16, Rgba::rgb(0.8, 0.1, 0.3)),
        });
        doc.active = b;

        let target_ptr0 = doc.layer(a).unwrap().image.data.as_ptr();
        let source_ptr0 = doc.layer(b).unwrap().image.data.as_ptr();
        let expected = merged_target_pixels(doc.layer(a).unwrap(), doc.layer(b).unwrap());

        let mut edit = LayerTreeEdit::MergeDown {
            target_id: a,
            source_id: b,
            target_before: None,
            target_after: None,
            source: None,
            source_index: 1,
            prev_active: b,
        };
        edit.apply(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.active, a);
        assert_eq!(doc.layer(a).unwrap().image.data, expected);
        assert_ne!(doc.layer(a).unwrap().image.data.as_ptr(), target_ptr0);

        edit.revert(&mut doc);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.layers[1].id, b);
        assert_eq!(doc.active, b);
        assert_eq!(
            doc.layer(a).unwrap().image.data.as_ptr(),
            target_ptr0,
            "original target Vec pointer swapped back without cloning"
        );
        assert_eq!(
            doc.layer(b).unwrap().image.data.as_ptr(),
            source_ptr0,
            "source Vec moved back into doc with original pointer (zero clone)"
        );

        edit.apply(&mut doc);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.layer(a).unwrap().image.data, expected);
    }
}
