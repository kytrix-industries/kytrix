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
                         constant RootUniform& root [[buffer(2)]]) {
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
    o.position = float4(to_ndc(world_px + root.frame.params.yz, root.frame), 0.0, 1.0);
    o.local_px = world_px - center;
    o.uv = mix(p.uv.xy, p.uv.zw, uv_t);
    o.instance = instance;
    o.alpha = root.draw.clip.w;
    return o;
}

fragment float4 ps_main(QuadVsOut in [[stage_in]],
                        device const GpuPrimitive* instances [[buffer(0)]],
                        device const ClipEntry* clips [[buffer(1)]],
                        texture2d_array<float> glyph_atlas [[texture(0)]],
                        texture2d_array<float> image_atlas [[texture(1)]],
                        texture2d_array<float> color_glyph_atlas [[texture(2)]],
                        sampler atlas_sampler [[sampler(0)]]) {
    GpuPrimitive p = instances[in.instance];
    uint kind = uint(p.params1.z);

    float2 half_size = max(p.bounds.zw, 0.0) * 0.5;
    float2 world_px = in.local_px + p.bounds.xy + half_size;

    float4 color;
    if (kind == KYTRIX_KIND_GLYPH) {
        float coverage = glyph_atlas.sample(atlas_sampler, in.uv, uint(p.params1.y)).r;
        color = p.color0 * coverage;
    } else if (kind == KYTRIX_KIND_COLOR_GLYPH) {
        float4 texel = color_glyph_atlas.sample(atlas_sampler, in.uv, uint(p.params1.y));
        color = float4(texel.rgb * texel.a, texel.a);
    } else if (kind == KYTRIX_KIND_IMAGE) {
        color = image_atlas.sample(atlas_sampler, in.uv, uint(p.params1.y)) * p.color0;
    } else if (kind == KYTRIX_KIND_SHADOW) {
        color = p.color0 * analytic_shadow(in.local_px, half_size, p.corner_radius,
                                          p.params0.y);
    } else {
        float d_outer = sd_rounded_rect(in.local_px, half_size, p.corner_radius);
        float coverage = aa_coverage(d_outer);
        uint gradient = uint(p.params0.z);
        float4 fill = (gradient == KYTRIX_GRADIENT_NONE)
                          ? p.color0
                          : gradient_eval(gradient, in.local_px, half_size,
                                          p.color0, p.color1);
        color = fill * coverage;
        float border = p.params0.x;
        if (border > 0.0) {
            float4 inner_radii = max(p.corner_radius - border, 0.0);
            float2 inner_half = max(half_size - border, 0.0);
            float inner = aa_coverage(sd_rounded_rect(in.local_px, inner_half, inner_radii));
            float ring = max(coverage - inner, 0.0);
            color += (p.color1 - fill * p.color1.a) * ring;
        }
    }

    color *= clip_mask(world_px, uint(p.params1.x), uint(p.params1.w), clips);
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
                       constant RootUniform& root [[buffer(2)]]) {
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
    o.alpha = root.draw.clip.w;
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
