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

struct ImageUniform {
    rect: vec4<f32>,
    radii: vec4<f32>,
    uv: vec4<f32>,
    tint: vec4<f32>,
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> clips: array<ClipEntry>;
@group(0) @binding(2) var<storage, read> motions: array<MotionSlot>;

@group(1) @binding(0) var<uniform> img: ImageUniform;
@group(1) @binding(1) var src_tex: texture_2d<f32>;
@group(1) @binding(2) var src_sampler: sampler;

fn corner_radius_for(p: vec2<f32>, radii: vec4<f32>) -> f32 {
    if p.x >= 0.0 {
        if p.y >= 0.0 { return radii.z; }
        return radii.y;
    }
    if p.y >= 0.0 { return radii.w; }
    return radii.x;
}

fn sd_rounded_rect(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> f32 {
    let max_r = min(half_size.x, half_size.y);
    let r = clamp(corner_radius_for(p, radii), 0.0, max_r);
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - r;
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
        cov = cov * clamp(0.5 - d, 0.0, 1.0);
        if cov <= 0.0001 {
            return 0.0;
        }
        cid = c.parent;
        guard = guard + 1u;
    }
    return cov;
}

fn apply_motion(p: vec2<f32>, motion_id: u32) -> vec2<f32> {
    let m = motions[motion_id];
    return vec2<f32>(
        m.affine_row0.x * p.x + m.affine_row0.y * p.y + m.affine_row0.z,
        m.affine_row1.x * p.x + m.affine_row1.y * p.y + m.affine_row1.z,
    );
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

fn srgb_to_linear_ch(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

struct ImageVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) world_pos: vec2<f32>,
};

@vertex
fn vs_image(@builtin(vertex_index) vi: u32) -> ImageVsOut {
    let corner = quad_uv(vi);
    let pad = 1.0;
    let origin = img.rect.xy - vec2<f32>(pad, pad);
    let size = img.rect.zw + vec2<f32>(pad * 2.0, pad * 2.0);
    let local_abs = origin + corner * size;
    let world = apply_motion(local_abs, img.motion_id);
    let half = img.rect.zw * 0.5;
    let center = img.rect.xy + half;
    let ndc = vec2<f32>(
        world.x * frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - world.y * frame.inv_viewport.y * 2.0,
    );
    var out: ImageVsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_pos = local_abs - center;
    out.world_pos = world;
    return out;
}

@fragment
fn fs_image(in: ImageVsOut) -> @location(0) vec4<f32> {
    let half = img.rect.zw * 0.5;
    let d = sd_rounded_rect(in.local_pos, half, img.radii);
    let cov = clamp(0.5 - d, 0.0, 1.0);
    if cov <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, img.clip_id);
    let m = motions[img.motion_id];
    let mask = cov * clip_cov * m.params.x;
    if mask <= 0.0001 {
        discard;
    }
    let inner_uv = clamp((in.local_pos + half) / max(img.rect.zw, vec2<f32>(1.0, 1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
    let tex_uv = mix(img.uv.xy, img.uv.zw, inner_uv);
    let s = textureSample(src_tex, src_sampler, tex_uv);
    let a = clamp(s.a, 0.0, 1.0);
    if a <= 0.0001 {
        discard;
    }
    let sr = clamp(s.r / a, 0.0, 1.0);
    let sg = clamp(s.g / a, 0.0, 1.0);
    let sb = clamp(s.b / a, 0.0, 1.0);
    let lin = vec4<f32>(
        srgb_to_linear_ch(sr) * a,
        srgb_to_linear_ch(sg) * a,
        srgb_to_linear_ch(sb) * a,
        a,
    );
    return lin * img.tint * mask;
}
