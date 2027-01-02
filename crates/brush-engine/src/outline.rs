//! Normalized brush-tip cursor outline (Krita `KisOutlineGenerator` limn port +
//! `KisBrush`/`KisAutoBrush`/`KisImagePipeBrush` `outline()` behavior).
//!
//! Polygons are stored in normalized coordinates centered at `(0, 0)` with
//! principal half-extent `1.0` and aspect ratio preserved. At draw time the
//! caller scales by the brush radius, rotates by `tip.angle` (matching
//! `AutoBrushMask`'s rotation convention) and translates to the pointer.

use std::f32::consts::TAU;

use crate::mask::{AutoBrushMask, BrushTip, DabGeometry, TipShape};
use crate::paintops::PixelBrushParams;
use crate::tip::{BrushType, GrayTile};

/// Maximum source mask dimension traced without downsampling (Krita traces at
/// full resolution). Larger tips are max-pooled down to fit within this size so
/// no non-zero alpha pixel is ever lost.
pub const MAX_OUTLINE_MASK_DIM: usize = 256;

const ANALYTIC_CIRCLE_SEGMENTS: usize = 64;

/// Closed polygon subpaths in normalized tip coordinates (`-1..=1` major half-extent).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrushOutline {
    pub subpaths: Vec<Vec<[f32; 2]>>,
}

/// Dynamic outline transform (Krita `KisCurrentOutlineFetcher`): uniform
/// `size_scale` multiplier (applied by caller into `radius_pts`), `rotation` in
/// radians and mirror flags applied after rotation. No `ratio_scale` — Krita's
/// `QTransform::fromScale(xFlip*scale, yFlip*scale)` is uniform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutlineTransform {
    pub size_scale: f32,
    pub rotation: f32,
    pub mirror_h: bool,
    pub mirror_v: bool,
}

impl Default for OutlineTransform {
    fn default() -> Self {
        OutlineTransform {
            size_scale: 1.0,
            rotation: 0.0,
            mirror_h: false,
            mirror_v: false,
        }
    }
}

impl BrushOutline {
    /// Appends transformed segments into `out` without per-frame allocation.
    /// Rotation matches `AutoBrushMask` (`rx = cos*lx + sin*ly`,
    /// `ry = -sin*lx + cos*ly`, i.e. Krita's `rotateRadians(-rotation)` in y-down),
    /// mirror flips are applied AFTER rotation (`xFlip`/`yFlip` in
    /// `T1 * rot * S * T2`, `kis_current_outline_fetcher.cpp:151-155`), then
    /// multiplied by `scale` and translated by `center`. Caller bakes
    /// `transform.size_scale` into `scale` (so minimum-size fallback holds).
    pub fn write_line_segments_transformed(
        &self,
        center: [f32; 2],
        scale: f32,
        transform: OutlineTransform,
        out: &mut Vec<[[f32; 2]; 2]>,
    ) {
        let (sin, cos) = transform.rotation.sin_cos();
        for poly in &self.subpaths {
            if poly.len() < 2 {
                continue;
            }
            for i in 0..poly.len() {
                let a = poly[i];
                let b = poly[(i + 1) % poly.len()];
                let ax0 = cos * a[0] + sin * a[1];
                let ay0 = -sin * a[0] + cos * a[1];
                let bx0 = cos * b[0] + sin * b[1];
                let by0 = -sin * b[0] + cos * b[1];
                let ax = if transform.mirror_h { -ax0 } else { ax0 };
                let ay = if transform.mirror_v { -ay0 } else { ay0 };
                let bx = if transform.mirror_h { -bx0 } else { bx0 };
                let by = if transform.mirror_v { -by0 } else { by0 };
                out.push([
                    [center[0] + ax * scale, center[1] + ay * scale],
                    [center[0] + bx * scale, center[1] + by * scale],
                ]);
            }
        }
    }

    /// Backwards-compatible wrapper (uniform scale, no mirror).
    pub fn write_line_segments(
        &self,
        center: [f32; 2],
        scale: f32,
        angle_rad: f32,
        out: &mut Vec<[[f32; 2]; 2]>,
    ) {
        self.write_line_segments_transformed(
            center,
            scale,
            OutlineTransform {
                size_scale: 1.0,
                rotation: angle_rad,
                mirror_h: false,
                mirror_v: false,
            },
            out,
        );
    }

    /// Allocating convenience wrapper around [`Self::write_line_segments`].
    pub fn to_line_segments(
        &self,
        center: [f32; 2],
        scale: f32,
        angle_rad: f32,
    ) -> Vec<[[f32; 2]; 2]> {
        let mut out = Vec::new();
        self.write_line_segments(center, scale, angle_rad, &mut out);
        out
    }
}

/// Unit-radius circle polygon (64 segments) in normalized coordinates.
pub fn unit_circle_outline() -> BrushOutline {
    let mut poly = Vec::with_capacity(ANALYTIC_CIRCLE_SEGMENTS);
    for i in 0..ANALYTIC_CIRCLE_SEGMENTS {
        let t = TAU * (i as f32) / (ANALYTIC_CIRCLE_SEGMENTS as f32);
        poly.push([t.cos(), t.sin()]);
    }
    BrushOutline {
        subpaths: vec![poly],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Top = 1,
    Left = 2,
    Bottom = 3,
    Right = 0,
}

impl Edge {
    #[inline]
    fn bit(self) -> u8 {
        1 << (self as u8)
    }

    /// Krita `(edge + 1) % 4` on `{ Top=1, Left=2, Bottom=3, Right=0 }`.
    #[inline]
    fn next(self) -> Self {
        match self {
            Edge::Top => Edge::Left,
            Edge::Left => Edge::Bottom,
            Edge::Bottom => Edge::Right,
            Edge::Right => Edge::Top,
        }
    }
}

#[inline]
fn is_opaque(mask: &[u8], w: usize, x: isize, y: isize) -> bool {
    if x < 0 || y < 0 || x >= w as isize {
        return false;
    }
    mask[y as usize * w + x as usize] != 0
}

#[inline]
fn is_outline_edge(mask: &[u8], w: usize, h: usize, edge: Edge, x: usize, y: usize) -> bool {
    if !is_opaque(mask, w, x as isize, y as isize) {
        return false;
    }
    match edge {
        Edge::Left => !is_opaque(mask, w, x as isize - 1, y as isize),
        Edge::Top => y == 0 || !is_opaque(mask, w, x as isize, y as isize - 1),
        Edge::Right => x == w - 1 || !is_opaque(mask, w, x as isize + 1, y as isize),
        Edge::Bottom => y == h - 1 || !is_opaque(mask, w, x as isize, y as isize + 1),
    }
}

fn next_outline_edge(
    mask: &[u8],
    w: usize,
    h: usize,
    edge: &mut Edge,
    py: &mut usize,
    px: &mut usize,
) {
    let orig_x = *px as isize;
    let orig_y = *py as isize;
    let candidates: [(isize, isize, Edge); 2] = match *edge {
        Edge::Right => [(-1, 0, Edge::Right), (-1, 1, Edge::Bottom)],
        Edge::Top => [(0, -1, Edge::Top), (-1, -1, Edge::Right)],
        Edge::Left => [(1, 0, Edge::Left), (1, -1, Edge::Top)],
        Edge::Bottom => [(0, 1, Edge::Bottom), (1, 1, Edge::Left)],
    };
    for (dy, dx, candidate_edge) in candidates {
        let nx = orig_x + dx;
        let ny = orig_y + dy;
        if nx >= 0
            && ny >= 0
            && (nx as usize) < w
            && (ny as usize) < h
            && is_outline_edge(mask, w, h, candidate_edge, nx as usize, ny as usize)
        {
            *px = nx as usize;
            *py = ny as usize;
            *edge = candidate_edge;
            return;
        }
    }
    *edge = edge.next();
}

fn append_coordinate(path: &mut Vec<(i32, i32)>, edge: Edge, px: usize, py: usize) {
    let (mut x, mut y) = (px as i32, py as i32);
    match edge {
        Edge::Top => x += 1,
        Edge::Bottom => y += 1,
        Edge::Right => {
            x += 1;
            y += 1;
        }
        Edge::Left => {}
    }
    path.push((x, y));
}

/// Traces cardinal boundary loops on a binary `alpha != 0` mask (`mask[y*w+x] != 0`).
/// Out-of-bounds neighbors are treated as transparent. Returns pixel-corner
/// polygons (`0..=w`, `0..=h`), one per outer contour (plus inner loops when
/// `simple_outline` is false).
fn trace_limn_loops(mask: &[u8], w: usize, h: usize, simple_outline: bool) -> Vec<Vec<(i32, i32)>> {
    let mut paths = Vec::new();
    if w == 0 || h == 0 || mask.len() < w * h {
        return paths;
    }
    let mut marks = vec![0u8; w * h];
    let max_steps = w * h * 4 + 16;

    for y in 0..h {
        for x in 0..w {
            if mask[y * w + x] == 0 {
                continue;
            }
            let mut start: Option<Edge> = Some(Edge::Top);
            while let Some(e) = start {
                if (marks[y * w + x] & e.bit()) != 0 || !is_outline_edge(mask, w, h, e, x, y) {
                    let next = e.next();
                    start = if next == Edge::Top { None } else { Some(next) };
                } else {
                    break;
                }
            }
            let Some(start_edge) = start else {
                continue;
            };
            let clockwise = start_edge == Edge::Bottom;
            let (mut py, mut px) = (y, x);
            let mut current = start_edge;
            let mut last: Option<Edge> = None;
            let mut poly = Vec::new();
            if current == Edge::Bottom {
                append_coordinate(&mut poly, current, px, py);
                last = Some(Edge::Bottom);
            }

            for _ in 0..max_steps {
                marks[py * w + px] |= current.bit();
                next_outline_edge(mask, w, h, &mut current, &mut py, &mut px);
                if last != Some(current) {
                    append_coordinate(&mut poly, current, px, py);
                    last = Some(current);
                }
                if py == y && px == x && current == start_edge {
                    break;
                }
            }
            if !simple_outline || !clockwise {
                paths.push(poly);
            }
        }
    }
    paths
}

fn normalize_loops(loops: Vec<Vec<(i32, i32)>>, w: usize, h: usize) -> BrushOutline {
    if w == 0 || h == 0 {
        return BrushOutline::default();
    }
    let maxwh = w.max(h) as f32;
    let sx = (w as f32 / maxwh) * 2.0;
    let sy = (h as f32 / maxwh) * 2.0;
    let subpaths = loops
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(|poly| {
            poly.into_iter()
                .map(|(px, py)| {
                    [
                        (px as f32 / w as f32 - 0.5) * sx,
                        (py as f32 / h as f32 - 0.5) * sy,
                    ]
                })
                .collect()
        })
        .collect();
    BrushOutline { subpaths }
}

fn max_pool_mask(data: &[u8], w: usize, h: usize, factor: usize) -> (Vec<u8>, usize, usize) {
    let out_w = w.div_ceil(factor).max(1);
    let out_h = h.div_ceil(factor).max(1);
    let mut out = vec![0u8; out_w * out_h];
    for oy in 0..out_h {
        let y0 = oy * factor;
        let y1 = (y0 + factor).min(h);
        for ox in 0..out_w {
            let x0 = ox * factor;
            let x1 = (x0 + factor).min(w);
            let mut any = false;
            'outer: for y in y0..y1 {
                for x in x0..x1 {
                    if data[y * w + x] > 0 {
                        any = true;
                        break 'outer;
                    }
                }
            }
            out[oy * out_w + ox] = if any { 1 } else { 0 };
        }
    }
    (out, out_w, out_h)
}

/// Builds a `BrushOutline` from a grayscale alpha bitmap (`alpha > 0` threshold,
/// Krita `OPACITY_TRANSPARENT_U8 = 0`). Max-pools only when the largest side
/// exceeds [`MAX_OUTLINE_MASK_DIM`], so tiny alpha values (`1/255`) are kept.
pub fn outline_from_gray_tile(tile: &GrayTile, simple_outline: bool) -> BrushOutline {
    let (w, h) = (tile.width as usize, tile.height as usize);
    if w == 0 || h == 0 || tile.data.len() < w * h {
        return BrushOutline::default();
    }
    let raw = &tile.data[..w * h];
    if w.max(h) > MAX_OUTLINE_MASK_DIM {
        let factor = w.max(h).div_ceil(MAX_OUTLINE_MASK_DIM).max(1);
        let (mask, ow, oh) = max_pool_mask(raw, w, h, factor);
        return normalize_loops(trace_limn_loops(&mask, ow, oh, simple_outline), ow, oh);
    }
    let mut mask = Vec::with_capacity(w * h);
    mask.extend(raw.iter().map(|&v| u8::from(v > 0)));
    normalize_loops(trace_limn_loops(&mask, w, h, simple_outline), w, h)
}

/// Outline of a procedural `Auto` brush tip (Krita `KisAutoBrush::outline`):
/// analytic ellipse/rectangle when `spikes <= 2` and `!force_precise`, otherwise
/// a canonical unrotated mask contour traced with `simple_outline = true`.
pub fn auto_brush_outline(tip: &BrushTip, force_precise: bool) -> BrushOutline {
    if tip.spikes <= 2 && !force_precise {
        let ry = tip.ratio.clamp(0.01, 1.0);
        return match tip.shape {
            TipShape::Circle => {
                let mut poly = Vec::with_capacity(ANALYTIC_CIRCLE_SEGMENTS);
                for i in 0..ANALYTIC_CIRCLE_SEGMENTS {
                    let t = TAU * (i as f32) / (ANALYTIC_CIRCLE_SEGMENTS as f32);
                    poly.push([t.cos(), t.sin() * ry]);
                }
                BrushOutline {
                    subpaths: vec![poly],
                }
            }
            TipShape::Rectangle => BrushOutline {
                subpaths: vec![vec![[-1.0, -ry], [1.0, -ry], [1.0, ry], [-1.0, ry]]],
            },
        };
    }

    let geom = DabGeometry {
        ratio: tip.ratio,
        rotation: 0.0,
        ..DabGeometry::default()
    };
    let mut canonical_tip = tip.clone();
    canonical_tip.angle = 0.0;
    let mask = AutoBrushMask::with_tip(64.0, &geom, &canonical_tip, 0, [0.5, 0.5]);
    let (mw, mh) = (mask.width, mask.height);
    if mw == 0 || mh == 0 {
        return unit_circle_outline();
    }
    let mut binary = vec![0u8; mw * mh];
    for y in 0..mh {
        for x in 0..mw {
            binary[y * mw + x] = u8::from(mask.at(x, y) > 0.0);
        }
    }
    let outline = normalize_loops(trace_limn_loops(&binary, mw, mh, true), mw, mh);
    if outline.subpaths.is_empty() {
        unit_circle_outline()
    } else {
        outline
    }
}

/// Outline for a `PixelBrushParams` brush (`Auto` procedural vs
/// `Predefined`/`Text` bitmap; `.gih` uses `sampled.bitmap`, frame 0, matching
/// `KisImagePipeBrush::outline`'s `firstBrush()`). Falls back to a unit circle
/// when a sampled bitmap is missing or has no non-zero alpha.
pub fn tip_outline(params: &PixelBrushParams, force_precise: bool) -> BrushOutline {
    match params.brush_type {
        BrushType::Auto => auto_brush_outline(&params.tip, force_precise),
        BrushType::Predefined | BrushType::Text => {
            let outline = outline_from_gray_tile(&params.sampled.bitmap, true);
            if outline.subpaths.is_empty() {
                unit_circle_outline()
            } else {
                outline
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bbox(outline: &BrushOutline) -> [f32; 4] {
        let mut b = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for p in &outline.subpaths {
            for v in p {
                b[0] = b[0].min(v[0]);
                b[1] = b[1].min(v[1]);
                b[2] = b[2].max(v[0]);
                b[3] = b[3].max(v[1]);
            }
        }
        b
    }

    #[test]
    fn solid_square_collapses_collinear_vertices_to_four() {
        let tile = GrayTile::from_fn(16, 16, |x, y| {
            if (4..12).contains(&x) && (4..12).contains(&y) {
                1.0
            } else {
                0.0
            }
        });
        let outline = outline_from_gray_tile(&tile, true);
        assert_eq!(outline.subpaths.len(), 1, "{outline:?}");
        assert_eq!(
            outline.subpaths[0].len(),
            4,
            "expected 4 corners: {outline:?}"
        );
        let b = bbox(&outline);
        assert!(
            (b[0] + 0.5).abs() < 1e-6 && (b[2] - 0.5).abs() < 1e-6,
            "{b:?}"
        );
    }

    #[test]
    fn two_separate_islands_keep_both_outer_subpaths() {
        let tile = GrayTile::from_fn(32, 16, |x, y| {
            if (2..8).contains(&x) && (4..12).contains(&y)
                || (22..28).contains(&x) && (4..12).contains(&y)
            {
                1.0
            } else {
                0.0
            }
        });
        let outline = outline_from_gray_tile(&tile, true);
        assert_eq!(
            outline.subpaths.len(),
            2,
            "islands must be separate: {outline:?}"
        );
    }

    #[test]
    fn ring_simple_outline_drops_inner_hole_and_keeps_it_when_disabled() {
        let tile = GrayTile::from_fn(32, 32, |x, y| {
            if (2..30).contains(&x)
                && (2..30).contains(&y)
                && !((10..22).contains(&x) && (10..22).contains(&y))
            {
                1.0
            } else {
                0.0
            }
        });
        let simple = outline_from_gray_tile(&tile, true);
        assert_eq!(simple.subpaths.len(), 1, "inner hole skipped: {simple:?}");
        let full = outline_from_gray_tile(&tile, false);
        assert_eq!(full.subpaths.len(), 2, "outer + inner ring loops: {full:?}");
    }

    #[test]
    fn alpha_one_out_of_255_is_included_by_threshold() {
        let tile = GrayTile::from_u8(8, 8, {
            let mut v = vec![0u8; 64];
            v[3 * 8 + 3] = 1;
            v
        });
        let outline = outline_from_gray_tile(&tile, true);
        assert!(
            !outline.subpaths.is_empty(),
            "alpha=1 must count as non-transparent"
        );
        let segs = outline.to_line_segments([0.0, 0.0], 10.0, 0.0);
        assert!(!segs.is_empty());
    }

    #[test]
    fn wide_rectangle_preserves_two_to_one_aspect_ratio() {
        let tile = GrayTile::from_fn(200, 100, |x, y| {
            if (10..190).contains(&x) && (5..95).contains(&y) {
                1.0
            } else {
                0.0
            }
        });
        let outline = outline_from_gray_tile(&tile, true);
        let b = bbox(&outline);
        let bw = b[2] - b[0];
        let bh = b[3] - b[1];
        assert!(
            (bw / bh - 2.0).abs() < 1e-5,
            "expected 2:1 aspect, got {bw}/{bh}: {b:?}"
        );
        assert!(
            (bw - 1.8).abs() < 1e-5 && (bh - 0.9).abs() < 1e-5,
            "180x90 box inside 200x100 normalizes to 1.8x0.9: {b:?}"
        );
    }

    #[test]
    fn giant_512_tip_max_pools_without_losing_thin_alpha_one_stroke() {
        let mut data = vec![0u8; 512 * 512];
        for y in 40..470 {
            data[y * 512 + 250] = 1;
        }
        let tile = GrayTile::from_u8(512, 512, data);
        let outline = outline_from_gray_tile(&tile, true);
        assert!(
            !outline.subpaths.is_empty(),
            "max-pool must preserve alpha=1 stroke"
        );
        let b = bbox(&outline);
        assert!(
            b.iter().all(|v| (-1.0..=1.0).contains(v)),
            "normalized bounds: {b:?}"
        );
        assert!((b[3] - b[1]) > 1.4, "long vertical stroke preserved: {b:?}");
    }

    #[test]
    fn auto_circle_ratio_and_segments_transform() {
        let tip = BrushTip {
            ratio: 0.5,
            ..BrushTip::default()
        };
        let circle = auto_brush_outline(&tip, false);
        assert_eq!(circle.subpaths.len(), 1);
        assert_eq!(circle.subpaths[0].len(), ANALYTIC_CIRCLE_SEGMENTS);
        let b = bbox(&circle);
        assert!(
            (b[2] - 1.0).abs() < 1e-5 && (b[3] - 0.5).abs() < 1e-5,
            "ratio 0.5 ellipse: {b:?}"
        );

        let unit = unit_circle_outline();
        let segs = unit.to_line_segments([10.0, 20.0], 5.0, 0.0);
        assert_eq!(segs.len(), ANALYTIC_CIRCLE_SEGMENTS);
        assert!((segs[0][0][0] - 15.0).abs() < 1e-4 && (segs[0][0][1] - 20.0).abs() < 1e-4);
    }

    #[test]
    fn auto_rectangle_star_and_text_fallback() {
        let rect_tip = BrushTip {
            shape: TipShape::Rectangle,
            ratio: 0.5,
            ..BrushTip::default()
        };
        let rect = auto_brush_outline(&rect_tip, false);
        assert_eq!(
            rect.subpaths[0],
            vec![[-1.0, -0.5], [1.0, -0.5], [1.0, 0.5], [-1.0, 0.5]]
        );

        let star_tip = BrushTip {
            spikes: 5,
            shape: TipShape::Rectangle,
            angle: 1.1,
            ..BrushTip::default()
        };
        let star = auto_brush_outline(&star_tip, false);
        assert_eq!(star.subpaths.len(), 1, "star should be one outer polygon");
        let radii: Vec<f32> = star.subpaths[0]
            .iter()
            .map(|v| (v[0] * v[0] + v[1] * v[1]).sqrt())
            .collect();
        let min_r = radii.iter().cloned().fold(f32::INFINITY, f32::min);
        let max_r = radii.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_r > min_r * 1.2,
            "5-spike complex tip must have distinct tips and valleys: min={min_r} max={max_r}"
        );
        let segs = star.to_line_segments([10.0, 20.0], 2.0, 0.5);
        assert!(!segs.is_empty());

        let p = PixelBrushParams {
            brush_type: BrushType::Text,
            sampled: crate::tip::SampledTip {
                bitmap: GrayTile {
                    width: 0,
                    height: 0,
                    data: Vec::<u8>::new().into(),
                },
                ..crate::tip::SampledTip::default()
            },
            ..PixelBrushParams::default()
        };
        let fallback = tip_outline(&p, false);
        assert_eq!(fallback, unit_circle_outline());
    }
}

#[cfg(test)]
mod dynamic_tests {
    use super::*;
    use crate::paintops::pixel::dynamics::outline_transform;
    use crate::sensors::{CurveOption, SensorData, SensorId, SensorInput};
    use crate::PenSample;

    fn sensor_opt(id: &str, sensor_id: SensorId) -> CurveOption {
        let mut s = SensorData::new(sensor_id);
        s.is_active = true;
        CurveOption {
            is_checked: true,
            use_curve: true,
            sensors: vec![s],
            ..CurveOption::new(id)
        }
    }

    fn input_with(angle: f64, pressure: f32, barrel_rot: f32, hovering: bool) -> SensorInput {
        SensorInput {
            sample: PenSample {
                pos: (0.0, 0.0),
                pressure,
                tilt: (0.0, 0.0),
                rotation: barrel_rot,
                tangential_pressure: 0.0,
                perspective: 1.0,
                time_ms: 0.0,
                tip_type: crate::pen::TipType::Pen,
            },
            hovering,
            max_pressure: if hovering { 0.0 } else { pressure },
            drawing_angle: angle,
            locked_angle: None,
            stroke_length: 0.0,
            dab_seq_no: 0,
            fuzzy_dab: 0.5,
            speed: 0.0,
            stroke_time_ms: 0.0,
        }
    }

    fn dir_of_x_axis(t: OutlineTransform) -> [f32; 2] {
        let (sin, cos) = t.rotation.sin_cos();
        [cos, -sin]
    }

    #[test]
    fn drawing_angle_right_down_left_directions() {
        let p = PixelBrushParams {
            rotation_option: sensor_opt("Rotation", SensorId::DrawingAngle),
            ..PixelBrushParams::default()
        };
        let m = crate::StrokeMetrics::new(0);

        let r = outline_transform(&p, &input_with(0.0, 1.0, 0.0, true), &m);
        let d = dir_of_x_axis(r);
        assert!(d[0] > 0.999 && d[1].abs() < 1e-5, "right dir: {d:?}");

        // Screen-down (+y) motion: atan2(dy, dx) = +pi/2; outline local +x maps to +y screen
        // (equivalent to rotation = -pi/2 rad modulo TAU).
        let down = outline_transform(
            &p,
            &input_with(std::f64::consts::FRAC_PI_2, 1.0, 0.0, true),
            &m,
        );
        let dd = dir_of_x_axis(down);
        assert!(dd[0].abs() < 1e-5 && dd[1] > 0.999, "down (+y) dir: {dd:?}");

        let left = outline_transform(&p, &input_with(std::f64::consts::PI, 1.0, 0.0, true), &m);
        let dl = dir_of_x_axis(left);
        assert!(dl[0] < -0.999 && dl[1].abs() < 1e-4, "left dir: {dl:?}");

        // Explicit -pi/2 transform maps local +x to +y on screen.
        let mut segs = Vec::new();
        let outline = BrushOutline {
            subpaths: vec![vec![[1.0, 0.0], [2.0, 0.0]]],
        };
        outline.write_line_segments_transformed(
            [10.0, 20.0],
            3.0,
            OutlineTransform {
                size_scale: 1.0,
                rotation: -std::f32::consts::FRAC_PI_2,
                mirror_h: false,
                mirror_v: false,
            },
            &mut segs,
        );
        assert!((segs[0][0][0] - 10.0).abs() < 1e-4 && (segs[0][0][1] - 23.0).abs() < 1e-4);
        assert!((segs[0][1][0] - 10.0).abs() < 1e-4 && (segs[0][1][1] - 26.0).abs() < 1e-4);
    }

    #[test]
    fn hovering_disables_scaling_rotation_sensor_keeps_drawing_angle_and_additive() {
        let mut p = PixelBrushParams {
            rotation_option: CurveOption::new("Rotation"),
            ..PixelBrushParams::default()
        };
        let mut s_da = SensorData::new(SensorId::DrawingAngle);
        s_da.is_active = true;
        let mut s_pressure = SensorData::new(SensorId::Pressure);
        s_pressure.is_active = true;
        let mut s_rot = SensorData::new(SensorId::Rotation);
        s_rot.is_active = true;
        p.rotation_option = CurveOption {
            is_checked: true,
            use_curve: true,
            sensors: vec![s_pressure, s_da, s_rot],
            ..CurveOption::new("Rotation")
        };
        let m = crate::StrokeMetrics::new(0);

        let low_p = outline_transform(&p, &input_with(0.0, 0.1, 0.0, true), &m);
        let high_p = outline_transform(&p, &input_with(0.0, 1.0, 0.0, true), &m);
        assert!(
            (low_p.rotation - high_p.rotation).abs() < 1e-5,
            "hovering must ignore Pressure scaling in rotation: {} vs {}",
            low_p.rotation,
            high_p.rotation
        );

        // DrawingAngle still active in hover.
        let angled = outline_transform(
            &p,
            &input_with(std::f64::consts::FRAC_PI_2, 1.0, 0.0, true),
            &m,
        );
        let dd = dir_of_x_axis(angled);
        assert!(
            dd[1] > 0.9,
            "DrawingAngle must remain active in hover: {dd:?}"
        );

        // Additive barrel Rotation sensor also active in hover: pi/2 rad -> rotation += -0.5*pi.
        let barrel = outline_transform(
            &p,
            &input_with(0.0, 1.0, std::f32::consts::FRAC_PI_2, true),
            &m,
        );
        assert!(
            (barrel.rotation - low_p.rotation).abs() > 0.5,
            "barrel Rotation additive sensor must remain active in hover"
        );

        // During painting (hovering=false) Pressure scaling IS active (pressure curve non-flat).
        let p_paint = p.clone();
        let paint_low = outline_transform(&p_paint, &input_with(0.0, 0.1, 0.0, false), &m);
        let paint_high = outline_transform(&p_paint, &input_with(0.0, 1.0, 0.0, false), &m);
        assert!(
            (paint_low.rotation - paint_high.rotation).abs() > 1e-4,
            "painting rotation should respond to Pressure scaling: {} vs {}",
            paint_low.rotation,
            paint_high.rotation
        );
    }

    #[test]
    fn size_scale_pressure_and_mirror_after_rotation() {
        let mut p = PixelBrushParams {
            size_option: sensor_opt("Size", SensorId::Pressure),
            ..PixelBrushParams::default()
        };
        let m = crate::StrokeMetrics::new(0);
        let t_low = outline_transform(&p, &input_with(0.0, 0.25, 0.0, false), &m);
        let t_full = outline_transform(&p, &input_with(0.0, 1.0, 0.0, false), &m);
        assert!(
            t_full.size_scale > t_low.size_scale * 2.0,
            "size_scale 0.25 vs 1.0: {} vs {}",
            t_low.size_scale,
            t_full.size_scale
        );
        assert!(t_full.size_scale <= 1.0 + 1e-6 && t_low.size_scale > 0.2);

        // Mirror AFTER rotation: local point (1, 0) rotated by +pi/2 in tip convention -> (0, -1);
        // mirror_h flips x after rotation, mirror_v flips y after rotation.
        let outline = BrushOutline {
            subpaths: vec![vec![[1.0, 0.0], [1.0, 0.5]]],
        };
        let mut segs = Vec::new();
        outline.write_line_segments_transformed(
            [0.0, 0.0],
            10.0,
            OutlineTransform {
                size_scale: 1.0,
                rotation: std::f32::consts::FRAC_PI_2,
                mirror_h: true,
                mirror_v: false,
            },
            &mut segs,
        );
        // point (1,0): rx = cos*1 = 0, ry = -sin*1 = -1 -> mirror_h keeps x=-0, y=-1 -> (0, -10).
        assert!(
            segs[0][0][0].abs() < 1e-4 && (segs[0][0][1] + 10.0).abs() < 1e-4,
            "{segs:?}"
        );
        // point (1,0.5): rx = 0*1 + 1*0.5 = 0.5, ry = -1*1 + 0 = -1 -> mirror_h flips x -> (-0.5, -10) -> (-5, -10).
        assert!(
            (segs[0][1][0] + 5.0).abs() < 1e-4 && (segs[0][1][1] + 10.0).abs() < 1e-4,
            "{segs:?}"
        );

        let mut segs_mv = Vec::new();
        outline.write_line_segments_transformed(
            [0.0, 0.0],
            10.0,
            OutlineTransform {
                size_scale: 1.0,
                rotation: std::f32::consts::FRAC_PI_2,
                mirror_h: false,
                mirror_v: true,
            },
            &mut segs_mv,
        );
        // point (1,0.5): before mirror (0.5, -1) -> mirror_v flips y -> (0.5, 1) -> (5, 10).
        assert!(
            (segs_mv[0][1][0] - 5.0).abs() < 1e-4 && (segs_mv[0][1][1] - 10.0).abs() < 1e-4,
            "{segs_mv:?}"
        );

        // Mirror from MirrorOption via outline_transform.
        p.mirror_option.option.is_checked = true;
        p.mirror_option.enable_horizontal = true;
        p.mirror_option.enable_vertical = true;
        p.mirror_option.option.sensors.clear();
        p.mirror_option.option.use_curve = false;
        p.mirror_option.option.strength = 1.0;
        let tm = outline_transform(&p, &input_with(0.0, 1.0, 0.0, true), &m);
        assert!(tm.mirror_h && tm.mirror_v);
    }

    #[test]
    fn hovering_neutralizes_fuzzy_sensors() {
        let mut p = PixelBrushParams {
            size_option: CurveOption::new("Size"),
            rotation_option: CurveOption::new("Rotation"),
            ..PixelBrushParams::default()
        };
        let mut f1 = SensorData::new(SensorId::FuzzyPerDab);
        f1.is_active = true;
        let mut f2 = SensorData::new(SensorId::FuzzyPerStroke);
        f2.is_active = true;
        p.size_option = CurveOption {
            is_checked: true,
            use_curve: true,
            sensors: vec![f1.clone(), f2.clone()],
            ..CurveOption::new("Size")
        };
        p.rotation_option = CurveOption {
            is_checked: true,
            use_curve: true,
            sensors: vec![f1, f2],
            ..CurveOption::new("Rotation")
        };
        let m = crate::StrokeMetrics::new(0);

        let mut i0 = input_with(0.0, 1.0, 0.0, true);
        i0.fuzzy_dab = 0.0;
        let mut i1 = input_with(0.0, 1.0, 0.0, true);
        i1.fuzzy_dab = 1.0;
        let t0 = outline_transform(&p, &i0, &m);
        let t1 = outline_transform(&p, &i1, &m);
        assert_eq!(
            t0.size_scale, t1.size_scale,
            "FuzzyPerDab neutral in hover size"
        );
        assert_eq!(t0.rotation, t1.rotation, "Fuzzy neutral in hover rotation");

        i0.hovering = false;
        i1.hovering = false;
        let p0 = outline_transform(&p, &i0, &m);
        let p1 = outline_transform(&p, &i1, &m);
        assert!(
            (p0.size_scale - p1.size_scale).abs() > 1e-4,
            "Fuzzy active outside hover"
        );
    }
}
