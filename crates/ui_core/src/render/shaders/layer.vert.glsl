#version 450
#extension GL_GOOGLE_include_directive : require

#define KYTRIX_LAYER_PUSH 1
#include "common.glsl"

layout(location = 0) out vec2 v_uv;
layout(location = 1) out vec2 v_world_px;

void main() {
    vec2 corner = vec2(float(gl_VertexIndex & 1u), float(gl_VertexIndex >> 1u));
    vec2 device_px = mix(layer_root.rect.xy, layer_root.rect.zw, corner) * layer_root.transform.zw
                     + layer_root.transform.xy;

    gl_Position = vec4(to_ndc(device_px), 0.0, 1.0);
    v_uv = corner;
    v_world_px = device_px;
}
