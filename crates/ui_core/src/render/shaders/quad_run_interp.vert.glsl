#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"

layout(location = 0) out vec2 v_local_px;
layout(location = 1) out vec2 v_uv;
layout(location = 2) flat out vec2 v_origin;
layout(location = 3) flat out vec2 v_half_size;
layout(location = 4) flat out vec4 v_color;
layout(location = 5) flat out uint v_page_color;
layout(location = 6) flat out uint v_clip_index;
layout(location = 7) flat out float v_alpha;

void main() {
    uint run_index = uint(root.draw.clip.y);
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint vertex_id = uint(gl_VertexIndex);
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = uint(root.draw.clip.z) + gid;
    GlyphQuadData quad = glyph_quad(quad_index);

    vec2 corner = vec2(float(corner_bits & 1u), float(corner_bits >> 1u));
    vec2 origin = quad.origin;
    vec2 size = max(quad.size, vec2(0.0));

    vec2 lo = origin;
    vec2 hi = origin + size;
    vec2 full_lo = lo;
    vec2 full_hi = hi;

    if (run_clip_index != 0u) {
        vec4 run_clip = vec4(run.clip_lo, run.clip_hi);
        lo = max(lo, run_clip.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, run_clip.xy + max(run_clip.zw, vec2(0.0)) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    vec2 world_px = lerp(lo, hi, corner);
    vec2 center = origin + size * 0.5;
    vec2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, vec2(1e-6));

    gl_Position = vec4(to_ndc(world_px + root.frame.params.yz), 0.0, 1.0);
    v_local_px = world_px - center;
    v_uv = lerp(quad.uv_lo, quad.uv_hi, uv_t);
    v_origin = origin;
    v_half_size = size * 0.5;
    v_color = vec4(run.color_lo, run.color_hi);
    v_page_color = quad.page | (quad.color << 8);
    v_clip_index = run_clip_index;
    v_alpha = root.draw.clip.w * palette_alpha();
}
