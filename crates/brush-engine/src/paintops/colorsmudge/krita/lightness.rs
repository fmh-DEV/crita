//! `StrategyLightness` (LightnessMap) port and sparse heightmap/surface helpers.

use super::*;

/// Lazy scratch references threaded through for `StrategyLightness` only
/// (zero allocation unless a LightnessMap brush actually paints).
pub(crate) const LIGHTNESS_TILE: usize = 128;
pub(crate) const LIGHTNESS_TILE_PX: usize = LIGHTNESS_TILE * LIGHTNESS_TILE;
/// Sparse 128×128 tile map for `StrategyLightness` buffers. Empty `BTreeMap`
/// allocates zero heap memory, untouched tiles read as `Rgba::TRANSPARENT`
/// (neutral heightmap because weight alpha is 0), and `clear()` drops every
/// heap `Box` immediately (unlike `Vec::clear()` which keeps capacity).
#[derive(Default)]
pub(crate) struct SparseTileSurface {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) tiles: std::collections::BTreeMap<(u32, u32), Box<[Rgba]>>,
}
impl SparseTileSurface {
    pub fn clear(&mut self) {
        self.tiles.clear();
        self.w = 0;
        self.h = 0;
    }

    pub fn reset_dims_if_changed(&mut self, w: usize, h: usize) {
        if self.w != w || self.h != h {
            self.clear();
            self.w = w;
            self.h = h;
        }
    }

    #[cfg(test)]
    pub fn allocated_pixels(&self) -> usize {
        self.tiles.len() * LIGHTNESS_TILE_PX
    }

    fn ensure_zero_tile(&mut self, tx: u32, ty: u32) -> &mut [Rgba] {
        self.tiles
            .entry((tx, ty))
            .or_insert_with(|| vec![Rgba::TRANSPARENT; LIGHTNESS_TILE_PX].into_boxed_slice())
            .as_mut()
    }

    fn ensure_tile_from_surface<S: ?Sized + Surface>(&mut self, tx: u32, ty: u32, surface: &S) {
        if self.tiles.contains_key(&(tx, ty)) {
            return;
        }
        let mut buf = vec![Rgba::TRANSPARENT; LIGHTNESS_TILE_PX].into_boxed_slice();
        let x0 = tx as usize * LIGHTNESS_TILE;
        let y0 = ty as usize * LIGHTNESS_TILE;
        let x1 = (x0 + LIGHTNESS_TILE).min(self.w);
        let y1 = (y0 + LIGHTNESS_TILE).min(self.h);
        if x1 <= x0 || y1 <= y0 {
            self.tiles.insert((tx, ty), buf);
            return;
        }
        if let Some((rows, stride)) = surface.rows(y0, y1) {
            let cols = x1 - x0;
            for y in y0..y1 {
                let r = y - y0;
                let dst_start = r * LIGHTNESS_TILE;
                let src_start = r * stride + x0;
                buf[dst_start..dst_start + cols]
                    .copy_from_slice(&rows[src_start..src_start + cols]);
            }
        } else {
            for y in y0..y1 {
                for x in x0..x1 {
                    buf[(y - y0) * LIGHTNESS_TILE + (x - x0)] = surface.get(x, y);
                }
            }
        }
        self.tiles.insert((tx, ty), buf);
    }

    fn ensure_rect_from_surface<S: ?Sized + Surface>(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        surface: &S,
    ) {
        let cx0 = x0.clamp(0, self.w as i32);
        let cy0 = y0.clamp(0, self.h as i32);
        let cx1 = x1.clamp(0, self.w as i32);
        let cy1 = y1.clamp(0, self.h as i32);
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let tx0 = (cx0 as usize) / LIGHTNESS_TILE;
        let tx1 = (cx1 as usize - 1) / LIGHTNESS_TILE;
        let ty0 = (cy0 as usize) / LIGHTNESS_TILE;
        let ty1 = (cy1 as usize - 1) / LIGHTNESS_TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                self.ensure_tile_from_surface(tx as u32, ty as u32, surface);
            }
        }
    }

    /// Copies region `[rx0, rx1) × [ry0, ry1)` into a dense `rw × rh` scratch
    /// buffer (out-of-canvas or unallocated tile pixels become `TRANSPARENT`),
    /// doing one `BTreeMap` lookup per overlapped tile instead of per pixel.
    fn stage_rect(&self, rx0: i32, ry0: i32, rx1: i32, ry1: i32, out: &mut Vec<Rgba>) {
        let rw = (rx1 - rx0).max(0) as usize;
        let rh = (ry1 - ry0).max(0) as usize;
        out.clear();
        out.resize(rw * rh, Rgba::TRANSPARENT);
        let cx0 = rx0.clamp(0, self.w as i32);
        let cy0 = ry0.clamp(0, self.h as i32);
        let cx1 = rx1.clamp(0, self.w as i32);
        let cy1 = ry1.clamp(0, self.h as i32);
        if cx1 <= cx0 || cy1 <= cy0 || rw == 0 {
            return;
        }
        let tx0 = (cx0 as usize) / LIGHTNESS_TILE;
        let tx1 = (cx1 as usize - 1) / LIGHTNESS_TILE;
        let ty0 = (cy0 as usize) / LIGHTNESS_TILE;
        let ty1 = (cy1 as usize - 1) / LIGHTNESS_TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let Some(buf) = self.tiles.get(&(tx as u32, ty as u32)) else {
                    continue;
                };
                let tile_x0 = (tx * LIGHTNESS_TILE) as i32;
                let tile_y0 = (ty * LIGHTNESS_TILE) as i32;
                let ix0 = (tile_x0.max(cx0)).max(rx0);
                let ix1 = (tile_x0 + LIGHTNESS_TILE as i32).min(cx1).min(rx1);
                let iy0 = (tile_y0.max(cy0)).max(ry0);
                let iy1 = (tile_y0 + LIGHTNESS_TILE as i32).min(cy1).min(ry1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let len = (ix1 - ix0) as usize;
                for y in iy0..iy1 {
                    let src0 = ((y - tile_y0) as usize) * LIGHTNESS_TILE + (ix0 - tile_x0) as usize;
                    let dst0 = ((y - ry0) as usize) * rw + (ix0 - rx0) as usize;
                    out[dst0..dst0 + len].copy_from_slice(&buf[src0..src0 + len]);
                }
            }
        }
    }

    /// Writes back in-canvas intersection of canvas target rect `[cx0, cx1) ×
    /// [cy0, cy1)` from dense `rect` (origin `(rx0, ry0)`, stride `rw`) into
    /// ALREADY allocated tiles only (`color_only` tiles were pre-ensured).
    #[allow(clippy::too_many_arguments)]
    fn writeback_existing(
        &mut self,
        rx0: i32,
        ry0: i32,
        rw: usize,
        rect: &[Rgba],
        cx0: i32,
        cy0: i32,
        cx1: i32,
        cy1: i32,
    ) {
        self.for_each_tile_subrect(rx0, ry0, rw, rect, cx0, cy0, cx1, cy1, false);
    }

    /// Heightmap write-back preserving sparse allocation semantics: updates
    /// existing tiles in place and only allocates a missing tile when a pixel
    /// inside its in-canvas sub-rect was written with non-zero alpha.
    #[allow(clippy::too_many_arguments)]
    fn writeback_heightmap(
        &mut self,
        rx0: i32,
        ry0: i32,
        rw: usize,
        rect: &[Rgba],
        cx0: i32,
        cy0: i32,
        cx1: i32,
        cy1: i32,
    ) {
        self.for_each_tile_subrect(rx0, ry0, rw, rect, cx0, cy0, cx1, cy1, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn for_each_tile_subrect(
        &mut self,
        rx0: i32,
        ry0: i32,
        rw: usize,
        rect: &[Rgba],
        cx0: i32,
        cy0: i32,
        cx1: i32,
        cy1: i32,
        alloc_nonzero_height: bool,
    ) {
        let cx0 = cx0.clamp(0, self.w as i32);
        let cy0 = cy0.clamp(0, self.h as i32);
        let cx1 = cx1.clamp(0, self.w as i32);
        let cy1 = cy1.clamp(0, self.h as i32);
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let tx0 = (cx0 as usize) / LIGHTNESS_TILE;
        let tx1 = (cx1 as usize - 1) / LIGHTNESS_TILE;
        let ty0 = (cy0 as usize) / LIGHTNESS_TILE;
        let ty1 = (cy1 as usize - 1) / LIGHTNESS_TILE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let tile_x0 = (tx * LIGHTNESS_TILE) as i32;
                let tile_y0 = (ty * LIGHTNESS_TILE) as i32;
                let ix0 = tile_x0.max(cx0);
                let ix1 = (tile_x0 + LIGHTNESS_TILE as i32).min(cx1);
                let iy0 = tile_y0.max(cy0);
                let iy1 = (tile_y0 + LIGHTNESS_TILE as i32).min(cy1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let len = (ix1 - ix0) as usize;
                let t_key = (tx as u32, ty as u32);
                if !self.tiles.contains_key(&t_key) {
                    if !alloc_nonzero_height {
                        continue;
                    }
                    let mut any_nonzero = false;
                    for y in iy0..iy1 {
                        let s0 = ((y - ry0) as usize) * rw + (ix0 - rx0) as usize;
                        if rect[s0..s0 + len].iter().any(|p| p.a.to_bits() != 0) {
                            any_nonzero = true;
                            break;
                        }
                    }
                    if !any_nonzero {
                        continue;
                    }
                }
                let buf = self.ensure_zero_tile(t_key.0, t_key.1);
                for y in iy0..iy1 {
                    let s0 = ((y - ry0) as usize) * rw + (ix0 - rx0) as usize;
                    let d0 = ((y - tile_y0) as usize) * LIGHTNESS_TILE + (ix0 - tile_x0) as usize;
                    buf[d0..d0 + len].copy_from_slice(&rect[s0..s0 + len]);
                }
            }
        }
    }

    fn get(&self, x: usize, y: usize) -> Rgba {
        let (tx, ty) = ((x / LIGHTNESS_TILE) as u32, (y / LIGHTNESS_TILE) as u32);
        let (lx, ly) = (x % LIGHTNESS_TILE, y % LIGHTNESS_TILE);
        self.tiles
            .get(&(tx, ty))
            .map_or(Rgba::TRANSPARENT, |b| b[ly * LIGHTNESS_TILE + lx])
    }

    fn set(&mut self, x: usize, y: usize, c: Rgba) {
        let (tx, ty) = ((x / LIGHTNESS_TILE) as u32, (y / LIGHTNESS_TILE) as u32);
        let (lx, ly) = (x % LIGHTNESS_TILE, y % LIGHTNESS_TILE);
        self.ensure_zero_tile(tx, ty)[ly * LIGHTNESS_TILE + lx] = c;
    }
}
impl Surface for SparseTileSurface {
    fn width(&self) -> usize {
        self.w
    }
    fn height(&self) -> usize {
        self.h
    }
    fn get(&self, x: usize, y: usize) -> Rgba {
        SparseTileSurface::get(self, x, y)
    }
    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        self.set(x, y, c);
    }
}
pub(crate) struct LightnessScratch<'a> {
    pub heightmap: &'a mut SparseTileSurface,
    pub color_only: &'a mut SparseTileSurface,
    pub last_pos: &'a mut Option<(f32, f32)>,
    pub color_rect: &'a mut Vec<Rgba>,
    pub height_rect: &'a mut Vec<Rgba>,
}

/// `KisPaintThicknessOption::apply` (`KisPaintThicknessOption.cpp:21-25`):
/// `if (!isChecked()) return 1.0; return computeSizeLikeValue(info);`.
/// Plus strategy thicknessMode selection in `KisColorSmudgeOp::paintAt`
/// (`kis_colorsmudgeop.cpp:80-85`): unchecked option passes `OVERWRITE` to the
/// strategy; checked passes `mode` (`RESERVED` already coerced to `Overlay`).
pub(crate) fn eval_paint_thickness(
    params: &ColorSmudgeParams,
    curves: Option<&ColorSmudgeCurves>,
    input: &SensorInput,
    metrics: &StrokeMetrics,
) -> (f32, PaintThicknessMode) {
    match curves {
        Some(c) => {
            let on = c.paint_thickness.is_checked;
            let v = if on {
                (params.paint_thickness
                    * c.paint_thickness.size_like_value(input, metrics, true) as f32)
                    .clamp(0.0, 1.0)
            } else {
                1.0
            };
            let mode = if on {
                params.paint_thickness_mode
            } else {
                PaintThicknessMode::Overwrite
            };
            (v, mode)
        }
        None => (
            params.paint_thickness.clamp(0.0, 1.0),
            params.paint_thickness_mode,
        ),
    }
}
/// `KisAlgebra2D::lerp(a, b, t)` + `overlayAdjustment` (`KisColorSmudgeStrategyLightness.cpp:165-169`):
/// `overlaySmearRate = smudgeRateValue - 0.01` (verbatim, unclamped here);
/// `OVERWRITE` -> `1.0`, `OVERLAY` -> `lerp(overlaySmearRate, 1.0, paintThickness)`;
/// `brushHeightmapOpacity = opacity * overlayAdjustment` (`setOpacityF` clamps 0..1).
pub(crate) fn overlay_heightmap_opacity(
    mode: PaintThicknessMode,
    smudge_rate_value: f32,
    paint_thickness: f32,
    opacity: f32,
) -> f32 {
    let overlay_smear_rate = f64::from(smudge_rate_value) - 0.01;
    let overlay_adj = if mode == PaintThicknessMode::Overwrite {
        1.0
    } else {
        overlay_smear_rate + (1.0 - overlay_smear_rate) * f64::from(paint_thickness)
    };
    (f64::from(opacity) * overlay_adj).clamp(0.0, 1.0) as f32
}
/// `modulateLightnessByGrayBrushRGB` (`KoColorSpacePreserveLightnessUtils.h:86-110`)
/// called with `strength = 1.0` from `KisColorSmudgeStrategyLightness.cpp:186-190`.
/// Unlike `color::apply_lightness_map`, this includes `qAlpha(brush)` in the
/// `brushMaskL` weight and does NOT clamp `brushMaskL` before the quadratic
/// (`qBound(0, ...)` applies only to `finalLightness`). Destination alpha is
/// preserved (Krita leaves alpha write commented out at lines 111-112 of header).
#[inline]
pub(crate) fn modulate_lightness_by_gray(
    dst: Rgba,
    brush_r: f32,
    brush_a: f32,
    strength: f32,
) -> Rgba {
    let src_l = crate::color::get_lightness_hsl([dst.r, dst.g, dst.b]);
    let brush_mask_l = (brush_r - 0.5) * strength * brush_a + 0.5;
    let b = 4.0 * src_l - 1.0;
    let a = 1.0 - b;
    let final_l = (a * brush_mask_l * brush_mask_l + b * brush_mask_l).clamp(0.0, 1.0);
    let rgb = crate::color::set_lightness_hsl([dst.r, dst.g, dst.b], final_l);
    Rgba {
        r: rgb[0],
        g: rgb[1],
        b: rgb[2],
        a: dst.a,
    }
}
#[inline]
pub(crate) fn q_gray(r: u32, g: u32, b: u32) -> i32 {
    // Qt `qGray(QRgb)` = `(11*r + 16*g + 5*b) / 32` integer.
    ((11 * r + 16 * g + 5 * b) / 32) as i32
}
#[inline]
pub(crate) fn qt_fuzzy_compare(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * a.abs().min(b.abs())
}
#[inline]
pub(crate) fn qt_fuzzy_is_null(v: f64) -> bool {
    v.abs() <= 1e-12
}
/// Precomputed piecewise-linear lightness curve from
/// `KisColorfulBrush::brushTipImage` (`KisColorfulBrush.cpp:80-113`).
pub(crate) struct TipLightnessCurve {
    active: bool,
    mid_x: f64,
    lo_a: f64,
    lo_b: f64,
    hi_a: f64,
    hi_b: f64,
}
impl TipLightnessCurve {
    pub(crate) fn new(mid_x: f64, brightness: f32, contrast: f32) -> Self {
        let b_adj = f64::from(brightness);
        let c_adj = f64::from(contrast);
        let half = 127.0f64;
        let unit = 255.0f64;
        let active =
            (mid_x - 127.0).abs() > 0.1 || !qt_fuzzy_is_null(b_adj) || !qt_fuzzy_is_null(c_adj);
        // KoColorSpaceMaths<float>::blend(a, b, alpha) = (a - b) * alpha + b.
        let mid_y = if b_adj > 0.0 {
            (unit - half) * b_adj + half
        } else {
            (0.0 - half) * (-b_adj) + half
        };
        let (mut lo_a, mut lo_b, mut hi_a, mut hi_b) = (0.0, 0.0, 0.0, unit);
        if !qt_fuzzy_compare(c_adj, 1.0) {
            let den_c = 1.0 - c_adj;
            if c_adj > 0.0 && mid_x.abs() > 1e-9 && den_c.abs() > 1e-9 {
                lo_a = mid_y / den_c / mid_x;
                hi_a = (unit - mid_y) / den_c / (unit - mid_x);
            } else if c_adj <= 0.0 && mid_x.abs() > 1e-9 {
                lo_a = mid_y * (1.0 + c_adj) / mid_x;
                hi_a = (unit - mid_y) * (1.0 + c_adj) / (unit - mid_x);
            }
            if (unit - mid_x).abs() < 1e-9 {
                hi_a = 0.0;
            }
            lo_b = mid_y - mid_x * lo_a;
            hi_b = mid_y - mid_x * hi_a;
        }
        Self {
            active,
            mid_x,
            lo_a,
            lo_b,
            hi_a,
            hi_b,
        }
    }

    fn apply(&self, v: i32) -> i32 {
        if !self.active {
            return v;
        }
        let vf = f64::from(v);
        if vf >= self.mid_x {
            (self.hi_a * vf + self.hi_b).round().clamp(0.0, 255.0) as i32
        } else {
            (self.lo_a * vf + self.lo_b).round().clamp(0.0, 255.0) as i32
        }
    }
}
/// `estimateImageAverage` (`KisColorfulBrush.cpp:22-44`): alpha-weighted mean
/// of `qRound(qGray * alpha / 255)` in 0..255 units, or manual `midpoint` (u8).
pub(crate) fn estimate_midpoint_u8(
    color: Option<&crate::tip::RgbaTile>,
    auto: bool,
    manual: u8,
) -> f64 {
    if !auto {
        return f64::from(manual);
    }
    let Some(t) = color else {
        return f64::from(manual);
    };
    let mut lsum = 0u64;
    let mut asum = 0u64;
    for px in t.data.as_chunks::<4>().0.iter() {
        let g = q_gray(u32::from(px[0]), u32::from(px[1]), u32::from(px[2])) as u64;
        let a = u64::from(px[3]);
        lsum += (g * a + 127) / 255;
        asum += a;
    }
    if asum == 0 {
        0.0
    } else {
        255.0 * (lsum as f64) / (asum as f64)
    }
}
/// Bilinear sample (UV convention matching `mask::bilinear`: `u*w - 0.5`) of
/// the ALREADY-curve-adjusted tip gray and tip alpha (`KisColorfulBrush` builds
/// pyramid from adjusted `brushTipImage()`, then `createImage` scales it).
pub(crate) fn sample_adjusted_tip_gray(
    color: Option<&crate::tip::RgbaTile>,
    u: f32,
    v: f32,
    curve: &TipLightnessCurve,
) -> Option<(f32, f32)> {
    let t = color?;
    let (w, h) = (t.width as usize, t.height as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let x = (u * w as f32 - 0.5).clamp(0.0, w as f32 - 1.0);
    let y = (v * h as f32 - 0.5).clamp(0.0, h as f32 - 1.0);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let tex = |tx: usize, ty: usize| -> (f32, f32) {
        let i = (ty * w + tx) * 4;
        let d = &t.data;
        let gr = q_gray(u32::from(d[i]), u32::from(d[i + 1]), u32::from(d[i + 2]));
        (curve.apply(gr) as f32 / 255.0, f32::from(d[i + 3]) / 255.0)
    };
    let (g00, a00) = tex(x0, y0);
    let (g10, a10) = tex(x1, y0);
    let (g01, a01) = tex(x0, y1);
    let (g11, a11) = tex(x1, y1);
    let top_g = g00 * (1.0 - fx) + g10 * fx;
    let bot_g = g01 * (1.0 - fx) + g11 * fx;
    let top_a = a00 * (1.0 - fx) + a10 * fx;
    let bot_a = a01 * (1.0 - fx) + a11 * fx;
    Some((
        top_g * (1.0 - fy) + bot_g * fy,
        top_a * (1.0 - fy) + bot_a * fy,
    ))
}
/// `updateMask` gray rescale when `paintThickness < 1.0`
/// (`KisColorSmudgeStrategyLightness.cpp:107-130`): u8 multiply around 127 via
/// `KoColorSpaceMaths<quint8>::multiply` (`UINT8_MULT`, `KoIntegerMaths.h:66`).
#[inline]
pub(crate) fn rescale_paint_thickness(v: i32, paint_thickness: f32) -> i32 {
    if paint_thickness >= 1.0 {
        return v.clamp(0, 255);
    }
    let den = ((paint_thickness as f64) * 255.0).round().clamp(0.0, 255.0) as u32;
    let delta = v - 127;
    let mag = delta.unsigned_abs().min(255);
    let c = mag * den + 0x80;
    let m = ((c >> 8) + c) >> 8;
    let signed = if delta >= 0 { m as i32 } else { -(m as i32) };
    (signed + 127).clamp(0, 255)
}
/// Krita `.gih` per-rank selection for StrategyLightness (`KisImageBrushesPipe`):
/// `selectPre` Angular adds `M_PI_2 + M_PI_4` and Pressure uses `p*(rank-1)+0.5`
/// (`libs/brush/kis_imagepipe_brush.cpp:41-55`), strides from `KisPipeBrushParasite`
/// (`libs/brush/kis_pipebrush_parasite.cpp:104-122`). Random/Incremental cells keep
/// the already-drawn values from `chosen` (zero extra RNG draws).
pub(crate) fn lightness_krita_gih_frame(
    sampled: &crate::tip::SampledTip,
    chosen: u32,
    input: &crate::sensors::SensorInput,
) -> u32 {
    let Some(hose) = sampled.hose.as_ref() else {
        return chosen;
    };
    if !sampled.has_multiple_frames() {
        return chosen;
    }
    let d = hose.dim.clamp(1, 3) as usize;
    let mut strides = [1u32; 3];
    let mut s = 1u32;
    for i in (0..d).rev() {
        strides[i] = s;
        s = s.saturating_mul(hose.ranks[i].max(1));
    }
    let mut flat = 0u32;
    for i in 0..d {
        let count = hose.ranks[i].max(1);
        let mut cell = (chosen / strides[i]) % count;
        cell = match hose.modes[i] {
            crate::tip::GihMode::Angular => {
                let a = (input.drawing_angle
                    + std::f64::consts::FRAC_PI_2
                    + std::f64::consts::FRAC_PI_4)
                    .rem_euclid(std::f64::consts::TAU);
                ((a / std::f64::consts::TAU * f64::from(count)) as u32).min(count - 1)
            }
            crate::tip::GihMode::Pressure => {
                let pr = f64::from(input.sample.pressure.clamp(0.0, 1.0));
                ((pr * f64::from(count - 1) + 0.5) as u32).min(count - 1)
            }
            _ => cell,
        };
        flat += cell * strides[i];
    }
    flat.min(s.saturating_sub(1))
}
/// LightnessMap strategy (`KisColorSmudgeStrategyLightness.cpp`) over lazy
/// `color_only` + `heightmap` stroke buffers.
/// - `blendBrush` part uses `DabColoringStrategyMask` (`KisColorSmudgeStrategyBase.cpp:19-64`)
///   with `m_finalPainter` `COMPOSITE_COPY` (`KisColorSmudgeStrategyLightness.cpp:75`)
///   and base/NewEngine rates (`KisColorSmudgeStrategyBase.cpp:146-180`).
/// - `m_heightmapDevice` accumulates `m_origDab` with `COMPOSITE_OVER` at
///   `brushHeightmapOpacity` (`KisColorSmudgeStrategyLightness.cpp:95,169-171`).
/// - Projection lightness modulated from unmodulated `color_only` by the
///   cumulative heightmap (`:175-196`); `color_only` itself is not modified.
pub(super) fn paint_lightness_dab<S: ?Sized + Surface>(
    params: &ColorSmudgeParams,
    surface: &mut S,
    x: f32,
    y: f32,
    pressure: f32,
    ctx: &mut KritaDabCtx<'_>,
    scratch: &mut LightnessScratch<'_>,
) {
    let last_pos = &mut *scratch.last_pos;
    let heightmap_buf = &mut *scratch.heightmap;
    let color_only_buf = &mut *scratch.color_only;
    let Some(b) = ctx.base else {
        paint_krita_dab(params, surface, last_pos, x, y, pressure, ctx);
        return;
    };
    let mut tex: Option<(&Texture, f32, (f32, f32))> = None;
    let (cx, cy, opacity, radius, geom, gih_frame, mask) = {
        let dyn_ = dynamics(b, &ctx.input, &mut *ctx.metrics);
        let gih_frame = lightness_krita_gih_frame(&b.sampled, dyn_.gih_frame, &ctx.input);
        let (cx, cy) = (x + dyn_.scatter.0, y + dyn_.scatter.1);
        if last_pos.is_none() {
            *last_pos = Some((cx, cy));
            return;
        }
        if b.texture.enabled && dyn_.texture_strength > 0.0 {
            let delta = *ctx
                .tex_offset
                .get_or_insert_with(|| stroke_texture_offset(&b.texture, 0));
            tex = Some((&b.texture, dyn_.texture_strength, delta));
        }
        let radius = (b.size * dyn_.size * 0.5).max(0.5);
        let mask = match b.brush_type {
            BrushType::Auto => AutoBrushMask::with_tip_into(
                &mut *ctx.mask_buf,
                radius,
                &dyn_.geometry,
                &b.tip,
                dyn_.tip_seed,
                [0.0, 0.0],
            ),
            BrushType::Predefined | BrushType::Text => {
                if b.sampled.has_multiple_frames() {
                    let frame = b.sampled.frame_at(gih_frame);
                    AutoBrushMask::from_sampled_tile_into(
                        &mut *ctx.mask_buf,
                        radius,
                        &dyn_.geometry,
                        &b.sampled,
                        frame,
                        [0.0, 0.0],
                    )
                } else {
                    AutoBrushMask::from_sampled_into(
                        &mut *ctx.mask_buf,
                        radius,
                        &dyn_.geometry,
                        &b.sampled,
                        [0.0, 0.0],
                    )
                }
            }
        };
        (
            cx,
            cy,
            params.opacity * dyn_.opacity,
            radius,
            dyn_.geometry,
            gih_frame,
            mask,
        )
    };

    let (lx, ly) = match *last_pos {
        Some(p) => p,
        None => return,
    };
    let mw = mask.width;
    let mh = mask.height;
    let dst_left = (cx - mask.extent_x).floor() as i32;
    let dst_top = (cy - mask.extent_y).floor() as i32;
    let off_x = (lx - cx).round() as i32;
    let off_y = (ly - cy).round() as i32;
    let src_left = dst_left + off_x;
    let src_top = dst_top + off_y;

    let sw = surface.width() as i32;
    let sh = surface.height() as i32;
    if sw <= 0 || sh <= 0 || mw == 0 || mh == 0 {
        *ctx.mask_buf = mask.into_data();
        return;
    }
    let sw_u = sw as usize;
    let sh_u = sh as usize;

    // Curve rates identical to paint_krita_dab's interpolation; rates themselves
    // are base/NewEngine (`KisColorSmudgeStrategyBase.cpp:146-180`).
    let (eff_smudge_rate, eff_color_rate, eff_smudge_radius) = match ctx.curves {
        Some(c) => {
            let sr = if c.smudge_rate.is_checked {
                (params.smudge_rate
                    * c.smudge_rate.size_like_value(&ctx.input, ctx.metrics, true) as f32)
                    .clamp(0.0, 1.0)
            } else {
                1.0
            };
            let cr = if c.color_rate.is_checked {
                (params.color_rate
                    * c.color_rate.size_like_value(&ctx.input, ctx.metrics, true) as f32)
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            let max_rad = if params.use_new_engine { 1.0 } else { 3.0 };
            let rad = if c.smudge_radius.is_checked {
                (params.smudge_radius
                    * c.smudge_radius
                        .size_like_value(&ctx.input, ctx.metrics, true)
                        as f32)
                    .clamp(0.0, max_rad)
            } else {
                0.0
            };
            (sr, cr, rad)
        }
        None => (params.smudge_rate, params.color_rate, params.smudge_radius),
    };
    let mut rate_params = *params;
    rate_params.use_new_engine = true;
    let rates = compute_rates(&rate_params, opacity, eff_smudge_rate, eff_color_rate);
    let cr_on = rates.color_rate_opacity > f32::EPSILON;
    let comp_op = ctx.base.map(|b| b.composite_op);
    let erasing = comp_op == Some(BrushCompositeOp::Erase);

    let (pt_val, thickness_mode) =
        eval_paint_thickness(params, ctx.curves, &ctx.input, ctx.metrics);
    let brush_heightmap_opacity =
        overlay_heightmap_opacity(thickness_mode, eff_smudge_rate, pt_val, opacity);

    if ctx.blend_buf.len() != mw * mh {
        ctx.blend_buf.resize(mw * mh, Rgba::TRANSPARENT);
    }
    if ctx.eff_buf.len() < mw * mh {
        ctx.eff_buf.resize(mw * mh, 0.0);
    }
    ctx.eff_buf[..mw * mh].fill(0.0);

    // Lazy sparse tile maps (empty `BTreeMap` allocates zero heap for AlphaMask).
    heightmap_buf.reset_dims_if_changed(sw_u, sh_u);
    color_only_buf.reset_dims_if_changed(sw_u, sh_u);
    let dst_x1 = dst_left + mw as i32;
    let dst_y1 = dst_top + mh as i32;
    color_only_buf.ensure_rect_from_surface(dst_left, dst_top, dst_x1, dst_y1, surface);
    if params.mode == SmudgeMode::Smearing {
        color_only_buf.ensure_rect_from_surface(
            src_left,
            src_top,
            src_left + mw as i32,
            src_top + mh as i32,
            surface,
        );
    }

    let dulling_avg = if params.mode == SmudgeMode::Dulling {
        Some(if rates.dulling_rate_opacity == 0.0 {
            Rgba::TRANSPARENT
        } else {
            // Exact upper bound on `sample_dulling_color` blow-rect expansion
            // (restart only grows `rad` by +0.05 up to `max_rad`, never past it).
            let max_rad = if rate_params.use_new_engine {
                1.0f32
            } else {
                3.0f32
            };
            let max_dx = (0.5 * (max_rad - 1.0).max(0.0) * mw as f32).round() as i32;
            let max_dy = (0.5 * (max_rad - 1.0).max(0.0) * mh as f32).round() as i32;
            color_only_buf.ensure_rect_from_surface(
                src_left - max_dx,
                src_top - max_dy,
                src_left + mw as i32 + max_dx,
                src_top + mh as i32 + max_dy,
                surface,
            );
            // Fix 2A: Lightness base rates are NewEngine (`rate_params.use_new_engine`).
            sample_dulling_color(
                color_only_buf,
                src_left,
                src_top,
                &mask,
                eff_smudge_radius,
                rate_params.use_new_engine,
            )
        })
    } else {
        None
    };

    let color_spec = if cr_on && params.color_mix_mode == ColorMixMode::Spectral {
        Some(SpectralColor::from_srgb([
            params.color.r,
            params.color.g,
            params.color.b,
        ]))
    } else {
        None
    };
    let dull_spec = if params.mode == SmudgeMode::Dulling
        && params.color_mix_mode == ColorMixMode::Spectral
        && rates.dulling_rate_opacity > 0.0
    {
        dulling_avg.map(|c| SpectralColor::from_srgb([c.r, c.g, c.b]))
    } else {
        None
    };
    let row_params = DabRowParams {
        mw,
        sw,
        sh,
        dst_left,
        dst_top,
        src_left,
        src_top,
        erasing,
        cr_on,
        mode: params.mode,
        mix_mode: params.color_mix_mode,
        color: params.color,
        dulling_avg,
        rates,
        color_spec,
        dull_spec,
    };

    #[cfg(feature = "parallel")]
    let use_par = mw.saturating_mul(mh) >= PARALLEL_PIXEL_THRESHOLD;

    // Stage the union of dst/src rects from sparse tiles into one contiguous
    // buffer (origin `(rx0, ry0)`, stride `rw`) so Step 1/2/3 and the heightmap
    // loop do zero per-pixel `BTreeMap` lookups. Sparse tile allocation rules
    // are preserved on write-back below.
    let smearing_mode = params.mode == SmudgeMode::Smearing;
    let rx0 = if smearing_mode {
        dst_left.min(src_left)
    } else {
        dst_left
    };
    let ry0 = if smearing_mode {
        dst_top.min(src_top)
    } else {
        dst_top
    };
    let rx1 = if smearing_mode {
        (dst_left + mw as i32).max(src_left + mw as i32)
    } else {
        dst_left + mw as i32
    };
    let ry1 = if smearing_mode {
        (dst_top + mh as i32).max(src_top + mh as i32)
    } else {
        dst_top + mh as i32
    };
    let rw = (rx1 - rx0) as usize;
    let color_rect = &mut *scratch.color_rect;
    color_only_buf.stage_rect(rx0, ry0, rx1, ry1, color_rect);

    // Step 1 + Step 2 into `blend_buf` reading staged unmodulated `color_only`.
    {
        let color_src: &[Rgba] = color_rect.as_slice();
        #[cfg(feature = "parallel")]
        let mut ran_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            ctx.blend_buf[..mw * mh]
                .par_chunks_mut(mw)
                .zip(ctx.eff_buf[..mw * mh].par_chunks_mut(mw))
                .enumerate()
                .for_each(|(my, (blend_row, eff_row))| {
                    fill_active_row(
                        my,
                        &mask,
                        tex.as_ref(),
                        &row_params,
                        blend_row,
                        eff_row,
                        |px, py| {
                            debug_assert!(px >= 0 && px < sw && py >= 0 && py < sh);
                            debug_assert!(px >= rx0 && px < rx1 && py >= ry0 && py < ry1);
                            color_src[((py - ry0) as usize) * rw + (px - rx0) as usize]
                        },
                    );
                });
            ran_par = true;
        }
        #[cfg(feature = "parallel")]
        let do_serial = !ran_par;
        #[cfg(not(feature = "parallel"))]
        let do_serial = true;
        if do_serial {
            for my in 0..mh {
                let blend_row = &mut ctx.blend_buf[my * mw..(my + 1) * mw];
                let eff_row = &mut ctx.eff_buf[my * mw..(my + 1) * mw];
                fill_active_row(
                    my,
                    &mask,
                    tex.as_ref(),
                    &row_params,
                    blend_row,
                    eff_row,
                    |px, py| color_src[((py - ry0) as usize) * rw + (px - rx0) as usize],
                );
            }
        }
    }

    // Step 3 blits onto staged `color_only` (`COMPOSITE_COPY`, opacity 1.0).
    {
        let c_off = (dst_left - rx0) as usize;
        let cy_start = (dst_top - ry0) as usize;
        let color_dst_view = &mut color_rect[cy_start * rw..(cy_start + mh) * rw];
        let s3_row = |my: usize, color_sub: &mut [Rgba], blend_row: &[Rgba], eff_row: &[f32]| {
            let dpy = dst_top + my as i32;
            if dpy < 0 || dpy >= sh {
                return;
            }
            let mut step3_cache = MixCache::default();
            for (mx, c_dst) in color_sub.iter_mut().enumerate() {
                let eff = eff_row[mx];
                if eff <= f32::EPSILON {
                    continue;
                }
                let dpx = dst_left + mx as i32;
                if dpx < 0 || dpx >= sw {
                    continue;
                }
                let cur = *c_dst;
                let blend = blend_row[mx];
                *c_dst = step3_pixel(cur, blend, eff, comp_op, &row_params, &mut step3_cache);
            }
        };

        #[cfg(feature = "parallel")]
        let mut ran_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            color_dst_view
                .par_chunks_mut(rw)
                .zip(ctx.blend_buf[..mw * mh].par_chunks(mw))
                .zip(ctx.eff_buf[..mw * mh].par_chunks(mw))
                .enumerate()
                .for_each(|(my, ((crow, brow), erow))| {
                    s3_row(my, &mut crow[c_off..c_off + mw], brow, erow);
                });
            ran_par = true;
        }
        #[cfg(feature = "parallel")]
        let do_serial = !ran_par;
        #[cfg(not(feature = "parallel"))]
        let do_serial = true;
        if do_serial {
            for (my, crow) in color_dst_view.chunks_mut(rw).enumerate() {
                s3_row(
                    my,
                    &mut crow[c_off..c_off + mw],
                    &ctx.blend_buf[my * mw..(my + 1) * mw],
                    &ctx.eff_buf[my * mw..(my + 1) * mw],
                );
            }
        }
    }
    color_only_buf.writeback_existing(rx0, ry0, rw, color_rect, dst_left, dst_top, dst_x1, dst_y1);

    // Heightmap OVER update + projection lightness modulation over dstRect.
    let tip_color = b.sampled.color_frame_at(gih_frame);
    let mid_x = estimate_midpoint_u8(tip_color, b.sampled.auto_midpoint, b.sampled.midpoint);
    let curve = TipLightnessCurve::new(mid_x, b.sampled.brightness, b.sampled.contrast);
    let bmp_w = tip_color.map(|t| t.width).unwrap_or(0);
    let bmp_h = tip_color.map(|t| t.height).unwrap_or(0);

    let height_rect = &mut *scratch.height_rect;
    height_rect.resize(mw * mh, Rgba::TRANSPARENT);
    height_rect.fill(Rgba::TRANSPARENT);
    // Stage heightmap dstRect into `height_rect` (origin `(dst_left, dst_top)`, stride `mw`).
    heightmap_buf.stage_rect(dst_left, dst_top, dst_x1, dst_y1, height_rect);

    // Pure per-pixel evaluation: given current heightmap pixel `hp0`, coverage
    // `eff` and post-Step-3 `color_only` `co`, returns `(new_heightmap_if_written,
    // projection_color_if_written)`. Shared by serial and parallel drivers so
    // both produce bit-identical results.
    let hm_eval = |my: usize,
                   mx: usize,
                   hp0: Rgba,
                   eff: f32,
                   co: Rgba|
     -> (Option<Rgba>, Option<Rgba>) {
        let mut hp = hp0;
        let mut new_h = None;
        let sample_opt =
            crate::mask::sampled_tip_uv(bmp_w, bmp_h, radius, &geom, mw, mh, [0.0, 0.0], mx, my)
                .and_then(|(u, v)| sample_adjusted_tip_gray(tip_color, u, v, &curve));
        if let Some((g_lin, a_lin)) = sample_opt {
            if g_lin.is_finite() && a_lin.is_finite() {
                let v_i = (g_lin * 255.0).round() as i32;
                let h_l = rescale_paint_thickness(v_i, pt_val) as f32 / 255.0;
                let src_a = if tex.is_some() { eff } else { a_lin };
                let ea = (src_a * brush_heightmap_opacity).clamp(0.0, 1.0);
                if ea > 0.0 {
                    let da = hp.a.clamp(0.0, 1.0);
                    let out_a = (ea + da * (1.0 - ea)).clamp(0.0, 1.0);
                    let out_r = if out_a > f32::EPSILON {
                        ((h_l * ea + hp.r * da * (1.0 - ea)) / out_a).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    hp = Rgba {
                        r: out_r,
                        g: out_r,
                        b: out_r,
                        a: out_a,
                    };
                    new_h = Some(hp);
                }
            }
        }
        let proj = if hp.a <= f32::EPSILON && eff <= f32::EPSILON {
            None
        } else {
            Some(modulate_lightness_by_gray(co, hp.r, hp.a, 1.0))
        };
        (new_h, proj)
    };

    let dst_y0 = dst_top.max(0) as usize;
    let dst_y1_c = (dst_top + mh as i32).min(sh) as usize;
    if dst_y0 < dst_y1_c {
        let my_start = (dst_y0 as i32 - dst_top) as usize;
        let row_count = dst_y1_c - dst_y0;

        let color_src: &[Rgba] = color_rect.as_slice();

        #[cfg(feature = "parallel")]
        let mut ran_hm_par = false;
        #[cfg(feature = "parallel")]
        if use_par {
            if let Some((dst_rows, stride)) = surface.rows_mut(dst_y0, dst_y1_c) {
                let h_start = my_start * mw;
                let h_end = (my_start + row_count) * mw;
                dst_rows
                    .par_chunks_mut(stride)
                    .zip(height_rect[h_start..h_end].par_chunks_mut(mw))
                    .zip(ctx.eff_buf[h_start..h_end].par_chunks(mw))
                    .enumerate()
                    .for_each(|(r, ((drow, hrow), erow))| {
                        let my = my_start + r;
                        let dpy = dst_top + my as i32;
                        let color_row_base =
                            ((dpy - ry0) as usize) * rw + (dst_left - rx0) as usize;
                        for (mx, h_cell) in hrow.iter_mut().enumerate() {
                            let dpx = dst_left + mx as i32;
                            if dpx < 0 || dpx >= sw {
                                continue;
                            }
                            let eff = erow[mx];
                            let co = color_src[color_row_base + mx];
                            let (nh, proj) = hm_eval(my, mx, *h_cell, eff, co);
                            if let Some(nh_v) = nh {
                                *h_cell = nh_v;
                            }
                            if let Some(out) = proj {
                                drow[dpx as usize] = out;
                            }
                        }
                    });
                ran_hm_par = true;
            }
        }

        #[cfg(feature = "parallel")]
        let do_hm_serial = !ran_hm_par;
        #[cfg(not(feature = "parallel"))]
        let do_hm_serial = true;
        if do_hm_serial {
            for my in my_start..(my_start + row_count) {
                let dpy = dst_top + my as i32;
                let color_row_base = ((dpy - ry0) as usize) * rw + (dst_left - rx0) as usize;
                for mx in 0..mw {
                    let dpx = dst_left + mx as i32;
                    if dpx < 0 || dpx >= sw {
                        continue;
                    }
                    let idx = my * mw + mx;
                    let eff = ctx.eff_buf[idx];
                    let co = color_src[color_row_base + mx];
                    let hp0 = height_rect[idx];
                    let (nh, proj) = hm_eval(my, mx, hp0, eff, co);
                    if let Some(nh_v) = nh {
                        height_rect[idx] = nh_v;
                    }
                    if let Some(out) = proj {
                        surface.set_pixel(dpx as usize, dpy as usize, out);
                    }
                }
            }
        }
    }
    heightmap_buf.writeback_heightmap(
        dst_left,
        dst_top,
        mw,
        height_rect,
        dst_left,
        dst_top,
        dst_x1,
        dst_y1,
    );

    *ctx.mask_buf = mask.into_data();
    *last_pos = Some((cx, cy));
    *ctx.dab_index = ctx.dab_index.wrapping_add(1);
}

// ---------------------------------------------------------------------------
// StrategyStamp (`KisColorSmudgeStrategyStamp` + `WithOverlay` + `StrategyBase`)
// ---------------------------------------------------------------------------
