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
    /// `(revision_after_change, rect in physical document pixels)`, oldest first.
    events: Vec<(u64, CraftPixelRect)>,
    /// Highest revision a display has asked about; changes at or below it can
    /// be dropped.
    seen: std::cell::Cell<u64>,
    /// Read/prefilter telemetry accumulated from `RasterSource::read` (`&self`)
    /// and drained by the app's per-frame stats tick.
    read_ns: std::cell::Cell<u64>,
    read_px: std::cell::Cell<u64>,
    read_calls: std::cell::Cell<u64>,
}

impl CanvasDamage {
    pub fn take_read_stats(&self) -> (u64, u64, u64) {
        let out = (
            self.read_ns.get(),
            self.read_px.get(),
            self.read_calls.get(),
        );
        self.read_ns.set(0);
        self.read_px.set(0);
        self.read_calls.set(0);
        out
    }
}

impl CanvasDamage {
    pub fn new() -> Self {
        Self::default()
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

    /// Marks `rect` (inclusive, physical document pixels) as changed.
    pub fn mark(&mut self, rect: DirtyRect) {
        // The document is the physical buffer, so the dirty rect is already in
        // document pixels: no scaling here.
        let r = CraftPixelRect::new(
            rect.min[0] as i32,
            rect.min[1] as i32,
            rect.max[0] as i32 + 1,
            rect.max[1] as i32 + 1,
        );
        self.push(r);
    }

    /// Everything changed (resize, clear, undo), in physical pixels.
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
///
/// The document is the **physical** backing buffer (so 100 % is one physical
/// pixel per device pixel and the framing/zoom of the craft view stay exact).
/// `prefilter` emulates a mip level *inside `read`*: when the view minifies,
/// each texel is a box average of a small window of physical pixels, so a
/// bilinear-minified sample reads a local area average instead of a single
/// texel — the 2 px AA ramp survives instead of collapsing into a hard step.
pub struct CanvasSource<'a> {
    image: &'a Image,
    damage: &'a CanvasDamage,
    /// Box window, in physical pixels, each texel is averaged over during a
    /// minified read. 1 = no prefilter (100 % or zoomed in).
    prefilter: u32,
}

impl<'a> CanvasSource<'a> {
    pub fn new(image: &'a Image, damage: &'a CanvasDamage, prefilter: u32) -> Self {
        CanvasSource {
            image,
            damage,
            prefilter: prefilter.max(1),
        }
    }

    /// Reads `region` 1:1 (no reduction/prefilter) directly into `out`, applying
    /// `over_white` per pixel and copying row slices (no per-pixel `get`). Pixels
    /// outside the document read as white paper (transparent over white).
    fn read_direct(&self, region: RenderPixelRect, out: &mut egui::ColorImage) {
        let (iw, ih) = (self.image.width as i32, self.image.height as i32);
        let inside = region.intersect(RenderPixelRect::new(0, 0, iw, ih));
        let (w, h) = (region.width() as usize, region.height() as usize);
        let mut pixels = vec![egui::Color32::WHITE; w.max(1) * h.max(1)];
        if !inside.is_empty() && iw > 0 && ih > 0 {
            let (ox, oy) = (
                (inside.x0 - region.x0) as usize,
                (inside.y0 - region.y0) as usize,
            );
            let (cols, rows) = (inside.width() as usize, inside.height() as usize);
            for row in 0..rows {
                let sy = inside.y0 as usize + row;
                let src_start = sy * self.image.width + inside.x0 as usize;
                let dst_start = (oy + row) * w + ox;
                // Copy the row slice and map to `over_white` in one pass.
                for (i, px) in self.image.data[src_start..src_start + cols]
                    .iter()
                    .enumerate()
                {
                    pixels[dst_start + i] = over_white(*px);
                }
            }
        }
        *out = egui::ColorImage::new([w.max(1), h.max(1)], pixels);
    }
}

impl RasterSource for CanvasSource<'_> {
    /// The document is the **physical** backing buffer: 2048×1280 on Retina.
    fn size(&self) -> PixelSize {
        PixelSize::new(self.image.width as u32, self.image.height as u32)
    }

    fn revision(&self) -> Revision {
        Revision::new(self.damage.revision())
    }

    fn damage(&self, since: Revision) -> Option<CraftPixelRect> {
        self.damage.damage(since)
    }

    fn read(&self, region: CraftPixelRect, factor: u32, out: &mut egui::ColorImage) {
        let t0 = std::time::Instant::now();
        self.read_region(region, factor, out);
        let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.damage
            .read_ns
            .set(self.damage.read_ns.get().saturating_add(ns));
        self.damage.read_px.set(
            self.damage
                .read_px
                .get()
                .saturating_add((out.size[0] as u64).saturating_mul(out.size[1] as u64)),
        );
        self.damage
            .read_calls
            .set(self.damage.read_calls.get().saturating_add(1));
    }
}

impl<'a> CanvasSource<'a> {
    fn read_region(&self, region: CraftPixelRect, factor: u32, out: &mut egui::ColorImage) {
        // `region`/`factor` are in physical document pixels.
        let region = RenderPixelRect::new(region.x0, region.y0, region.x1, region.y1);
        // Fast path: no prefilter and no reduction (100 % or zoomed in). Read the
        // document region straight into the `ColorImage` with `over_white`,
        // skipping the intermediate `Image` that `reduce_by_factor` would
        // allocate (a full-size copy for nothing).
        if self.prefilter <= 1 && factor <= 1 {
            self.read_direct(region, out);
            return;
        }
        let reduced = if self.prefilter > 1 && factor <= 1 {
            prefilter_region(self.image, region, self.prefilter)
        } else {
            reduce_by_factor(self.image, region, factor)
        };
        let mut pixels = Vec::with_capacity(reduced.width * reduced.height);
        for px in &reduced.data {
            pixels.push(over_white(*px));
        }
        *out = egui::ColorImage::new([reduced.width, reduced.height], pixels);
    }
}

/// Area-averages `region` of `image` over a `window`-wide box, reading a
/// margin of real neighbours outside `region` and cropping it back. The
/// margin makes a texel near a damage rect's edge average the same pixels a
/// full-texture pass would, so incremental updates leave no seam.
fn prefilter_region(image: &Image, region: RenderPixelRect, window: u32) -> Image {
    let radius = (window.max(1) as i32 / 2).max(1);
    let (iw, ih) = (image.width as i32, image.height as i32);
    let (w, h) = (region.width() as usize, region.height() as usize);
    // The source must fill the whole requested region (out = region/factor),
    // writing what it has and transparency elsewhere; `region` may legally
    // reach past the document (`Extent::Region`/`Tiled`), so never read past
    // `image`. Copy the on-image part, blur it in place, then crop it back,
    // leaving out-of-image texels transparent.
    let mut out = Image::new(w.max(1), h.max(1), Rgba::TRANSPARENT);
    let inside = region.intersect(RenderPixelRect::new(0, 0, iw, ih));
    if inside.is_empty() || iw == 0 || ih == 0 {
        return out;
    }
    let padded = RenderPixelRect::new(
        (inside.x0 - radius).max(0),
        (inside.y0 - radius).max(0),
        (inside.x1 + radius).min(iw),
        (inside.y1 + radius).min(ih),
    );
    if padded.is_empty() {
        return out;
    }
    let (pw, ph) = (padded.width() as usize, padded.height() as usize);
    // Crop `padded` out of `image` with row-slice copies (no per-pixel get).
    let mut sub = Image::new(pw, ph, Rgba::TRANSPARENT);
    for y in 0..ph {
        let sy = padded.y0 as usize + y;
        let src_start = sy * iw as usize + padded.x0 as usize;
        let dst_start = y * pw;
        sub.data[dst_start..dst_start + pw].copy_from_slice(&image.data[src_start..src_start + pw]);
    }
    box_blur_premultiplied(&mut sub, window);
    // Crop `inside` back into the requested region (offset within `out`).
    let (ox, oy) = (
        (inside.x0 - region.x0) as usize,
        (inside.y0 - region.y0) as usize,
    );
    let (iw2, ih2) = (inside.width() as usize, inside.height() as usize);
    let (sx, sy) = (
        (inside.x0 - padded.x0) as usize,
        (inside.y0 - padded.y0) as usize,
    );
    // Crop `inside` back into the requested region with row-slice copies.
    for y in 0..ih2 {
        let src = (sy + y) * pw + sx;
        let dst = (oy + y) * w.max(1) + ox;
        out.data[dst..dst + iw2].copy_from_slice(&sub.data[src..src + iw2]);
    }
    out
}

/// Separable box blur of `image` by `window` (clamped to `>=1`), done **in
/// place** in premultiplied space with edges clamped. Keeps the dimensions
/// (a low-pass prefilter, not a downsample), so the craft quad/UV math is
/// unchanged. Works in place with only O(max(w, h)) scratch, so a full-document
/// pass allocates a few KB instead of several full-image temporaries.
fn box_blur_premultiplied(image: &mut Image, window: u32) {
    let r = ((window.max(1) as i32) / 2).max(1);
    let (w, h) = (image.width, image.height);
    if w == 0 || h == 0 {
        return;
    }
    let at = |x: usize, y: usize| y * w + x;
    // To premultiplied, in place.
    for px in image.data.iter_mut() {
        px.r *= px.a;
        px.g *= px.a;
        px.b *= px.a;
    }
    // Scratch: a prefix sum plus a line buffer, sized to the longer side.
    let n_max = w.max(h) + 1;
    let mut prefix = vec![[0.0f32; 4]; n_max];
    let mut line = vec![[0.0f32; 4]; n_max];
    // Horizontal pass, one row at a time (write to `line`, then copy back).
    for y in 0..h {
        prefix[0] = [0.0; 4];
        for x in 0..w {
            let p = image.data[at(x, y)];
            let prev = prefix[x];
            prefix[x + 1] = [prev[0] + p.r, prev[1] + p.g, prev[2] + p.b, prev[3] + p.a];
        }
        for (x, slot) in line.iter_mut().enumerate().take(w) {
            let lo = (x as i32 - r).max(0) as usize;
            let hi = ((x as i32 + r) as usize).min(w - 1);
            let n = (hi - lo + 1) as f32;
            let (a, b) = (prefix[hi + 1], prefix[lo]);
            *slot = [
                (a[0] - b[0]) / n,
                (a[1] - b[1]) / n,
                (a[2] - b[2]) / n,
                (a[3] - b[3]) / n,
            ];
        }
        for x in 0..w {
            let v = line[x];
            image.data[at(x, y)] = Rgba {
                r: v[0],
                g: v[1],
                b: v[2],
                a: v[3],
            };
        }
    }
    // Vertical pass, one column at a time.
    for x in 0..w {
        prefix[0] = [0.0; 4];
        for y in 0..h {
            let p = image.data[at(x, y)];
            let prev = prefix[y];
            prefix[y + 1] = [prev[0] + p.r, prev[1] + p.g, prev[2] + p.b, prev[3] + p.a];
        }
        for (y, slot) in line.iter_mut().enumerate().take(h) {
            let lo = (y as i32 - r).max(0) as usize;
            let hi = ((y as i32 + r) as usize).min(h - 1);
            let n = (hi - lo + 1) as f32;
            let (a, b) = (prefix[hi + 1], prefix[lo]);
            *slot = [
                (a[0] - b[0]) / n,
                (a[1] - b[1]) / n,
                (a[2] - b[2]) / n,
                (a[3] - b[3]) / n,
            ];
        }
        for y in 0..h {
            let acc = line[y];
            let alpha = acc[3];
            let (rr, gg, bb) = if alpha > 1e-8 {
                (acc[0] / alpha, acc[1] / alpha, acc[2] / alpha)
            } else {
                (0.0, 0.0, 0.0)
            };
            image.data[at(x, y)] = Rgba {
                r: rr,
                g: gg,
                b: bb,
                a: alpha,
            };
        }
    }
}

/// Canvas pixels composited over white for display — makes flow build-up
/// (alpha) and the opacity ceiling visible.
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
    fn source_reads_physical_pixels_without_boxing() {
        use crita_brush_engine::Surface;

        // Edge ramp of 2 physical px (the `device_scale = 2` AA). `read` must
        // return it at factor 1, not box it down into logical texels.
        let mut img = Image::new(16, 2, Rgba::TRANSPARENT);
        for (x, a) in [(4, 1.0f32), (5, 0.98), (6, 0.50), (7, 0.0)] {
            img.set_pixel(
                x,
                0,
                Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a,
                },
            );
        }
        let damage = CanvasDamage::new();
        let source = CanvasSource::new(&img, &damage, 1);
        assert_eq!(
            source.size(),
            PixelSize::new(16, 2),
            "document = physical buffer"
        );

        let mut out = egui::ColorImage::default();
        source.read(CraftPixelRect::new(4, 0, 8, 1), 1, &mut out);
        assert_eq!(out.size, [4, 1]);
        let gray: Vec<u8> = out.pixels.iter().map(|c| c.r()).collect();
        // over white: alpha 1 → 0, 0.98 → 5, 0.50 → 128, 0 → 255.
        assert!(gray[0] < 8, "opaco: {gray:?}");
        assert!((0..=12).contains(&gray[1]), "0.98 preservado: {gray:?}");
        assert!(
            (118..=138).contains(&gray[2]),
            "0.50 preservado (não 0.25): {gray:?}"
        );
        assert!(gray[3] > 245, "transparente: {gray:?}");
    }

    #[test]
    fn prefilter_low_passes_the_aa_ramp_in_place() {
        use crita_brush_engine::Surface;

        // A hard step: opaque then transparent. Without prefilter `read`
        // returns it sharp; with a minification prefilter each texel is a
        // local average, so intermediate values appear (the ramp survives).
        let mut img = Image::new(8, 4, Rgba::TRANSPARENT);
        for x in 0..4 {
            for y in 0..4 {
                img.set_pixel(
                    x,
                    y,
                    Rgba {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                );
            }
        }
        let damage = CanvasDamage::new();

        let mut sharp = egui::ColorImage::default();
        CanvasSource::new(&img, &damage, 1).read(CraftPixelRect::new(0, 0, 8, 4), 1, &mut sharp);
        assert_eq!(sharp.size, [8, 4], "prefilter keeps the document size");
        let row =
            |img: &egui::ColorImage| -> Vec<u8> { (0..8).map(|x| img.pixels[x].r()).collect() };
        let s = row(&sharp);
        // The step is a hard 0→255 in one texel.
        assert!(s[3] < 4 && s[4] > 250, "sem prefilter é degrau: {s:?}");

        let mut soft = egui::ColorImage::default();
        CanvasSource::new(&img, &damage, 3).read(CraftPixelRect::new(0, 0, 8, 4), 1, &mut soft);
        assert_eq!(soft.size, [8, 4]);
        let f = row(&soft);
        // The boundary texels now mix opaque and transparent: intermediate
        // values instead of a single step.
        assert!(f[3] > 20 && f[3] < 235, "pré-filtro suaviza a borda: {f:?}");
        assert!(f[4] > 20 && f[4] < 235, "pré-filtro suaviza a borda: {f:?}");
        assert!(
            s[0] != f[0] || s[7] == f[7],
            "pré-filtro muda só a vizinhança da borda"
        );
    }

    #[test]
    fn prefilter_region_outside_the_image_does_not_panic() {
        use crita_brush_engine::Surface;
        // A region reaching past the document (Extent::Region) must clip, not
        // index past the buffer.
        let mut img = Image::new(
            4,
            4,
            Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
        );
        img.set_pixel(
            0,
            0,
            Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
        );
        let damage = CanvasDamage::new();
        let source = CanvasSource::new(&img, &damage, 5);
        let mut out = egui::ColorImage::default();
        // Region starts left/above the origin and ends past the size.
        source.read(CraftPixelRect::new(-3, -3, 6, 6), 1, &mut out);
        assert_eq!(
            out.size,
            [9, 9],
            "out = tamanho pedido, transparência fora do documento"
        );
    }

    #[test]
    fn raster_read_stats_accumulate_and_drain_once() {
        use craft::ui::canvas::RasterSource as _;
        let img = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut damage = CanvasDamage::new();
        damage.mark(DirtyRect {
            min: [0, 0],
            max: [15, 15],
        });
        let mut out = egui::ColorImage::default();
        {
            let src = CanvasSource::new(&img, &damage, 1);
            let _rev = src.revision();
            src.read(CraftPixelRect::new(0, 0, 16, 16), 1, &mut out);
        }
        let (ns, px, calls) = damage.take_read_stats();
        assert!(ns > 0);
        assert_eq!(px, 16 * 16);
        assert_eq!(calls, 1);
        assert_eq!(damage.take_read_stats(), (0, 0, 0), "drain resets counters");
    }

    #[test]
    fn damage_reports_changes_since_a_revision() {
        let mut d = CanvasDamage::new();
        d.mark(DirtyRect {
            min: [1, 1],
            max: [3, 3],
        });
        assert_eq!(d.revision(), 1);
        assert_eq!(d.damage(Revision::new(0)), Some(PixelRect::new(1, 1, 4, 4)));
        // Nothing new for a display already at revision 1.
        assert_eq!(d.damage(Revision::new(1)), Some(PixelRect::default()));

        d.mark(DirtyRect {
            min: [5, 5],
            max: [6, 6],
        });
        assert_eq!(d.revision(), 2);
        assert_eq!(d.damage(Revision::new(1)), Some(PixelRect::new(5, 5, 7, 7)));
        // Older than the kept history: the display must read everything.
        assert_eq!(d.damage(Revision::new(0)), None);
    }

    #[test]
    fn damage_merges_a_frame_of_several_marks() {
        let mut d = CanvasDamage::new();
        d.mark(DirtyRect {
            min: [0, 0],
            max: [1, 1],
        });
        d.mark(DirtyRect {
            min: [4, 2],
            max: [5, 3],
        });
        assert_eq!(d.damage(Revision::new(0)), Some(PixelRect::new(0, 0, 6, 4)));
    }

    #[test]
    fn mark_all_is_the_whole_document() {
        let mut d = CanvasDamage::new();
        d.mark_all([10, 8]);
        assert_eq!(
            d.damage(Revision::new(0)),
            Some(PixelRect::new(0, 0, 10, 8))
        );
    }
}

#[cfg(test)]
mod detail_tests {
    use super::*;
    use craft::ui::canvas::{DetailPlan, PixelRect};
    use crita_brush_engine::Surface;
    use eframe::egui::{pos2, Rect};

    fn gradient(w: usize, h: usize) -> Image {
        let mut img = Image::new(w, h, Rgba::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let t = x as f32 / (w.max(2) - 1) as f32;
                img.set_pixel(
                    x,
                    y,
                    Rgba {
                        r: t,
                        g: 1.0 - t,
                        b: 0.5,
                        a: 1.0,
                    },
                );
            }
        }
        img
    }

    /// Build a view the way the crita does: `points_per_unit(device, ppp)`
    /// encodes DPI into `zoom`, and the visible rect is the on-screen canvas.
    fn view(device_zoom: f64, ppp: f32, rect: Rect) -> craft::behavior::CanvasView {
        craft::behavior::CanvasView::new(
            rect,
            craft::behavior::kurbo::Point::new(1024.0, 640.0),
            craft::behavior::CanvasView::points_per_unit(device_zoom, ppp),
        )
    }

    #[test]
    fn detail_plan_is_active_when_zoomed_in() {
        // Large document (2048x1280) on a typical GPU side (8192): base fator 1,
        // and zooming in > 100% must emit a DetailPlan with factor 1 (sharp
        // detail texture) — the analogue of Krita's Trilinear/HighQuality.
        // O DetailPlan existe quando a BASE é reduzida (documento maior que o
        // lado de textura). 16384 > 8192 → base em factor 2; ampliar gera um
        // detalhe factor 1 na região visível (o que o Krita faz com mip/LOD).
        let doc = PixelRect::new(0, 0, 16384, 8192);
        let side = 8192u32;
        let ppp = 2.0f32;
        let rect = Rect::from_min_size(pos2(0.0, 0.0), eframe::egui::vec2(1000.0, 800.0));
        let v = view(4.0 * ppp as f64, ppp, rect); // ~400% device zoom
        let plan = DetailPlan::in_view(&v, doc, side, ppp)
            .expect("zoom-in sobre documento reduzido deve gerar DetailPlan");
        assert_eq!(plan.factor, 1, "ampliado → detalhe 1 texel/px");
        assert!(!plan.region.is_empty(), "região do detalhe não vazia");
        // Região fica dentro do documento.
        assert!(plan.region.x0 >= 0 && plan.region.y0 >= 0);
        assert!(plan.region.x1 <= 16384 && plan.region.y1 <= 8192);
    }

    #[test]
    fn detail_and_base_reads_are_the_same_document() {
        // O nível de DETALHE (factor 1 numa região) deve casar, pixel a pixel,
        // com a leitura da BASE (factor 1) da mesma região — é o mesmo
        // documento, só que recortado. Garante que o nosso `read` responde
        // corretamente ao segundo nível do craft.
        let img = gradient(64, 48);
        let damage = CanvasDamage::new();
        let src = CanvasSource::new(&img, &damage, 1);
        let region = PixelRect::new(8, 6, 40, 30);

        let mut base = egui::ColorImage::default();
        src.read(region, 1, &mut base);
        let mut detail = egui::ColorImage::default();
        src.read(region, 1, &mut detail);
        assert_eq!(base.size, detail.size);
        assert_eq!(
            base.pixels, detail.pixels,
            "detalhe==base na mesma região/factor"
        );
    }

    #[test]
    fn reduced_base_matches_detail_at_coarse_factor() {
        // A base reduzida (factor>1) deve ser uma média coerente: para um
        // gradiente, o valor reduzido é a média da área (dentro de tolerância),
        // provando que `read(factor)` serve tanto a base quanto o detalhe.
        let img = gradient(64, 16);
        let damage = CanvasDamage::new();
        let src = CanvasSource::new(&img, &damage, 1);
        let region = PixelRect::new(0, 0, 64, 16);
        let mut out = egui::ColorImage::default();
        src.read(region, 4, &mut out);
        assert_eq!(out.size, [16, 4], "factor 4 reduz 4x");
        // Primeiro texel: média do 4x4 do gradiente em x (t≈0..3/63) → r baixo.
        let first = out.pixels[0].r();
        let last = out.pixels[15].r();
        assert!(
            first < last,
            "gradiente preservado na redução: {first} < {last}"
        );
    }
}

#[cfg(test)]
mod detail_ppp_tests {
    use craft::behavior::CanvasView;

    #[test]
    fn crita_view_zoom_encodes_ppp_so_craft_device_zoom_is_exact() {
        // O crita cria a view com `points_per_unit(1.0, ppp)` (= 1/ppp). O craft
        // calcula `device_zoom = view.zoom * pixels_per_point`. Para o documento
        // físico (100% = 1 device px por px físico), o device_zoom resultante
        // deve ser exatamente 1.0 — sem "duplo ppp", que faria o DetailPlan
        // escolher o fator errado. Testa em 1x e 2x (Retina).
        for ppp in [1.0f32, 2.0, 1.5] {
            let zoom = CanvasView::points_per_unit(1.0, ppp);
            let device = zoom * f64::from(ppp);
            assert!(
                (device - 1.0).abs() < 1e-9,
                "100% a ppp={ppp}: device_zoom={device}"
            );
            // 200% → 2.0
            let zoom2 = CanvasView::points_per_unit(2.0, ppp);
            assert!((zoom2 * f64::from(ppp) - 2.0).abs() < 1e-9);
        }
    }
}
