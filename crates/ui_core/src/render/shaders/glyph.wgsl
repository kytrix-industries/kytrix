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

struct GlyphQuad {
    x: f32,
    y: f32,
    atlas_xy: u32,
    atlas_wh: u32,
    run_id: u32,
    page_flags: u32,
};

struct GlyphRunMeta {
    color: vec4<f32>,
    clip_id: u32,
    motion_id: u32,
    atlas_size: f32,
    flags: u32,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> clips: array<ClipEntry>;
@group(0) @binding(2) var<storage, read> motions: array<MotionSlot>;
@group(1) @binding(0) var<storage, read> glyphs: array<GlyphQuad>;
@group(1) @binding(1) var<storage, read> runs: array<GlyphRunMeta>;
@group(2) @binding(0) var atlas_tex: texture_2d<f32>;
@group(2) @binding(1) var atlas_sampler: sampler;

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

struct GlyphVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world_pos: vec2<f32>,
    @location(3) @interpolate(flat) clip_id: u32,
};

@vertex
fn vs_glyph(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> GlyphVsOut {
    let g = glyphs[ii];
    let r = runs[g.run_id];
    let m = motions[r.motion_id];
    let ax = f32(g.atlas_xy & 0xFFFFu);
    let ay = f32((g.atlas_xy >> 16u) & 0xFFFFu);
    let aw = f32(g.atlas_wh & 0xFFFFu);
    let ah = f32((g.atlas_wh >> 16u) & 0xFFFFu);

    let corner = quad_uv(vi);
    let local_p = vec2<f32>(g.x, g.y) + corner * vec2<f32>(aw, ah);
    let world = vec2<f32>(
        m.affine_row0.x * local_p.x + m.affine_row0.y * local_p.y + m.affine_row0.z,
        m.affine_row1.x * local_p.x + m.affine_row1.y * local_p.y + m.affine_row1.z,
    );
    let ndc = vec2<f32>(
        world.x * frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - world.y * frame.inv_viewport.y * 2.0,
    );
    let inv_atlas = 1.0 / max(r.atlas_size, 1.0);

    var out: GlyphVsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = (vec2<f32>(ax, ay) + corner * vec2<f32>(aw, ah)) * inv_atlas;
    out.color = r.color * m.params.x;
    out.world_pos = world;
    out.clip_id = r.clip_id;
    return out;
}

@fragment
fn fs_glyph_mask(in: GlyphVsOut) -> @location(0) vec4<f32> {
    let sample = textureSample(atlas_tex, atlas_sampler, in.uv);
    let mask = sample.a;
    if mask <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, in.clip_id);
    let cov = mask * clip_cov;
    if cov <= 0.0001 {
        discard;
    }
    return in.color * cov;
}

@fragment
fn fs_glyph_color(in: GlyphVsOut) -> @location(0) vec4<f32> {
    let sample = textureSample(atlas_tex, atlas_sampler, in.uv);
    if sample.a <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, in.clip_id);
    let alpha = in.color.a * clip_cov;
    if alpha <= 0.0001 {
        discard;
    }
    return sample * alpha;
}
