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

struct QuadVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    float2 world_px : TEXCOORD2;
    nointerpolation float2 half_size : TEXCOORD3;
    nointerpolation float4 radii : TEXCOORD4;
    nointerpolation float4 params0 : TEXCOORD5;
    nointerpolation float4 color0 : TEXCOORD6;
    nointerpolation float4 color1 : TEXCOORD7;
    nointerpolation uint kind_page : TEXCOORD8;
    nointerpolation uint clip_index : TEXCOORD9;
    nointerpolation uint clip_depth : TEXCOORD10;
    nointerpolation float alpha : TEXCOORD11;
    nointerpolation uint color_mask : TEXCOORD12;
    nointerpolation float4 fill_mul : TEXCOORD13;
    nointerpolation float4 fill_add : TEXCOORD14;
    nointerpolation float4 border_mul : TEXCOORD15;
    nointerpolation float4 border_add : TEXCOORD16;
    nointerpolation float4 foreground_mul : TEXCOORD17;
    nointerpolation float4 foreground_add : TEXCOORD18;
};

struct RunVsOut {
    float4 position : SV_Position;
    float2 local_px : TEXCOORD0;
    float2 uv : TEXCOORD1;
    nointerpolation float2 origin : TEXCOORD4;
    nointerpolation float2 half_size : TEXCOORD5;
    nointerpolation float4 color : TEXCOORD6;
    nointerpolation uint page_color : TEXCOORD7;
    nointerpolation uint clip_index : TEXCOORD8;
    nointerpolation uint clip_depth : TEXCOORD9;
    nointerpolation float alpha : TEXCOORD10;
    nointerpolation uint color_mask : TEXCOORD11;
    nointerpolation float4 foreground_mul : TEXCOORD12;
    nointerpolation float4 foreground_add : TEXCOORD13;
};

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
QuadVsOut vs_main(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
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
    TransformEntry transform = primitive_transform(p, transform_palette);
    ColorPatch color_patch = primitive_color(p, transform_palette);
    float2 transformed_px = apply_transform(world_px, transform);

    QuadVsOut o;
    o.position = float4(to_ndc(transformed_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(p.uv.xy, p.uv.zw, uv_t);
    o.world_px = transformed_px;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.params0 = p.params0;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.kind_page = (uint(p.params1.z) & KYTRIX_KIND_MASK) |
                  ((uint(p.params1.z) >> KYTRIX_KIND_PAGE_SHIFT) << 8);
    o.clip_index = uint(p.params1.x);
    o.clip_depth = uint(p.params1.w);
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    o.color_mask = color_patch.mask;
    o.fill_mul = color_patch.fill_mul;
    o.fill_add = color_patch.fill_add;
    o.border_mul = color_patch.border_mul;
    o.border_add = color_patch.border_add;
    o.foreground_mul = color_patch.foreground_mul;
    o.foreground_add = color_patch.foreground_add;
    return o;
}

[shader("fragment")]
float4 ps_main(QuadVsOut input) : SV_Target {
    uint kind = input.kind_page & KYTRIX_KIND_MASK;
    uint page = input.kind_page >> 8;

    float4 color;
    if (kind == KYTRIX_KIND_IMAGE) {
        float4 modulation = input.color0;
        if ((input.color_mask & KYTRIX_COLOR_FOREGROUND) != 0u) {
            modulation = modulation * input.foreground_mul + input.foreground_add;
        }
        color = sample_image(input.uv, page) * modulation;
    } else if (kind == KYTRIX_KIND_SHADOW) {
        color = input.color0 * analytic_shadow(input.local_px, input.half_size, input.radii,
                                               input.params0.y);
    } else {
        float coverage = aa_coverage_sd(input.local_px, input.half_size, input.radii,
                                        input.position.xy);
        uint gradient = uint(input.params0.z);
        float4 border_color = input.color1;
        float4 fill = (gradient == KYTRIX_GRADIENT_NONE)
                          ? input.color0
                          : gradient_eval(gradient, input.local_px, input.half_size, input.color0,
                                          input.color1);
        if (gradient == KYTRIX_GRADIENT_NONE) {
            if ((input.color_mask & KYTRIX_COLOR_FILL) != 0u) {
                fill = fill * input.fill_mul + input.fill_add;
            }
            if ((input.color_mask & KYTRIX_COLOR_BORDER) != 0u) {
                border_color = border_color * input.border_mul + input.border_add;
            }
        }
        color = fill * coverage;
        float border = input.params0.x;
        if (border > 0.0) {
            float4 inner_radii = max(input.radii - border, float4(0.0, 0.0, 0.0, 0.0));
            float2 inner_half = max(input.half_size - border, float2(0.0, 0.0));
            float inner = aa_coverage_sd(input.local_px, inner_half, inner_radii,
                                         input.position.xy);
            float ring = max(coverage - inner, 0.0);
            color += (border_color - fill * border_color.a) * ring;
        }
    }

    float2 world_px = input.world_px;
    float mask = input.clip_depth > 1u
                     ? clip_mask_frag(world_px, input.clip_index, input.clip_depth,
                                      input.position.xy, clips)
                     : clip_item_mask_frag(world_px, input.clip_index, input.position.xy, clips);
    return apply_gamma(color * input.alpha * mask);
}

[shader("vertex")]
RunVsOut vs_run(uint vertex_id : SV_VertexID) {
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = uint(root.draw.clip.z) + gid;
    GlyphQuadData quad = glyph_quad(quad_index, glyph_quads);
    uint run_index = uint(root.draw.clip.y) + quad.run_ordinal;
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint run_clip_depth = (run.meta.x >> 16) & 0xFFu;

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

    RunVsOut o;
    o.position = float4(to_ndc(world_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = lerp(quad.uv_lo, quad.uv_hi, uv_t);
    o.origin = origin;
    o.half_size = size * 0.5;
    o.color = float4(run.color_lo, run.color_hi);
    o.page_color = quad.page | (quad.color << 8);
    o.clip_index = run_clip_index;
    o.clip_depth = run_clip_depth;
    o.alpha = root.draw.clip.w * palette_alpha(root, effect_alpha);
    ColorPatch color_patch = glyph_color_patch(run.color_patch, transform_palette);
    o.color_mask = color_patch.mask;
    o.foreground_mul = color_patch.foreground_mul;
    o.foreground_add = color_patch.foreground_add;
    return o;
}

[shader("fragment")]
float4 ps_run(RunVsOut input) : SV_Target {
    float2 world_px = input.local_px + input.origin + input.half_size;
    uint page = input.page_color & 0xFFu;
    uint color_glyph = (input.page_color >> 8) & 1u;

    float4 color;
    if (color_glyph == 0u) {
        float4 ink = input.color;
        if ((input.color_mask & KYTRIX_COLOR_FOREGROUND) != 0u) {
            ink = ink * input.foreground_mul + input.foreground_add;
        }
        color = ink * sample_glyph(input.uv, page);
    } else {
        float4 texel = sample_color_glyph(input.uv, page);
        color = float4(texel.rgb * texel.a, texel.a);
    }
    float mask = input.clip_depth > 1u
                     ? clip_mask_frag(world_px, input.clip_index, input.clip_depth,
                                      input.position.xy, clips)
                     : clip_item_mask_frag(world_px, input.clip_index, input.position.xy, clips);
    return apply_gamma(color * input.alpha * mask);
}

struct ClearVsOut {
    float4 position : SV_Position;
};

[shader("vertex")]
ClearVsOut vs_clear(uint vertex_id : SV_VertexID) {
    ClearVsOut o;
    float2 corner = float2(float((vertex_id << 1u) & 2u), float(vertex_id & 2u));
    o.position = float4(corner * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

[shader("fragment")]
float4 ps_clear(ClearVsOut input) : SV_Target {
    return root.draw.color0;
}
