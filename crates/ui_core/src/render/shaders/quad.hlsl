#include "common.hlsl"

struct VsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    nointerpolation uint instance : TEXCOORD2;
    nointerpolation float alpha : TEXCOORD3;
};

VsOut vs_main(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = (uint)draw.clip.y;
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if ((uint)p.params1.x != 0u) {
        lo = max(lo, p.clip_rect.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, p.clip_rect.xy + max(p.clip_rect.zw, 0.0) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    VsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p)) + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(p.uv.xy, p.uv.zw, uv_t);
    o.instance = instance_id + base;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float2 quad_world_px(GpuPrimitive p, VsOut input) {
    float2 half_size = max(p.bounds.zw, 0.0) * 0.5;
    return input.local_px + p.bounds.xy + half_size;
}

float4 shade_primitive(GpuPrimitive p, VsOut input) {
    uint kind = primitive_kind(p);

    float2 half_size = max(p.bounds.zw, 0.0) * 0.5;

    float4 color;
    if (kind == KYTRIX_KIND_GLYPH) {
        float coverage = glyph_atlas.Sample(atlas_sampler, float3(input.uv, (float)primitive_page(p))).r;
        color = p.color0 * coverage;
    } else if (kind == KYTRIX_KIND_COLOR_GLYPH) {
        float4 texel = color_glyph_atlas.Sample(atlas_sampler, float3(input.uv, (float)primitive_page(p)));
        color = float4(texel.rgb * texel.a, texel.a);
    } else if (kind == KYTRIX_KIND_IMAGE) {
        color = image_atlas.Sample(atlas_sampler, float3(input.uv, (float)primitive_page(p)))
                * p.color0;
    } else if (kind == KYTRIX_KIND_SHADOW) {
        color = p.color0 * analytic_shadow(input.local_px, half_size, p.corner_radius,
                                           p.params0.y);
    } else {
        float d_outer = sd_rounded_rect(input.local_px, half_size, p.corner_radius);
        float coverage = aa_coverage(d_outer);
        uint gradient = (uint)p.params0.z;
        float4 fill = (gradient == KYTRIX_GRADIENT_NONE)
                          ? p.color0
                          : gradient_eval(gradient, input.local_px, half_size,
                                          p.color0, p.color1);
        color = fill * coverage;
        float border = p.params0.x;
        if (border > 0.0) {
            float4 inner_radii = max(p.corner_radius - border, 0.0);
            float2 inner_half = max(half_size - border, 0.0);
            float inner = aa_coverage(sd_rounded_rect(input.local_px, inner_half, inner_radii));
            float ring = max(coverage - inner, 0.0);
            color += (p.color1 - fill * p.color1.a) * ring;
        }
    }
    return color;
}

float4 ps_main(VsOut input) : SV_Target {
    GpuPrimitive p = instances[input.instance];
    float4 color = shade_primitive(p, input);
    color *= clip_mask(quad_world_px(p, input), (uint)p.params1.x, (uint)p.params1.w);
    return apply_gamma(color * input.alpha);
}

float4 ps_quad_clip(VsOut input) : SV_Target {
    GpuPrimitive p = instances[input.instance];
    float4 color = shade_primitive(p, input);
    color *= clip_item_mask(quad_world_px(p, input), (uint)p.params1.x);
    return apply_gamma(color * input.alpha);
}

struct ClipVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    nointerpolation float2 center : TEXCOORD1;
    nointerpolation float2 half_size : TEXCOORD2;
    nointerpolation float4 radii : TEXCOORD3;
    nointerpolation float border : TEXCOORD4;
    nointerpolation float4 color0 : TEXCOORD5;
    nointerpolation float4 color1 : TEXCOORD6;
    nointerpolation uint clip_index : TEXCOORD7;
    nointerpolation float alpha : TEXCOORD8;
};

ClipVsOut vs_quad_clip_interp(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = (uint)draw.clip.y;
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;

    if ((uint)p.params1.x != 0u) {
        lo = max(lo, p.clip_rect.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, p.clip_rect.xy + max(p.clip_rect.zw, 0.0) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    ClipVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p)) + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.center = center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.border = p.params0.x;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.clip_index = (uint)p.params1.x;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float4 ps_quad_clip_interp(ClipVsOut input) : SV_Target {
    float d_outer = sd_rounded_rect(input.local_px, input.half_size, input.radii);
    float coverage = aa_coverage(d_outer);
    float4 color = input.color0 * coverage;
    float border = input.border;
    if (border > 0.0) {
        float4 inner_radii = max(input.radii - border, 0.0);
        float2 inner_half = max(input.half_size - border, 0.0);
        float inner = aa_coverage(sd_rounded_rect(input.local_px, inner_half, inner_radii));
        float ring = max(coverage - inner, 0.0);
        color += (input.color1 - input.color0 * input.color1.a) * ring;
    }
    color *= clip_item_mask(input.local_px + input.center, input.clip_index);
    return apply_gamma(color * input.alpha);
}

struct SolidVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    nointerpolation float2 half_size : TEXCOORD1;
    nointerpolation float4 color : TEXCOORD2;
    nointerpolation float alpha : TEXCOORD3;
};

SolidVsOut vs_quad_solid(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = (uint)draw.clip.y;
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    SolidVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p)) + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.half_size = size * 0.5;
    o.color = p.color0;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float4 ps_quad_solid(SolidVsOut input) : SV_Target {
    float d_outer = sd_rounded_rect(input.local_px, input.half_size, float4(0.0, 0.0, 0.0, 0.0));
    float coverage = aa_coverage(d_outer);
    return apply_gamma(input.color * coverage * input.alpha);
}

struct RoundedVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    nointerpolation float2 half_size : TEXCOORD1;
    nointerpolation float4 radii : TEXCOORD2;
    nointerpolation float border : TEXCOORD3;
    nointerpolation float4 color0 : TEXCOORD4;
    nointerpolation float4 color1 : TEXCOORD5;
    nointerpolation float alpha : TEXCOORD6;
};

RoundedVsOut vs_quad_rounded(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = (uint)draw.clip.y;
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    RoundedVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p)) + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.border = p.params0.x;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float4 ps_quad_rounded(RoundedVsOut input) : SV_Target {
    float d_outer = sd_rounded_rect(input.local_px, input.half_size, input.radii);
    float coverage = aa_coverage(d_outer);
    float4 color = input.color0 * coverage;
    float border = input.border;
    if (border > 0.0) {
        float4 inner_radii = max(input.radii - border, 0.0);
        float2 inner_half = max(input.half_size - border, 0.0);
        float inner = aa_coverage(sd_rounded_rect(input.local_px, inner_half, inner_radii));
        float ring = max(coverage - inner, 0.0);
        color += (input.color1 - input.color0 * input.color1.a) * ring;
    }
    return apply_gamma(color * input.alpha);
}

struct ShadowVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    nointerpolation float2 half_size : TEXCOORD1;
    nointerpolation float4 radii : TEXCOORD2;
    nointerpolation float blur : TEXCOORD3;
    nointerpolation float4 color : TEXCOORD4;
    nointerpolation float alpha : TEXCOORD5;
};

ShadowVsOut vs_quad_shadow(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = (uint)draw.clip.y;
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2((float)(vertex_id & 1u), (float)(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    ShadowVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p)) + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.blur = p.params0.y;
    o.color = p.color0;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float4 ps_quad_shadow(ShadowVsOut input) : SV_Target {
    float4 color = input.color * analytic_shadow(input.local_px, input.half_size,
                                                input.radii, input.blur);
    return apply_gamma(color * input.alpha);
}

struct RunVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    nointerpolation uint run : TEXCOORD2;
    nointerpolation uint quad_index : TEXCOORD3;
    nointerpolation float alpha : TEXCOORD4;
};

RunVsOut vs_run(uint vertex_id : SV_VertexID) {
    uint run_index = (uint)draw.clip.y;
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = (uint)draw.clip.z + gid;
    GlyphQuadData quad = glyph_quad(quad_index);

    float2 corner = float2((float)(corner_bits & 1u), (float)(corner_bits >> 1));
    float2 origin = quad.origin;
    float2 size = max(quad.size, 0.0);
    float2 pad = float2(0.0, 0.0);

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if (run_clip_index != 0u) {
        float4 run_clip = float4(run.clip_lo, run.clip_hi);
        lo = max(lo, run_clip.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, run_clip.xy + max(run_clip.zw, 0.0) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    RunVsOut o;
    o.position = float4(to_ndc(world_px + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(quad.uv_lo, quad.uv_hi, uv_t);
    o.run = run_index;
    o.quad_index = quad_index;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float4 ps_run(RunVsOut input) : SV_Target {
    GpuGlyphRun run = glyph_runs[input.run];
    GlyphQuadData quad = glyph_quad(input.quad_index);

    float2 half_size = max(quad.size, 0.0) * 0.5;
    float2 world_px = input.local_px + quad.origin + half_size;

    float4 color;
    if (quad.color == 0u) {
        float coverage = glyph_atlas.Sample(atlas_sampler, float3(input.uv, (float)quad.page)).r;
        color = float4(run.color_lo, run.color_hi) * coverage;
    } else {
        float4 texel = color_glyph_atlas.Sample(atlas_sampler, float3(input.uv, (float)quad.page));
        color = float4(texel.rgb * texel.a, texel.a);
    }

    color *= clip_mask(world_px, run.meta.x & 0xFFFFu, (run.meta.x >> 16) & 0xFFu);
    return apply_gamma(color * input.alpha);
}

struct RunInterpVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    nointerpolation float2 origin : TEXCOORD2;
    nointerpolation float2 half_size : TEXCOORD3;
    nointerpolation float4 color : TEXCOORD4;
    nointerpolation uint page_color : TEXCOORD5;
    nointerpolation uint clip_index : TEXCOORD6;
    nointerpolation float alpha : TEXCOORD7;
};

RunInterpVsOut vs_run_interp(uint vertex_id : SV_VertexID) {
    uint run_index = (uint)draw.clip.y;
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = (uint)draw.clip.z + gid;
    GlyphQuadData quad = glyph_quad(quad_index);

    float2 corner = float2((float)(corner_bits & 1u), (float)(corner_bits >> 1u));
    float2 origin = quad.origin;
    float2 size = max(quad.size, 0.0);

    float2 lo = origin;
    float2 hi = origin + size;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if (run_clip_index != 0u) {
        float4 run_clip = float4(run.clip_lo, run.clip_hi);
        lo = max(lo, run_clip.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, run_clip.xy + max(run_clip.zw, 0.0) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    RunInterpVsOut o;
    o.position = float4(to_ndc(world_px + frame.params.yz), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(quad.uv_lo, quad.uv_hi, uv_t);
    o.origin = origin;
    o.half_size = size * 0.5;
    o.color = float4(run.color_lo, run.color_hi);
    o.page_color = quad.page | (quad.color << 8);
    o.clip_index = run_clip_index;
    o.alpha = draw.clip.w * palette_alpha();
    return o;
}

float4 ps_run_interp(RunInterpVsOut input) : SV_Target {
    float2 world_px = input.local_px + input.origin + input.half_size;
    uint page = input.page_color & 0xFFu;
    uint color_glyph = (input.page_color >> 8) & 1u;

    float4 color;
    if (color_glyph == 0u) {
        float coverage = glyph_atlas.Sample(atlas_sampler, float3(input.uv, (float)page)).r;
        color = input.color * coverage;
    } else {
        float4 texel = color_glyph_atlas.Sample(atlas_sampler, float3(input.uv, (float)page));
        color = float4(texel.rgb * texel.a, texel.a);
    }

    color *= clip_item_mask(world_px, input.clip_index);
    return apply_gamma(color * input.alpha);
}
