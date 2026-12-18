#include "common.hlsli"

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
    float4 clip_pos : SV_Position;
    float2 local_pos : TEXCOORD0;
    float2 world_pos : TEXCOORD1;
    nointerpolation uint idx : TEXCOORD2;
};

QuadVsOut vs_quad(uint vi : SV_VertexID, uint sv_ii : SV_InstanceID) {
    uint ii = sv_ii + base_instance;
    StructuredBuffer<EffectQuad> quads = ResourceDescriptorHeap[data_idx];
    EffectQuad q = quads[ii];
    MotionSlot m = load_motion(q.motion_id);
    float4 rect = (m.params.w > 0.5) ? m.rect_override : q.rect;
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
    float2 world = apply_motion(local_abs, q.motion_id);
    QuadVsOut res;
    res.clip_pos = to_ndc(world);
    res.local_pos = local_abs - (rect.xy + rect.zw * 0.5);
    res.world_pos = world;
    res.idx = ii;
    return res;
}

float shadow_coverage(float2 p, float2 half_sz, float4 radii, float blur, float spread) {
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

float4 over_premul(float4 src, float4 dst) {
    return src + dst * (1.0 - src.a);
}

float4 fs_quad(QuadVsOut input) : SV_Target0 {
    StructuredBuffer<EffectQuad> quads = ResourceDescriptorHeap[data_idx];
    EffectQuad q = quads[input.idx];
    MotionSlot m = load_motion(q.motion_id);
    float4 rect = (m.params.w > 0.5) ? m.rect_override : q.rect;
    if (rect.z <= 0.5 || rect.w <= 0.5) {
        discard;
    }
    float2 half_sz = rect.zw * 0.5;
    float clip_cov = eval_clip(input.world_pos, q.clip_id);
    if (clip_cov <= 0.0001) {
        discard;
    }
    float outer_cov = saturate(0.5 - sd_rounded_rect(input.local_pos, half_sz, q.radii));
    if (q.flags == 0u) {
        float4 col = (m.params.y > 0.5) ? m.color_override : q.fill_a;
        float4 res = col * (outer_cov * clip_cov * m.params.x);
        if (res.a <= 0.0001) {
            discard;
        }
        return res;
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
            float4 bg = lerp(q.fill_a, q.fill_b, t);
            float3 delta = (bg - (q.fill_a + q.fill_b) * 0.5).rgb;
            float4 tinted = float4(
                clamp(m.color_override.rgb + delta, float3(0.0, 0.0, 0.0), m.color_override.aaa),
                m.color_override.a
            );
            fill_col = (m.params.y > 0.5) ? tinted : bg;
        } else if (m.params.y > 0.5) {
            fill_col = m.color_override;
        } else if (q.gradient_kind == 3u) {
            float rt = saturate(
                length((input.local_pos - float2(0.0, -half_sz.y * 0.35)) / max(half_sz, float2(1.0, 1.0))) * 0.85
            );
            fill_col = lerp(q.fill_a, q.fill_b, rt * rt * (3.0 - 2.0 * rt));
        }
        if (q.border_width > 0.0 && (q.border_color.a > 0.0001 || m.params.z > 0.5)) {
            float ic = saturate(
                0.5 - sd_rounded_rect(
                    input.local_pos,
                    max(half_sz - float2(q.border_width, q.border_width), float2(0.0, 0.0)),
                    max(q.radii - float4(q.border_width, q.border_width, q.border_width, q.border_width), float4(0.0, 0.0, 0.0, 0.0))
                )
            );
            float bc = max(outer_cov - ic, 0.0);
            float4 bcol = (m.params.z > 0.5) ? m.border_override : q.border_color;
            float4 surf = fill_col * ic + over_premul(bcol, fill_col) * bc;
            if (surf.a > 0.0001) {
                accum = over_premul(surf, accum);
            }
        } else if (fill_col.a > 0.0001) {
            accum = over_premul(fill_col * outer_cov, accum);
        }
    }
    float4 final_col = accum * (clip_cov * m.params.x);
    if (final_col.a <= 0.0001) {
        discard;
    }
    return final_col;
}
