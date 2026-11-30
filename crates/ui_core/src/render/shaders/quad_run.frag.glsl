#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"
#include "common.frag.glsl"

layout(location = 0) in vec2 v_local_px;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in uint v_run;
layout(location = 3) flat in uint v_quad_index;
layout(location = 4) flat in float v_alpha;
layout(location = 0) out vec4 out_color;

void main() {
    GpuGlyphRun run = glyph_runs[v_run];
    GlyphQuadData quad = glyph_quad(v_quad_index);

    vec2 half_size = max(quad.size, vec2(0.0)) * 0.5;
    vec2 world_px = v_local_px + quad.origin + half_size;

    vec4 color;
    if (quad.color == 0u) {
        float coverage = texture(glyph_atlas, vec3(v_uv, float(quad.page))).r;
        color = vec4(run.color_lo, run.color_hi) * coverage;
    } else {
        vec4 texel = texture(color_glyph_atlas, vec3(v_uv, float(quad.page)));
        color = vec4(texel.rgb * texel.a, texel.a);
    }

    color *= clip_mask(world_px, run.meta.x & 0xFFFFu, (run.meta.x >> 16) & 0xFFu);
    out_color = apply_gamma(color * v_alpha);
}
