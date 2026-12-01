#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"
#include "common.frag.glsl"

layout(location = 0) in vec2 v_local_px;
layout(location = 1) flat in vec2 v_center;
layout(location = 2) flat in vec2 v_half_size;
layout(location = 3) flat in vec4 v_radii;
layout(location = 4) flat in float v_border;
layout(location = 5) flat in vec4 v_color0;
layout(location = 6) flat in vec4 v_color1;
layout(location = 7) flat in uint v_clip_index;
layout(location = 8) flat in float v_alpha;
layout(location = 0) out vec4 out_color;

void main() {
    float d_outer = sd_rounded_rect(v_local_px, v_half_size, v_radii);
    float coverage = aa_coverage(d_outer);
    vec4 color = v_color0 * coverage;
    float border = v_border;
    if (border > 0.0) {
        vec4 inner_radii = max(v_radii - border, vec4(0.0));
        vec2 inner_half = max(v_half_size - border, vec2(0.0));
        float inner = aa_coverage(sd_rounded_rect(v_local_px, inner_half, inner_radii));
        float ring = max(coverage - inner, 0.0);
        color += (v_color1 - v_color0 * v_color1.a) * ring;
    }
    color *= clip_item_mask(v_local_px + v_center, v_clip_index);
    out_color = apply_gamma(color * v_alpha);
}
