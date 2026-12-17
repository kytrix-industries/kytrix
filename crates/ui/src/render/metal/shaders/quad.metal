struct EffectQuad {
    float4 rect;
    float4 radii;
    float4 fill_a;
    float4 fill_b;
    float4 border_color;
    float4 shadow_color;
    float border_width;
    float shadow_blur;
    float shadow_spread;
    float gradient_angle;
    float2 shadow_offset;
    uint gradient_kind;
    uint clip_id;
    uint motion_id;
    uint flags;
    uint pad0;
    uint pad1;
};

struct QuadVsOut {
    float4 clip_pos [[position]];
    float2 local_pos;
    float2 world_pos;
    float2 half_sz [[flat]];
    float4 radii [[flat]];
    float4 fill_col [[flat]];
    uint clip_id [[flat]];
    uint flags [[flat]];
    uint idx [[flat]];
};

vertex QuadVsOut vs_quad(
    uint vi [[vertex_id]],
    uint sv_ii [[instance_id]],
    constant MetalUniforms& u [[buffer(0)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const EffectQuad* quads [[buffer(3)]]
) {
    uint ii = sv_ii + u.base_instance;
    EffectQuad q = quads[ii];
    float4 rect = q.rect;
    float op = 1.0;
    bool has_col_ovr = false;
    float4 col_ovr = float4(0.0);
    if (q.motion_id != 0u) {
        MotionSlot m = load_motion(q.motion_id, motions);
        if (m.params.w > 0.5) {
            rect = m.rect_override;
        }
        op = m.params.x;
        has_col_ovr = m.params.y > 0.5;
        col_ovr = m.color_override;
    }
    QuadVsOut res;
    if (op <= 0.0001 || rect.z <= 0.5 || rect.w <= 0.5) {
        res.clip_pos = float4(2.0, 2.0, 2.0, 1.0);
        res.local_pos = float2(0.0, 0.0);
        res.world_pos = float2(0.0, 0.0);
        res.half_sz = float2(0.0, 0.0);
        res.radii = float4(0.0, 0.0, 0.0, 0.0);
        res.fill_col = float4(0.0, 0.0, 0.0, 0.0);
        res.clip_id = 0u;
        res.flags = 0u;
        res.idx = ii;
        return res;
    }
    float pad = (q.flags == 0u)
        ? 1.0
        : max(
            2.0,
            max(q.shadow_blur, 0.0) * 2.5
                + abs(q.shadow_spread)
                + max(abs(q.shadow_offset.x), abs(q.shadow_offset.y))
                + 2.0
        );
    float2 local_abs = expanded_quad(rect, pad, vi);
    float2 world = apply_motion(local_abs, q.motion_id, motions);
    res.clip_pos = to_ndc(world, u.inv_viewport);
    res.local_pos = local_abs - (rect.xy + rect.zw * 0.5);
    res.world_pos = world;
    res.half_sz = rect.zw * 0.5;
    res.radii = q.radii;
    res.fill_col = (has_col_ovr ? col_ovr : q.fill_a) * op;
    res.clip_id = q.clip_id;
    res.flags = q.flags;
    res.idx = ii;
    return res;
}

inline float shadow_coverage(float2 p, float2 half_sz, float4 radii, float blur, float spread) {
    float d = sd_rounded_rect(
        p,
        max(half_sz + float2(spread, spread), float2(0.5, 0.5)),
        max(radii + float4(spread, spread, spread, spread), float4(0.0, 0.0, 0.0, 0.0))
    );
    if (blur <= 0.5) {
        return saturate(0.5 - d);
    }
    float x = d / (max(blur * 0.5, 0.5) * 1.41421356);
    float a = abs(x);
    float t = 1.0 / (1.0 + 0.3275911 * a);
    float erf = sign(x)
        * (1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * exp(-a * a));
    return saturate(0.5 * (1.0 - erf));
}

inline float4 over_premul(float4 src, float4 dst) {
    return src + dst * (1.0 - src.a);
}

fragment float4 fs_quad(
    QuadVsOut input [[stage_in]],
    device const ClipEntry* clips [[buffer(1)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const EffectQuad* quads [[buffer(3)]]
) {
    float2 half_sz = input.half_sz;
    float outer_cov = saturate(0.5 - sd_rounded_rect(input.local_pos, half_sz, input.radii));
    if (input.flags == 0u) {
        if (outer_cov <= 0.0001) {
            discard_fragment();
        }
        float clip_cov = (input.clip_id == 0u)
            ? 1.0
            : eval_clip(input.world_pos, input.clip_id, clips, motions);
        float4 res = input.fill_col * (outer_cov * clip_cov);
        if (res.a <= 0.0001) {
            discard_fragment();
        }
        return res;
    }
    EffectQuad q = quads[input.idx];
    float4 rect = q.rect;
    float m_op = 1.0;
    bool has_col_ovr = false;
    bool has_bdr_ovr = false;
    float4 col_ovr = float4(0.0);
    float4 bdr_ovr = float4(0.0);
    if (q.motion_id != 0u) {
        MotionSlot m = load_motion(q.motion_id, motions);
        if (m.params.w > 0.5) {
            rect = m.rect_override;
        }
        m_op = m.params.x;
        has_col_ovr = m.params.y > 0.5;
        has_bdr_ovr = m.params.z > 0.5;
        col_ovr = m.color_override;
        bdr_ovr = m.border_override;
    }
    if (rect.z <= 0.5 || rect.w <= 0.5) {
        discard_fragment();
    }
    float clip_cov = (q.clip_id == 0u)
        ? 1.0
        : eval_clip(input.world_pos, q.clip_id, clips, motions);
    if (clip_cov <= 0.0001) {
        discard_fragment();
    }
    float4 accum = float4(0.0, 0.0, 0.0, 0.0);
    if (q.shadow_color.a > 0.0001) {
        float sc = shadow_coverage(
            input.local_pos - q.shadow_offset,
            half_sz,
            q.radii,
            q.shadow_blur,
            q.shadow_spread
        );
        if (sc > 0.0001) {
            accum = q.shadow_color * sc;
        }
    }
    if (outer_cov > 0.0001) {
        float4 fill_col = q.fill_a;
        if (q.gradient_kind == 1u || q.gradient_kind == 2u) {
            float t = (q.gradient_kind == 1u)
                ? saturate((input.local_pos.x + half_sz.x) / max(rect.z, 1.0))
                : saturate((input.local_pos.y + half_sz.y) / max(rect.w, 1.0));
            float4 bg = mix(q.fill_a, q.fill_b, t);
            float3 delta = (bg - (q.fill_a + q.fill_b) * 0.5).rgb;
            float4 tinted = float4(
                clamp(col_ovr.rgb + delta, float3(0.0, 0.0, 0.0), col_ovr.aaa),
                col_ovr.a
            );
            fill_col = has_col_ovr ? tinted : bg;
        } else if (has_col_ovr) {
            fill_col = col_ovr;
        } else if (q.gradient_kind == 3u) {
            float rt = saturate(
                length((input.local_pos - float2(0.0, -half_sz.y * 0.35)) / max(half_sz, float2(1.0, 1.0))) * 0.85
            );
            fill_col = mix(q.fill_a, q.fill_b, rt * rt * (3.0 - 2.0 * rt));
        }
        if (q.border_width > 0.0 && (q.border_color.a > 0.0001 || has_bdr_ovr)) {
            float ic = saturate(
                0.5 - sd_rounded_rect(
                    input.local_pos,
                    max(half_sz - float2(q.border_width, q.border_width), float2(0.0, 0.0)),
                    max(q.radii - float4(q.border_width, q.border_width, q.border_width, q.border_width), float4(0.0, 0.0, 0.0, 0.0))
                )
            );
            float bc = max(outer_cov - ic, 0.0);
            float4 bcol = has_bdr_ovr ? bdr_ovr : q.border_color;
            float4 surf = fill_col * ic + over_premul(bcol, fill_col) * bc;
            if (surf.a > 0.0001) {
                accum = over_premul(surf, accum);
            }
        } else if (fill_col.a > 0.0001) {
            accum = over_premul(fill_col * outer_cov, accum);
        }
    }
    float4 final_col = accum * (clip_cov * m_op);
    if (final_col.a <= 0.0001) {
        discard_fragment();
    }
    return final_col;
}
