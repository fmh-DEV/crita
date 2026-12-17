//! Brush-editor tab bodies, split by area.

mod blending;
mod dynamics_tab;
mod texture_masked;
pub(crate) use texture_masked::{
    masked_item_checkable, masked_item_checked, masked_item_set_checked,
};
mod tip_tab;
