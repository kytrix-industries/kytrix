struct ChartGlow {
    bounds: vec4<f32>,
    color: vec4<f32>,
    geom_a: vec4<f32>,
    geom_b: vec4<f32>,
    geom_c: vec4<f32>,
    falloff: vec4<f32>,
    kind: u32,
    clip_id: u32,
    motion_id: u32,
    max_r: f32,
};
@group(1) @binding(0) var<storage, read> chart_glows: array<ChartGlow>;

struct ChartGlowVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) world_pos: vec2<f32>,
    @location(2) @interpolate(flat) idx: u32,
};

@vertex
fn vs_chart_glow(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> ChartGlowVsOut {
    let g = chart_glows[ii];
    let local_abs = mix(g.bounds.xy, g.bounds.zw, quad_uv(vi));
    let world = apply_motion(local_abs, g.motion_id);
    return ChartGlowVsOut(to_ndc(world), local_abs, world, ii);
}

fn sd_box_2d(p: vec2<f32>, half_size: vec2<f32>) -> f32 {
    let q = abs(p) - half_size;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
}

fn sd_segment_t(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    let pa = p - a;
    let ba = b - a;
    let denom = dot(ba, ba);
    let t = select(clamp(dot(pa, ba) / max(denom, 0.000001), 0.0, 1.0), 0.0, denom <= 0.000001);
    return vec2<f32>(length(pa - ba * t), t);
}

fn eval_dual_bloom(d: f32, falloff: vec4<f32>, max_r: f32) -> f32 {
    if d >= max_r {
        return 0.0;
    }
    let s_in = max(falloff.x, 0.5);
    let s_out = max(falloff.y, 0.5);
    let d2 = d * d;
    let g_in = falloff.z * exp(-0.5 * d2 / (s_in * s_in));
    let g_out = falloff.w * exp(-0.5 * d2 / (s_out * s_out));
    let u = clamp(d / max(max_r, 1.0), 0.0, 1.0);
    let win = 1.0 - smoothstep(0.72, 1.0, u);
    return clamp((g_in + g_out) * win, 0.0, 0.85);
}

@fragment
fn fs_chart_glow(in: ChartGlowVsOut) -> @location(0) vec4<f32> {
    let g = chart_glows[in.idx];
    let p = in.local_pos;
    let kind = g.kind;
    let max_r = g.max_r;
    var intensity = 0.0;

    if kind == 0u {
        let body_c = 0.5 * (g.geom_a.xy + g.geom_a.zw);
        let body_h = max(0.5 * (g.geom_a.zw - g.geom_a.xy), vec2<f32>(0.5));
        let d_body = sd_box_2d(p - body_c, body_h);
        var d = d_body;
        if g.geom_b.z > g.geom_b.y && g.geom_b.w > 0.0 {
            let swk = sd_segment_t(p, vec2<f32>(g.geom_b.x, g.geom_b.y), vec2<f32>(g.geom_b.x, g.geom_b.z));
            let d_wick = swk.x - g.geom_b.w * 0.5;
            d = min(d, d_wick);
        }
        intensity = eval_dual_bloom(max(d, 0.0), g.falloff, max_r);
    } else if kind == 1u {
        let body_c = 0.5 * (g.geom_a.xy + g.geom_a.zw);
        let body_h = max(0.5 * (g.geom_a.zw - g.geom_a.xy), vec2<f32>(0.5));
        let d_body = sd_box_2d(p - body_c, body_h);
        let sw = max(g.geom_c.x, 1.0);
        if d_body < -sw {
            discard;
        }
        var d = max(d_body, 0.0);
        if g.geom_b.w > 0.0 {
            if g.geom_a.y > g.geom_b.y {
                let su = sd_segment_t(p, vec2<f32>(g.geom_b.x, g.geom_b.y), vec2<f32>(g.geom_b.x, g.geom_a.y));
                let du = su.x - g.geom_b.w * 0.5;
                d = min(d, max(du, 0.0));
            }
            if g.geom_b.z > g.geom_a.w {
                let sl = sd_segment_t(p, vec2<f32>(g.geom_b.x, g.geom_a.w), vec2<f32>(g.geom_b.x, g.geom_b.z));
                let dl = sl.x - g.geom_b.w * 0.5;
                d = min(d, max(dl, 0.0));
            }
        }
        intensity = eval_dual_bloom(d, g.falloff, max_r);
    } else if kind == 2u {
        let hw = max(g.geom_a.w, 1.0) * 0.5;
        let st = sd_segment_t(p, vec2<f32>(g.geom_a.x, g.geom_a.y), vec2<f32>(g.geom_a.x, g.geom_a.z));
        var d = st.x - hw;
        if g.geom_a.x > g.geom_b.x + 0.25 {
            let so = sd_segment_t(p, vec2<f32>(g.geom_b.x, g.geom_b.y), vec2<f32>(g.geom_a.x, g.geom_b.y));
            d = min(d, so.x - hw);
        }
        if g.geom_b.z > g.geom_a.x + 0.25 {
            let sc = sd_segment_t(p, vec2<f32>(g.geom_a.x, g.geom_b.w), vec2<f32>(g.geom_b.z, g.geom_b.w));
            d = min(d, sc.x - hw);
        }
        intensity = eval_dual_bloom(max(d, 0.0), g.falloff, max_r);
    } else {
        let tip = g.geom_a.xy;
        let d_tip = max(length(p - tip) - g.geom_a.z, 0.0);
        intensity = eval_dual_bloom(d_tip, g.falloff, max_r);
        let hw = max(g.geom_a.w, 1.0) * 0.5;
        let has_seg1 = g.geom_c.x > 0.5;
        let has_seg2 = g.geom_c.y > 0.5;
        if has_seg1 {
            let s1 = sd_segment_t(p, g.geom_b.xy, tip);
            let fade1 = select(smoothstep(0.0, 1.0, s1.y) * 0.50, mix(0.28, 0.52, s1.y), has_seg2);
            let f1 = vec4<f32>(g.falloff.x * 0.85, g.falloff.y * 0.65, g.falloff.z * fade1, g.falloff.w * fade1);
            intensity = max(intensity, eval_dual_bloom(max(s1.x - hw, 0.0), f1, max_r));
        }
        if has_seg2 {
            let s2 = sd_segment_t(p, g.geom_b.zw, g.geom_b.xy);
            let fade2 = smoothstep(0.0, 1.0, s2.y) * 0.28;
            let f2 = vec4<f32>(g.falloff.x * 0.85, g.falloff.y * 0.65, g.falloff.z * fade2, g.falloff.w * fade2);
            intensity = max(intensity, eval_dual_bloom(max(s2.x - hw, 0.0), f2, max_r));
        }
    }

    if intensity <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, g.clip_id);
    let out_a = intensity * g.color.a * clip_cov * motions[g.motion_id].params.x;
    if out_a <= 0.0001 {
        discard;
    }
    return vec4<f32>(g.color.rgb * out_a, out_a);
}
