struct Globals {
    info: vec4<u32>,      // x=doc_w, y=doc_h, z=layer_count, w=flags (bit0: target is sRGB)
    tap: vec4<u32>,       // x=tap_n
    ff: vec4<f32>,        // x=footprint (doc px per target px), y=eps
    mat0: vec4<f32>,      // m00, m01, m10, m11 (frag_px -> doc)
    mat1: vec4<f32>,      // tx, ty
    paper: vec4<f32>,     // rgb, a (1.0 opaque paper, 0.0 checkerboard)
};

struct LayerParams {
    dims: vec4<u32>,      // x=lw, y=lh, z=tile_cols, w=unused
    style: vec4<u32>,     // x=op_code (0 Normal, 1 Multiply, 2 Screen, 3 Overlay, 4 Darken, 5 Lighten)
    opac: vec4<f32>,      // x=opacity
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<uniform> layers: array<LayerParams, 12>;
@group(0) @binding(2) var t0: texture_2d_array<f32>;
@group(0) @binding(3) var t1: texture_2d_array<f32>;
@group(0) @binding(4) var t2: texture_2d_array<f32>;
@group(0) @binding(5) var t3: texture_2d_array<f32>;
@group(0) @binding(6) var t4: texture_2d_array<f32>;
@group(0) @binding(7) var t5: texture_2d_array<f32>;
@group(0) @binding(8) var t6: texture_2d_array<f32>;
@group(0) @binding(9) var t7: texture_2d_array<f32>;
@group(0) @binding(10) var t8: texture_2d_array<f32>;
@group(0) @binding(11) var t9: texture_2d_array<f32>;
@group(0) @binding(12) var t10: texture_2d_array<f32>;
@group(0) @binding(13) var t11: texture_2d_array<f32>;

const TILE_SIZE: i32 = 512;
const EPS: f32 = 1.1920929e-7;

fn load_tile(slot: u32, local_xy: vec2<i32>, z: i32) -> vec4<f32> {
    if (slot == 0u) { return textureLoad(t0, local_xy, z, 0); }
    else if (slot == 1u) { return textureLoad(t1, local_xy, z, 0); }
    else if (slot == 2u) { return textureLoad(t2, local_xy, z, 0); }
    else if (slot == 3u) { return textureLoad(t3, local_xy, z, 0); }
    else if (slot == 4u) { return textureLoad(t4, local_xy, z, 0); }
    else if (slot == 5u) { return textureLoad(t5, local_xy, z, 0); }
    else if (slot == 6u) { return textureLoad(t6, local_xy, z, 0); }
    else if (slot == 7u) { return textureLoad(t7, local_xy, z, 0); }
    else if (slot == 8u) { return textureLoad(t8, local_xy, z, 0); }
    else if (slot == 9u) { return textureLoad(t9, local_xy, z, 0); }
    else if (slot == 10u) { return textureLoad(t10, local_xy, z, 0); }
    else { return textureLoad(t11, local_xy, z, 0); }
}

// Straight RGBA texel at global document texel (tx, ty); out-of-bounds reads as TRANSPARENT.
fn load_global(slot: u32, tx: i32, ty: i32, lp: LayerParams) -> vec4<f32> {
    if (tx < 0 || ty < 0 || tx >= i32(lp.dims.x) || ty >= i32(lp.dims.y)) {
        return vec4<f32>(0.0);
    }
    let tile_x = u32(tx) / u32(TILE_SIZE);
    let tile_y = u32(ty) / u32(TILE_SIZE);
    let z = i32(tile_y * lp.dims.z + tile_x);
    let lx = tx % TILE_SIZE;
    let ly = ty % TILE_SIZE;
    return load_tile(slot, vec2<i32>(lx, ly), z);
}

// Area reduction in premultiplied space (ADR-0016/0020), matching reduce_row's
// convention of counting out-of-bounds taps as transparent.
fn sample_layer(slot: u32, doc_xy: vec2<f32>, lp: LayerParams) -> vec4<f32> {
    let lw = i32(lp.dims.x);
    let lh = i32(lp.dims.y);
    if (lw <= 0 || lh <= 0) {
        return vec4<f32>(0.0);
    }
    let footprint = globals.ff.x;
    let tap_n = max(i32(globals.tap.x), 1);
    if (footprint <= 1.001 || tap_n <= 1) {
        return load_global(slot, i32(floor(doc_xy.x)), i32(floor(doc_xy.y)), lp);
    }
    let half = 0.5 * footprint;
    var pr = 0.0;
    var pg = 0.0;
    var pb = 0.0;
    var pa = 0.0;
    for (var iy = 0; iy < tap_n; iy = iy + 1) {
        for (var ix = 0; ix < tap_n; ix = ix + 1) {
            let ox = (f32(ix) + 0.5) / f32(tap_n) * footprint - half;
            let oy = (f32(iy) + 0.5) / f32(tap_n) * footprint - half;
            let tx = i32(floor(doc_xy.x + ox));
            let ty = i32(floor(doc_xy.y + oy));
            let p = load_global(slot, tx, ty, lp);
            pr = pr + p.r * p.a;
            pg = pg + p.g * p.a;
            pb = pb + p.b * p.a;
            pa = pa + p.a;
        }
    }
    let count = f32(tap_n * tap_n);
    let inv = 1.0 / count;
    let a = pa * inv;
    var rgb = vec3<f32>(0.0);
    if (a > 1e-8) {
        rgb = vec3<f32>(pr, pg, pb) * inv / a;
    }
    return vec4<f32>(rgb, a);
}

fn clamp01(v: f32) -> f32 {
    return clamp(v, 0.0, 1.0);
}

fn screen_c(d: f32, s: f32) -> f32 {
    return clamp01(d + s - d * s);
}

fn overlay_c(blend: f32, base: f32) -> f32 {
    if (blend <= 0.5) {
        return clamp01(2.0 * blend * base);
    }
    return clamp01(1.0 - 2.0 * (1.0 - blend) * (1.0 - base));
}

fn clamp01_vec(v: vec3<f32>) -> vec3<f32> {
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn blend_rgb(op: u32, dst: vec3<f32>, src: vec3<f32>) -> vec3<f32> {
    let d = clamp(dst, vec3<f32>(0.0), vec3<f32>(1.0));
    let s = clamp(src, vec3<f32>(0.0), vec3<f32>(1.0));
    if (op == 0u) { return s; } // Normal
    if (op == 1u) { return clamp01_vec(d * s); } // Multiply
    if (op == 2u) { return vec3<f32>(screen_c(d.x, s.x), screen_c(d.y, s.y), screen_c(d.z, s.z)); } // Screen
    if (op == 3u) {
        return vec3<f32>(overlay_c(s.x, d.x), overlay_c(s.y, d.y), overlay_c(s.z, d.z)); // Overlay (blend=src, base=dst)
    }
    if (op == 4u) { return min(d, s); } // Darken
    return max(d, s); // Lighten
}

// Exact port of crita-brush-engine blend_pixel_with_op (blend.rs).
fn blend_pixel(op: u32, dst: vec4<f32>, src: vec4<f32>, src_alpha: f32) -> vec4<f32> {
    let sa = clamp(src_alpha, 0.0, 1.0);
    let da = clamp(dst.a, 0.0, 1.0);
    let omsa = 1.0 - sa;
    let out_a = clamp(sa + da * omsa, 0.0, 1.0);
    if (out_a <= EPS) {
        return vec4<f32>(0.0);
    }
    if (da <= EPS) {
        return vec4<f32>(src.rgb, sa);
    }
    let b = blend_rgb(op, dst.rgb, src.rgb);
    let w_dst = omsa * da;
    let w_src = sa * (1.0 - da);
    let w_both = sa * da;
    let vr = (w_dst * dst.r + w_src * src.r + w_both * b.x) / out_a;
    let vg = (w_dst * dst.g + w_src * src.g + w_both * b.y) / out_a;
    let vb = (w_dst * dst.b + w_src * src.b + w_both * b.z) / out_a;
    var cr = 0.0;
    if (abs(vr) <= 3.4e38) { cr = clamp01(vr); }
    var cg = 0.0;
    if (abs(vg) <= 3.4e38) { cg = clamp01(vg); }
    var cb = 0.0;
    if (abs(vb) <= 3.4e38) { cb = clamp01(vb); }
    return vec4<f32>(cr, cg, cb, out_a);
}

fn linear_from_gamma(c: f32) -> f32 {
    if (c < 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    return vec4<f32>(p[vid], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag_pos: vec4<f32>) -> @location(0) vec4<f32> {
    let m0 = globals.mat0;
    let m1 = globals.mat1;
    let doc_x = m0.x * frag_pos.x + m0.y * frag_pos.y + m1.x;
    let doc_y = m0.z * frag_pos.x + m0.w * frag_pos.y + m1.y;
    let dw = f32(globals.info.x);
    let dh = f32(globals.info.y);
    if (doc_x < 0.0 || doc_y < 0.0 || doc_x >= dw || doc_y >= dh) {
        discard;
    }
    let doc_xy = vec2<f32>(doc_x, doc_y);
    var acc = vec4<f32>(0.0);
    let n = globals.info.z;
    for (var i = 0u; i < n; i = i + 1u) {
        let lp = layers[i];
        let src = sample_layer(i, doc_xy, lp);
        let sa = clamp(src.a * lp.opac.x, 0.0, 1.0);
        if (sa <= 0.0) {
            continue;
        }
        acc = blend_pixel(lp.style.x, acc, src, sa);
    }
    var ow: vec3<f32>;
    if (globals.paper.a > 0.5) {
        ow = clamp(acc.rgb * acc.a + globals.paper.rgb * (1.0 - acc.a), vec3<f32>(0.0), vec3<f32>(1.0));
    } else {
        let chk = (i32(floor(doc_x / 8.0)) + i32(floor(doc_y / 8.0))) & 1;
        let bg = select(vec3<f32>(0.88), vec3<f32>(0.78), chk != 0);
        ow = clamp(acc.rgb * acc.a + bg * (1.0 - acc.a), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if ((globals.info.w & 1u) != 0u) {
        // Target is *Srgb: hardware OETF applies sRGB encode on write, so feed linear
        // (identical convention to egui_wgpu's fs_main_linear_framebuffer).
        return vec4<f32>(linear_from_gamma(ow.r), linear_from_gamma(ow.g), linear_from_gamma(ow.z), 1.0);
    }
    // Linear/non-sRGB target (Rgba8Unorm / Bgra8Unorm / Rgba32Float): store gamma values directly
    // (identical convention to egui_wgpu's fs_main_gamma_framebuffer).
    return vec4<f32>(ow, 1.0);
}
