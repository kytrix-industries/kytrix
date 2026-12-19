#include "common.hlsli"

struct TexQuad {
    float4 rect;
    float4 uv;
    float4 color;
    float4 radii;
    uint4 info;
};

struct TexVsOut {
    float4 clip_pos : SV_Position;
    float2 uv : TEXCOORD0;
    float2 local_pos : TEXCOORD1;
    float2 world_pos : TEXCOORD2;
    nointerpolation uint idx : TEXCOORD3;
    nointerpolation float mask_bias : TEXCOORD4;
};

TexVsOut vs_tex(uint vi : SV_VertexID, uint sv_ii : SV_InstanceID) {
    uint ii = sv_ii + base_instance;
    StructuredBuffer<TexQuad> tex_quads = ResourceDescriptorHeap[data_idx];
    TexQuad q = tex_quads[ii];
    float pad = (q.info.z == 2u) ? 1.0 : 0.0;
    float2 local_abs = expanded_quad(q.rect, pad, vi);
    float2 half_sz = q.rect.zw * 0.5;
    float2 lp = local_abs - (q.rect.xy + half_sz);
    float2 c = (lp + half_sz) / max(q.rect.zw, float2(1.0, 1.0));
    MotionSlot m = load_motion(q.info.y);
    bool is_pure_translate = abs(m.affine_row0.x - 1.0) <= 0.0001
        && abs(m.affine_row0.y) <= 0.0001
        && abs(m.affine_row1.x) <= 0.0001
        && abs(m.affine_row1.y - 1.0) <= 0.0001;
    float2 snapped_world = local_abs + floor(float2(m.affine_row0.z, m.affine_row1.z) + float2(0.5, 0.5));
    float2 world = (q.info.z != 2u && is_pure_translate)
        ? snapped_world
        : apply_motion(local_abs, q.info.y);
    float3 fg_lin = q.color.rgb / max(q.color.a, 1e-5);
    float fg_t = sqrt(saturate(dot(fg_lin, float3(0.2126, 0.7152, 0.0722))));
    TexVsOut res;
    res.clip_pos = to_ndc(world);
    res.uv = lerp(q.uv.xy, q.uv.zw, c);
    res.local_pos = lp;
    res.world_pos = world;
    res.idx = ii;
    res.mask_bias = lerp(0.80, -0.60, fg_t);
    return res;
}

float4 fs_tex(TexVsOut input) : SV_Target0 {
    StructuredBuffer<TexQuad> tex_quads = ResourceDescriptorHeap[data_idx];
    Texture2D<float4> src_tex = ResourceDescriptorHeap[tex_idx];
    TexQuad q = tex_quads[input.idx];
    MotionSlot m = load_motion(q.info.y);
    uint tw = 1u;
    uint th = 1u;
    src_tex.GetDimensions(tw, th);
    float2 half_tex = 0.5 / max(float2(float(tw), float(th)), float2(1.0, 1.0));
    float2 uv_mid = (q.uv.xy + q.uv.zw) * 0.5;
    float2 uv_lo = min(q.uv.xy + half_tex, uv_mid);
    float2 uv_hi = max(q.uv.zw - half_tex, uv_mid);
    float2 uv = (q.info.z != 0u) ? clamp(input.uv, uv_lo, uv_hi) : input.uv;
    float4 s = src_tex.SampleLevel(linear_samp, uv, 0.0);
    float cov = eval_clip(input.world_pos, q.info.x);
    if (q.info.z == 2u) {
        cov *= saturate(0.5 - sd_rounded_rect(input.local_pos, q.rect.zw * 0.5, q.radii));
    }
    float op = m.params.x;
    float4 col = (q.info.z == 2u && m.params.y > 0.5) ? m.color_override : q.color;
    if (q.info.z == 0u) {
        float raw = s.r;
        if (raw <= 0.0001) {
            discard;
        }
        float adj = raw + input.mask_bias * raw * (1.0 - raw);
        float mask = adj * cov;
        if (mask <= 0.0001) {
            discard;
        }
        return col * (op * mask);
    }
    float a = saturate(s.a);
    if (a <= 0.0001 || cov <= 0.0001) {
        discard;
    }
    float4 mul = (q.info.z == 1u)
        ? float4(col.a * op * cov, col.a * op * cov, col.a * op * cov, col.a * op * cov)
        : (col * (op * cov));
    return float4(s.rgb, a) * mul;
}
