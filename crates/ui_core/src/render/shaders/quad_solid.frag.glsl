#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"
#include "common.frag.glsl"

layout(location = 0) in vec2 v_local_px;
layout(location = 1) flat in vec2 v_half_size;
layout(location = 2) flat in vec4 v_color;
layout(location = 3) flat in float v_alpha;
layout(location = 0) out vec4 out_color;

void main() {
    float d_outer = sd_rounded_rect(v_local_px, v_half_size, vec4(0.0, 0.0, 0.0, 0.0));
    float coverage = aa_coverage(d_outer);
    out_color = apply_gamma(v_color * coverage * v_alpha);
}
