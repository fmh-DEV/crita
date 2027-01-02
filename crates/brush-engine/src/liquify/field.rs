//! Sparse inverse displacement field and dab accumulation (ADR-0030).
//!
//! Sign convention: `field.sample(x, y) = (dx, dy)` means an output pixel at
//! `(x, y)` reads the intact source image at `(x - dx, y - dy)`. Thus `dx > 0`
//! moves content toward `+X`.

use std::collections::{BTreeSet, HashMap};

use crate::sparse::SPARSE_TILE_SIZE;

use super::params::{LiquifyMode, LiquifyParams};

/// Spacing between adjacent field lattice nodes, in document pixels.
pub const FIELD_CELL_SIZE: usize = 4;
/// Number of lattice nodes per axis inside one field tile (`32`).
pub const FIELD_TILE_NODES: usize = SPARSE_TILE_SIZE / FIELD_CELL_SIZE;

const _: () = assert!(SPARSE_TILE_SIZE.is_multiple_of(FIELD_CELL_SIZE));

const FIELD_TILE_LEN: usize = FIELD_TILE_NODES * FIELD_TILE_NODES;
/// Snap-to-zero squared-length threshold (`< 0.001 px` snaps to exact zero).
const ZERO_EPS_SQ: f32 = 1e-6;
/// Jacobi ping-pong passes of the Smooth mode and per-pass kernel reach in cells.
const SMOOTH_JACOBI_ITERS: usize = 8;
const SMOOTH_KERNEL_REACH: i32 = 2;

/// Sparse displacement field over a `width × height` document area.
#[derive(Clone, Debug)]
pub struct DisplacementField {
    width: usize,
    height: usize,
    grid_w: usize,
    grid_h: usize,
    tiles: HashMap<(u32, u32), Vec<[f32; 2]>>,
}

impl DisplacementField {
    /// An identity field: allocates zero node tiles.
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            grid_w: width.div_ceil(FIELD_CELL_SIZE) + 1,
            grid_h: height.div_ceil(FIELD_CELL_SIZE) + 1,
            tiles: HashMap::new(),
        }
    }

    /// Document width in pixels covered by this field.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Document height in pixels covered by this field.
    pub fn height(&self) -> usize {
        self.height
    }

    /// Number of allocated lattice tiles (`0` when identity).
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Bytes occupied by node arrays of allocated tiles (`8192` bytes each).
    pub fn allocated_bytes(&self) -> usize {
        self.tiles.len() * FIELD_TILE_LEN * std::mem::size_of::<[f32; 2]>()
    }

    /// Whether the field is exact identity everywhere.
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Drops all allocated tiles back to exact identity.
    pub fn clear(&mut self) {
        self.tiles.clear();
    }

    /// Lattice node `(gx, gy)`; out-of-bounds nodes or absent tiles read as `[0.0, 0.0]`.
    pub fn node(&self, gx: usize, gy: usize) -> [f32; 2] {
        if gx >= self.grid_w || gy >= self.grid_h {
            return [0.0, 0.0];
        }
        let key = (
            (gx / FIELD_TILE_NODES) as u32,
            (gy / FIELD_TILE_NODES) as u32,
        );
        match self.tiles.get(&key) {
            Some(tile) => {
                tile[(gy % FIELD_TILE_NODES) * FIELD_TILE_NODES + (gx % FIELD_TILE_NODES)]
            }
            None => [0.0, 0.0],
        }
    }

    pub(crate) fn grid_dims(&self) -> (usize, usize) {
        (self.grid_w, self.grid_h)
    }

    /// Copies the lattice window `[gx0, gx0 + w) × [gy0, gy0 + h)` into `out`
    /// (row-major, `w` stride), zeroing nodes outside `grid_w`/`grid_h`.
    /// Does one `HashMap::get` per overlapping field tile, never per node.
    pub(crate) fn fill_node_window(
        &self,
        gx0: i32,
        gy0: i32,
        w: usize,
        h: usize,
        out: &mut [[f32; 2]],
    ) {
        if out.len() < w * h {
            return;
        }
        out[..w * h].fill([0.0, 0.0]);
        let x_lo = i64::from(gx0).max(0);
        let y_lo = i64::from(gy0).max(0);
        let x_hi = (i64::from(gx0) + w as i64).min(self.grid_w as i64);
        let y_hi = (i64::from(gy0) + h as i64).min(self.grid_h as i64);
        if x_lo >= x_hi || y_lo >= y_hi || w == 0 {
            return;
        }
        let mut fty = (y_lo as usize) / FIELD_TILE_NODES;
        while fty * FIELD_TILE_NODES < y_hi as usize {
            let ty_node0 = fty * FIELD_TILE_NODES;
            let ly0 = (y_lo as usize).max(ty_node0);
            let ly1 = (y_hi as usize).min(ty_node0 + FIELD_TILE_NODES);
            let mut ftx = (x_lo as usize) / FIELD_TILE_NODES;
            while ftx * FIELD_TILE_NODES < x_hi as usize {
                let tx_node0 = ftx * FIELD_TILE_NODES;
                let lx0 = (x_lo as usize).max(tx_node0);
                let lx1 = (x_hi as usize).min(tx_node0 + FIELD_TILE_NODES);
                if lx0 < lx1 && ly0 < ly1 {
                    if let Some(tile) = self.tiles.get(&(ftx as u32, fty as u32)) {
                        let cols = lx1 - lx0;
                        for gy in ly0..ly1 {
                            let out_row = (gy as i64 - i64::from(gy0)) as usize * w;
                            let out_col = (lx0 as i64 - i64::from(gx0)) as usize;
                            let src_row = (gy - ty_node0) * FIELD_TILE_NODES;
                            let src_col = lx0 - tx_node0;
                            let s = out_row + out_col;
                            let t = src_row + src_col;
                            out[s..s + cols].copy_from_slice(&tile[t..t + cols]);
                        }
                    }
                }
                ftx += 1;
            }
            fty += 1;
        }
    }

    /// Bilinearly interpolated displacement at pixel position `(x, y)`.
    ///
    /// Lattice node `(gx, gy)` sits at `(gx * FIELD_CELL_SIZE, gy * FIELD_CELL_SIZE)`;
    /// reading neighbours through `node` crosses tile edges (`lx == 31` → `lx == 0` of
    /// the next tile) with no seam.
    pub fn sample(&self, x: f32, y: f32) -> [f32; 2] {
        if !x.is_finite() || !y.is_finite() || self.width == 0 || self.height == 0 {
            return [0.0, 0.0];
        }
        let fx = (x / FIELD_CELL_SIZE as f32).clamp(0.0, (self.grid_w - 1) as f32);
        let fy = (y / FIELD_CELL_SIZE as f32).clamp(0.0, (self.grid_h - 1) as f32);
        let gx0 = fx.floor() as usize;
        let gy0 = fy.floor() as usize;
        let gx1 = (gx0 + 1).min(self.grid_w - 1);
        let gy1 = (gy0 + 1).min(self.grid_h - 1);
        let tx = fx - gx0 as f32;
        let ty = fy - gy0 as f32;
        let n00 = self.node(gx0, gy0);
        let n10 = self.node(gx1, gy0);
        let n01 = self.node(gx0, gy1);
        let n11 = self.node(gx1, gy1);
        let out: [f32; 2] = std::array::from_fn(|i| {
            let top = n00[i] + (n10[i] - n00[i]) * tx;
            let bot = n01[i] + (n11[i] - n01[i]) * tx;
            top + (bot - top) * ty
        });
        out
    }

    /// Removes tile `(tx, ty)` if every stored node is exact `[0.0, 0.0]`.
    /// Returns whether a tile was removed.
    pub fn prune_tile(&mut self, tx: u32, ty: u32) -> bool {
        let all_zero = self
            .tiles
            .get(&(tx, ty))
            .is_some_and(|tile| tile.iter().all(|n| n[0] == 0.0 && n[1] == 0.0));
        if all_zero {
            self.tiles.remove(&(tx, ty));
        }
        all_zero
    }

    /// Resets lattice nodes intersecting the pixel rectangle `[x0, x1) × [y0, y1)` to
    /// zero and prunes any tiles that became fully zero.
    pub fn reset_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let gx0 = (x0.max(0) as usize) / FIELD_CELL_SIZE;
        let gy0 = (y0.max(0) as usize) / FIELD_CELL_SIZE;
        let gx1 = ((x1.max(0) as usize).div_ceil(FIELD_CELL_SIZE)).min(self.grid_w);
        let gy1 = ((y1.max(0) as usize).div_ceil(FIELD_CELL_SIZE)).min(self.grid_h);
        if gx0 >= gx1 || gy0 >= gy1 {
            return;
        }
        let mut touched = BTreeSet::new();
        for gy in gy0..gy1 {
            for gx in gx0..gx1 {
                if self.node(gx, gy) == [0.0, 0.0] {
                    continue;
                }
                let key = (
                    (gx / FIELD_TILE_NODES) as u32,
                    (gy / FIELD_TILE_NODES) as u32,
                );
                if let Some(tile) = self.tiles.get_mut(&key) {
                    tile[(gy % FIELD_TILE_NODES) * FIELD_TILE_NODES + (gx % FIELD_TILE_NODES)] =
                        [0.0, 0.0];
                    touched.insert(key);
                }
            }
        }
        for (tx, ty) in touched {
            self.prune_tile(tx, ty);
        }
    }

    /// Whether any allocated node tile could affect `field.sample` inside the
    /// pixel tile `(tx, ty)`. Allocated tiles are kept pruned of all-zero nodes.
    pub(crate) fn affects_pixel_tile(&self, tx: u32, ty: u32) -> bool {
        let fx = tx as usize;
        let fy = ty as usize;
        for nty in [fy, fy + 1] {
            for ntx in [fx, fx + 1] {
                if self.tiles.contains_key(&(ntx as u32, nty as u32)) {
                    return true;
                }
            }
        }
        false
    }
}

/// Radial falloff weight in `0..=1` from normalized radius `dist_norm` and `hardness` (0..100).
///
/// Plateau of `1.0` on `[0, h]` and a smoothstep transition on `[h, 1]`; `h` is
/// capped at `0.999` so `hardness = 100` never divides by zero and still has a
/// small anti-aliased rim.
pub fn radial_falloff(dist_norm: f32, hardness: f32) -> f32 {
    if dist_norm >= 1.0 {
        return 0.0;
    }
    if dist_norm <= 0.0 {
        return 1.0;
    }
    let h = (hardness / 100.0).clamp(0.0, 0.999);
    if dist_norm <= h {
        1.0
    } else {
        let t = (dist_norm - h) / (1.0 - h);
        1.0 - t * t * (3.0 - 2.0 * t)
    }
}

struct Snapshot {
    gx0: i32,
    gy0: i32,
    w: usize,
    h: usize,
    nodes: Vec<[f32; 2]>,
}

impl Snapshot {
    fn node_at(&self, gx: i32, gy: i32) -> [f32; 2] {
        let lx = (gx - self.gx0).clamp(0, self.w as i32 - 1) as usize;
        let ly = (gy - self.gy0).clamp(0, self.h as i32 - 1) as usize;
        self.nodes[ly * self.w + lx]
    }

    fn sample(&self, x: f32, y: f32) -> [f32; 2] {
        let fx = (x / FIELD_CELL_SIZE as f32 - self.gx0 as f32).clamp(0.0, self.w as f32 - 1.0);
        let fy = (y / FIELD_CELL_SIZE as f32 - self.gy0 as f32).clamp(0.0, self.h as f32 - 1.0);
        let lx0 = (fx.floor() as usize).min(self.w - 1);
        let ly0 = (fy.floor() as usize).min(self.h - 1);
        let lx1 = (lx0 + 1).min(self.w - 1);
        let ly1 = (ly0 + 1).min(self.h - 1);
        let tx = fx - lx0 as f32;
        let ty = fy - ly0 as f32;
        let n00 = self.nodes[ly0 * self.w + lx0];
        let n10 = self.nodes[ly0 * self.w + lx1];
        let n01 = self.nodes[ly1 * self.w + lx0];
        let n11 = self.nodes[ly1 * self.w + lx1];
        let out: [f32; 2] = std::array::from_fn(|i| {
            let top = n00[i] + (n10[i] - n00[i]) * tx;
            let bot = n01[i] + (n11[i] - n01[i]) * tx;
            top + (bot - top) * ty
        });
        out
    }
}

/// Incremental per-node displacement `v` of a dab (before advection).
fn dab_step(
    params: &LiquifyParams,
    p: [f32; 2],
    center: [f32; 2],
    delta: [f32; 2],
    s: f32,
    w: f32,
    radius: f32,
) -> [f32; 2] {
    let mode = params.mode;
    if w <= 0.0 {
        return [0.0, 0.0];
    }
    let dx = p[0] - center[0];
    let dy = p[1] - center[1];
    let dist = (dx * dx + dy * dy).sqrt();
    let sw = s * w;
    match mode {
        LiquifyMode::Push => [delta[0] * sw, delta[1] * sw],
        LiquifyMode::PushLeft | LiquifyMode::PushRight => {
            let len = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
            if len < 1e-6 {
                return [0.0, 0.0];
            }
            let (tx, ty) = (delta[0] / len, delta[1] / len);
            // Screen coordinates (Y down): left of +X travel is -Y.
            let (nx, ny) = if mode == LiquifyMode::PushLeft {
                (ty, -tx)
            } else {
                (-ty, tx)
            };
            [nx * len * sw, ny * len * sw]
        }
        LiquifyMode::Expand | LiquifyMode::Pinch => {
            if dist < 1e-6 {
                return [0.0, 0.0];
            }
            let step = (0.25 * radius).min(0.5 * radius);
            let sign = if mode == LiquifyMode::Expand {
                1.0
            } else {
                -1.0
            };
            [
                sign * (dx / dist) * step * sw,
                sign * (dy / dist) * step * sw,
            ]
        }
        LiquifyMode::TwirlCw | LiquifyMode::TwirlCcw => {
            let step_angle = 0.25 * sw;
            let (rx, ry) = if mode == LiquifyMode::TwirlCw {
                (-dy, dx)
            } else {
                (dy, -dx)
            };
            [
                (rx * step_angle).clamp(-0.5 * radius, 0.5 * radius),
                (ry * step_angle).clamp(-0.5 * radius, 0.5 * radius),
            ]
        }
        LiquifyMode::Reconstruct | LiquifyMode::Smooth => [0.0, 0.0],
    }
}

fn snap_zero(v: [f32; 2]) -> [f32; 2] {
    if v[0] * v[0] + v[1] * v[1] < ZERO_EPS_SQ {
        [0.0, 0.0]
    } else {
        v
    }
}

/// Applies one liquify dab to `field`, returning the pixel rectangle `[x0, y0, x1, y1)`
/// that `resample_rect` should refresh (or `None` for no-op dabs without allocating).
pub fn apply_liquify_dab(
    field: &mut DisplacementField,
    params: &LiquifyParams,
    center: [f32; 2],
    delta: [f32; 2],
    pressure: f32,
) -> Option<[i32; 4]> {
    let s = params.effective_strength(pressure);
    if s <= 0.0 || !s.is_finite() || !center[0].is_finite() || !center[1].is_finite() {
        return None;
    }
    let mode = params.mode;
    if matches!(
        mode,
        LiquifyMode::Push | LiquifyMode::PushLeft | LiquifyMode::PushRight
    ) && delta[0] * delta[0] + delta[1] * delta[1] < 1e-12
    {
        return None;
    }
    if matches!(mode, LiquifyMode::Smooth | LiquifyMode::Reconstruct) && field.is_empty() {
        return None;
    }

    let radius = (params.effective_size(pressure) * 0.5).max(0.5);
    let cell = FIELD_CELL_SIZE as f32;
    let gw = field.grid_w as i32;
    let gh = field.grid_h as i32;
    let gx_a = ((center[0] - radius) / cell).floor() as i32 - 1;
    let gx_b = ((center[0] + radius) / cell).ceil() as i32 + 2;
    let gy_a = ((center[1] - radius) / cell).floor() as i32 - 1;
    let gy_b = ((center[1] + radius) / cell).ceil() as i32 + 2;
    let gx_a = gx_a.clamp(0, gw);
    let gx_b = gx_b.clamp(0, gw);
    let gy_a = gy_a.clamp(0, gh);
    let gy_b = gy_b.clamp(0, gh);
    if gx_a >= gx_b || gy_a >= gy_b {
        return None;
    }

    let bw = (gx_b - gx_a) as usize;
    let bh = (gy_b - gy_a) as usize;
    let mut steps = vec![[0.0f32; 2]; bw * bh];
    let mut weights = vec![0.0f32; bw * bh];
    let mut max_step = 0.0f32;
    for ly in 0..bh {
        for lx in 0..bw {
            let gx = gx_a as usize + lx;
            let gy = gy_a as usize + ly;
            let px = (gx * FIELD_CELL_SIZE) as f32;
            let py = (gy * FIELD_CELL_SIZE) as f32;
            let dx = px - center[0];
            let dy = py - center[1];
            let dist_norm = (dx * dx + dy * dy).sqrt() / radius;
            let w = radial_falloff(dist_norm, params.hardness);
            let v = dab_step(params, [px, py], center, delta, s, w, radius);
            weights[ly * bw + lx] = w;
            max_step = max_step.max((v[0] * v[0] + v[1] * v[1]).sqrt());
            steps[ly * bw + lx] = v;
        }
    }

    // Local snapshot margin covers every `p - v` lookup and Smooth's wide kernel,
    // so the pass never reads `field` after mutating it and never clones the whole field.
    let base_margin = (max_step / cell).ceil() as i32 + 2;
    let margin = if mode == LiquifyMode::Smooth {
        base_margin.max((SMOOTH_JACOBI_ITERS as i32) * SMOOTH_KERNEL_REACH + 2)
    } else {
        base_margin
    };
    let sgx0 = gx_a - margin;
    let sgy0 = gy_a - margin;
    let sgx1 = gx_b + margin;
    let sgy1 = gy_b + margin;
    let sw = (sgx1 - sgx0) as usize;
    let sh = (sgy1 - sgy0) as usize;
    let mut nodes = vec![[0.0f32; 2]; sw * sh];
    field.fill_node_window(sgx0, sgy0, sw, sh, &mut nodes);
    let snap = Snapshot {
        gx0: sgx0,
        gy0: sgy0,
        w: sw,
        h: sh,
        nodes,
    };

    let smoothed_snap = if mode == LiquifyMode::Smooth {
        // SMOOTH_JACOBI_ITERS Jacobi ping-pong passes of the separable binomial
        // [1,4,6,4,1]/16 kernel (reach SMOOTH_KERNEL_REACH cells per pass).
        // Snapshot halo >= SMOOTH_JACOBI_ITERS * SMOOTH_KERNEL_REACH + 2 cells
        // (= 18 cells with 8 passes and reach 2) keeps every read inside computed
        // interiors and away from clamped buffer borders. Two scratch buffers and
        // zero full-buffer copies: each pass writes only the window still feeding
        // the caller's [margin, sw - margin) x [margin, sh - margin) read region.
        let mut cur = snap.nodes.clone();
        let mut tmp = vec![[0.0f32; 2]; sw * sh];
        let r = SMOOTH_KERNEL_REACH;
        let sw_i = sw as i32;
        let sh_i = sh as i32;
        for k in 0..SMOOTH_JACOBI_ITERS {
            let rem = ((SMOOTH_JACOBI_ITERS - 1 - k) as i32) * r;
            let (vx0, vx1) = ((margin - rem) as usize, (sw_i - margin + rem) as usize);
            let (vy0, vy1) = ((margin - rem) as usize, (sh_i - margin + rem) as usize);
            // Horizontal window: columns read by the vertical pass below, rows
            // expanded by `r` so vertical `y +- r` taps stay in written cells.
            let hy0 = (margin - rem - r) as usize;
            let hy1 = (sh_i - margin + rem + r) as usize;

            let n = vx1 - vx0;
            for y in hy0..hy1 {
                let x0 = y * sw + vx0;
                let (k0, out) = (&cur[x0 - 2..x0 - 2 + n], &mut tmp[x0..x0 + n]);
                let (k1, k2) = (&cur[x0 - 1..x0 - 1 + n], &cur[x0..x0 + n]);
                let (k3, k4) = (&cur[x0 + 1..x0 + 1 + n], &cur[x0 + 2..x0 + 2 + n]);
                for i in 0..n {
                    out[i] = [
                        (k0[i][0] + 4.0 * k1[i][0] + 6.0 * k2[i][0] + 4.0 * k3[i][0] + k4[i][0])
                            * 0.0625,
                        (k0[i][1] + 4.0 * k1[i][1] + 6.0 * k2[i][1] + 4.0 * k3[i][1] + k4[i][1])
                            * 0.0625,
                    ];
                }
            }
            for y in vy0..vy1 {
                let x0 = y * sw + vx0;
                let out = &mut cur[x0..x0 + n];
                let k0 = &tmp[x0 - 2 * sw..x0 - 2 * sw + n];
                let k1 = &tmp[x0 - sw..x0 - sw + n];
                let k2 = &tmp[x0..x0 + n];
                let k3 = &tmp[x0 + sw..x0 + sw + n];
                let k4 = &tmp[x0 + 2 * sw..x0 + 2 * sw + n];
                for i in 0..n {
                    out[i] = [
                        (k0[i][0] + 4.0 * k1[i][0] + 6.0 * k2[i][0] + 4.0 * k3[i][0] + k4[i][0])
                            * 0.0625,
                        (k0[i][1] + 4.0 * k1[i][1] + 6.0 * k2[i][1] + 4.0 * k3[i][1] + k4[i][1])
                            * 0.0625,
                    ];
                }
            }
        }
        Snapshot {
            gx0: snap.gx0,
            gy0: snap.gy0,
            w: snap.w,
            h: snap.h,
            nodes: cur,
        }
    } else {
        Snapshot {
            gx0: snap.gx0,
            gy0: snap.gy0,
            w: snap.w,
            h: snap.h,
            nodes: Vec::new(),
        }
    };

    let mut next_vals = vec![[0.0f32; 2]; bw * bh];
    for ly in 0..bh {
        for lx in 0..bw {
            let gx = gx_a + lx as i32;
            let gy = gy_a + ly as i32;
            let px = (gx * FIELD_CELL_SIZE as i32) as f32;
            let py = (gy * FIELD_CELL_SIZE as i32) as f32;
            let old = snap.node_at(gx, gy);
            let w = weights[ly * bw + lx];
            let next = match mode {
                LiquifyMode::Reconstruct => {
                    if w <= 0.0 {
                        old
                    } else {
                        snap_zero([
                            old[0] * (1.0 - (s * w).clamp(0.0, 1.0)),
                            old[1] * (1.0 - (s * w).clamp(0.0, 1.0)),
                        ])
                    }
                }
                LiquifyMode::Smooth => {
                    if w <= 0.0 {
                        old
                    } else {
                        let smoothed = smoothed_snap.node_at(gx, gy);
                        let a = (s * w).clamp(0.0, 1.0);
                        snap_zero([
                            old[0] + (smoothed[0] - old[0]) * a,
                            old[1] + (smoothed[1] - old[1]) * a,
                        ])
                    }
                }
                _ => {
                    let v = steps[ly * bw + lx];
                    if v == [0.0, 0.0] {
                        old
                    } else {
                        let prev = snap.sample(px - v[0], py - v[1]);
                        snap_zero([prev[0] + v[0], prev[1] + v[1]])
                    }
                }
            };
            next_vals[ly * bw + lx] = next;
        }
    }

    // Write back one tile at a time: a single HashMap entry per touched field tile.
    let mut touched = BTreeSet::new();
    let mut fty = (gy_a as usize) / FIELD_TILE_NODES;
    while fty * FIELD_TILE_NODES < gy_b as usize {
        let ty_node0 = fty * FIELD_TILE_NODES;
        let ly0 = (gy_a as usize).max(ty_node0);
        let ly1 = (gy_b as usize).min(ty_node0 + FIELD_TILE_NODES);
        let mut ftx = (gx_a as usize) / FIELD_TILE_NODES;
        while ftx * FIELD_TILE_NODES < gx_b as usize {
            let tx_node0 = ftx * FIELD_TILE_NODES;
            let lx0 = (gx_a as usize).max(tx_node0);
            let lx1 = (gx_b as usize).min(tx_node0 + FIELD_TILE_NODES);
            if lx0 < lx1 && ly0 < ly1 {
                let key = (ftx as u32, fty as u32);
                let has_nonzero = (ly0..ly1).any(|gy| {
                    let row = (gy - gy_a as usize) * bw + (lx0 - gx_a as usize);
                    next_vals[row..row + (lx1 - lx0)]
                        .iter()
                        .any(|n| *n != [0.0, 0.0])
                });
                if has_nonzero || field.tiles.contains_key(&key) {
                    let tile = field
                        .tiles
                        .entry(key)
                        .or_insert_with(|| vec![[0.0, 0.0]; FIELD_TILE_LEN]);
                    for gy in ly0..ly1 {
                        let src_row = (gy - gy_a as usize) * bw + (lx0 - gx_a as usize);
                        let dst_row = (gy - ty_node0) * FIELD_TILE_NODES + (lx0 - tx_node0);
                        let cols = lx1 - lx0;
                        tile[dst_row..dst_row + cols]
                            .copy_from_slice(&next_vals[src_row..src_row + cols]);
                    }
                    touched.insert(key);
                }
            }
            ftx += 1;
        }
        fty += 1;
    }
    for (tx, ty) in touched {
        field.prune_tile(tx, ty);
    }

    // Pixel span whose bilinear field interpolation touches modified nodes, plus a cell margin.
    let wmax = field.width.min(i32::MAX as usize) as i32;
    let hmax = field.height.min(i32::MAX as usize) as i32;
    let x0 = ((gx_a - 2).max(0) * FIELD_CELL_SIZE as i32).clamp(0, wmax);
    let x1 = ((gx_b + 1).max(0) * FIELD_CELL_SIZE as i32).clamp(0, wmax);
    let y0 = ((gy_a - 2).max(0) * FIELD_CELL_SIZE as i32).clamp(0, hmax);
    let y1 = ((gy_b + 1).max(0) * FIELD_CELL_SIZE as i32).clamp(0, hmax);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([x0, y0, x1, y1])
}
