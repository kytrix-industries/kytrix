#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"
#include "common.frag.glsl"

layout(location = 0) in vec2 v_local_px;
layout(location = 1) flat in vec2 v_half_size;
layout(location = 2) flat in vec4 v_radii;
layout(location = 3) flat in float v_blur;
layout(location = 4) flat in vec4 v_color;
layout(location = 5) flat in float v_alpha;
layout(location = 0) out vec4 out_color;

void main() {
    vec4 color = v_color * analytic_shadow(v_local_px, v_half_size, v_radii, v_blur);
    out_color = apply_gamma(color * v_alpha);
}
