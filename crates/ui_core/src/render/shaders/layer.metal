#include "common.metal"

struct LayerUniform {
    float4 rect;
    float4 params;
    float4 clip_rect;
    float4 clip_radius;
    float4 transform;
    float4 alpha_slot;
};

struct LayerVsOut {
    float4 position [[position]];
    float2 uv;
    float2 world_px;
};

inline float4 layer_transform(constant LayerUniform& layer,
                              device const float4* layer_transform_table) {
    float slot = layer.alpha_slot.y;
    if (slot > 0.0f) {
        return layer_transform_table[uint(slot)];
    }
    return layer.transform;
}

vertex LayerVsOut vs_layer(uint vertex_id [[vertex_id]],
                           constant LayerUniform& layer [[buffer(5)]],
                           device const float4* layer_transform_table [[buffer(11)]],
                           constant RootUniform& root [[buffer(2)]]) {
    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1u));
    float4 xform = layer_transform(layer, layer_transform_table);
    float2 device_px = mix(layer.rect.xy, layer.rect.zw, corner) * xform.zw + xform.xy;

    LayerVsOut o;
    o.position = float4(to_ndc(device_px, root.frame), 0.0, 1.0);
    o.uv = corner;
    o.world_px = device_px;
    return o;
}

inline float layer_clip(float2 world_px, constant LayerUniform& layer) {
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

fragment float4 ps_layer(LayerVsOut in [[stage_in]],
                         constant LayerUniform& layer [[buffer(5)]],
                         device const float4* layer_alpha [[buffer(6)]],
                         texture2d<float> layer_target [[texture(3)]],
                         sampler atlas_sampler [[sampler(0)]]) {
    float4 texel = layer_target.sample(atlas_sampler, in.uv);
    texel *= layer_clip(in.world_px, layer);
    float animated = layer.alpha_slot.x > 0.0f ? layer_alpha[uint(layer.alpha_slot.x)].x : 1.0f;
    return apply_gamma(texel * (layer.params.x * animated));
}
