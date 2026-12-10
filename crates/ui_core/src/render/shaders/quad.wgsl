struct FrameUniforms {
    viewport: vec2<f32>,
    inv_viewport: vec2<f32>,
};

struct ClipEntry {
    rect: vec4<f32>,
    radii: vec4<f32>,
    parent: i32,
    motion_id: u32,
    pad1: u32,
    pad2: u32,
};

struct MotionSlot {
    affine_row0: vec4<f32>,
    affine_row1: vec4<f32>,
    color_override: vec4<f32>,
    border_override: vec4<f32>,
    params: vec4<f32>,
};

struct SolidQuad {
    rect: vec4<f32>,
    radii: vec4<f32>,
    color: vec4<f32>,
    clip_id: u32,
    motion_id: u32,
    flags: u32,
    pad0: u32,
};

struct EffectQuad {
    rect: vec4<f32>,
    radii: vec4<f32>,
    fill_a: vec4<f32>,
    fill_b: vec4<f32>,
    border_color: vec4<f32>,
    shadow_color: vec4<f32>,
    inner_shadow_color: vec4<f32>,
    inner_shadow_params: vec4<f32>,
    rim_primary: vec4<f32>,
    rim_secondary: vec4<f32>,
    rim_sheen: vec4<f32>,
    rim_params: vec4<f32>,
    border_width: f32,
    shadow_blur: f32,
    shadow_spread: f32,
    gradient_angle: f32,
    shadow_offset: vec2<f32>,
    gradient_kind: u32,
    clip_id: u32,
    motion_id: u32,
    flags: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> clips: array<ClipEntry>;
@group(0) @binding(2) var<storage, read> motions: array<MotionSlot>;
@group(1) @binding(0) var<storage, read> solid_quads: array<SolidQuad>;
@group(1) @binding(1) var<storage, read> effect_quads: array<EffectQuad>;

fn corner_radius_for(p: vec2<f32>, radii: vec4<f32>) -> f32 {
    if p.x >= 0.0 {
        if p.y >= 0.0 {
            return radii.z;
        }
        return radii.y;
    }
    if p.y >= 0.0 {
        return radii.w;
    }
    return radii.x;
}

fn sd_rounded_rect(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> f32 {
    let max_r = min(half_size.x, half_size.y);
    let r = clamp(corner_radius_for(p, radii), 0.0, max_r);
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - r;
}

fn apply_motion(p: vec2<f32>, motion_id: u32) -> vec2<f32> {
    let m = motions[motion_id];
    return vec2<f32>(
        m.affine_row0.x * p.x + m.affine_row0.y * p.y + m.affine_row0.z,
        m.affine_row1.x * p.x + m.affine_row1.y * p.y + m.affine_row1.z,
    );
}

fn eval_clip(world_pos: vec2<f32>, start_clip: u32) -> f32 {
    var cov: f32 = 1.0;
    var cid: i32 = i32(start_clip);
    var guard: u32 = 0u;
    while cid >= 0 && guard < 32u {
        let c = clips[u32(cid)];
        let half = c.rect.zw * 0.5;
        let center = c.rect.xy + half;
        var p = world_pos;
        if c.motion_id != 0u {
            let cm = motions[c.motion_id];
            let a = cm.affine_row0.x;
            let b = cm.affine_row0.y;
            let tx = cm.affine_row0.z;
            let c1 = cm.affine_row1.x;
            let d1 = cm.affine_row1.y;
            let ty = cm.affine_row1.z;
            let det = a * d1 - b * c1;
            if abs(det) > 0.00001 {
                let inv_det = 1.0 / det;
                let dx = world_pos.x - tx;
                let dy = world_pos.y - ty;
                p = vec2<f32>((d1 * dx - b * dy) * inv_det, (-c1 * dx + a * dy) * inv_det);
            }
        }
        let d = sd_rounded_rect(p - center, half, c.radii);
        let a = clamp(0.5 - d, 0.0, 1.0);
        cov = cov * a;
        if cov <= 0.0001 {
            return 0.0;
        }
        cid = c.parent;
        guard = guard + 1u;
    }
    return cov;
}

fn to_ndc(p: vec2<f32>) -> vec4<f32> {
    let ndc = vec2<f32>(
        p.x * frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - p.y * frame.inv_viewport.y * 2.0,
    );
    return vec4<f32>(ndc, 0.0, 1.0);
}

fn quad_uv(vi: u32) -> vec2<f32> {
    switch vi {
        case 0u: { return vec2<f32>(0.0, 0.0); }
        case 1u: { return vec2<f32>(1.0, 0.0); }
        case 2u: { return vec2<f32>(1.0, 1.0); }
        case 3u: { return vec2<f32>(0.0, 0.0); }
        case 4u: { return vec2<f32>(1.0, 1.0); }
        default: { return vec2<f32>(0.0, 1.0); }
    }
}

struct SolidVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) radii: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) world_pos: vec2<f32>,
    @location(5) @interpolate(flat) clip_id: u32,
};

@vertex
fn vs_solid(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> SolidVsOut {
    let q = solid_quads[ii];
    let uv = quad_uv(vi);
    let pad = 1.0;
    let origin = q.rect.xy - vec2<f32>(pad, pad);
    let size = q.rect.zw + vec2<f32>(pad * 2.0, pad * 2.0);
    let local_abs = origin + uv * size;
    let world = apply_motion(local_abs, q.motion_id);
    let half = q.rect.zw * 0.5;
    let center = q.rect.xy + half;
    let m = motions[q.motion_id];
    var col = q.color;
    if m.params.y > 0.5 {
        col = m.color_override;
    }
    col = col * m.params.x;

    var out: SolidVsOut;
    out.clip_pos = to_ndc(world);
    out.local_pos = local_abs - center;
    out.half_size = half;
    out.radii = q.radii;
    out.color = col;
    out.world_pos = world;
    out.clip_id = q.clip_id;
    return out;
}

@fragment
fn fs_solid(in: SolidVsOut) -> @location(0) vec4<f32> {
    let d = sd_rounded_rect(in.local_pos, in.half_size, in.radii);
    let cov = clamp(0.5 - d, 0.0, 1.0);
    if cov <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, in.clip_id);
    let total = cov * clip_cov;
    if total <= 0.0001 {
        discard;
    }
    return in.color * total;
}

struct EffectVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) world_pos: vec2<f32>,
    @location(2) @interpolate(flat) idx: u32,
};

@vertex
fn vs_effect(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> EffectVsOut {
    let q = effect_quads[ii];
    let uv = quad_uv(vi);
    let shadow_ext = q.shadow_blur * 2.5 + abs(q.shadow_spread) + max(abs(q.shadow_offset.x), abs(q.shadow_offset.y));
    let pad = max(2.0, shadow_ext + 2.0);
    let origin = q.rect.xy - vec2<f32>(pad, pad);
    let size = q.rect.zw + vec2<f32>(pad * 2.0, pad * 2.0);
    let local_abs = origin + uv * size;
    let world = apply_motion(local_abs, q.motion_id);
    let center = q.rect.xy + q.rect.zw * 0.5;

    var out: EffectVsOut;
    out.clip_pos = to_ndc(world);
    out.local_pos = local_abs - center;
    out.world_pos = world;
    out.idx = ii;
    return out;
}

fn erf_approx(x: f32) -> f32 {
    let s = sign(x);
    let a = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * exp(-a * a);
    return s * y;
}

fn shadow_coverage(p: vec2<f32>, half: vec2<f32>, radii: vec4<f32>, blur: f32, spread: f32) -> f32 {
    let sh_half = max(half + vec2<f32>(spread, spread), vec2<f32>(0.5, 0.5));
    let sh_radii = max(radii + vec4<f32>(spread, spread, spread, spread), vec4<f32>(0.0));
    let d = sd_rounded_rect(p, sh_half, sh_radii);
    if blur <= 0.5 {
        return clamp(0.5 - d, 0.0, 1.0);
    }
    let sigma = max(blur * 0.5, 0.5);
    return clamp(0.5 * (1.0 - erf_approx(d / (sigma * 1.41421356))), 0.0, 1.0);
}

fn sign_nz(v: f32) -> f32 {
    if v < 0.0 {
        return -1.0;
    }
    return 1.0;
}

fn sd_rounded_rect_normal(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> vec2<f32> {
    let max_r = min(half_size.x, half_size.y);
    let r = clamp(corner_radius_for(p, radii), 0.0, max_r);
    let q = abs(p) - half_size + vec2<f32>(r, r);
    if q.x > 0.0 && q.y > 0.0 {
        let g = vec2<f32>(sign_nz(p.x) * q.x, sign_nz(p.y) * q.y);
        let l = length(g);
        if l > 0.0001 {
            return g / l;
        }
    }
    if q.x > q.y {
        return vec2<f32>(sign_nz(p.x), 0.0);
    }
    return vec2<f32>(0.0, sign_nz(p.y));
}

fn over_premul(src: vec4<f32>, dst: vec4<f32>) -> vec4<f32> {
    return src + dst * (1.0 - src.a);
}

fn scale_premul_clamped(c: vec4<f32>, k: f32) -> vec4<f32> {
    if c.a <= 0.0001 || k <= 0.0001 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let eff_k = min(k, 1.0 / c.a);
    return clamp(c * eff_k, vec4<f32>(0.0), vec4<f32>(1.0));
}

@fragment
fn fs_effect(in: EffectVsOut) -> @location(0) vec4<f32> {
    let q = effect_quads[in.idx];
    let m = motions[q.motion_id];
    let half = q.rect.zw * 0.5;
    let clip_cov = eval_clip(in.world_pos, q.clip_id);
    if clip_cov <= 0.0001 {
        discard;
    }

    var accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);

    if q.shadow_color.a > 0.0001 {
        let sc = shadow_coverage(
            in.local_pos - q.shadow_offset,
            half,
            q.radii,
            q.shadow_blur,
            q.shadow_spread,
        );
        if sc > 0.0001 {
            accum = q.shadow_color * sc;
        }
    }

    let outer_d = sd_rounded_rect(in.local_pos, half, q.radii);
    let outer_cov = clamp(0.5 - outer_d, 0.0, 1.0);

    if outer_cov > 0.0001 {
        var fill_col = q.fill_a;
        if q.gradient_kind == 1u {
            let t = clamp((in.local_pos.x + half.x) / max(q.rect.z, 1.0), 0.0, 1.0);
            let base_grad = mix(q.fill_a, q.fill_b, t);
            if m.params.y > 0.5 {
                let mid = (q.fill_a + q.fill_b) * 0.5;
                let delta = base_grad - mid;
                fill_col = vec4<f32>(
                    clamp(m.color_override.rgb + delta.rgb, vec3<f32>(0.0), vec3<f32>(m.color_override.a)),
                    m.color_override.a,
                );
            } else {
                fill_col = base_grad;
            }
        } else if q.gradient_kind == 2u {
            let t = clamp((in.local_pos.y + half.y) / max(q.rect.w, 1.0), 0.0, 1.0);
            let base_grad = mix(q.fill_a, q.fill_b, t);
            if m.params.y > 0.5 {
                let mid = (q.fill_a + q.fill_b) * 0.5;
                let delta = base_grad - mid;
                fill_col = vec4<f32>(
                    clamp(m.color_override.rgb + delta.rgb, vec3<f32>(0.0), vec3<f32>(m.color_override.a)),
                    m.color_override.a,
                );
            } else {
                fill_col = base_grad;
            }
        } else if m.params.y > 0.5 {
            fill_col = m.color_override;
        } else if q.gradient_kind == 3u {
            let uv_norm = (in.local_pos - vec2<f32>(0.0, -half.y * 0.35)) / max(half, vec2<f32>(1.0, 1.0));
            let raw_t = clamp(length(uv_norm) * 0.85, 0.0, 1.0);
            let t = raw_t * raw_t * (3.0 - 2.0 * raw_t);
            fill_col = mix(q.fill_a, q.fill_b, t);
        }

        if q.inner_shadow_color.a > 0.0001 {
            let inner_sh = shadow_coverage(
                in.local_pos - q.inner_shadow_params.xy,
                half,
                q.radii,
                q.inner_shadow_params.z,
                -q.inner_shadow_params.w,
            );
            let inset_mask = clamp(1.0 - inner_sh, 0.0, 1.0);
            if inset_mask > 0.0001 {
                fill_col = over_premul(q.inner_shadow_color * inset_mask, fill_col);
            }
        }

        let has_rim = q.rim_params.w > 0.5;
        var top_w = 0.0;
        var side_w = 0.0;
        let rim_boost = max(m.params.w, 0.0);
        if has_rim {
            let v = clamp((in.local_pos.y + half.y) / max(q.rect.w, 1.0), 0.0, 1.0);
            let n = sd_rounded_rect_normal(in.local_pos, half, q.radii);
            top_w = pow(clamp(-n.y, 0.0, 1.0), 1.15);
            side_w = abs(n.x) * pow(1.0 - v, 2.4);
            let top_dist = max(in.local_pos.y + half.y, 0.0);
            if q.rim_sheen.a > 0.0001 {
                let sheen_k = clamp(exp(-top_dist / max(q.rim_params.z, 2.0)) * clamp(rim_boost, 0.5, 1.5), 0.0, 1.0);
                fill_col = over_premul(scale_premul_clamped(q.rim_sheen, sheen_k), fill_col);
            }
        }

        if q.border_width > 0.0 && (q.border_color.a > 0.0001 || m.params.z > 0.5 || has_rim) {
            let inner_half = max(half - vec2<f32>(q.border_width, q.border_width), vec2<f32>(0.0, 0.0));
            let inner_radii = max(q.radii - vec4<f32>(q.border_width), vec4<f32>(0.0));
            let inner_d = sd_rounded_rect(in.local_pos, inner_half, inner_radii);
            let inner_cov = clamp(0.5 - inner_d, 0.0, 1.0);
            let border_cov = max(outer_cov - inner_cov, 0.0);
            var bcol = q.border_color;
            if m.params.z > 0.5 {
                bcol = m.border_override;
            }
            if has_rim {
                bcol = over_premul(scale_premul_clamped(q.rim_secondary, side_w * rim_boost), bcol);
                bcol = over_premul(scale_premul_clamped(q.rim_primary, top_w * rim_boost), bcol);
            }
            let border_comp = over_premul(bcol, fill_col);
            let surface = fill_col * inner_cov + border_comp * border_cov;
            if surface.a > 0.0001 {
                accum = over_premul(surface, accum);
            }
        } else if fill_col.a > 0.0001 {
            accum = over_premul(fill_col * outer_cov, accum);
        }
    }

    let final_col = accum * (clip_cov * m.params.x);
    if final_col.a <= 0.0001 {
        discard;
    }
    return final_col;
}
