//! Canvas glue for craft's `RasterDisplay`: the dirty tracking and the
//! `RasterSource` adapter over a brush-engine `Image`. The view/zoom/pan and
//! the texture cache belong to `craft::ui::canvas` (ADR-0016/0018); the
//! reduction is core (`crita-render::reduce_by_factor`).

use craft::behavior::PixelSize;
use craft::ui::canvas::{PixelRect as CraftPixelRect, RasterSource};
use craft::ui::primitives::Revision;
use crita_brush_engine::{Image, Rgba};
use crita_render::{reduce_by_factor, PixelRect as RenderPixelRect};
use eframe::egui;

/// Inclusive pixel-space region of the canvas that changed. The caller
/// computes it: only the caller knows the stroke geometry (the engine's
/// `line_to` returns nothing; the CPU-oracle compositor will own accurate
/// dirty rects when it lands).
#[derive(Clone, Copy)]
pub struct DirtyRect {
    pub min: [usize; 2],
    pub max: [usize; 2],
}

impl DirtyRect {
    /// Region touched by a dab stroke segment from `a` to `b` with the
    /// given brush radius, clamped to the `size` of the canvas. `pad`
    /// includes the 1 px of mask anti-aliasing (brush-engine mask.rs).
    pub fn around(a: (f32, f32), b: (f32, f32), radius: f32, size: [usize; 2]) -> DirtyRect {
        let pad = radius.ceil() + 1.0;
        let min = [
            ((a.0.min(b.0) - pad).floor().max(0.0) as usize).min(size[0] - 1),
            ((a.1.min(b.1) - pad).floor().max(0.0) as usize).min(size[1] - 1),
        ];
        let max = [
            ((a.0.max(b.0) + pad).ceil().max(0.0) as usize).min(size[0] - 1),
            ((a.1.max(b.1) + pad).ceil().max(0.0) as usize).min(size[1] - 1),
        ];
        DirtyRect { min, max }
    }

    /// The smallest rect covering both.
    pub fn union(self, other: DirtyRect) -> DirtyRect {
        DirtyRect {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }
}

/// Dirty tracking for craft's `RasterSource`: the display asks for the
/// rectangle changed since the revision its texture shows, so a stroke frame
/// only re-reads the dabs it painted instead of the whole document.
#[derive(Default)]
pub struct CanvasDamage {
    revision: u64,
    /// `(revision_after_change, rect in logical document pixels)`, oldest first.
    events: Vec<(u64, CraftPixelRect)>,
    /// Highest revision a display has asked about; changes at or below it can
    /// be dropped.
    seen: std::cell::Cell<u64>,
    /// Physical backing pixels per logical document pixel (HiDPI).
    scale: f32,
}

impl CanvasDamage {
    pub fn new(scale: f32) -> Self {
        CanvasDamage { scale: scale.max(1.0), ..Default::default() }
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.max(1.0);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn push(&mut self, rect: CraftPixelRect) {
        self.revision += 1;
        self.events.push((self.revision, rect));
        self.prune();
    }

    fn prune(&mut self) {
        let seen = self.seen.get();
        self.events.retain(|(revision, _)| *revision > seen);
    }

    /// Marks `rect` (inclusive, physical backing pixels) as changed.
    pub fn mark(&mut self, rect: DirtyRect) {
        let s = self.scale;
        let r = CraftPixelRect::new(
            (rect.min[0] as f32 / s).floor() as i32,
            (rect.min[1] as f32 / s).floor() as i32,
            ((rect.max[0] + 1) as f32 / s).ceil() as i32,
            ((rect.max[1] + 1) as f32 / s).ceil() as i32,
        );
        self.push(r);
    }

    /// Everything changed (resize, clear, undo). `size` is logical pixels.
    pub fn mark_all(&mut self, size: [usize; 2]) {
        self.push(CraftPixelRect::new(0, 0, size[0] as i32, size[1] as i32));
    }

    fn damage(&self, since: Revision) -> Option<CraftPixelRect> {
        let since = since.get();
        self.seen.set(self.seen.get().max(since));
        // A gap older than what we kept means the display must read everything.
        if let Some(&(first, _)) = self.events.first() {
            if since + 1 < first {
                return None;
            }
        }
        let mut union: Option<CraftPixelRect> = None;
        for &(revision, rect) in &self.events {
            if revision > since {
                union = Some(match union {
                    Some(u) => u.union(&rect),
                    None => rect,
                });
            }
        }
        Some(union.unwrap_or_default())
    }
}

/// craft `RasterSource` over the brush-engine canvas: the reduced reads are
/// done by the core (`crita-render::reduce_by_factor`), never here.
pub struct CanvasSource<'a> {
    image: &'a Image,
    damage: &'a CanvasDamage,
    /// Physical backing pixels per logical document pixel.
    scale: f32,
}

impl<'a> CanvasSource<'a> {
    pub fn new(image: &'a Image, damage: &'a CanvasDamage, scale: f32) -> Self {
        CanvasSource { image, damage, scale: scale.max(1.0) }
    }
}

impl RasterSource for CanvasSource<'_> {
    fn size(&self) -> PixelSize {
        let s = self.scale.max(1.0);
        PixelSize::new(
            (self.image.width as f32 / s).round() as u32,
            (self.image.height as f32 / s).round() as u32,
        )
    }

    fn revision(&self) -> Revision {
        Revision::new(self.damage.revision())
    }

    fn damage(&self, since: Revision) -> Option<CraftPixelRect> {
        self.damage.damage(since)
    }

    fn read(&self, region: CraftPixelRect, factor: u32, out: &mut egui::ColorImage) {
        // The document is in logical pixels; the backing store is `scale`
        // times larger. One output texel covers `factor` document pixels, so
        // the core reduces `factor * scale` backing pixels.
        let s = self.scale.max(1.0).round() as i32;
        let region = RenderPixelRect::new(
            region.x0 * s,
            region.y0 * s,
            region.x1 * s,
            region.y1 * s,
        );
        let reduced = reduce_by_factor(self.image, region, factor.saturating_mul(s as u32));
        let mut pixels = Vec::with_capacity(reduced.width * reduced.height);
        for px in &reduced.data {
            pixels.push(over_white(*px));
        }
        *out = egui::ColorImage::new([reduced.width, reduced.height], pixels);
    }
}

/// Canvas pixels composited over white for display — makes flow build-up
/// (alpha) and the opacity ceiling visible, like the playground.
fn over_white(px: Rgba) -> egui::Color32 {
    let c = |v: f32| ((v * px.a + (1.0 - px.a)).clamp(0.0, 1.0) * 255.0) as u8;
    egui::Color32::from_rgb(c(px.r), c(px.g), c(px.b))
}

pub(crate) fn color_image(image: &Image) -> egui::ColorImage {
    let pixels = image.data.iter().map(|px| over_white(*px)).collect();
    egui::ColorImage::new([image.width, image.height], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::ui::canvas::PixelRect;
    use craft::ui::primitives::Revision;

    #[test]
    fn damage_reports_changes_since_a_revision() {
        let mut d = CanvasDamage::new(1.0);
        d.mark(DirtyRect { min: [1, 1], max: [3, 3] });
        assert_eq!(d.revision(), 1);
        assert_eq!(d.damage(Revision::new(0)), Some(PixelRect::new(1, 1, 4, 4)));
        // Nothing new for a display already at revision 1.
        assert_eq!(d.damage(Revision::new(1)), Some(PixelRect::default()));

        d.mark(DirtyRect { min: [5, 5], max: [6, 6] });
        assert_eq!(d.revision(), 2);
        assert_eq!(d.damage(Revision::new(1)), Some(PixelRect::new(5, 5, 7, 7)));
        // Older than the kept history: the display must read everything.
        assert_eq!(d.damage(Revision::new(0)), None);
    }

    #[test]
    fn damage_merges_a_frame_of_several_marks() {
        let mut d = CanvasDamage::new(1.0);
        d.mark(DirtyRect { min: [0, 0], max: [1, 1] });
        d.mark(DirtyRect { min: [4, 2], max: [5, 3] });
        assert_eq!(d.damage(Revision::new(0)), Some(PixelRect::new(0, 0, 6, 4)));
    }

    #[test]
    fn mark_all_is_the_whole_document() {
        let mut d = CanvasDamage::new(1.0);
        d.mark_all([10, 8]);
        assert_eq!(d.damage(Revision::new(0)), Some(PixelRect::new(0, 0, 10, 8)));
    }
}
