struct EffectQuad {
    rect: vec4<f32>, radii: vec4<f32>, fill_a: vec4<f32>, fill_b: vec4<f32>, border_color: vec4<f32>, shadow_color: vec4<f32>,
    border_width: f32, shadow_blur: f32, shadow_spread: f32, gradient_angle: f32, shadow_offset: vec2<f32>, gradient_kind: u32, clip_id: u32, motion_id: u32, flags: u32, pad0: u32, pad1: u32,
};
@group(1) @binding(0) var<storage, read> quads: array<EffectQuad>;

struct QuadVsOut {
    @builtin(position) clip_pos: vec4<f32>, @location(0) local_pos: vec2<f32>, @location(1) world_pos: vec2<f32>, @location(2) @interpolate(flat) idx: u32,
};
@vertex
fn vs_quad(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> QuadVsOut {
    let q = quads[ii];
    let m = motions[q.motion_id];
    let rect = select(q.rect, m.rect_override, m.params.w > 0.5);
    let pad = select(max(2.0, max(q.shadow_blur, 0.0) * 2.5 + abs(q.shadow_spread) + max(abs(q.shadow_offset.x), abs(q.shadow_offset.y)) + 2.0), 1.0, q.flags == 0u);
    let local_abs = expanded_quad(rect, pad, vi);
    let world = apply_motion(local_abs, q.motion_id);
    return QuadVsOut(to_ndc(world), local_abs - (rect.xy + rect.zw * 0.5), world, ii);
}
fn shadow_coverage(p: vec2<f32>, half: vec2<f32>, radii: vec4<f32>, blur: f32, spread: f32) -> f32 {
    let d = sd_rounded_rect(p, max(half + vec2<f32>(spread), vec2<f32>(0.5)), max(radii + vec4<f32>(spread), vec4<f32>(0.0)));
    if blur <= 0.5 { return clamp(0.5 - d, 0.0, 1.0); }
    let x = d / (max(blur * 0.5, 0.5) * 1.41421356);
    let a = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let erf = sign(x) * (1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * exp(-a * a));
    return clamp(0.5 * (1.0 - erf), 0.0, 1.0);
}
fn over_premul(src: vec4<f32>, dst: vec4<f32>) -> vec4<f32> { return src + dst * (1.0 - src.a); }
@fragment
fn fs_quad(in: QuadVsOut) -> @location(0) vec4<f32> {
    let q = quads[in.idx];
    let m = motions[q.motion_id];
    let rect = select(q.rect, m.rect_override, m.params.w > 0.5);
    if rect.z <= 0.5 || rect.w <= 0.5 { discard; }
    let half = rect.zw * 0.5;
    let clip_cov = eval_clip(in.world_pos, q.clip_id);
    if clip_cov <= 0.0001 { discard; }
    let outer_cov = clamp(0.5 - sd_rounded_rect(in.local_pos, half, q.radii), 0.0, 1.0);
    if q.flags == 0u {
        let col = select(q.fill_a, m.color_override, m.params.y > 0.5);
        let out = col * (outer_cov * clip_cov * m.params.x);
        if out.a <= 0.0001 { discard; }
        return out;
    }
    var accum = vec4<f32>(0.0);
    if q.shadow_color.a > 0.0001 {
        let sc = shadow_coverage(in.local_pos - q.shadow_offset, half, q.radii, q.shadow_blur, q.shadow_spread);
        if sc > 0.0001 { accum = q.shadow_color * sc; }
    }
    if outer_cov > 0.0001 {
        var fill_col = q.fill_a;
        if q.gradient_kind == 1u || q.gradient_kind == 2u {
            let t = select(clamp((in.local_pos.y + half.y) / max(rect.w, 1.0), 0.0, 1.0), clamp((in.local_pos.x + half.x) / max(rect.z, 1.0), 0.0, 1.0), q.gradient_kind == 1u);
            let bg = mix(q.fill_a, q.fill_b, t);
            fill_col = select(bg, vec4<f32>(clamp(m.color_override.rgb + (bg - (q.fill_a + q.fill_b) * 0.5).rgb, vec3<f32>(0.0), vec3<f32>(m.color_override.a)), m.color_override.a), m.params.y > 0.5);
        } else if m.params.y > 0.5 {
            fill_col = m.color_override;
        } else if q.gradient_kind == 3u {
            let rt = clamp(length((in.local_pos - vec2<f32>(0.0, -half.y * 0.35)) / max(half, vec2<f32>(1.0))) * 0.85, 0.0, 1.0);
            fill_col = mix(q.fill_a, q.fill_b, rt * rt * (3.0 - 2.0 * rt));
        }
        if q.border_width > 0.0 && (q.border_color.a > 0.0001 || m.params.z > 0.5) {
            let ic = clamp(0.5 - sd_rounded_rect(in.local_pos, max(half - vec2<f32>(q.border_width), vec2<f32>(0.0)), max(q.radii - vec4<f32>(q.border_width), vec4<f32>(0.0))), 0.0, 1.0);
            let bc = max(outer_cov - ic, 0.0);
            let bcol = select(q.border_color, m.border_override, m.params.z > 0.5);
            let surf = fill_col * ic + over_premul(bcol, fill_col) * bc;
            if surf.a > 0.0001 { accum = over_premul(surf, accum); }
        } else if fill_col.a > 0.0001 {
            accum = over_premul(fill_col * outer_cov, accum);
        }
    }
    let final_col = accum * (clip_cov * m.params.x);
    if final_col.a <= 0.0001 { discard; }
    return final_col;
}
