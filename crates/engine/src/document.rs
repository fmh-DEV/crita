//! Document and layer tree model (ADR-0024/0028 S2). GUI-free, dense `Image`
//! layer buffers painted directly (native slice fast path). `layers` order is
//! bottom-to-top (`layers[0]` is the bottom-most layer).

use crita_brush_engine::{Image, Rgba};

use crate::tile_patch::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LayerBlendMode {
    #[default]
    Normal,
    Multiply,
}

pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend_mode: LayerBlendMode,
    pub image: Image,
}

/// Lightweight layer metadata without pixel storage (used by `AddLayer`).
#[derive(Clone, Debug, PartialEq)]
pub struct LayerMeta {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend_mode: LayerBlendMode,
}

impl LayerMeta {
    pub fn from_layer(l: &Layer) -> Self {
        Self {
            id: l.id,
            name: l.name.clone(),
            visible: l.visible,
            opacity: l.opacity,
            blend_mode: l.blend_mode,
        }
    }

    pub fn to_layer(&self, width: usize, height: usize) -> Layer {
        Layer {
            id: self.id,
            name: self.name.clone(),
            visible: self.visible,
            opacity: self.opacity,
            blend_mode: self.blend_mode,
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
            LayerTreeEdit::RemoveLayer { layer: Some(l), .. } => l.image.data.as_ptr(),
            _ => std::ptr::null(),
        }
    }
}
