struct EffectQuad {
    rect: vec4<f32>, radii: vec4<f32>, fill_a: vec4<f32>, fill_b: vec4<f32>, border_color: vec4<f32>, shadow_color: vec4<f32>,
    inner_shadow_color: vec4<f32>, inner_shadow_params: vec4<f32>, rim_primary: vec4<f32>, rim_secondary: vec4<f32>, rim_sheen: vec4<f32>, rim_params: vec4<f32>,
    border_width: f32, shadow_blur: f32, shadow_spread: f32, gradient_angle: f32, shadow_offset: vec2<f32>, gradient_kind: u32, clip_id: u32, motion_id: u32, flags: u32, pad0: u32, pad1: u32,
};
@group(1) @binding(0) var<storage, read> quads: array<EffectQuad>;

struct QuadVsOut {
    @builtin(position) clip_pos: vec4<f32>, @location(0) local_pos: vec2<f32>, @location(1) world_pos: vec2<f32>, @location(2) @interpolate(flat) idx: u32,
};
@vertex
fn vs_quad(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> QuadVsOut {
    let q = quads[ii];
    let pad = select(max(2.0, max(q.shadow_blur, 0.0) * 2.5 + abs(q.shadow_spread) + max(abs(q.shadow_offset.x), abs(q.shadow_offset.y)) + 2.0), 1.0, q.flags == 0u);
    let local_abs = expanded_quad(q.rect, pad, vi);
    let world = apply_motion(local_abs, q.motion_id);
    return QuadVsOut(to_ndc(world), local_abs - (q.rect.xy + q.rect.zw * 0.5), world, ii);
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
fn sd_rounded_rect_normal(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> vec2<f32> {
    let r = clamp(corner_radius_for(p, radii), 0.0, max(min(half_size.x, half_size.y), 0.0));
    let q = abs(p) - half_size + vec2<f32>(r);
    let s = vec2<f32>(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    if q.x > 0.0 && q.y > 0.0 {
        let g = s * q;
        let l = length(g);
        if l > 0.0001 { return g / l; }
    }
    return select(vec2<f32>(0.0, s.y), vec2<f32>(s.x, 0.0), q.x > q.y);
}
fn over_premul(src: vec4<f32>, dst: vec4<f32>) -> vec4<f32> { return src + dst * (1.0 - src.a); }
fn scale_premul_clamped(c: vec4<f32>, k: f32) -> vec4<f32> {
    if c.a <= 0.0001 || k <= 0.0001 { return vec4<f32>(0.0); }
    return clamp(c * min(k, 1.0 / c.a), vec4<f32>(0.0), vec4<f32>(1.0));
}
@fragment
fn fs_quad(in: QuadVsOut) -> @location(0) vec4<f32> {
    let q = quads[in.idx];
    let m = motions[q.motion_id];
    let half = q.rect.zw * 0.5;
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
            let t = select(clamp((in.local_pos.y + half.y) / max(q.rect.w, 1.0), 0.0, 1.0), clamp((in.local_pos.x + half.x) / max(q.rect.z, 1.0), 0.0, 1.0), q.gradient_kind == 1u);
            let bg = mix(q.fill_a, q.fill_b, t);
            fill_col = select(bg, vec4<f32>(clamp(m.color_override.rgb + (bg - (q.fill_a + q.fill_b) * 0.5).rgb, vec3<f32>(0.0), vec3<f32>(m.color_override.a)), m.color_override.a), m.params.y > 0.5);
        } else if m.params.y > 0.5 {
            fill_col = m.color_override;
        } else if q.gradient_kind == 3u {
            let rt = clamp(length((in.local_pos - vec2<f32>(0.0, -half.y * 0.35)) / max(half, vec2<f32>(1.0))) * 0.85, 0.0, 1.0);
            fill_col = mix(q.fill_a, q.fill_b, rt * rt * (3.0 - 2.0 * rt));
        }
        if q.inner_shadow_color.a > 0.0001 {
            let mask = clamp(1.0 - shadow_coverage(in.local_pos - q.inner_shadow_params.xy, half, q.radii, q.inner_shadow_params.z, -q.inner_shadow_params.w), 0.0, 1.0);
            if mask > 0.0001 { fill_col = over_premul(q.inner_shadow_color * mask, fill_col); }
        }
        let has_rim = q.rim_params.w > 0.5;
        let rim_boost = max(m.params.w, 0.0);
        var top_w = 0.0;
        var side_w = 0.0;
        if has_rim {
            let v = clamp((in.local_pos.y + half.y) / max(q.rect.w, 1.0), 0.0, 1.0);
            let n = sd_rounded_rect_normal(in.local_pos, half, q.radii);
            top_w = pow(clamp(-n.y, 0.0, 1.0), 1.15);
            side_w = abs(n.x) * pow(1.0 - v, 2.4);
            if q.rim_sheen.a > 0.0001 {
                let k = clamp(exp(-max(in.local_pos.y + half.y, 0.0) / max(q.rim_params.z, 2.0)) * clamp(rim_boost, 0.5, 1.5), 0.0, 1.0);
                fill_col = over_premul(scale_premul_clamped(q.rim_sheen, k), fill_col);
            }
        }
        if q.border_width > 0.0 && (q.border_color.a > 0.0001 || m.params.z > 0.5 || has_rim) {
            let ic = clamp(0.5 - sd_rounded_rect(in.local_pos, max(half - vec2<f32>(q.border_width), vec2<f32>(0.0)), max(q.radii - vec4<f32>(q.border_width), vec4<f32>(0.0))), 0.0, 1.0);
            let bc = max(outer_cov - ic, 0.0);
            var bcol = select(q.border_color, m.border_override, m.params.z > 0.5);
            if has_rim {
                bcol = over_premul(scale_premul_clamped(q.rim_secondary, side_w * rim_boost), bcol);
                bcol = over_premul(scale_premul_clamped(q.rim_primary, top_w * rim_boost), bcol);
            }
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
