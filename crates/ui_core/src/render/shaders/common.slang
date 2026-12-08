#define KYTRIX_KIND_QUAD 0u
#define KYTRIX_KIND_IMAGE 2u
#define KYTRIX_KIND_SHADOW 3u
#define KYTRIX_KIND_MASK 0xFFu
#define KYTRIX_KIND_PAGE_SHIFT 8u

#define KYTRIX_COLOR_FILL 1u
#define KYTRIX_COLOR_BORDER 2u
#define KYTRIX_COLOR_FOREGROUND 4u
#define KYTRIX_COLOR_MASK 7u
#define KYTRIX_PALETTE_SLOT_ENTRIES 8u

#define KYTRIX_GRADIENT_NONE 0u
#define KYTRIX_GRADIENT_HORIZONTAL 1u
#define KYTRIX_GRADIENT_VERTICAL 2u
#define KYTRIX_GRADIENT_RADIAL 3u

#define KYTRIX_MAX_CLIP_DEPTH 8u
#define KYTRIX_MAX_CLIP_ITEMS 9u
#define KYTRIX_CLIP_KIND_RECT 1u
#define KYTRIX_CLIP_KIND_ROUNDED 2u
#define KYTRIX_CLIP_VERTEX_SLACK 2.0
#define KYTRIX_SHADOW_SIGMA_SCALE 0.5
#define KYTRIX_SHADOW_SIGMA_MIN 0.35
#define KYTRIX_AA_INSIDE -65536.0
#define KYTRIX_GLYPH_UV_UNITS 2048.0

struct FrameUniform {
    float4 viewport;
    float4 params;
};

struct GeometryDrawUniform {
    float4 basis;
    float4 translation;
    float4 color0;
    float4 clip_rect;
    float4 clip;
};

struct RootUniform {
    FrameUniform frame;
    GeometryDrawUniform draw;
};

struct ClipEntry {
    float4 rect;
    float4 corner_radius;
    uint4 meta;
};

struct GpuPrimitive {
    float4 bounds;
    float4 corner_radius;
    float4 color0;
    float4 color1;
    float4 params0;
    float4 params1;
    float4 uv;
    float4 clip_rect;
    float4 params2;
};

struct GpuGlyphRun {
    float2 color_lo;
    float2 color_hi;
    float2 clip_lo;
    float2 clip_hi;
    uint2 meta;
    uint2 color_patch;
};

struct GpuGlyphQuad {
    float x;
    float y;
    uint uv01;
    uint uv23;
    uint wh_page_flags;
};

struct GlyphQuadData {
    float2 origin;
    float2 size;
    float2 uv_lo;
    float2 uv_hi;
    uint page;
    uint color;
    uint run_ordinal;
};

struct LayerUniform {
    float4 rect;
    float4 params;
    float4 clip_rect;
    float4 clip_radius;
    float4 transform;
    float4 alpha_slot;
};

struct LayerPush {
    FrameUniform frame;
    LayerUniform layer;
};

float2 mix2(float2 a, float2 b, float t) { return a + (b - a) * t; }

struct TransformEntry {
    float4 affine;
    float4 rotation;
};

struct ColorPatch {
    uint mask;
    float4 fill_mul;
    float4 fill_add;
    float4 border_mul;
    float4 border_add;
    float4 foreground_mul;
    float4 foreground_add;
};

float2 apply_transform(float2 local_px, TransformEntry entry) {
    float2 world = local_px * entry.affine.zw + entry.affine.xy;
    float2 offset = world - entry.rotation.zw;
    return float2(offset.x * entry.rotation.x - offset.y * entry.rotation.y,
                  offset.x * entry.rotation.y + offset.y * entry.rotation.x) +
           entry.rotation.zw;
}

TransformEntry primitive_transform(GpuPrimitive p, StructuredBuffer<float4> transform_palette) {
    uint slot = uint(p.params1.y) * KYTRIX_PALETTE_SLOT_ENTRIES;
    TransformEntry entry;
    entry.affine = transform_palette[slot];
    entry.rotation = transform_palette[slot + 1u];
    return entry;
}

uint palette_offset(uint slot) { return slot * KYTRIX_PALETTE_SLOT_ENTRIES; }

ColorPatch identity_color_patch() {
    ColorPatch patch;
    patch.mask = 0u;
    patch.fill_mul = float4(1.0, 1.0, 1.0, 1.0);
    patch.fill_add = float4(0.0, 0.0, 0.0, 0.0);
    patch.border_mul = patch.fill_mul;
    patch.border_add = patch.fill_add;
    patch.foreground_mul = patch.fill_mul;
    patch.foreground_add = patch.fill_add;
    return patch;
}

ColorPatch primitive_color(GpuPrimitive p, StructuredBuffer<float4> transform_palette) {
    ColorPatch patch = identity_color_patch();
    uint slot = uint(p.params2.x);
    uint mask = uint(p.params2.y);
    if (slot == 0u || mask == 0u) {
        return patch;
    }
    uint base = palette_offset(slot);
    patch.mask = mask;
    patch.fill_mul = transform_palette[base + 2u];
    patch.fill_add = transform_palette[base + 3u];
    patch.border_mul = transform_palette[base + 4u];
    patch.border_add = transform_palette[base + 5u];
    patch.foreground_mul = transform_palette[base + 6u];
    patch.foreground_add = transform_palette[base + 7u];
    return patch;
}

ColorPatch glyph_color_patch(uint2 color_patch, StructuredBuffer<float4> transform_palette) {
    ColorPatch patch = identity_color_patch();
    uint slot = color_patch.x;
    uint mask = color_patch.y & KYTRIX_COLOR_FOREGROUND;
    if (slot == 0u || mask == 0u) {
        return patch;
    }
    uint base = palette_offset(slot);
    patch.mask = mask;
    patch.foreground_mul = transform_palette[base + 6u];
    patch.foreground_add = transform_palette[base + 7u];
    return patch;
}

float palette_alpha(RootUniform root, StructuredBuffer<float4> effect_alpha) {
    float4 entry = effect_alpha[uint(root.draw.translation.z)];
    return lerp(entry.x, entry.y, root.draw.translation.w);
}

float glyph_uv_unit(uint value) { return float(value) / KYTRIX_GLYPH_UV_UNITS; }

GlyphQuadData glyph_quad(uint index, StructuredBuffer<GpuGlyphQuad> glyph_quads) {
    GpuGlyphQuad quad = glyph_quads[index];
    GlyphQuadData data;
    data.origin = float2(quad.x, quad.y);
    data.size = float2(float(quad.wh_page_flags & 0xFFu), float((quad.wh_page_flags >> 8) & 0xFFu));
    data.uv_lo = float2(glyph_uv_unit(quad.uv01 & 0xFFFFu), glyph_uv_unit(quad.uv01 >> 16));
    data.uv_hi = float2(glyph_uv_unit(quad.uv23 & 0xFFFFu), glyph_uv_unit(quad.uv23 >> 16));
    data.page = (quad.wh_page_flags >> 16) & 0xFFu;
    data.color = (quad.wh_page_flags >> 24) & 0x1u;
    data.run_ordinal = (quad.wh_page_flags >> 25) & 0x7Fu;
    return data;
}

float2 to_ndc(float2 world_px, FrameUniform frame) {
    return float2(world_px.x * frame.viewport.z - 1.0, 1.0 - world_px.y * frame.viewport.w);
}

float aa_coverage(float d) {
    float w = max(length(float2(ddx(d), ddy(d))), 1e-5);
    return saturate(0.5 - d / w);
}

float aa_coverage_sd(float2 p, float2 half_size, float4 radii, float2 frag) {
#if defined(KYTRIX_VULKAN)
    float2 pixel = floor(frag);
    float2 base = pixel - fmod(pixel, float2(2.0, 2.0));
    float2 step = float2(ddx(p.x), ddy(p.y));
    float2 offset = (base + 0.5 - frag) * step;
    float d = sd_rounded_rect(p, half_size, radii);
    float d0 = sd_rounded_rect(p + offset, half_size, radii);
    float d1 = sd_rounded_rect(p + offset + float2(step.x, 0.0), half_size, radii);
    float d2 = sd_rounded_rect(p + offset + float2(0.0, step.y), half_size, radii);
    float w = max(length(float2(d1 - d0, d2 - d0)), 1e-5);
    return saturate(0.5 - d / w);
#else
    float d = sd_rounded_rect(p, half_size, radii);
    return aa_coverage(d);
#endif
}

float sd_rounded_rect(float2 p, float2 half_size, float4 radii) {
    float r = (p.x > 0.0) ? ((p.y > 0.0) ? radii.z : radii.y)
                          : ((p.y > 0.0) ? radii.w : radii.x);
    r = clamp(r, 0.0, min(half_size.x, half_size.y));
    float2 q = abs(p) - half_size + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, float2(0.0, 0.0))) - r;
}

float erf_approx(float x) {
    float ax = abs(x);
    float t = 1.0 / (1.0 + 0.3275911 * ax);
    float poly = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 +
                 t * (-1.453152027 + t * 1.061405429))));
    float e = 1.0 - poly * exp(-ax * ax);
    return (x < 0.0) ? -e : e;
}

float shadow_cdf(float x) { return 0.5 * (1.0 - erf_approx(x * 0.70710678)); }

float analytic_shadow(float2 p, float2 half_size, float4 radii, float blur) {
    float sigma = max(blur * KYTRIX_SHADOW_SIGMA_SCALE, KYTRIX_SHADOW_SIGMA_MIN);
    float ax = abs(p.x);
    float ay = abs(p.y);
    float dx = ax - half_size.x;
    float dy = ay - half_size.y;
    float axis_x = saturate(shadow_cdf(dx / sigma) - shadow_cdf((ax + half_size.x) / sigma));
    float axis_y = saturate(shadow_cdf(dy / sigma) - shadow_cdf((ay + half_size.y) / sigma));
    float rect_part = axis_x * axis_y;
    float corner_r = clamp(max(max(radii.x, radii.y), max(radii.z, radii.w)), 0.0,
                           min(half_size.x, half_size.y));
    float sdf_part = shadow_cdf(sd_rounded_rect(p, half_size, radii) / sigma);
    float corner = saturate(min(dx + corner_r, dy + corner_r) / max(corner_r, 1.0e-4));
    return lerp(rect_part, sdf_part, corner * (corner_r / (corner_r + sigma)));
}

float4 gradient_eval(uint kind, float2 p, float2 half_size, float4 c0, float4 c1) {
    float t;
    if (kind == KYTRIX_GRADIENT_HORIZONTAL) {
        t = (p.x + half_size.x) / max(2.0 * half_size.x, 1e-6);
    } else if (kind == KYTRIX_GRADIENT_VERTICAL) {
        t = (p.y + half_size.y) / max(2.0 * half_size.y, 1e-6);
    } else if (kind == KYTRIX_GRADIENT_RADIAL) {
        t = length(p) / max(min(half_size.x, half_size.y), 1e-6);
    } else {
        return c0;
    }
    return lerp(c0, c1, saturate(t));
}

float2 geometry_world(float2 local, RootUniform root) {
    float2 p = float2(root.draw.basis.x * local.x + root.draw.basis.z * local.y +
                          root.draw.translation.x,
                      root.draw.basis.y * local.x + root.draw.basis.w * local.y +
                          root.draw.translation.y);
    return p * root.frame.params.x;
}

float clip_mask(float2 world_px, uint clip_index, uint clip_depth,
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
            m *= aa_coverage(sd_rounded_rect(world_px - center, half_size, e.corner_radius));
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

float clip_rect_scissor(float2 world_px, float4 rect) {
    float2 pixel = floor(world_px);
    float2 lo = rect.xy;
    float2 hi = rect.xy + rect.zw;
    if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
        return 0.0;
    }
    return 1.0;
}

float4 apply_gamma(float4 premultiplied_linear) { return premultiplied_linear; }
