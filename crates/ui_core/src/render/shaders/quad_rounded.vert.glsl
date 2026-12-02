#version 450
#extension GL_GOOGLE_include_directive : require

#include "common.glsl"

layout(location = 0) out vec2 v_local_px;
layout(location = 1) flat out vec2 v_half_size;
layout(location = 2) flat out vec4 v_radii;
layout(location = 3) flat out float v_border;
layout(location = 4) flat out vec4 v_color0;
layout(location = 5) flat out vec4 v_color1;
layout(location = 6) flat out float v_alpha;

void main() {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[uint(gl_InstanceIndex) + base];

    uint vertex_id = uint(gl_VertexIndex);
    vec2 corner = vec2(float(vertex_id & 1u), float(vertex_id >> 1u));
    vec2 origin = p.bounds.xy;
    vec2 size = max(p.bounds.zw, vec2(0.0));
    float pad = p.params0.w;

    vec2 lo = origin - pad;
    vec2 hi = origin + size + pad;
    vec2 world_px = lerp(lo, hi, corner);
    vec2 center = origin + size * 0.5;

    gl_Position = vec4(to_ndc(apply_transform(world_px, primitive_transform(p)) + root.frame.params.yz), 0.0, 1.0);
    v_local_px = world_px - center;
    v_half_size = size * 0.5;
    v_radii = p.corner_radius;
    v_border = p.params0.x;
    v_color0 = p.color0;
    v_color1 = p.color1;
    v_alpha = root.draw.clip.w * palette_alpha();
}
