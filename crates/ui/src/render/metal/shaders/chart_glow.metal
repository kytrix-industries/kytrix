struct ChartGlow {
    float4 bounds;
    float4 color;
    float4 geom_a;
    float4 geom_b;
    float4 geom_c;
    float4 falloff;
    uint kind;
    uint clip_id;
    uint motion_id;
    float max_r;
};

struct ChartGlowVsOut {
    float4 clip_pos [[position]];
    float2 local_pos;
    float2 world_pos;
    uint idx [[flat]];
};

vertex ChartGlowVsOut vs_chart_glow(
    uint vi [[vertex_id]],
    uint sv_ii [[instance_id]],
    constant MetalUniforms& u [[buffer(0)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const ChartGlow* chart_glows [[buffer(3)]]
) {
    uint ii = sv_ii + u.base_instance;
    ChartGlow g = chart_glows[ii];
    float2 local_abs = mix(g.bounds.xy, g.bounds.zw, quad_uv(vi));
    float2 world = apply_motion(local_abs, g.motion_id, motions);
    ChartGlowVsOut res;
    res.clip_pos = to_ndc(world, u.inv_viewport);
    res.local_pos = local_abs;
    res.world_pos = world;
    res.idx = ii;
    return res;
}

inline float sd_box_2d(float2 p, float2 half_sz) {
    float2 q = abs(p) - half_sz;
    return length(max(q, float2(0.0, 0.0))) + min(max(q.x, q.y), 0.0);
}

inline float2 sd_segment_t(float2 p, float2 a, float2 b) {
    float2 pa = p - a;
    float2 ba = b - a;
    float denom = dot(ba, ba);
    float t = (denom <= 0.000001) ? 0.0 : saturate(dot(pa, ba) / max(denom, 0.000001));
    return float2(length(pa - ba * t), t);
}

inline float eval_dual_bloom(float d, float4 falloff, float max_r) {
    if (d >= max_r) {
        return 0.0;
    }
    float s_in = max(falloff.x, 0.5);
    float s_out = max(falloff.y, 0.5);
    float d2 = d * d;
    float g_in = falloff.z * exp(-0.5 * d2 / (s_in * s_in));
    float g_out = falloff.w * exp(-0.5 * d2 / (s_out * s_out));
    float u = saturate(d / max(max_r, 1.0));
    float win = 1.0 - smoothstep(0.72, 1.0, u);
    return clamp((g_in + g_out) * win, 0.0, 0.85);
}

fragment float4 fs_chart_glow(
    ChartGlowVsOut input [[stage_in]],
    device const ClipEntry* clips [[buffer(1)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const ChartGlow* chart_glows [[buffer(3)]]
) {
    ChartGlow g = chart_glows[input.idx];
    float2 p = input.local_pos;
    uint kind = g.kind;
    float max_r = g.max_r;
    float intensity = 0.0;

    if (kind == 0u) {
        float2 body_c = 0.5 * (g.geom_a.xy + g.geom_a.zw);
        float2 body_h = max(0.5 * (g.geom_a.zw - g.geom_a.xy), float2(0.5, 0.5));
        float d_body = sd_box_2d(p - body_c, body_h);
        float d = d_body;
        if (g.geom_b.z > g.geom_b.y && g.geom_b.w > 0.0) {
            float2 swk = sd_segment_t(p, float2(g.geom_b.x, g.geom_b.y), float2(g.geom_b.x, g.geom_b.z));
            float d_wick = swk.x - g.geom_b.w * 0.5;
            d = min(d, d_wick);
        }
        intensity = eval_dual_bloom(max(d, 0.0), g.falloff, max_r);
    } else if (kind == 1u) {
        float2 body_c = 0.5 * (g.geom_a.xy + g.geom_a.zw);
        float2 body_h = max(0.5 * (g.geom_a.zw - g.geom_a.xy), float2(0.5, 0.5));
        float d_body = sd_box_2d(p - body_c, body_h);
        float sw = max(g.geom_c.x, 1.0);
        if (d_body < -sw) {
            discard_fragment();
        }
        float d = max(d_body, 0.0);
        if (g.geom_b.w > 0.0) {
            if (g.geom_a.y > g.geom_b.y) {
                float2 su = sd_segment_t(p, float2(g.geom_b.x, g.geom_b.y), float2(g.geom_b.x, g.geom_a.y));
                float du = su.x - g.geom_b.w * 0.5;
                d = min(d, max(du, 0.0));
            }
            if (g.geom_b.z > g.geom_a.w) {
                float2 sl = sd_segment_t(p, float2(g.geom_b.x, g.geom_a.w), float2(g.geom_b.x, g.geom_b.z));
                float dl = sl.x - g.geom_b.w * 0.5;
                d = min(d, max(dl, 0.0));
            }
        }
        intensity = eval_dual_bloom(d, g.falloff, max_r);
    } else if (kind == 2u) {
        float hw = max(g.geom_a.w, 1.0) * 0.5;
        float2 st = sd_segment_t(p, float2(g.geom_a.x, g.geom_a.y), float2(g.geom_a.x, g.geom_a.z));
        float d = st.x - hw;
        if (g.geom_a.x > g.geom_b.x + 0.25) {
            float2 so = sd_segment_t(p, float2(g.geom_b.x, g.geom_b.y), float2(g.geom_a.x, g.geom_b.y));
            d = min(d, so.x - hw);
        }
        if (g.geom_b.z > g.geom_a.x + 0.25) {
            float2 sc = sd_segment_t(p, float2(g.geom_a.x, g.geom_b.w), float2(g.geom_b.z, g.geom_b.w));
            d = min(d, sc.x - hw);
        }
        intensity = eval_dual_bloom(max(d, 0.0), g.falloff, max_r);
    } else {
        float2 tip = g.geom_a.xy;
        float d_tip = max(length(p - tip) - g.geom_a.z, 0.0);
        intensity = eval_dual_bloom(d_tip, g.falloff, max_r);
        float hw = max(g.geom_a.w, 1.0) * 0.5;
        bool has_seg1 = g.geom_c.x > 0.5;
        bool has_seg2 = g.geom_c.y > 0.5;
        if (has_seg1) {
            float2 s1 = sd_segment_t(p, g.geom_b.xy, tip);
            float fade1 = has_seg2
                ? mix(0.28, 0.52, s1.y)
                : (smoothstep(0.0, 1.0, s1.y) * 0.50);
            float4 f1 = float4(g.falloff.x * 0.85, g.falloff.y * 0.65, g.falloff.z * fade1, g.falloff.w * fade1);
            intensity = max(intensity, eval_dual_bloom(max(s1.x - hw, 0.0), f1, max_r));
        }
        if (has_seg2) {
            float2 s2 = sd_segment_t(p, g.geom_b.zw, g.geom_b.xy);
            float fade2 = smoothstep(0.0, 1.0, s2.y) * 0.28;
            float4 f2 = float4(g.falloff.x * 0.85, g.falloff.y * 0.65, g.falloff.z * fade2, g.falloff.w * fade2);
            intensity = max(intensity, eval_dual_bloom(max(s2.x - hw, 0.0), f2, max_r));
        }
    }

    if (intensity <= 0.0001) {
        discard_fragment();
    }
    float clip_cov = eval_clip(input.world_pos, g.clip_id, clips, motions);
    MotionSlot m = load_motion(g.motion_id, motions);
    float out_a = intensity * g.color.a * clip_cov * m.params.x;
    if (out_a <= 0.0001) {
        discard_fragment();
    }
    return float4(g.color.rgb * out_a, out_a);
}
