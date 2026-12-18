struct BackdropUniform {
    float4 rect;
    float4 radii;
    float2 texel_offset;
    float2 uv_scale;
    float2 uv_min;
    float2 uv_max;
    uint clip_id;
    uint motion_id;
    uint pad0;
    uint pad1;
};

struct FullscreenOut {
    float4 pos [[position]];
    float2 uv;
};

vertex FullscreenOut vs_fullscreen(uint vi [[vertex_id]]) {
    float2 p;
    float2 u;
    if (vi == 0u) {
        p = float2(-1.0, 1.0);
        u = float2(0.0, 0.0);
    } else if (vi == 1u) {
        p = float2(3.0, 1.0);
        u = float2(2.0, 0.0);
    } else {
        p = float2(-1.0, -3.0);
        u = float2(0.0, 2.0);
    }
    FullscreenOut res;
    res.pos = float4(p, 0.0, 1.0);
    res.uv = u;
    return res;
}

inline float4 sample_clamped(
    texture2d<float, access::sample> src_tex,
    sampler linear_samp,
    BackdropUniform bd,
    float2 uv
) {
    return src_tex.sample(linear_samp, clamp(uv, bd.uv_min, bd.uv_max), level(0.0));
}

fragment float4 fs_kawase_down(
    FullscreenOut input [[stage_in]],
    constant MetalUniforms& u [[buffer(0)]],
    device const BackdropUniform* bds [[buffer(3)]],
    texture2d<float, access::sample> src_tex [[texture(0)]],
    sampler linear_samp [[sampler(0)]]
) {
    BackdropUniform bd = bds[u.extra_idx];
    float2 base_uv = input.uv * bd.uv_scale;
    float2 o = bd.texel_offset;
    return (sample_clamped(src_tex, linear_samp, bd, base_uv) * 4.0
        + sample_clamped(src_tex, linear_samp, bd, base_uv + float2(-o.x, -o.y))
        + sample_clamped(src_tex, linear_samp, bd, base_uv + float2(o.x, -o.y))
        + sample_clamped(src_tex, linear_samp, bd, base_uv + float2(-o.x, o.y))
        + sample_clamped(src_tex, linear_samp, bd, base_uv + float2(o.x, o.y))) * 0.125;
}

fragment float4 fs_layer(
    FullscreenOut input [[stage_in]],
    constant MetalUniforms& u [[buffer(0)]],
    device const BackdropUniform* bds [[buffer(3)]],
    texture2d<float, access::sample> src_tex [[texture(0)]],
    sampler linear_samp [[sampler(0)]]
) {
    BackdropUniform bd = bds[u.extra_idx];
    return sample_clamped(src_tex, linear_samp, bd, input.uv * bd.uv_scale) * saturate(bd.texel_offset.x);
}

struct CompositeOut {
    float4 clip_pos [[position]];
    float2 local_pos;
    float2 world_pos;
    float2 screen_uv;
    float2 half_sz [[flat]];
    float4 radii [[flat]];
    float2 uv_scale [[flat]];
    float2 uv_min [[flat]];
    float2 uv_max [[flat]];
    float m_op [[flat]];
    uint clip_id [[flat]];
};

vertex CompositeOut vs_backdrop_composite(
    uint vi [[vertex_id]],
    constant MetalUniforms& u [[buffer(0)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const BackdropUniform* bds [[buffer(3)]]
) {
    BackdropUniform bd = bds[u.extra_idx];
    float2 local_abs = expanded_quad(bd.rect, 1.0, vi);
    float2 world = apply_motion(local_abs, bd.motion_id, motions);
    CompositeOut res;
    res.clip_pos = to_ndc(world, u.inv_viewport);
    res.local_pos = local_abs - (bd.rect.xy + bd.rect.zw * 0.5);
    res.world_pos = world;
    res.screen_uv = saturate(world * u.inv_viewport);
    res.half_sz = bd.rect.zw * 0.5;
    res.radii = bd.radii;
    res.uv_scale = bd.uv_scale;
    res.uv_min = bd.uv_min;
    res.uv_max = bd.uv_max;
    res.m_op = (bd.motion_id == 0u) ? 1.0 : saturate(load_motion(bd.motion_id, motions).params.x);
    res.clip_id = bd.clip_id;
    return res;
}

fragment float4 fs_backdrop_composite(
    CompositeOut input [[stage_in]],
    device const ClipEntry* clips [[buffer(1)]],
    device const MotionSlot* motions [[buffer(2)]],
    texture2d<float, access::sample> src_tex [[texture(0)]],
    sampler linear_samp [[sampler(0)]]
) {
    float cov = saturate(0.5 - sd_rounded_rect(input.local_pos, input.half_sz, input.radii));
    if (cov <= 0.0001) {
        discard_fragment();
    }
    float clip_cov = (input.clip_id == 0u) ? 1.0 : eval_clip(input.world_pos, input.clip_id, clips, motions);
    float mask = cov * clip_cov * input.m_op;
    if (mask <= 0.0001) {
        discard_fragment();
    }
    float2 uv = clamp(input.screen_uv * input.uv_scale, input.uv_min, input.uv_max);
    float4 s = src_tex.sample(linear_samp, uv, level(0.0));
    float n = fract(52.9829189 * fract(dot(floor(input.world_pos), float2(0.06711056, 0.00583715)))) - 0.5;
    float dither = n * (0.6 / 255.0);
    float3 dither_scale = max(2.27 * sqrt(max(s.rgb, float3(0.0001))), float3(0.0004));
    float3 rgb = saturate(s.rgb + dither_scale * dither);
    return float4(rgb, 1.0) * mask;
}
