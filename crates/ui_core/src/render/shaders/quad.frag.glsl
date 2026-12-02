#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"
#include "common.frag.glsl"

layout(location = 0) in vec2 v_local_px;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in uint v_instance;
layout(location = 3) flat in float v_alpha;
layout(location = 0) out vec4 out_color;

void main() {
    GpuPrimitive p = instances[v_instance];
    vec2 frag = gl_FragCoord.xy;
    vec4 color = shade_primitive(p, v_local_px, v_uv, frag);
    color *= clip_mask(quad_world_px(p, v_local_px), uint(p.params1.x), uint(p.params1.w), frag);
    out_color = apply_gamma(color * v_alpha);
}
