#include "common.hlsl"

struct LayerUniform {
    float4 rect;
    float4 params;
};

cbuffer Layer : register(b1) { LayerUniform layer; };

Texture2D<float4> layer_target : register(t7);

struct LayerVsOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

LayerVsOut vs_layer(uint vertex_id : SV_VertexID) {
    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float2 device_px = lerp(layer.rect.xy, layer.rect.zw, corner);

    LayerVsOut o;
    o.position = float4(to_ndc(device_px), 0.0, 1.0);
    o.uv = corner;
    return o;
}

float4 ps_layer(LayerVsOut input) : SV_Target {
    float4 texel = layer_target.Sample(atlas_sampler, input.uv);
    return apply_gamma(texel * layer.params.x);
}
