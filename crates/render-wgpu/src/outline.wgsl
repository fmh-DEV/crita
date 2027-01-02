struct OutlineUniform {
    color: vec4<f32>,
    viewport_rect: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: OutlineUniform;

@vertex
fn vs_main(@location(0) pos: vec2<f32>) -> @builtin(position) vec4<f32> {
    let rel = (pos - u.viewport_rect.xy) / u.viewport_rect.zw;
    let ndc = vec2<f32>(rel.x * 2.0 - 1.0, 1.0 - rel.y * 2.0);
    return vec4<f32>(ndc, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return u.color;
}
