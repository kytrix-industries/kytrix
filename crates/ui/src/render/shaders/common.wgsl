struct FrameUniforms { viewport: vec2<f32>, inv_viewport: vec2<f32>, };
struct ClipEntry { rect: vec4<f32>, radii: vec4<f32>, parent: i32, motion_id: u32, pad1: u32, pad2: u32, };
struct MotionSlot { affine_row0: vec4<f32>, affine_row1: vec4<f32>, color_override: vec4<f32>, border_override: vec4<f32>, rect_override: vec4<f32>, params: vec4<f32>, };
@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> clips: array<ClipEntry>;
@group(0) @binding(2) var<storage, read> motions: array<MotionSlot>;

fn corner_radius_for(p: vec2<f32>, radii: vec4<f32>) -> f32 {
    if p.x >= 0.0 { return select(radii.y, radii.z, p.y >= 0.0); }
    return select(radii.x, radii.w, p.y >= 0.0);
}
fn sd_rounded_rect(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> f32 {
    let r = clamp(corner_radius_for(p, radii), 0.0, max(min(half_size.x, half_size.y), 0.0));
    let q = abs(p) - half_size + vec2<f32>(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - r;
}
fn apply_motion(p: vec2<f32>, mid: u32) -> vec2<f32> {
    let m = motions[mid];
    return vec2<f32>(m.affine_row0.x * p.x + m.affine_row0.y * p.y + m.affine_row0.z, m.affine_row1.x * p.x + m.affine_row1.y * p.y + m.affine_row1.z);
}
fn eval_clip(world_pos: vec2<f32>, start_clip: u32) -> f32 {
    var cov = 1.0;
    var cid = i32(start_clip);
    var guard = 0u;
    while cid > 0 && guard < 32u {
        let c = clips[u32(cid)];
        if c.rect.z <= 0.0 || c.rect.w <= 0.0 { return 0.0; }
        let half = c.rect.zw * 0.5;
        var p = world_pos;
        if c.motion_id != 0u {
            let cm = motions[c.motion_id];
            let det = cm.affine_row0.x * cm.affine_row1.y - cm.affine_row0.y * cm.affine_row1.x;
            if abs(det) > 0.00001 {
                let d = world_pos - vec2<f32>(cm.affine_row0.z, cm.affine_row1.z);
                p = vec2<f32>(cm.affine_row1.y * d.x - cm.affine_row0.y * d.y, -cm.affine_row1.x * d.x + cm.affine_row0.x * d.y) / det;
            }
        }
        cov *= clamp(0.5 - sd_rounded_rect(p - (c.rect.xy + half), half, c.radii), 0.0, 1.0);
        if cov <= 0.0001 { return 0.0; }
        cid = c.parent;
        guard += 1u;
    }
    return cov;
}
fn to_ndc(p: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(p.x * frame.inv_viewport.x * 2.0 - 1.0, 1.0 - p.y * frame.inv_viewport.y * 2.0, 0.0, 1.0);
}
fn quad_uv(vi: u32) -> vec2<f32> {
    switch vi {
        case 0u, 3u: { return vec2<f32>(0.0, 0.0); }
        case 1u: { return vec2<f32>(1.0, 0.0); }
        case 2u, 4u: { return vec2<f32>(1.0, 1.0); }
        default: { return vec2<f32>(0.0, 1.0); }
    }
}
fn expanded_quad(rect: vec4<f32>, pad: f32, vi: u32) -> vec2<f32> {
    return rect.xy - vec2<f32>(pad) + quad_uv(vi) * (rect.zw + vec2<f32>(pad * 2.0));
}
fn srgb_to_linear_ch(c: f32) -> f32 {
    return select(pow((c + 0.055) / 1.055, 2.4), c / 12.92, c <= 0.04045);
}
fn srgb_premul_to_linear(s: vec4<f32>, a: f32) -> vec4<f32> {
    let u = clamp(s.rgb / a, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(srgb_to_linear_ch(u.r) * a, srgb_to_linear_ch(u.g) * a, srgb_to_linear_ch(u.b) * a, a);
}
