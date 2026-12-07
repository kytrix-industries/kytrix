#include "common.slang"

#if defined(KYTRIX_VULKAN)
[[vk::push_constant]] ConstantBuffer<LayerPush> root;
[[vk::binding(7, 0)]] Sampler2D layer_target;
[[vk::binding(9, 1)]] StructuredBuffer<float4> layer_alpha_table;
[[vk::binding(10, 1)]] StructuredBuffer<float4> layer_transform_table;
float4 sample_layer_target(float2 uv) { return layer_target.Sample(uv); }
#elif defined(KYTRIX_METAL)
ConstantBuffer<LayerPush> root : register(b2);
Texture2D<float4> layer_target : register(t3);
StructuredBuffer<float4> layer_alpha_table : register(t6);
StructuredBuffer<float4> layer_transform_table : register(t11);
SamplerState atlas_sampler : register(s0);
float4 sample_layer_target(float2 uv) { return layer_target.Sample(atlas_sampler, uv); }
#else
ConstantBuffer<LayerPush> root : register(b0);
Texture2D<float4> layer_target : register(t8);
StructuredBuffer<float4> layer_alpha_table : register(t10);
StructuredBuffer<float4> layer_transform_table : register(t11);
SamplerState atlas_sampler : register(s0);
float4 sample_layer_target(float2 uv) { return layer_target.Sample(atlas_sampler, uv); }
#endif

struct LayerVsOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float2 world_px : TEXCOORD1;
};

float4 layer_transform(LayerPush root, StructuredBuffer<float4> layer_transform_table) {
    float slot = root.layer.alpha_slot.y;
    if (slot > 0.0) {
        return layer_transform_table[uint(slot)];
    }
    return root.layer.transform;
}

float layer_clip(float2 world_px, LayerUniform layer) {
    uint kind = uint(layer.params.w);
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

[shader("vertex")]
LayerVsOut vs_layer(uint vertex_id : SV_VertexID) {
    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1));
    float4 xform = layer_transform(root, layer_transform_table);
    float2 device_px = mix2(root.layer.rect.xy, root.layer.rect.zw, corner.x) * xform.zw + xform.xy;
    device_px.y = mix2(root.layer.rect.xy, root.layer.rect.zw, corner.y).y * xform.w + xform.y;

    LayerVsOut o;
    o.position = float4(to_ndc(device_px, root.frame), 0.0, 1.0);
    o.uv = corner;
    o.world_px = device_px;
    return o;
}

[shader("fragment")]
float4 ps_layer(LayerVsOut input) : SV_Target {
    float4 texel = sample_layer_target(input.uv);
    texel *= layer_clip(input.world_px, root.layer);
    float animated = root.layer.alpha_slot.x > 0.0
                         ? layer_alpha_table[uint(root.layer.alpha_slot.x)].x
                         : 1.0;
    return apply_gamma(texel * (root.layer.params.x * animated));
}
