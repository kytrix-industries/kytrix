#include <metal_stdlib>
using namespace metal;

struct MetalUniforms {
    float2 viewport;
    float2 inv_viewport;
    uint base_instance;
    uint extra_idx;
    uint pad0;
    uint pad1;
};

struct ClipEntry {
    float4 rect;
    float4 radii;
    int parent;
    uint motion_id;
    uint pad1;
    uint pad2;
};

struct MotionSlot {
    float4 affine_row0;
    float4 affine_row1;
    float4 color_override;
    float4 border_override;
    float4 rect_override;
    float4 params;
};

inline float corner_radius_for(float2 p, float4 radii) {
    if (p.x >= 0.0) {
        return (p.y >= 0.0) ? radii.z : radii.y;
    }
    return (p.y >= 0.0) ? radii.w : radii.x;
}

inline float sd_box(float2 p, float2 half_sz) {
    float2 d = abs(p) - half_sz;
    return (d.x > 0.0 && d.y > 0.0) ? length(d) : max(d.x, d.y);
}

inline float sd_rounded_rect(float2 p, float2 half_sz, float4 radii) {
    if (radii.x == 0.0 && radii.y == 0.0 && radii.z == 0.0 && radii.w == 0.0) {
        return sd_box(p, half_sz);
    }
    float r = clamp(corner_radius_for(p, radii), 0.0, max(min(half_sz.x, half_sz.y), 0.0));
    float2 q = abs(p) - half_sz + float2(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, float2(0.0, 0.0))) - r;
}

inline MotionSlot load_motion(uint mid, device const MotionSlot* motions) {
    return motions[mid];
}

inline float2 apply_motion(float2 p, uint mid, device const MotionSlot* motions) {
    if (mid == 0u) {
        return p;
    }
    MotionSlot m = motions[mid];
    return float2(
        m.affine_row0.x * p.x + m.affine_row0.y * p.y + m.affine_row0.z,
        m.affine_row1.x * p.x + m.affine_row1.y * p.y + m.affine_row1.z
    );
}

inline float eval_clip(
    float2 world_pos,
    uint start_clip,
    device const ClipEntry* clips,
    device const MotionSlot* motions
) {
    if (start_clip == 0u) {
        return 1.0;
    }
    float cov = 1.0;
    int cid = int(start_clip);
    uint guard = 0u;
    while (cid > 0 && guard < 64u) {
        ClipEntry c = clips[uint(cid)];
        if (c.rect.z <= 0.0 || c.rect.w <= 0.0) {
            return 0.0;
        }
        float2 half_sz = c.rect.zw * 0.5;
        if (c.motion_id == 0u
            && c.radii.x == 0.0
            && c.radii.y == 0.0
            && c.radii.z == 0.0
            && c.radii.w == 0.0) {
            float2 d_box = abs(world_pos - (c.rect.xy + half_sz)) - half_sz;
            float sd = (d_box.x > 0.0 && d_box.y > 0.0) ? length(d_box) : max(d_box.x, d_box.y);
            cov *= saturate(0.5 - sd);
        } else {
            float2 p = world_pos;
            if (c.motion_id != 0u) {
                MotionSlot cm = motions[c.motion_id];
                float det = cm.affine_row0.x * cm.affine_row1.y - cm.affine_row0.y * cm.affine_row1.x;
                if (abs(det) <= 0.00001) {
                    return 0.0;
                }
                float2 d = world_pos - float2(cm.affine_row0.z, cm.affine_row1.z);
                p = float2(
                    cm.affine_row1.y * d.x - cm.affine_row0.y * d.y,
                    -cm.affine_row1.x * d.x + cm.affine_row0.x * d.y
                ) / det;
            }
            cov *= saturate(0.5 - sd_rounded_rect(p - (c.rect.xy + half_sz), half_sz, c.radii));
        }
        if (cov <= 0.0001) {
            return 0.0;
        }
        cid = c.parent;
        guard += 1u;
    }
    return cov;
}

inline float4 to_ndc(float2 p, float2 inv_viewport) {
    return float4(
        p.x * inv_viewport.x * 2.0 - 1.0,
        1.0 - p.y * inv_viewport.y * 2.0,
        0.0,
        1.0
    );
}

inline float2 quad_uv(uint vi) {
    switch (vi) {
        case 0u:
        case 3u:
            return float2(0.0, 0.0);
        case 1u:
            return float2(1.0, 0.0);
        case 2u:
        case 4u:
            return float2(1.0, 1.0);
        default:
            return float2(0.0, 1.0);
    }
}

inline float2 expanded_quad(float4 rect, float pad, uint vi) {
    return rect.xy - float2(pad, pad) + quad_uv(vi) * (rect.zw + float2(pad * 2.0, pad * 2.0));
}
