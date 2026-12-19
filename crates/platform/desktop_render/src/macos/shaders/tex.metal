struct TexQuad {
    float4 rect;
    float4 uv;
    float4 color;
    float4 radii;
    uint4 info;
};

struct TexVsOut {
    float4 clip_pos [[position]];
    float2 uv;
    float2 local_pos;
    float2 world_pos;
    float4 color [[flat]];
    uint clip_id [[flat]];
    uint kind [[flat]];
    uint idx [[flat]];
    float mask_bias [[flat]];
};

vertex TexVsOut vs_tex(
    uint vi [[vertex_id]],
    uint sv_ii [[instance_id]],
    constant MetalUniforms& u [[buffer(0)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const TexQuad* tex_quads [[buffer(3)]]
) {
    uint ii = sv_ii + u.base_instance;
    TexQuad q = tex_quads[ii];
    TexVsOut res;
    float op = 1.0;
    float4 col = q.color;
    float2 world = float2(0.0, 0.0);
    float pad = (q.info.z == 2u) ? 1.0 : 0.0;
    float2 local_abs = expanded_quad(q.rect, pad, vi);
    if (q.info.y != 0u) {
        MotionSlot m = load_motion(q.info.y, motions);
        op = m.params.x;
        if (q.info.z == 2u && m.params.y > 0.5) {
            col = m.color_override;
        }
        bool is_pure_translate = abs(m.affine_row0.x - 1.0) <= 0.0001
            && abs(m.affine_row0.y) <= 0.0001
            && abs(m.affine_row1.x) <= 0.0001
            && abs(m.affine_row1.y - 1.0) <= 0.0001;
        float2 snapped_world = local_abs + floor(float2(m.affine_row0.z, m.affine_row1.z) + float2(0.5, 0.5));
        world = (q.info.z != 2u && is_pure_translate)
            ? snapped_world
            : float2(
                m.affine_row0.x * local_abs.x + m.affine_row0.y * local_abs.y + m.affine_row0.z,
                m.affine_row1.x * local_abs.x + m.affine_row1.y * local_abs.y + m.affine_row1.z
            );
    } else {
        world = local_abs;
    }
    if (op <= 0.0001 || q.rect.z <= 0.0 || q.rect.w <= 0.0) {
        res.clip_pos = float4(2.0, 2.0, 2.0, 1.0);
        res.uv = float2(0.0, 0.0);
        res.local_pos = float2(0.0, 0.0);
        res.world_pos = float2(0.0, 0.0);
        res.color = float4(0.0, 0.0, 0.0, 0.0);
        res.clip_id = 0u;
        res.kind = 0u;
        res.idx = ii;
        res.mask_bias = 0.0;
        return res;
    }
    float3 fg_lin = col.rgb / max(col.a, 1e-5);
    float fg_t = sqrt(saturate(dot(fg_lin, float3(0.2126, 0.7152, 0.0722))));
    float2 half_sz = q.rect.zw * 0.5;
    float2 lp = local_abs - (q.rect.xy + half_sz);
    float2 c = (lp + half_sz) / max(q.rect.zw, float2(1.0, 1.0));
    res.clip_pos = to_ndc(world, u.inv_viewport);
    res.uv = mix(q.uv.xy, q.uv.zw, c);
    res.local_pos = lp;
    res.world_pos = world;
    res.color = col * op;
    res.clip_id = q.info.x;
    res.kind = q.info.z;
    res.idx = ii;
    res.mask_bias = mix(0.80, -0.60, fg_t);
    return res;
}

fragment float4 fs_tex(
    TexVsOut input [[stage_in]],
    device const ClipEntry* clips [[buffer(1)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const TexQuad* tex_quads [[buffer(3)]],
    texture2d<float, access::sample> src_tex [[texture(0)]],
    sampler linear_samp [[sampler(0)]]
) {
    if (input.kind == 0u) {
        float raw = src_tex.sample(linear_samp, input.uv, level(0.0)).r;
        if (raw <= 0.0001) {
            discard_fragment();
        }
        float adj = raw + input.mask_bias * raw * (1.0 - raw);
        float cov = (input.clip_id == 0u)
            ? 1.0
            : eval_clip(input.world_pos, input.clip_id, clips, motions);
        float mask = adj * cov;
        if (mask <= 0.0001) {
            discard_fragment();
        }
        return input.color * mask;
    }
    TexQuad q = tex_quads[input.idx];
    uint tw = max(src_tex.get_width(), 1u);
    uint th = max(src_tex.get_height(), 1u);
    float2 half_tex = 0.5 / max(float2(float(tw), float(th)), float2(1.0, 1.0));
    float2 uv_mid = (q.uv.xy + q.uv.zw) * 0.5;
    float2 uv_lo = min(q.uv.xy + half_tex, uv_mid);
    float2 uv_hi = max(q.uv.zw - half_tex, uv_mid);
    float2 uv = clamp(input.uv, uv_lo, uv_hi);
    float4 s = src_tex.sample(linear_samp, uv, level(0.0));
    float cov = (input.clip_id == 0u)
        ? 1.0
        : eval_clip(input.world_pos, input.clip_id, clips, motions);
    if (input.kind == 2u) {
        cov *= saturate(0.5 - sd_rounded_rect(input.local_pos, q.rect.zw * 0.5, q.radii));
    }
    float a = saturate(s.a);
    if (a <= 0.0001 || cov <= 0.0001) {
        discard_fragment();
    }
    float4 mul = (input.kind == 1u)
        ? float4(input.color.a * cov)
        : (input.color * cov);
    return float4(s.rgb, a) * mul;
}
