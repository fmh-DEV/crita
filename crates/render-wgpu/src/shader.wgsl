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
    style: vec4<u32>,     // x=op_code (0..=22; 0..5 legacy, 6 Erase, 7..22 remaining BrushCompositeOp modes)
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
@group(0) @binding(14) var base_tex: texture_2d<f32>;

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

fn clamp01_safe(v: f32) -> f32 {
    if (!(abs(v) <= 3.4028234663852886e38)) {
        return 0.0;
    }
    return clamp(v, 0.0, 1.0);
}

fn clamp01(v: f32) -> f32 {
    return clamp01_safe(v);
}

fn clamp01_vec(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(clamp01_safe(v.x), clamp01_safe(v.y), clamp01_safe(v.z));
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

fn color_dodge(d: f32, s: f32) -> f32 {
    if (d <= 0.0) {
        return 0.0;
    } else if (s >= 1.0) {
        return 1.0;
    }
    return clamp01(d / (1.0 - s));
}

fn color_burn(d: f32, s: f32) -> f32 {
    if (d >= 1.0) {
        return 1.0;
    } else if (s <= 0.0) {
        return 0.0;
    }
    return clamp01(1.0 - (1.0 - d) / s);
}

fn divide_c(d: f32, s: f32) -> f32 {
    if (s <= EPS) {
        return 1.0;
    }
    return clamp01(d / s);
}

fn parallel_c(d: f32, s: f32) -> f32 {
    if (d <= EPS || s <= EPS) {
        return 0.0;
    }
    return clamp01(2.0 / (1.0 / d + 1.0 / s));
}

fn soft_light_svg(d: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return clamp01(d - (1.0 - 2.0 * s) * d * (1.0 - d));
    }
    var dd = d;
    if (d <= 0.25) {
        dd = ((16.0 * d - 12.0) * d + 4.0) * d;
    } else {
        dd = sqrt(d);
    }
    return clamp01(d + (2.0 * s - 1.0) * (dd - d));
}

fn lum(c: vec3<f32>) -> f32 {
    return 0.299 * c.x + 0.587 * c.y + 0.114 * c.z;
}

fn sat(c: vec3<f32>) -> f32 {
    return max(max(c.x, c.y), c.z) - min(min(c.x, c.y), c.z);
}

fn clip_color(c: vec3<f32>, l_in: f32) -> vec3<f32> {
    let l = clamp01_safe(l_in);
    var cv = c;
    let n = min(min(c.x, c.y), c.z);
    let x = max(max(c.x, c.y), c.z);
    if (n < 0.0) {
        let denom = l - n;
        if (abs(denom) > EPS) {
            for (var k = 0; k < 3; k = k + 1) {
                cv[k] = l + (cv[k] - l) * l / denom;
            }
        } else {
            cv = vec3<f32>(l);
        }
    }
    if (x > 1.0) {
        let denom = x - l;
        if (abs(denom) > EPS) {
            for (var k = 0; k < 3; k = k + 1) {
                cv[k] = l + (cv[k] - l) * (1.0 - l) / denom;
            }
        } else {
            cv = vec3<f32>(l);
        }
    }
    return clamp01_vec(cv);
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    let d = l - lum(c);
    let out = vec3<f32>(c.x + d, c.y + d, c.z + d);
    return clip_color(out, l);
}

fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    var cv = c;
    // Stable 3-element index sort (ties keep original index order 0, 1, 2).
    var i0 = 0;
    var i1 = 1;
    var i2 = 2;
    if (cv[i1] < cv[i0]) { let t = i0; i0 = i1; i1 = t; }
    if (cv[i2] < cv[i1]) { let t = i1; i1 = i2; i2 = t; }
    if (cv[i1] < cv[i0]) { let t = i0; i0 = i1; i1 = t; }
    let imin = i0;
    let imid = i1;
    let imax = i2;
    let cmin = cv[imin];
    let cmid = cv[imid];
    let cmax = cv[imax];
    var out = cv;
    if (cmax > cmin) {
        out[imid] = (cmid - cmin) * s / (cmax - cmin);
        out[imax] = s;
    } else {
        out[imid] = 0.0;
        out[imax] = 0.0;
    }
    out[imin] = 0.0;
    return out;
}

fn blend_rgb(op: u32, dst: vec3<f32>, src: vec3<f32>) -> vec3<f32> {
    let d = clamp01_vec(dst);
    let s = clamp01_vec(src);
    if (op == 0u || op == 6u) { return s; } // Normal (Erase handled in blend_pixel)
    if (op == 1u) { return clamp01_vec(d * s); } // Multiply
    if (op == 2u) { return vec3<f32>(screen_c(d.x, s.x), screen_c(d.y, s.y), screen_c(d.z, s.z)); } // Screen
    if (op == 3u) {
        return vec3<f32>(overlay_c(s.x, d.x), overlay_c(s.y, d.y), overlay_c(s.z, d.z)); // Overlay
    }
    if (op == 4u) { return min(d, s); } // Darken
    if (op == 5u) { return max(d, s); } // Lighten
    if (op == 7u) { return vec3<f32>(color_dodge(d.x, s.x), color_dodge(d.y, s.y), color_dodge(d.z, s.z)); } // ColorDodge
    if (op == 8u) { return vec3<f32>(color_burn(d.x, s.x), color_burn(d.y, s.y), color_burn(d.z, s.z)); } // Burn
    if (op == 9u || op == 17u) { return clamp01_vec(d + s); } // Addition / LinearDodge
    if (op == 10u) { return vec3<f32>(divide_c(d.x, s.x), divide_c(d.y, s.y), divide_c(d.z, s.z)); } // Divide
    if (op == 11u) { return set_lum(s, lum(d)); } // Color
    if (op == 12u) { return set_lum(d, lum(s)); } // Luminosity
    if (op == 13u) { return set_lum(set_sat(s, sat(d)), lum(d)); } // Hue
    if (op == 14u) { return set_lum(set_sat(d, sat(s)), lum(d)); } // Saturation
    if (op == 15u) { return vec3<f32>(soft_light_svg(d.x, s.x), soft_light_svg(d.y, s.y), soft_light_svg(d.z, s.z)); } // SoftLightSvg
    if (op == 16u) { return clamp01_vec(d + s - vec3<f32>(1.0)); } // LinearBurn
    if (op == 18u) { return vec3<f32>(overlay_c(d.x, s.x), overlay_c(d.y, s.y), overlay_c(d.z, s.z)); } // HardLight
    if (op == 19u) { return clamp01_vec(d - s); } // Subtract
    if (op == 20u) { return abs(d - s); } // Difference
    if (op == 21u) { return clamp01_vec(d + s - 2.0 * d * s); } // Exclusion
    if (op == 22u) { return vec3<f32>(parallel_c(d.x, s.x), parallel_c(d.y, s.y), parallel_c(d.z, s.z)); } // Parallel
    return s;
}

// Exact port of crita-brush-engine blend_pixel_with_op (blend.rs), plus explicit
// destination-out for op == 6u (Erase), which blend_pixel_with_op leaves to callers.
fn blend_pixel(op: u32, dst: vec4<f32>, src: vec4<f32>, src_alpha: f32) -> vec4<f32> {
    let sa = clamp(src_alpha, 0.0, 1.0);
    if (op == 6u) {
        let ea = clamp(dst.a * (1.0 - sa), 0.0, 1.0);
        if (ea <= EPS) {
            return vec4<f32>(0.0);
        }
        return vec4<f32>(dst.rgb, ea);
    }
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
    return vec4<f32>(clamp01_safe(vr), clamp01_safe(vg), clamp01_safe(vb), out_a);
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

// Multi-pass chunk entry point (`prepare_frame_multi`, active layers > 12).
// flags in globals.info.w: bit0 = sRGB target, bit1 = has_base, bit2 = raw_out.
@fragment
fn fs_main_multi(@builtin(position) frag_pos: vec4<f32>) -> @location(0) vec4<f32> {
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
    let flags = globals.info.w;
    var acc = vec4<f32>(0.0);
    if ((flags & 2u) != 0u) {
        let bd = vec2<i32>(textureDimensions(base_tex));
        let bidx = clamp(vec2<i32>(frag_pos.xy - m1.zw), vec2<i32>(0), bd - vec2<i32>(1));
        acc = textureLoad(base_tex, bidx, 0);
    }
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
    if ((flags & 4u) != 0u) {
        return acc;
    }
    var ow: vec3<f32>;
    if (globals.paper.a > 0.5) {
        ow = clamp(acc.rgb * acc.a + globals.paper.rgb * (1.0 - acc.a), vec3<f32>(0.0), vec3<f32>(1.0));
    } else {
        let chk = (i32(floor(doc_x / 8.0)) + i32(floor(doc_y / 8.0))) & 1;
        let bg = select(vec3<f32>(0.88), vec3<f32>(0.78), chk != 0);
        ow = clamp(acc.rgb * acc.a + bg * (1.0 - acc.a), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if ((flags & 1u) != 0u) {
        return vec4<f32>(linear_from_gamma(ow.r), linear_from_gamma(ow.g), linear_from_gamma(ow.z), 1.0);
    }
    return vec4<f32>(ow, 1.0);
}
