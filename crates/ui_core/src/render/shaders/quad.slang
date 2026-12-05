#include "common.slang"

#if defined(KYTRIX_VULKAN)
[[vk::push_constant]] ConstantBuffer<RootUniform> root;
[[vk::binding(0, 0)]] StructuredBuffer<GpuPrimitive> instances;
[[vk::binding(1, 0)]] StructuredBuffer<ClipEntry> clips;
[[vk::binding(2, 0)]] StructuredBuffer<GpuGlyphRun> glyph_runs;
[[vk::binding(3, 0)]] StructuredBuffer<GpuGlyphQuad> glyph_quads;
[[vk::binding(7, 0)]] StructuredBuffer<float4> transform_palette;
[[vk::binding(8, 0)]] StructuredBuffer<float4> effect_alpha;
[[vk::binding(4, 0)]] Sampler2DArray glyph_atlas;
[[vk::binding(5, 0)]] Sampler2DArray image_atlas;
[[vk::binding(6, 0)]] Sampler2DArray color_glyph_atlas;
float sample_glyph(float2 uv, uint page) { return glyph_atlas.Sample(float3(uv, float(page))).r; }
float4 sample_image(float2 uv, uint page) { return image_atlas.Sample(float3(uv, float(page))); }
float4 sample_color_glyph(float2 uv, uint page) { return color_glyph_atlas.Sample(float3(uv, float(page))); }
#elif defined(KYTRIX_METAL)
ConstantBuffer<RootUniform> root : register(b2);
StructuredBuffer<GpuPrimitive> instances : register(t0);
StructuredBuffer<ClipEntry> clips : register(t1);
StructuredBuffer<GpuGlyphRun> glyph_runs : register(t3);
StructuredBuffer<GpuGlyphQuad> glyph_quads : register(t4);
StructuredBuffer<float4> transform_palette : register(t5);
StructuredBuffer<float4> effect_alpha : register(t9);
Texture2DArray<float> glyph_atlas : register(t0);
Texture2DArray<float4> image_atlas : register(t1);
Texture2DArray<float4> color_glyph_atlas : register(t2);
SamplerState atlas_sampler : register(s0);
float sample_glyph(float2 uv, uint page) { return glyph_atlas.Sample(atlas_sampler, float3(uv, float(page))).r; }
float4 sample_image(float2 uv, uint page) { return image_atlas.Sample(atlas_sampler, float3(uv, float(page))); }
float4 sample_color_glyph(float2 uv, uint page) { return color_glyph_atlas.Sample(atlas_sampler, float3(uv, float(page))); }
#else
ConstantBuffer<RootUniform> root : register(b0);
StructuredBuffer<GpuPrimitive> instances : register(t0);
StructuredBuffer<ClipEntry> clips : register(t1);
StructuredBuffer<GpuGlyphRun> glyph_runs : register(t2);
StructuredBuffer<GpuGlyphQuad> glyph_quads : register(t3);
StructuredBuffer<float4> transform_palette : register(t4);
StructuredBuffer<float4> effect_alpha : register(t9);
Texture2DArray<float> glyph_atlas : register(t5);
Texture2DArray<float4> image_atlas : register(t6);
Texture2DArray<float4> color_glyph_atlas : register(t7);
SamplerState atlas_sampler : register(s0);
float sample_glyph(float2 uv, uint page) { return glyph_atlas.Sample(atlas_sampler, float3(uv, float(page))).r; }
float4 sample_image(float2 uv, uint page) { return image_atlas.Sample(atlas_sampler, float3(uv, float(page))); }
float4 sample_color_glyph(float2 uv, uint page) { return color_glyph_atlas.Sample(atlas_sampler, float3(uv, float(page))); }
#endif

struct VsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    nointerpolation uint instance : TEXCOORD2;
    nointerpolation float alpha : TEXCOORD3;
};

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

struct SolidVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    nointerpolation float2 half_size : TEXCOORD1;
    nointerpolation float4 color : TEXCOORD2;
    nointerpolation float alpha : TEXCOORD3;
};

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

struct ShadowVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    nointerpolation float2 half_size : TEXCOORD1;
    nointerpolation float4 radii : TEXCOORD2;
    nointerpolation float blur : TEXCOORD3;
    nointerpolation float4 color : TEXCOORD4;
    nointerpolation float alpha : TEXCOORD5;
};

struct RunVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    nointerpolation uint run : TEXCOORD2;
    nointerpolation uint quad_index : TEXCOORD3;
    nointerpolation float alpha : TEXCOORD4;
};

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

[shader("vertex")]
VsOut vs_main(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, float2(0.0, 0.0));
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if (uint(p.params1.x) != 0u) {
        lo = max(lo, p.clip_rect.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, p.clip_rect.xy + max(p.clip_rect.zw, float2(0.0, 0.0)) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    VsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) +
                                   root.frame.params.yz,
                               root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(p.uv.xy, p.uv.zw, uv_t);
    o.instance = instance_id + base;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

float2 quad_world_px(GpuPrimitive p, VsOut input) {
    float2 half_size = max(p.bounds.zw, float2(0.0, 0.0)) * 0.5;
    return input.local_px + p.bounds.xy + half_size;
}

float4 shade_primitive(GpuPrimitive p, VsOut input, float2 frag) {
    uint kind = primitive_kind(p);
    float2 half_size = max(p.bounds.zw, float2(0.0, 0.0)) * 0.5;

    float4 color;
    if (kind == KYTRIX_KIND_GLYPH) {
        float coverage = sample_glyph(input.uv, primitive_page(p));
        color = p.color0 * coverage;
    } else if (kind == KYTRIX_KIND_COLOR_GLYPH) {
        float4 texel = sample_color_glyph(input.uv, primitive_page(p));
        color = float4(texel.rgb * texel.a, texel.a);
    } else if (kind == KYTRIX_KIND_IMAGE) {
        color = sample_image(input.uv, primitive_page(p)) * p.color0;
    } else if (kind == KYTRIX_KIND_SHADOW) {
        color = p.color0 * analytic_shadow(input.local_px, half_size, p.corner_radius, p.params0.y);
    } else {
        float coverage = aa_coverage_sd(input.local_px, half_size, p.corner_radius, frag);
        uint gradient = uint(p.params0.z);
        float4 fill = (gradient == KYTRIX_GRADIENT_NONE)
                          ? p.color0
                          : gradient_eval(gradient, input.local_px, half_size, p.color0, p.color1);
        color = fill * coverage;
        float border = p.params0.x;
        if (border > 0.0) {
            float4 inner_radii = max(p.corner_radius - border, float4(0.0, 0.0, 0.0, 0.0));
            float2 inner_half = max(half_size - border, float2(0.0, 0.0));
            float inner = aa_coverage_sd(input.local_px, inner_half, inner_radii, frag);
            float ring = max(coverage - inner, 0.0);
            color += (p.color1 - fill * p.color1.a) * ring;
        }
    }
    return color;
}

[shader("fragment")]
float4 ps_main(VsOut input) : SV_Target {
    GpuPrimitive p = instances[input.instance];
    float4 color = shade_primitive(p, input, input.position.xy);
    color *= clip_mask_frag(quad_world_px(p, input), uint(p.params1.x), uint(p.params1.w), input.position.xy, clips);
    return apply_gamma(color * input.alpha);
}

[shader("fragment")]
float4 ps_quad_clip(VsOut input) : SV_Target {
    GpuPrimitive p = instances[input.instance];
    float4 color = shade_primitive(p, input, input.position.xy);
    color *= clip_item_mask_frag(quad_world_px(p, input), uint(p.params1.x), input.position.xy, clips);
    return apply_gamma(color * input.alpha);
}

float clip_mask_frag(float2 world_px, uint clip_index, uint clip_depth, float2 frag,
                     StructuredBuffer<ClipEntry> clips) {
    if (clip_index == 0u) {
        return 1.0;
    }
    float m = 1.0;
    uint idx = clip_index;
    uint limit = min(clip_depth, KYTRIX_MAX_CLIP_ITEMS);
    for (uint i = 0u; i < limit && idx != 0u; ++i) {
        ClipEntry e = clips[idx];
        if (e.rect.z <= 0.0 || e.rect.w <= 0.0) {
            return 0.0;
        }
        if (e.meta.y == KYTRIX_CLIP_KIND_ROUNDED) {
            float2 half_size = e.rect.zw * 0.5;
            float2 center = e.rect.xy + half_size;
            m *= aa_coverage_sd(world_px - center, half_size, e.corner_radius, frag);
        } else {
            float2 pixel = floor(world_px);
            float2 lo = e.rect.xy;
            float2 hi = e.rect.xy + e.rect.zw;
            if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
                return 0.0;
            }
        }
        idx = e.meta.x;
    }
    return m;
}

float clip_item_mask_frag(float2 world_px, uint clip_index, float2 frag,
                          StructuredBuffer<ClipEntry> clips) {
    if (clip_index == 0u) {
        return 1.0;
    }
    ClipEntry e = clips[clip_index];
    if (e.rect.z <= 0.0 || e.rect.w <= 0.0) {
        return 0.0;
    }
    if (e.meta.y != KYTRIX_CLIP_KIND_ROUNDED) {
        return clip_rect_scissor(world_px, e.rect);
    }
    float2 half_size = e.rect.zw * 0.5;
    float2 p = world_px - (e.rect.xy + half_size);
    float radius = (p.x > 0.0) ? ((p.y > 0.0) ? e.corner_radius.z : e.corner_radius.y)
                               : ((p.y > 0.0) ? e.corner_radius.w : e.corner_radius.x);
    if (radius <= 0.0) {
        return clip_rect_scissor(world_px, e.rect);
    }
    return aa_coverage_sd(p, half_size, e.corner_radius, frag);
}
[shader("vertex")]
ClipVsOut vs_quad_clip_interp(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];
    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, float2(0.0, 0.0));
    float pad = p.params0.w;
    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    if (uint(p.params1.x) != 0u) {
        lo = max(lo, p.clip_rect.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, p.clip_rect.xy + max(p.clip_rect.zw, float2(0.0, 0.0)) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }
    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;

    ClipVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) +
                                   root.frame.params.yz,
                               root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.center = center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.border = p.params0.x;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.clip_index = uint(p.params1.x);
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

[shader("fragment")]
float4 ps_quad_clip_interp(ClipVsOut input) : SV_Target {
    float coverage = aa_coverage_sd(input.local_px, input.half_size, input.radii, input.position.xy);
    float4 color = input.color0 * coverage;
    float border = input.border;
    if (border > 0.0) {
        float4 inner_radii = max(input.radii - border, float4(0.0, 0.0, 0.0, 0.0));
        float2 inner_half = max(input.half_size - border, float2(0.0, 0.0));
        float inner = aa_coverage_sd(input.local_px, inner_half, inner_radii, input.position.xy);
        float ring = max(coverage - inner, 0.0);
        color += (input.color1 - input.color0 * input.color1.a) * ring;
    }
    color *= clip_item_mask_frag(input.local_px + input.center, input.clip_index, input.position.xy, clips);
    return apply_gamma(color * input.alpha);
}

[shader("vertex")]
SolidVsOut vs_quad_solid(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];
    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, float2(0.0, 0.0));
    float pad = p.params0.w;
    float2 world_px = lerp(origin - pad, origin + size + pad, corner);

    SolidVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) +
                                   root.frame.params.yz,
                               root.frame), 0.0, 1.0);
    o.local_px = world_px - (origin + size * 0.5);
    o.half_size = size * 0.5;
    o.color = p.color0;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

[shader("fragment")]
float4 ps_quad_solid(SolidVsOut input) : SV_Target {
    float coverage = aa_coverage_sd(input.local_px, input.half_size, float4(0.0, 0.0, 0.0, 0.0), input.position.xy);
    return apply_gamma(input.color * coverage * input.alpha);
}

[shader("vertex")]
RoundedVsOut vs_quad_rounded(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];
    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, float2(0.0, 0.0));
    float pad = p.params0.w;
    float2 world_px = lerp(origin - pad, origin + size + pad, corner);

    RoundedVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) +
                                   root.frame.params.yz,
                               root.frame), 0.0, 1.0);
    o.local_px = world_px - (origin + size * 0.5);
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.border = p.params0.x;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

[shader("fragment")]
float4 ps_quad_rounded(RoundedVsOut input) : SV_Target {
    float coverage = aa_coverage_sd(input.local_px, input.half_size, input.radii, input.position.xy);
    float4 color = input.color0 * coverage;
    float border = input.border;
    if (border > 0.0) {
        float4 inner_radii = max(input.radii - border, float4(0.0, 0.0, 0.0, 0.0));
        float2 inner_half = max(input.half_size - border, float2(0.0, 0.0));
        float inner = aa_coverage_sd(input.local_px, inner_half, inner_radii, input.position.xy);
        float ring = max(coverage - inner, 0.0);
        color += (input.color1 - input.color0 * input.color1.a) * ring;
    }
    return apply_gamma(color * input.alpha);
}

[shader("vertex")]
ShadowVsOut vs_quad_shadow(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];
    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, float2(0.0, 0.0));
    float pad = p.params0.w;
    float2 world_px = lerp(origin - pad, origin + size + pad, corner);

    ShadowVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) +
                                   root.frame.params.yz,
                               root.frame), 0.0, 1.0);
    o.local_px = world_px - (origin + size * 0.5);
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.blur = p.params0.y;
    o.color = p.color0;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

[shader("fragment")]
float4 ps_quad_shadow(ShadowVsOut input) : SV_Target {
    float4 color = input.color * analytic_shadow(input.local_px, input.half_size, input.radii, input.blur);
    return apply_gamma(color * input.alpha);
}

[shader("vertex")]
RunVsOut vs_run(uint vertex_id : SV_VertexID) {
    uint run_index = uint(root.draw.clip.y);
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = uint(root.draw.clip.z) + gid;
    GlyphQuadData quad = glyph_quad(quad_index, glyph_quads);

    float2 corner = float2(float(corner_bits & 1u), float(corner_bits >> 1));
    float2 origin = quad.origin;
    float2 size = max(quad.size, float2(0.0, 0.0));
    float2 lo = origin;
    float2 hi = origin + size;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if (run_clip_index != 0u) {
        float4 run_clip = float4(run.clip_lo, run.clip_hi);
        lo = max(lo, run_clip.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, run_clip.xy + max(run_clip.zw, float2(0.0, 0.0)) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    RunVsOut o;
    o.position = float4(to_ndc(world_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(quad.uv_lo, quad.uv_hi, uv_t);
    o.run = run_index;
    o.quad_index = quad_index;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

[shader("fragment")]
float4 ps_run(RunVsOut input) : SV_Target {
    GpuGlyphRun run = glyph_runs[input.run];
    GlyphQuadData quad = glyph_quad(input.quad_index, glyph_quads);
    float2 half_size = max(quad.size, float2(0.0, 0.0)) * 0.5;
    float2 world_px = input.local_px + quad.origin + half_size;

    float4 color;
    if (quad.color == 0u) {
        float coverage = sample_glyph(input.uv, quad.page);
        color = float4(run.color_lo, run.color_hi) * coverage;
    } else {
        float4 texel = sample_color_glyph(input.uv, quad.page);
        color = float4(texel.rgb * texel.a, texel.a);
    }
    color *= clip_mask(world_px, run.meta.x & 0xFFFFu, (run.meta.x >> 16) & 0xFFu, clips);
    return apply_gamma(color * input.alpha);
}

[shader("vertex")]
RunInterpVsOut vs_run_interp(uint vertex_id : SV_VertexID) {
    uint run_index = uint(root.draw.clip.y);
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = uint(root.draw.clip.z) + gid;
    GlyphQuadData quad = glyph_quad(quad_index, glyph_quads);

    float2 corner = float2(float(corner_bits & 1u), float(corner_bits >> 1u));
    float2 origin = quad.origin;
    float2 size = max(quad.size, float2(0.0, 0.0));
    float2 lo = origin;
    float2 hi = origin + size;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if (run_clip_index != 0u) {
        float4 run_clip = float4(run.clip_lo, run.clip_hi);
        lo = max(lo, run_clip.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, run_clip.xy + max(run_clip.zw, float2(0.0, 0.0)) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = lerp(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    RunInterpVsOut o;
    o.position = float4(to_ndc(world_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(quad.uv_lo, quad.uv_hi, uv_t);
    o.origin = origin;
    o.half_size = size * 0.5;
    o.color = float4(run.color_lo, run.color_hi);
    o.page_color = quad.page | (quad.color << 8);
    o.clip_index = run_clip_index;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    return o;
}

[shader("fragment")]
float4 ps_run_interp(RunInterpVsOut input) : SV_Target {
    float2 world_px = input.local_px + input.origin + input.half_size;
    uint page = input.page_color & 0xFFu;
    uint color_glyph = (input.page_color >> 8) & 1u;

    float4 color;
    if (color_glyph == 0u) {
        float coverage = sample_glyph(input.uv, page);
        color = input.color * coverage;
    } else {
        float4 texel = sample_color_glyph(input.uv, page);
        color = float4(texel.rgb * texel.a, texel.a);
    }
    color *= clip_item_mask(world_px, input.clip_index, clips);
    return apply_gamma(color * input.alpha);
}

