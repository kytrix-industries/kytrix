float aa_coverage(float d) {
    float w = max(length(vec2(dFdx(d), dFdy(d))), 1e-5);
    return saturate(0.5 - d / w);
}


float aa_coverage_sd(vec2 p, vec2 half_size, vec4 radii, vec2 frag) {
    vec2 pixel = floor(frag);
    vec2 base = pixel - mod(pixel, vec2(2.0));
    vec2 step = vec2(dFdx(p.x), dFdy(p.y));
    vec2 offset = (base + 0.5 - frag) * step;
    float d = sd_rounded_rect(p, half_size, radii);
    float d0 = sd_rounded_rect(p + offset, half_size, radii);
    float d1 = sd_rounded_rect(p + offset + vec2(step.x, 0.0), half_size, radii);
    float d2 = sd_rounded_rect(p + offset + vec2(0.0, step.y), half_size, radii);
    float w = max(length(vec2(d1 - d0, d2 - d0)), 1e-5);
    return saturate(0.5 - d / w);
}


float clip_mask(vec2 world_px, uint clip_index, uint clip_depth) {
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
            vec2 half_size = e.rect.zw * 0.5;
            vec2 center = e.rect.xy + half_size;
            m *= aa_coverage(sd_rounded_rect(world_px - center, half_size, e.corner_radius));
        } else {
            vec2 pixel = floor(world_px);
            vec2 lo = e.rect.xy;
            vec2 hi = e.rect.xy + e.rect.zw;
            if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
                return 0.0;
            }
        }
        idx = e.meta.x;
    }
    return m;
}


float clip_mask(vec2 world_px, uint clip_index, uint clip_depth, vec2 frag) {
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
            vec2 half_size = e.rect.zw * 0.5;
            vec2 center = e.rect.xy + half_size;
            m *= aa_coverage_sd(world_px - center, half_size, e.corner_radius, frag);
        } else {
            vec2 pixel = floor(world_px);
            vec2 lo = e.rect.xy;
            vec2 hi = e.rect.xy + e.rect.zw;
            if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
                return 0.0;
            }
        }
        idx = e.meta.x;
    }
    return m;
}


float clip_rect_scissor(vec2 world_px, vec4 rect) {
    vec2 pixel = floor(world_px);
    vec2 lo = rect.xy;
    vec2 hi = rect.xy + rect.zw;
    if (pixel.x < lo.x || pixel.y < lo.y || pixel.x >= hi.x || pixel.y >= hi.y) {
        return 0.0;
    }
    return 1.0;
}


float clip_item_mask(vec2 world_px, uint clip_index) {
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
    vec2 half_size = e.rect.zw * 0.5;
    vec2 p = world_px - (e.rect.xy + half_size);
    float radius = (p.x > 0.0) ? ((p.y > 0.0) ? e.corner_radius.z : e.corner_radius.y)
                               : ((p.y > 0.0) ? e.corner_radius.w : e.corner_radius.x);
    if (radius <= 0.0) {
        return clip_rect_scissor(world_px, e.rect);
    }
    return aa_coverage(sd_rounded_rect(p, half_size, e.corner_radius));
}


float clip_item_mask(vec2 world_px, uint clip_index, vec2 frag) {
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
    vec2 half_size = e.rect.zw * 0.5;
    vec2 p = world_px - (e.rect.xy + half_size);
    float radius = (p.x > 0.0) ? ((p.y > 0.0) ? e.corner_radius.z : e.corner_radius.y)
                               : ((p.y > 0.0) ? e.corner_radius.w : e.corner_radius.x);
    if (radius <= 0.0) {
        return clip_rect_scissor(world_px, e.rect);
    }
    return aa_coverage_sd(p, half_size, e.corner_radius, frag);
}


vec2 quad_world_px(GpuPrimitive p, vec2 local_px) {
    vec2 half_size = max(p.bounds.zw, vec2(0.0)) * 0.5;
    return local_px + p.bounds.xy + half_size;
}


vec4 shade_primitive(GpuPrimitive p, vec2 local_px, vec2 uv, vec2 frag) {
    uint kind = primitive_kind(p);

    vec2 half_size = max(p.bounds.zw, vec2(0.0)) * 0.5;

    vec4 color;
    if (kind == KYTRIX_KIND_GLYPH) {
        float coverage = texture(glyph_atlas, vec3(uv, float(primitive_page(p)))).r;
        color = p.color0 * coverage;
    } else if (kind == KYTRIX_KIND_COLOR_GLYPH) {
        vec4 texel = texture(color_glyph_atlas, vec3(uv, float(primitive_page(p))));
        color = vec4(texel.rgb * texel.a, texel.a);
    } else if (kind == KYTRIX_KIND_IMAGE) {
        color = texture(image_atlas, vec3(uv, float(primitive_page(p)))) * p.color0;
    } else if (kind == KYTRIX_KIND_SHADOW) {
        color = p.color0 * analytic_shadow(local_px, half_size, p.corner_radius, p.params0.y);
    } else {
        float coverage = aa_coverage_sd(local_px, half_size, p.corner_radius, frag);
        uint gradient = uint(p.params0.z);
        vec4 fill = (gradient == KYTRIX_GRADIENT_NONE)
                        ? p.color0
                        : gradient_eval(gradient, local_px, half_size, p.color0, p.color1);
        color = fill * coverage;
        float border = p.params0.x;
        if (border > 0.0) {
            vec4 inner_radii = max(p.corner_radius - border, vec4(0.0));
            vec2 inner_half = max(half_size - border, vec2(0.0));
            float inner = aa_coverage_sd(local_px, inner_half, inner_radii, frag);
            float ring = max(coverage - inner, 0.0);
            color += (p.color1 - fill * p.color1.a) * ring;
        }
    }
    return color;
}
