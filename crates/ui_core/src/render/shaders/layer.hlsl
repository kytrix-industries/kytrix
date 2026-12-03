#include "common.hlsl"

struct LayerUniform {
    float4 rect;
    float4 params;
    float4 clip_rect;
    float4 clip_radius;
    float4 transform;
    float4 alpha_slot;
};

cbuffer Layer : register(b1) { LayerUniform layer; };

Texture2D<float4> layer_target : register(t8);

StructuredBuffer<float4> layer_alpha_table : register(t10);

StructuredBuffer<float4> layer_transform_table : register(t11);

struct LayerVsOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float2 world_px : TEXCOORD1;
};

float4 layer_transform() {
    float slot = layer.alpha_slot.y;
    if (slot > 0.0) {
        return layer_transform_table[(uint)slot];
    }
    return layer.transform;
}

LayerVsOut vs_layer(uint vertex_id : SV_VertexID) {
    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float4 xform = layer_transform();
    float2 device_px = lerp(layer.rect.xy, layer.rect.zw, corner) * xform.zw + xform.xy;

    LayerVsOut o;
    o.position = float4(to_ndc(device_px), 0.0, 1.0);
    o.uv = corner;
    o.world_px = device_px;
    return o;
}

float layer_clip(float2 world_px) {
    uint kind = (uint)layer.params.w;
    if (kind == 0u) {
        return 1.0;
    }
    if (kind == 1u) {
        float2 pixel = floor(world_px);
        float2 lo = layer.clip_rect.xy;
        float2 hi = lo + layer.clip_rect.zw;
        if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
            return 0.0;
        }
        return 1.0;
    }
    float2 half_size = layer.clip_rect.zw * 0.5;
    float2 center = layer.clip_rect.xy + half_size;
    return aa_coverage(sd_rounded_rect(world_px - center, half_size, layer.clip_radius));
}

float4 ps_layer(LayerVsOut input) : SV_Target {
    float4 texel = layer_target.Sample(atlas_sampler, input.uv);
    texel *= layer_clip(input.world_px);
    float animated = layer.alpha_slot.x > 0.0 ? layer_alpha_table[(uint)layer.alpha_slot.x].x : 1.0;
    return apply_gamma(texel * (layer.params.x * animated));
}
