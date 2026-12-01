#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"
#include "common.frag.glsl"

layout(location = 0) in vec2 v_local_px;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in vec2 v_origin;
layout(location = 3) flat in vec2 v_half_size;
layout(location = 4) flat in vec4 v_color;
layout(location = 5) flat in uint v_page_color;
layout(location = 6) flat in uint v_clip_index;
layout(location = 7) flat in float v_alpha;
layout(location = 0) out vec4 out_color;

void main() {
    vec2 world_px = v_local_px + v_origin + v_half_size;
    uint page = v_page_color & 0xFFu;
    uint color_glyph = (v_page_color >> 8) & 1u;

    vec4 color;
    if (color_glyph == 0u) {
        float coverage = texture(glyph_atlas, vec3(v_uv, float(page))).r;
        color = v_color * coverage;
    } else {
        vec4 texel = texture(color_glyph_atlas, vec3(v_uv, float(page)));
        color = vec4(texel.rgb * texel.a, texel.a);
    }

    color *= clip_item_mask(world_px, v_clip_index);
    out_color = apply_gamma(color * v_alpha);
}
