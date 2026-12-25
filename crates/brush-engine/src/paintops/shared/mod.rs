//! Parameter types shared across paintops (Pixel Brush, future Color Smudge).

mod masked;
mod texture;

pub use masked::{MaskedBrush, MaskingBehavior, MaskingCompositeOp};
pub use texture::{cut, CutoffPolicy, Texture, TexturePattern, TextureScaleMult, TexturingMode};
