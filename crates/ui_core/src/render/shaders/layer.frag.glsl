#version 450
#extension GL_GOOGLE_include_directive : require

#define KYTRIX_LAYER_PUSH 1
#include "common.glsl"
#include "common.frag.glsl"

layout(set = 0, binding = 7) uniform sampler2D layer_target;

layout(set = 1, binding = 9) readonly buffer LayerAlphaTable { vec4 layer_alpha[]; };

layout(location = 0) in vec2 v_uv;
layout(location = 1) in vec2 v_world_px;
layout(location = 0) out vec4 out_color;

float layer_clip(vec2 world_px) {
    uint kind = uint(layer_root.params.w);
    if (kind == 0u) {
        return 1.0;
    }
    if (kind == 1u) {
        vec2 pixel = floor(world_px);
        vec2 lo = layer_root.clip_rect.xy;
        vec2 hi = lo + layer_root.clip_rect.zw;
        if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
            return 0.0;
        }
        return 1.0;
    }
    vec2 half_size = layer_root.clip_rect.zw * 0.5;
    vec2 center = layer_root.clip_rect.xy + half_size;
    return aa_coverage(sd_rounded_rect(world_px - center, half_size, layer_root.clip_radius));
}

void main() {
    vec4 texel = texture(layer_target, v_uv);
    texel *= layer_clip(v_world_px);
    float animated = layer_root.alpha_slot.x > 0.0
        ? layer_alpha[uint(layer_root.alpha_slot.x)].x
        : 1.0;
    out_color = apply_gamma(texel * (layer_root.params.x * animated));
}
