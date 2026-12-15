#include "common.hlsli"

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
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

FullscreenOut vs_fullscreen(uint vi : SV_VertexID) {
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

BackdropUniform load_bd() {
    StructuredBuffer<BackdropUniform> bds = ResourceDescriptorHeap[data_idx];
    return bds[extra_idx];
}

float4 sample_clamped(Texture2D<float4> src_tex, BackdropUniform bd, float2 uv) {
    return src_tex.SampleLevel(linear_samp, clamp(uv, bd.uv_min, bd.uv_max), 0.0);
}

float4 fs_kawase_down(FullscreenOut input) : SV_Target0 {
    BackdropUniform bd = load_bd();
    Texture2D<float4> src_tex = ResourceDescriptorHeap[tex_idx];
    float2 base_uv = input.uv * bd.uv_scale;
    float2 o = bd.texel_offset;
    return (sample_clamped(src_tex, bd, base_uv) * 4.0
        + sample_clamped(src_tex, bd, base_uv + float2(-o.x, -o.y))
        + sample_clamped(src_tex, bd, base_uv + float2(o.x, -o.y))
        + sample_clamped(src_tex, bd, base_uv + float2(-o.x, o.y))
        + sample_clamped(src_tex, bd, base_uv + float2(o.x, o.y))) * 0.125;
}

float4 fs_layer(FullscreenOut input) : SV_Target0 {
    BackdropUniform bd = load_bd();
    Texture2D<float4> src_tex = ResourceDescriptorHeap[tex_idx];
    return sample_clamped(src_tex, bd, input.uv * bd.uv_scale) * saturate(bd.texel_offset.x);
}

struct CompositeOut {
    float4 clip_pos : SV_Position;
    float2 local_pos : TEXCOORD0;
    float2 world_pos : TEXCOORD1;
    float2 screen_uv : TEXCOORD2;
};

CompositeOut vs_backdrop_composite(uint vi : SV_VertexID) {
    BackdropUniform bd = load_bd();
    float2 local_abs = expanded_quad(bd.rect, 1.0, vi);
    float2 world = apply_motion(local_abs, bd.motion_id);
    CompositeOut res;
    res.clip_pos = to_ndc(world);
    res.local_pos = local_abs - (bd.rect.xy + bd.rect.zw * 0.5);
    res.world_pos = world;
    res.screen_uv = saturate(world * inv_viewport);
    return res;
}

float linear_to_srgb_ch(float c) {
    float x = saturate(c);
    if (x <= 0.0031308) {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

float3 linear_to_srgb(float3 c) {
    return float3(
        linear_to_srgb_ch(c.x),
        linear_to_srgb_ch(c.y),
        linear_to_srgb_ch(c.z)
    );
}

float srgb_to_linear_ch(float c) {
    float x = saturate(c);
    if (x <= 0.04045) {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

float3 srgb_to_linear(float3 c) {
    return float3(
        srgb_to_linear_ch(c.x),
        srgb_to_linear_ch(c.y),
        srgb_to_linear_ch(c.z)
    );
}

float4 fs_backdrop_composite(CompositeOut input) : SV_Target0 {
    BackdropUniform bd = load_bd();
    float cov = saturate(0.5 - sd_rounded_rect(input.local_pos, bd.rect.zw * 0.5, bd.radii));
    if (cov <= 0.0001) {
        discard;
    }
    MotionSlot m = load_motion(bd.motion_id);
    float mask = cov * eval_clip(input.world_pos, bd.clip_id) * saturate(m.params.x);
    if (mask <= 0.0001) {
        discard;
    }
    Texture2D<float4> src_tex = ResourceDescriptorHeap[tex_idx];
    float4 s = sample_clamped(src_tex, bd, input.screen_uv * bd.uv_scale);
    float n = frac(sin(dot(floor(input.world_pos), float2(12.9898, 78.233))) * 43758.5453) - 0.5;
    float dither = n * (0.6 / 255.0);
    float3 srgb = saturate(linear_to_srgb(s.rgb) + float3(dither, dither, dither));
    float3 rgb = srgb_to_linear(srgb);
    return float4(rgb, 1.0) * mask;
}
