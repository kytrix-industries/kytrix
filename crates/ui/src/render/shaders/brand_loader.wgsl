struct GpuBrandLoader {
    rect: vec4<f32>,
    opacity: f32,
    clip_id: u32,
    motion_id: u32,
    variant: u32,
};
@group(1) @binding(0) var<storage, read> brand_loaders: array<GpuBrandLoader>;

struct BrandLoaderVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) canon_pos: vec2<f32>,
    @location(1) world_pos: vec2<f32>,
    @location(2) @interpolate(flat) idx: u32,
    @location(3) @interpolate(flat) gray_range: vec2<f32>,
    @location(4) @interpolate(flat) green_range: vec2<f32>,
    @location(5) @interpolate(flat) aa_scale: f32,
};

fn eval_ribbon_window(p: f32) -> vec2<f32> {
    if p < 0.34 {
        let t = p / 0.34;
        let inv = 1.0 - t;
        return vec2<f32>(0.0, 1.0 - inv * inv * inv);
    } else if p < 0.58 {
        return vec2<f32>(0.0, 1.0);
    } else if p < 0.94 {
        let t = (p - 0.58) / 0.36;
        var e = 0.0;
        if t < 0.5 {
            e = 4.0 * t * t * t;
        } else {
            let inv = -2.0 * t + 2.0;
            e = 1.0 - 0.5 * inv * inv * inv;
        }
        return vec2<f32>(e, 1.0);
    }
    return vec2<f32>(1.0, 1.0);
}

@vertex
fn vs_brand_loader(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> BrandLoaderVsOut {
    let loader = brand_loaders[ii];
    let m = motions[loader.motion_id];
    let rect = select(loader.rect, m.rect_override, m.params.w > 0.5);
    let local_abs = expanded_quad(rect, 1.0, vi);
    let world = apply_motion(local_abs, loader.motion_id);
    let canon_pos = ((local_abs - rect.xy) / max(rect.zw, vec2<f32>(1.0, 1.0))) * 256.0;
    let u = m.affine_row0.w;
    let p_gray = fract(u + 0.55);
    let p_green = fract(u + 0.37);
    let gray_range = eval_ribbon_window(p_gray);
    let green_range = eval_ribbon_window(p_green);
    let aa_scale = 256.0 / max(min(rect.z, rect.w), 1.0);
    return BrandLoaderVsOut(to_ndc(world), canon_pos, world, ii, gray_range, green_range, aa_scale);
}

fn eval_ribbon_sd(p: vec2<f32>, variant: u32, range: vec2<f32>) -> f32 {
    if range.y - range.x <= 0.0001 {
        return 1e6;
    }
    let small = variant != 0u;
    let x_mid = select(70.5, 67.05, small);
    let hw = select(25.0, 27.2, small);
    let y_top = select(26.0, 19.88, small);
    let y0 = select(79.7440, 77.6720, small);
    let r_top = select(16.0, 17.41, small);
    let r_end = select(17.0, 18.5, small);
    let a1 = select(0.890118, 0.865258, small);
    let r1 = select(94.3840, 97.4680, small);
    let c1 = select(vec2<f32>(164.8840, 79.7440), vec2<f32>(164.5180, 77.6720), small);
    let j1 = select(vec2<f32>(105.4862, 153.0941), vec2<f32>(101.3155, 151.8707), small);
    let t1 = select(vec2<f32>(0.77714596, 0.62932039), vec2<f32>(0.76126956, 0.64843554), small);
    let r2 = select(450.2218, 413.7454, small);
    let c2 = select(vec2<f32>(388.8200, -196.7939), vec2<f32>(369.6061, -163.0982), small);
    let j2 = select(vec2<f32>(163.7091, 193.1096), vec2<f32>(162.7334, 195.2159), small);
    let t2 = vec2<f32>(0.86602540, 0.5);
    let n2 = vec2<f32>(-0.5, 0.86602540);
    let s0 = select(53.7440, 57.7920, small);
    let s1 = select(137.7569, 142.1270, small);
    let s2 = select(208.4776, 217.4036, small);
    let s_total = select(255.2584, 271.0719, small);

    var s = 0.0;
    var d_lat = 0.0;
    if p.y <= y0 {
        s = p.y - y_top;
        d_lat = abs(p.x - x_mid);
    } else if dot(p - j1, t1) < 0.0 {
        let v = p - c1;
        var th = 0.0;
        if dot(v, v) >= 1e-6 {
            th = clamp(atan2(v.y, -v.x), 0.0, a1);
        }
        s = s0 + r1 * th;
        d_lat = abs(length(v) - r1);
    } else if dot(p - j2, t2) < 0.0 {
        let v = p - c2;
        var th = a1;
        if dot(v, v) >= 1e-6 {
            th = clamp(atan2(v.y, -v.x), a1, 1.04719755);
        }
        s = s1 + r2 * (th - a1);
        d_lat = abs(length(v) - r2);
    } else {
        let q = p - j2;
        s = s2 + dot(q, t2);
        d_lat = abs(dot(q, n2));
    }

    let s_a = range.x * s_total;
    let s_b = range.y * s_total;
    let half_len = 0.5 * (s_b - s_a);
    let ds = s - 0.5 * (s_a + s_b);
    let r_cap = select(r_end, r_top, ds < 0.0);
    let r = min(r_cap, min(half_len, hw));
    let box_q = vec2<f32>(abs(ds) - half_len + r, d_lat - hw + r);
    return min(max(box_q.x, box_q.y), 0.0) + length(max(box_q, vec2<f32>(0.0, 0.0))) - r;
}

fn eval_desc_gradient(p: vec2<f32>) -> vec3<f32> {
    let a = vec2<f32>(56.0, 28.0);
    let ab = vec2<f32>(150.0, 196.0);
    let t = clamp(dot(p - a, ab) / 60916.0, 0.0, 1.0);
    let c0 = vec3<f32>(0.06847817, 0.08021982, 0.11193243);
    let c1 = vec3<f32>(0.13286832, 0.15592646, 0.21586050);
    let c2 = vec3<f32>(0.24228112, 0.27889426, 0.36625260);
    if t <= 0.55 {
        return mix(c0, c1, t / 0.55);
    }
    return mix(c1, c2, (t - 0.55) / 0.45);
}

fn eval_asc_gradient(p: vec2<f32>) -> vec3<f32> {
    let a = vec2<f32>(56.0, 228.0);
    let ab = vec2<f32>(150.0, -198.0);
    let t = clamp(dot(p - a, ab) / 61704.0, 0.0, 1.0);
    let c0 = vec3<f32>(0.00802319, 0.27049779, 0.13843162);
    let c1 = vec3<f32>(0.02732089, 0.52711513, 0.25818285);
    let c2 = vec3<f32>(0.13843162, 0.76052450, 0.45641102);
    if t <= 0.52 {
        return mix(c0, c1, t / 0.52);
    }
    return mix(c1, c2, (t - 0.52) / 0.48);
}

@fragment
fn fs_brand_loader(in: BrandLoaderVsOut) -> @location(0) vec4<f32> {
    let loader = brand_loaders[in.idx];
    let m = motions[loader.motion_id];
    let rect = select(loader.rect, m.rect_override, m.params.w > 0.5);
    if rect.z <= 0.5 || rect.w <= 0.5 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, loader.clip_id);
    if clip_cov <= 0.0001 {
        discard;
    }
    let alpha_mul = clamp(loader.opacity, 0.0, 1.0) * m.params.x * clip_cov;
    if alpha_mul <= 0.0001 {
        discard;
    }

    let p = in.canon_pos;
    let has_green = in.green_range.y - in.green_range.x > 0.0001;
    var d_green_live = 1e6;
    var green_cov = 0.0;
    if has_green {
        d_green_live = eval_ribbon_sd(vec2<f32>(p.x, 256.0 - p.y), loader.variant, in.green_range);
        green_cov = clamp(0.5 - d_green_live / in.aa_scale, 0.0, 1.0);
        if green_cov >= 0.999 {
            let out_a = green_cov * alpha_mul;
            return vec4<f32>(eval_asc_gradient(p) * out_a, out_a);
        }
    }

    let has_gray = in.gray_range.y - in.gray_range.x > 0.0001;
    var gray_cov = 0.0;
    if has_gray {
        let d_gray = eval_ribbon_sd(p, loader.variant, in.gray_range);
        gray_cov = clamp(0.5 - d_gray / in.aa_scale, 0.0, 1.0);
    }

    if green_cov <= 0.0001 && gray_cov <= 0.0001 {
        discard;
    }

    var accum = vec4<f32>(0.0);
    if gray_cov > 0.0001 {
        var gray_rgb = eval_desc_gradient(p);
        if has_green {
            let shadow_rgb = vec3<f32>(0.00273174, 0.00604883, 0.00518152);
            let u_rad = clamp(length(p - vec2<f32>(98.0, 138.0)) / 56.0, 0.0, 1.0);
            let shadow_a = select(
                mix(0.14, 0.0, (u_rad - 0.58) / 0.42),
                mix(0.54, 0.14, u_rad / 0.58),
                u_rad <= 0.58
            );
            let prox = 1.0 - smoothstep(0.0, 42.0, d_green_live);
            gray_rgb = mix(gray_rgb, shadow_rgb, shadow_a * prox);
        }
        accum = vec4<f32>(gray_rgb * gray_cov, gray_cov);
    }
    if green_cov > 0.0001 {
        let green_premul = vec4<f32>(eval_asc_gradient(p) * green_cov, green_cov);
        accum = green_premul + accum * (1.0 - green_cov);
    }

    let final_col = accum * alpha_mul;
    if final_col.a <= 0.0001 {
        discard;
    }
    return final_col;
}
