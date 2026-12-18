struct GpuBrandLoader {
    float4 rect;
    float opacity;
    uint clip_id;
    uint motion_id;
    uint variant;
};

struct BrandLoaderVsOut {
    float4 clip_pos [[position]];
    float2 canon_pos;
    float2 world_pos;
    uint idx [[flat]];
    float2 gray_range [[flat]];
    float2 green_range [[flat]];
    float aa_scale [[flat]];
};

inline float2 eval_ribbon_window(float p) {
    if (p < 0.34) {
        float t = p / 0.34;
        float inv = 1.0 - t;
        return float2(0.0, 1.0 - inv * inv * inv);
    } else if (p < 0.58) {
        return float2(0.0, 1.0);
    } else if (p < 0.94) {
        float t = (p - 0.58) / 0.36;
        float e = 0.0;
        if (t < 0.5) {
            e = 4.0 * t * t * t;
        } else {
            float inv = -2.0 * t + 2.0;
            e = 1.0 - 0.5 * inv * inv * inv;
        }
        return float2(e, 1.0);
    }
    return float2(1.0, 1.0);
}

vertex BrandLoaderVsOut vs_brand_loader(
    uint vi [[vertex_id]],
    uint sv_ii [[instance_id]],
    constant MetalUniforms& u [[buffer(0)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const GpuBrandLoader* brand_loaders [[buffer(3)]]
) {
    uint ii = sv_ii + u.base_instance;
    GpuBrandLoader loader = brand_loaders[ii];
    MotionSlot m = load_motion(loader.motion_id, motions);
    float4 rect = (m.params.w > 0.5) ? m.rect_override : loader.rect;
    float2 local_abs = expanded_quad(rect, 1.0, vi);
    float2 world = apply_motion(local_abs, loader.motion_id, motions);
    float2 canon_pos = ((local_abs - rect.xy) / max(rect.zw, float2(1.0, 1.0))) * 256.0;
    float u_phase = m.affine_row0.w;
    float p_gray = fract(u_phase + 0.55);
    float p_green = fract(u_phase + 0.37);
    BrandLoaderVsOut res;
    res.clip_pos = to_ndc(world, u.inv_viewport);
    res.canon_pos = canon_pos;
    res.world_pos = world;
    res.idx = ii;
    res.gray_range = eval_ribbon_window(p_gray);
    res.green_range = eval_ribbon_window(p_green);
    res.aa_scale = 256.0 / max(min(rect.z, rect.w), 1.0);
    return res;
}

inline float eval_ribbon_sd(float2 p, uint variant, float2 range) {
    if (range.y - range.x <= 0.0001) {
        return 1e6;
    }
    bool small = variant != 0u;
    float x_mid = small ? 67.05 : 70.5;
    float hw = small ? 27.2 : 25.0;
    float y_top = small ? 19.88 : 26.0;
    float y0 = small ? 77.6720 : 79.7440;
    float r_top = small ? 17.41 : 16.0;
    float r_end = small ? 18.5 : 17.0;
    float a1 = small ? 0.865258 : 0.890118;
    float r1 = small ? 97.4680 : 94.3840;
    float2 c1 = small ? float2(164.5180, 77.6720) : float2(164.8840, 79.7440);
    float2 j1 = small ? float2(101.3155, 151.8707) : float2(105.4862, 153.0941);
    float2 t1 = small ? float2(0.76126956, 0.64843554) : float2(0.77714596, 0.62932039);
    float r2 = small ? 413.7454 : 450.2218;
    float2 c2 = small ? float2(369.6061, -163.0982) : float2(388.8200, -196.7939);
    float2 j2 = small ? float2(162.7334, 195.2159) : float2(163.7091, 193.1096);
    float2 t2 = float2(0.86602540, 0.5);
    float2 n2 = float2(-0.5, 0.86602540);
    float s0 = small ? 57.7920 : 53.7440;
    float s1 = small ? 142.1270 : 137.7569;
    float s2 = small ? 217.4036 : 208.4776;
    float s_total = small ? 271.0719 : 255.2584;

    float s = 0.0;
    float d_lat = 0.0;
    if (p.y <= y0) {
        s = p.y - y_top;
        d_lat = abs(p.x - x_mid);
    } else if (dot(p - j1, t1) < 0.0) {
        float2 v = p - c1;
        float th = 0.0;
        if (dot(v, v) >= 1e-6) {
            th = clamp(atan2(v.y, -v.x), 0.0, a1);
        }
        s = s0 + r1 * th;
        d_lat = abs(length(v) - r1);
    } else if (dot(p - j2, t2) < 0.0) {
        float2 v = p - c2;
        float th = a1;
        if (dot(v, v) >= 1e-6) {
            th = clamp(atan2(v.y, -v.x), a1, 1.04719755);
        }
        s = s1 + r2 * (th - a1);
        d_lat = abs(length(v) - r2);
    } else {
        float2 q = p - j2;
        s = s2 + dot(q, t2);
        d_lat = abs(dot(q, n2));
    }

    float s_a = range.x * s_total;
    float s_b = range.y * s_total;
    float half_len = 0.5 * (s_b - s_a);
    float ds = s - 0.5 * (s_a + s_b);
    float r_cap = (ds < 0.0) ? r_top : r_end;
    float r = min(r_cap, min(half_len, hw));
    float2 box_q = float2(abs(ds) - half_len + r, d_lat - hw + r);
    return min(max(box_q.x, box_q.y), 0.0) + length(max(box_q, float2(0.0, 0.0))) - r;
}

inline float3 eval_desc_gradient(float2 p) {
    float2 a = float2(56.0, 28.0);
    float2 ab = float2(150.0, 196.0);
    float t = clamp(dot(p - a, ab) / 60916.0, 0.0, 1.0);
    float3 c0 = float3(0.06847817, 0.08021982, 0.11193243);
    float3 c1 = float3(0.13286832, 0.15592646, 0.21586050);
    float3 c2 = float3(0.24228112, 0.27889426, 0.36625260);
    if (t <= 0.55) {
        return mix(c0, c1, t / 0.55);
    }
    return mix(c1, c2, (t - 0.55) / 0.45);
}

inline float3 eval_asc_gradient(float2 p) {
    float2 a = float2(56.0, 228.0);
    float2 ab = float2(150.0, -198.0);
    float t = clamp(dot(p - a, ab) / 61704.0, 0.0, 1.0);
    float3 c0 = float3(0.00802319, 0.27049779, 0.13843162);
    float3 c1 = float3(0.02732089, 0.52711513, 0.25818285);
    float3 c2 = float3(0.13843162, 0.76052450, 0.45641102);
    if (t <= 0.52) {
        return mix(c0, c1, t / 0.52);
    }
    return mix(c1, c2, (t - 0.52) / 0.48);
}

fragment float4 fs_brand_loader(
    BrandLoaderVsOut input [[stage_in]],
    device const ClipEntry* clips [[buffer(1)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const GpuBrandLoader* brand_loaders [[buffer(3)]]
) {
    GpuBrandLoader loader = brand_loaders[input.idx];
    MotionSlot m = load_motion(loader.motion_id, motions);
    float4 rect = (m.params.w > 0.5) ? m.rect_override : loader.rect;
    if (rect.z <= 0.5 || rect.w <= 0.5) {
        discard_fragment();
    }
    float clip_cov = eval_clip(input.world_pos, loader.clip_id, clips, motions);
    if (clip_cov <= 0.0001) {
        discard_fragment();
    }
    float alpha_mul = clamp(loader.opacity, 0.0, 1.0) * m.params.x * clip_cov;
    if (alpha_mul <= 0.0001) {
        discard_fragment();
    }

    float2 p = input.canon_pos;
    bool has_green = input.green_range.y - input.green_range.x > 0.0001;
    float d_green_live = 1e6;
    float green_cov = 0.0;
    if (has_green) {
        d_green_live = eval_ribbon_sd(float2(p.x, 256.0 - p.y), loader.variant, input.green_range);
        green_cov = clamp(0.5 - d_green_live / input.aa_scale, 0.0, 1.0);
        if (green_cov >= 0.999) {
            float out_a = green_cov * alpha_mul;
            return float4(eval_asc_gradient(p) * out_a, out_a);
        }
    }

    bool has_gray = input.gray_range.y - input.gray_range.x > 0.0001;
    float gray_cov = 0.0;
    if (has_gray) {
        float d_gray = eval_ribbon_sd(p, loader.variant, input.gray_range);
        gray_cov = clamp(0.5 - d_gray / input.aa_scale, 0.0, 1.0);
    }

    if (green_cov <= 0.0001 && gray_cov <= 0.0001) {
        discard_fragment();
    }

    float4 accum = float4(0.0, 0.0, 0.0, 0.0);
    if (gray_cov > 0.0001) {
        float3 gray_rgb = eval_desc_gradient(p);
        if (has_green) {
            float3 shadow_rgb = float3(0.00273174, 0.00604883, 0.00518152);
            float u_rad = clamp(length(p - float2(98.0, 138.0)) / 56.0, 0.0, 1.0);
            float shadow_a = (u_rad <= 0.58)
                ? mix(0.54, 0.14, u_rad / 0.58)
                : mix(0.14, 0.0, (u_rad - 0.58) / 0.42);
            float prox = 1.0 - smoothstep(0.0, 42.0, d_green_live);
            gray_rgb = mix(gray_rgb, shadow_rgb, shadow_a * prox);
        }
        accum = float4(gray_rgb * gray_cov, gray_cov);
    }
    if (green_cov > 0.0001) {
        float4 green_premul = float4(eval_asc_gradient(p) * green_cov, green_cov);
        accum = green_premul + accum * (1.0 - green_cov);
    }

    float4 final_col = accum * alpha_mul;
    if (final_col.a <= 0.0001) {
        discard_fragment();
    }
    return final_col;
}
