#version 450
#extension GL_GOOGLE_include_directive : require

#define KYTRIX_LAYER_PUSH 1
#include "common.glsl"

layout(set = 1, binding = 10) readonly buffer LayerTransformTable { vec4 layer_transform_table[]; };

layout(location = 0) out vec2 v_uv;
layout(location = 1) out vec2 v_world_px;

vec4 layer_transform() {
    float slot = layer_root.alpha_slot.y;
    if (slot > 0.0) {
        return layer_transform_table[uint(slot)];
    }
    return layer_root.transform;
}

void main() {
    vec2 corner = vec2(float(gl_VertexIndex & 1u), float(gl_VertexIndex >> 1u));
    vec4 xform = layer_transform();
    vec2 device_px = mix(layer_root.rect.xy, layer_root.rect.zw, corner) * xform.zw + xform.xy;

    gl_Position = vec4(to_ndc(device_px), 0.0, 1.0);
    v_uv = corner;
    v_world_px = device_px;
}
