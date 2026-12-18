struct BackdropUniform {
    rect: vec4<f32>,
    radii: vec4<f32>,
    texel_offset: vec2<f32>,
    uv_scale: vec2<f32>,
    uv_min: vec2<f32>,
    uv_max: vec2<f32>,
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
};
@group(1) @binding(0) var<uniform> bd: BackdropUniform;
@group(1) @binding(1) var src_tex: texture_2d<f32>;
@group(1) @binding(2) var src_sampler: sampler;
struct FullscreenOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, };
@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> FullscreenOut {
    let p = array<vec2<f32>, 3>(vec2(-1.0, 1.0), vec2(3.0, 1.0), vec2(-1.0, -3.0))[vi];
    let u = array<vec2<f32>, 3>(vec2(0.0, 0.0), vec2(2.0, 0.0), vec2(0.0, 2.0))[vi];
    return FullscreenOut(vec4<f32>(p, 0.0, 1.0), u);
}
fn sample_clamped(uv: vec2<f32>) -> vec4<f32> {
    return textureSample(src_tex, src_sampler, clamp(uv, bd.uv_min, bd.uv_max));
}
@fragment
fn fs_kawase_down(in: FullscreenOut) -> @location(0) vec4<f32> {
    let base = in.uv * bd.uv_scale;
    let o = bd.texel_offset;
    return (sample_clamped(base) * 4.0
        + sample_clamped(base + vec2<f32>(-o.x, -o.y))
        + sample_clamped(base + vec2<f32>(o.x, -o.y))
        + sample_clamped(base + vec2<f32>(-o.x, o.y))
        + sample_clamped(base + vec2<f32>(o.x, o.y))) * 0.125;
}
@fragment
fn fs_layer(in: FullscreenOut) -> @location(0) vec4<f32> {
    return sample_clamped(in.uv * bd.uv_scale) * clamp(bd.texel_offset.x, 0.0, 1.0);
}
struct CompositeOut { @builtin(position) clip_pos: vec4<f32>, @location(0) local_pos: vec2<f32>, @location(1) world_pos: vec2<f32>, @location(2) screen_uv: vec2<f32>, };
@vertex
fn vs_backdrop_composite(@builtin(vertex_index) vi: u32) -> CompositeOut {
    let local_abs = expanded_quad(bd.rect, 1.0, vi);
    let world = apply_motion(local_abs, bd.motion_id);
    return CompositeOut(to_ndc(world), local_abs - (bd.rect.xy + bd.rect.zw * 0.5), world, clamp(world * frame.inv_viewport, vec2<f32>(0.0), vec2<f32>(1.0)));
}
fn linear_to_srgb_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if x <= 0.0031308 {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}
fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(linear_to_srgb_ch(c.x), linear_to_srgb_ch(c.y), linear_to_srgb_ch(c.z));
}
fn srgb_to_linear_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if x <= 0.04045 {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_to_linear_ch(c.x), srgb_to_linear_ch(c.y), srgb_to_linear_ch(c.z));
}
@fragment
fn fs_backdrop_composite(in: CompositeOut) -> @location(0) vec4<f32> {
    let cov = clamp(0.5 - sd_rounded_rect(in.local_pos, bd.rect.zw * 0.5, bd.radii), 0.0, 1.0);
    if cov <= 0.0001 { discard; }
    let mask = cov * eval_clip(in.world_pos, bd.clip_id) * clamp(motions[bd.motion_id].params.x, 0.0, 1.0);
    if mask <= 0.0001 { discard; }
    let s = sample_clamped(in.screen_uv * bd.uv_scale);
    let n = fract(sin(dot(floor(in.world_pos), vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
    let srgb = clamp(linear_to_srgb(s.rgb) + vec3<f32>(n * (0.6 / 255.0)), vec3<f32>(0.0), vec3<f32>(1.0));
    let rgb = srgb_to_linear(srgb);
    return vec4<f32>(rgb, 1.0) * mask;
}
