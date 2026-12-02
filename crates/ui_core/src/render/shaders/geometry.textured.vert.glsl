#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"

layout(location = 0) in vec2 position;
layout(location = 1) in vec2 uv;
layout(location = 0) out vec2 v_world_px;
layout(location = 1) out vec2 v_uv;
layout(location = 3) flat out float v_alpha;

void main() {
    v_world_px = geometry_world(position);
    v_uv = uv;
    v_alpha = root.draw.clip.w * palette_alpha();
    gl_Position = vec4(to_ndc(v_world_px + root.frame.params.yz), 0.0, 1.0);
}
