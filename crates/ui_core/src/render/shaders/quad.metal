#include "common.metal"

struct QuadVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 uv;
    uint   instance [[flat]];
    float  alpha [[flat]];
};

vertex QuadVsOut vs_main(uint vertex_id [[vertex_id]],
                         uint instance_id [[instance_id]],
                         device const GpuPrimitive* instances [[buffer(0)]],
                         constant RootUniform& root [[buffer(2)]],
                         device const float4* transform_palette [[buffer(5)]],
                         device const float4* effect_alpha [[buffer(9)]]) {
    uint base = uint(root.draw.clip.y);
    uint instance = instance_id + base;
    GpuPrimitive p = instances[instance];

    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1u));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 full_lo = lo;
    float2 full_hi = hi;

    if (uint(p.params1.x) != 0u) {
        lo = max(lo, p.clip_rect.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, p.clip_rect.xy + max(p.clip_rect.zw, 0.0) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6));

    QuadVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = mix(p.uv.xy, p.uv.zw, uv_t);
    o.instance = instance;
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

inline float2 quad_world_px(GpuPrimitive p, QuadVsOut input) {
    float2 half_size = max(p.bounds.zw, 0.0) * 0.5;
    return input.local_px + p.bounds.xy + half_size;
}

inline float4 shade_primitive(GpuPrimitive p, QuadVsOut input,
                              texture2d_array<float> glyph_atlas,
                              texture2d_array<float> image_atlas,
                              texture2d_array<float> color_glyph_atlas,
                              sampler atlas_sampler) {
    uint kind = primitive_kind(p);

    float2 half_size = max(p.bounds.zw, 0.0) * 0.5;

    float4 color;
    if (kind == KYTRIX_KIND_GLYPH) {
        float coverage = glyph_atlas.sample(atlas_sampler, input.uv, primitive_page(p)).r;
        color = p.color0 * coverage;
    } else if (kind == KYTRIX_KIND_COLOR_GLYPH) {
        float4 texel = color_glyph_atlas.sample(atlas_sampler, input.uv, primitive_page(p));
        color = float4(texel.rgb * texel.a, texel.a);
    } else if (kind == KYTRIX_KIND_IMAGE) {
        color = image_atlas.sample(atlas_sampler, input.uv, primitive_page(p)) * p.color0;
    } else if (kind == KYTRIX_KIND_SHADOW) {
        color = p.color0 * analytic_shadow(input.local_px, half_size, p.corner_radius,
                                          p.params0.y);
    } else {
        float d_outer = sd_rounded_rect(input.local_px, half_size, p.corner_radius);
        float coverage = aa_coverage(d_outer);
        uint gradient = uint(p.params0.z);
        float4 fill = (gradient == KYTRIX_GRADIENT_NONE)
                          ? p.color0
                          : gradient_eval(gradient, input.local_px, half_size,
                                          p.color0, p.color1);
        color = fill * coverage;
        float border = p.params0.x;
        if (border > 0.0) {
            float4 inner_radii = max(p.corner_radius - border, float4(0.0));
            float2 inner_half = max(half_size - border, float2(0.0));
            float inner = aa_coverage(sd_rounded_rect(input.local_px, inner_half, inner_radii));
            float ring = max(coverage - inner, 0.0);
            color += (p.color1 - fill * p.color1.a) * ring;
        }
    }
    return color;
}

fragment float4 ps_main(QuadVsOut in [[stage_in]],
                        device const GpuPrimitive* instances [[buffer(0)]],
                        device const ClipEntry* clips [[buffer(1)]],
                        texture2d_array<float> glyph_atlas [[texture(0)]],
                        texture2d_array<float> image_atlas [[texture(1)]],
                        texture2d_array<float> color_glyph_atlas [[texture(2)]],
                        sampler atlas_sampler [[sampler(0)]]) {
    GpuPrimitive p = instances[in.instance];
    float4 color = shade_primitive(p, in, glyph_atlas, image_atlas, color_glyph_atlas,
                                   atlas_sampler);
    color *= clip_mask(quad_world_px(p, in), uint(p.params1.x), uint(p.params1.w), clips);
    return apply_gamma(color * in.alpha);
}

fragment float4 ps_quad_clip(QuadVsOut in [[stage_in]],
                             device const GpuPrimitive* instances [[buffer(0)]],
                             device const ClipEntry* clips [[buffer(1)]],
                             texture2d_array<float> glyph_atlas [[texture(0)]],
                             texture2d_array<float> image_atlas [[texture(1)]],
                             texture2d_array<float> color_glyph_atlas [[texture(2)]],
                             sampler atlas_sampler [[sampler(0)]]) {
    GpuPrimitive p = instances[in.instance];
    float4 color = shade_primitive(p, in, glyph_atlas, image_atlas, color_glyph_atlas,
                                   atlas_sampler);
    color *= clip_item_mask(quad_world_px(p, in), uint(p.params1.x), clips);
    return apply_gamma(color * in.alpha);
}

struct SolidVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 half_size [[flat]];
    float4 color [[flat]];
    float  alpha [[flat]];
};

vertex SolidVsOut vs_quad_solid(uint vertex_id [[vertex_id]],
                                uint instance_id [[instance_id]],
                                device const GpuPrimitive* instances [[buffer(0)]],
                                constant RootUniform& root [[buffer(2)]],
                                device const float4* transform_palette [[buffer(5)]],
                                device const float4* effect_alpha [[buffer(9)]]) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1u));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;

    SolidVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.half_size = size * 0.5;
    o.color = p.color0;
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

fragment float4 ps_quad_solid(SolidVsOut in [[stage_in]]) {
    float d_outer = sd_rounded_rect(in.local_px, in.half_size, float4(0.0, 0.0, 0.0, 0.0));
    float coverage = aa_coverage(d_outer);
    return apply_gamma(in.color * coverage * in.alpha);
}

struct RoundedVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 half_size [[flat]];
    float4 radii [[flat]];
    float border [[flat]];
    float4 color0 [[flat]];
    float4 color1 [[flat]];
    float  alpha [[flat]];
};

vertex RoundedVsOut vs_quad_rounded(uint vertex_id [[vertex_id]],
                                    uint instance_id [[instance_id]],
                                    device const GpuPrimitive* instances [[buffer(0)]],
                                    constant RootUniform& root [[buffer(2)]],
                                    device const float4* transform_palette [[buffer(5)]],
                                    device const float4* effect_alpha [[buffer(9)]]) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1u));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;

    RoundedVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.border = p.params0.x;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

fragment float4 ps_quad_rounded(RoundedVsOut in [[stage_in]]) {
    float d_outer = sd_rounded_rect(in.local_px, in.half_size, in.radii);
    float coverage = aa_coverage(d_outer);
    float4 color = in.color0 * coverage;
    float border = in.border;
    if (border > 0.0) {
        float4 inner_radii = max(in.radii - border, float4(0.0));
        float2 inner_half = max(in.half_size - border, float2(0.0));
        float inner = aa_coverage(sd_rounded_rect(in.local_px, inner_half, inner_radii));
        float ring = max(coverage - inner, 0.0);
        color += (in.color1 - in.color0 * in.color1.a) * ring;
    }
    return apply_gamma(color * in.alpha);
}

struct ShadowVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 half_size [[flat]];
    float4 radii [[flat]];
    float blur [[flat]];
    float4 color [[flat]];
    float  alpha [[flat]];
};

vertex ShadowVsOut vs_quad_shadow(uint vertex_id [[vertex_id]],
                                  uint instance_id [[instance_id]],
                                  device const GpuPrimitive* instances [[buffer(0)]],
                                  constant RootUniform& root [[buffer(2)]],
                                  device const float4* transform_palette [[buffer(5)]],
                                  device const float4* effect_alpha [[buffer(9)]]) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1u));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;
    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;

    ShadowVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.blur = p.params0.y;
    o.color = p.color0;
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

fragment float4 ps_quad_shadow(ShadowVsOut in [[stage_in]]) {
    float4 color = in.color * analytic_shadow(in.local_px, in.half_size, in.radii, in.blur);
    return apply_gamma(color * in.alpha);
}

struct ClipVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 center [[flat]];
    float2 half_size [[flat]];
    float4 radii [[flat]];
    float border [[flat]];
    float4 color0 [[flat]];
    float4 color1 [[flat]];
    uint   clip_index [[flat]];
    float  alpha [[flat]];
};

vertex ClipVsOut vs_quad_clip_interp(uint vertex_id [[vertex_id]],
                                     uint instance_id [[instance_id]],
                                     device const GpuPrimitive* instances [[buffer(0)]],
                                     constant RootUniform& root [[buffer(2)]],
                                     device const float4* transform_palette [[buffer(5)]],
                                     device const float4* effect_alpha [[buffer(9)]]) {
    uint base = uint(root.draw.clip.y);
    GpuPrimitive p = instances[instance_id + base];

    float2 corner = float2(float(vertex_id & 1u), float(vertex_id >> 1u));
    float2 origin = p.bounds.xy;
    float2 size = max(p.bounds.zw, 0.0);
    float pad = p.params0.w;

    float2 lo = origin - pad;
    float2 hi = origin + size + pad;

    if (uint(p.params1.x) != 0u) {
        lo = max(lo, p.clip_rect.xy - KYTRIX_CLIP_VERTEX_SLACK);
        hi = min(hi, p.clip_rect.xy + max(p.clip_rect.zw, 0.0) + KYTRIX_CLIP_VERTEX_SLACK);
        hi = max(hi, lo);
    }

    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;

    ClipVsOut o;
    o.position = float4(to_ndc(apply_transform(world_px, primitive_transform(p, transform_palette)) + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.center = center;
    o.half_size = size * 0.5;
    o.radii = p.corner_radius;
    o.border = p.params0.x;
    o.color0 = p.color0;
    o.color1 = p.color1;
    o.clip_index = uint(p.params1.x);
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

fragment float4 ps_quad_clip_interp(ClipVsOut in [[stage_in]],
                                    device const ClipEntry* clips [[buffer(1)]]) {
    float d_outer = sd_rounded_rect(in.local_px, in.half_size, in.radii);
    float coverage = aa_coverage(d_outer);
    float4 color = in.color0 * coverage;
    float border = in.border;
    if (border > 0.0) {
        float4 inner_radii = max(in.radii - border, float4(0.0));
        float2 inner_half = max(in.half_size - border, float2(0.0));
        float inner = aa_coverage(sd_rounded_rect(in.local_px, inner_half, inner_radii));
        float ring = max(coverage - inner, 0.0);
        color += (in.color1 - in.color0 * in.color1.a) * ring;
    }
    color *= clip_item_mask(in.local_px + in.center, in.clip_index, clips);
    return apply_gamma(color * in.alpha);
}

struct RunVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 uv;
    uint   run [[flat]];
    uint   quad_index [[flat]];
    float  alpha [[flat]];
};

vertex RunVsOut vs_run(uint vertex_id [[vertex_id]],
                       device const GpuGlyphRun* glyph_runs [[buffer(3)]],
                       device const GpuGlyphQuad* glyph_quads [[buffer(4)]],
                       constant RootUniform& root [[buffer(2)]],
                       device const float4* effect_alpha [[buffer(9)]]) {
    uint run_index = uint(root.draw.clip.y);
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = uint(root.draw.clip.z) + gid;
    GlyphQuadData quad = glyph_quad(quad_index, glyph_quads);

    float2 corner = float2(float(corner_bits & 1u), float(corner_bits >> 1));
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

    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    RunVsOut o;
    o.position = float4(to_ndc(world_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = mix(quad.uv_lo, quad.uv_hi, uv_t);
    o.run = run_index;
    o.quad_index = quad_index;
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

fragment float4 ps_run(RunVsOut in [[stage_in]],
                       device const GpuGlyphRun* glyph_runs [[buffer(3)]],
                       device const GpuGlyphQuad* glyph_quads [[buffer(4)]],
                       device const ClipEntry* clips [[buffer(1)]],
                       texture2d_array<float> glyph_atlas [[texture(0)]],
                       texture2d_array<float> color_glyph_atlas [[texture(2)]],
                       sampler atlas_sampler [[sampler(0)]]) {
    GpuGlyphRun run = glyph_runs[in.run];
    GlyphQuadData quad = glyph_quad(in.quad_index, glyph_quads);

    float2 half_size = max(quad.size, 0.0) * 0.5;
    float2 world_px = in.local_px + quad.origin + half_size;

    float4 color;
    if (quad.color == 0u) {
        float coverage = glyph_atlas.sample(atlas_sampler, in.uv, quad.page).r;
        color = float4(run.color_lo, run.color_hi) * coverage;
    } else {
        float4 texel = color_glyph_atlas.sample(atlas_sampler, in.uv, quad.page);
        color = float4(texel.rgb * texel.a, texel.a);
    }

    color *= clip_mask(world_px, run.meta.x & 0xFFFFu, (run.meta.x >> 16) & 0xFFu, clips);
    return apply_gamma(color * in.alpha);
}

struct RunInterpVsOut {
    float4 position [[position]];
    float2 local_px;
    float2 uv;
    float2 origin [[flat]];
    float2 half_size [[flat]];
    float4 color [[flat]];
    uint   page_color [[flat]];
    uint   clip_index [[flat]];
    float  alpha [[flat]];
};

vertex RunInterpVsOut vs_run_interp(uint vertex_id [[vertex_id]],
                                    device const GpuGlyphRun* glyph_runs [[buffer(3)]],
                                    device const GpuGlyphQuad* glyph_quads [[buffer(4)]],
                                    constant RootUniform& root [[buffer(2)]],
                                    device const float4* effect_alpha [[buffer(9)]]) {
    uint run_index = uint(root.draw.clip.y);
    GpuGlyphRun run = glyph_runs[run_index];
    uint run_clip_index = run.meta.x & 0xFFFFu;
    uint gid = vertex_id / 6u;
    uint corner_bits = (0xB64u >> ((vertex_id % 6u) * 2u)) & 3u;
    uint quad_index = uint(root.draw.clip.z) + gid;
    GlyphQuadData quad = glyph_quad(quad_index, glyph_quads);

    float2 corner = float2(float(corner_bits & 1u), float(corner_bits >> 1u));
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

    float2 world_px = mix(lo, hi, corner);
    float2 center = origin + size * 0.5;
    float2 uv_t = (world_px - full_lo) / max(full_hi - full_lo, float2(1e-6, 1e-6));

    RunInterpVsOut o;
    o.position = float4(to_ndc(world_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = mix(quad.uv_lo, quad.uv_hi, uv_t);
    o.origin = origin;
    o.half_size = size * 0.5;
    o.color = float4(run.color_lo, run.color_hi);
    o.page_color = quad.page | (quad.color << 8);
    o.clip_index = run_clip_index;
    o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);
    return o;
}

fragment float4 ps_run_interp(RunInterpVsOut in [[stage_in]],
                              device const ClipEntry* clips [[buffer(1)]],
                              texture2d_array<float> glyph_atlas [[texture(0)]],
                              texture2d_array<float> color_glyph_atlas [[texture(2)]],
                              sampler atlas_sampler [[sampler(0)]]) {
    float2 world_px = in.local_px + in.origin + in.half_size;
    uint page = in.page_color & 0xFFu;
    uint color_glyph = (in.page_color >> 8) & 1u;

    float4 color;
    if (color_glyph == 0u) {
        float coverage = glyph_atlas.sample(atlas_sampler, in.uv, page).r;
        color = in.color * coverage;
    } else {
        float4 texel = color_glyph_atlas.sample(atlas_sampler, in.uv, page);
        color = float4(texel.rgb * texel.a, texel.a);
    }

    color *= clip_item_mask(world_px, in.clip_index, clips);
    return apply_gamma(color * in.alpha);
}
