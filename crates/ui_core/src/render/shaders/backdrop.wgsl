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

struct BackdropUniform {
    rect: vec4<f32>,
    radii: vec4<f32>,
    texel_offset: vec2<f32>,
    clip_id: u32,
    motion_id: u32,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> clips: array<ClipEntry>;
@group(0) @binding(2) var<storage, read> motions: array<MotionSlot>;

@group(1) @binding(0) var<uniform> bd: BackdropUniform;
@group(1) @binding(1) var src_tex: texture_2d<f32>;
@group(1) @binding(2) var src_sampler: sampler;

struct FullscreenOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> FullscreenOut {
    var pos: vec2<f32>;
    var uv: vec2<f32>;
    switch vi {
        case 0u: { pos = vec2<f32>(-1.0, 1.0); uv = vec2<f32>(0.0, 0.0); }
        case 1u: { pos = vec2<f32>(3.0, 1.0); uv = vec2<f32>(2.0, 0.0); }
        default: { pos = vec2<f32>(-1.0, -3.0); uv = vec2<f32>(0.0, 2.0); }
    }
    var out: FullscreenOut;
    out.pos = vec4<f32>(pos, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs_kawase_down(in: FullscreenOut) -> @location(0) vec4<f32> {
    let o = bd.texel_offset;
    let c = textureSample(src_tex, src_sampler, in.uv) * 4.0;
    let s1 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(-o.x, -o.y));
    let s2 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(o.x, -o.y));
    let s3 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(-o.x, o.y));
    let s4 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(o.x, o.y));
    return (c + s1 + s2 + s3 + s4) * 0.125;
}

@fragment
fn fs_kawase_up(in: FullscreenOut) -> @location(0) vec4<f32> {
    let o = bd.texel_offset;
    let s1 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(-o.x * 2.0, 0.0));
    let s2 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(-o.x, o.y)) * 2.0;
    let s3 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(0.0, o.y * 2.0));
    let s4 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(o.x, o.y)) * 2.0;
    let s5 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(o.x * 2.0, 0.0));
    let s6 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(o.x, -o.y)) * 2.0;
    let s7 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(0.0, -o.y * 2.0));
    let s8 = textureSample(src_tex, src_sampler, in.uv + vec2<f32>(-o.x, -o.y)) * 2.0;
    return (s1 + s2 + s3 + s4 + s5 + s6 + s7 + s8) / 12.0;
}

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

struct CompositeOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) world_pos: vec2<f32>,
    @location(2) screen_uv: vec2<f32>,
};

@vertex
fn vs_backdrop_composite(@builtin(vertex_index) vi: u32) -> CompositeOut {
    let uv = quad_uv(vi);
    let pad = 1.0;
    let origin = bd.rect.xy - vec2<f32>(pad, pad);
    let size = bd.rect.zw + vec2<f32>(pad * 2.0, pad * 2.0);
    let local_abs = origin + uv * size;
    let world = apply_motion(local_abs, bd.motion_id);
    let half = bd.rect.zw * 0.5;
    let center = bd.rect.xy + half;
    let ndc = vec2<f32>(
        world.x * frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - world.y * frame.inv_viewport.y * 2.0,
    );
    var out: CompositeOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_pos = local_abs - center;
    out.world_pos = world;
    out.screen_uv = clamp(world * frame.inv_viewport, vec2<f32>(0.0), vec2<f32>(1.0));
    return out;
}

@fragment
fn fs_backdrop_composite(in: CompositeOut) -> @location(0) vec4<f32> {
    let half = bd.rect.zw * 0.5;
    let d = sd_rounded_rect(in.local_pos, half, bd.radii);
    let cov = clamp(0.5 - d, 0.0, 1.0);
    if cov <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, bd.clip_id);
    let m = motions[bd.motion_id];
    let mask = cov * clip_cov * clamp(m.params.x, 0.0, 1.0);
    if mask <= 0.0001 {
        discard;
    }
    let sample_col = textureSample(src_tex, src_sampler, in.screen_uv);
    let n = fract(sin(dot(floor(in.world_pos), vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
    let dithered = clamp(sample_col.rgb + vec3<f32>(n * (0.6 / 255.0)), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(dithered, 1.0) * mask;
}
