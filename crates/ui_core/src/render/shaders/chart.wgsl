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

struct ChartDrawUniform {
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<storage, read> clips: array<ClipEntry>;
@group(0) @binding(2) var<storage, read> motions: array<MotionSlot>;
@group(1) @binding(0) var<uniform> draw_meta: ChartDrawUniform;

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

struct ChartVsIn {
    @location(0) pos: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) aa_coord: f32,
    @location(3) aa_feather: f32,
};

struct ChartVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) world_pos: vec2<f32>,
    @location(2) aa_coord: f32,
    @location(3) aa_feather: f32,
};

@vertex
fn vs_chart(in: ChartVsIn) -> ChartVsOut {
    let m = motions[draw_meta.motion_id];
    let world = vec2<f32>(
        m.affine_row0.x * in.pos.x + m.affine_row0.y * in.pos.y + m.affine_row0.z,
        m.affine_row1.x * in.pos.x + m.affine_row1.y * in.pos.y + m.affine_row1.z,
    );
    let ndc = vec2<f32>(
        world.x * frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - world.y * frame.inv_viewport.y * 2.0,
    );
    var out: ChartVsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.color = in.color * m.params.x;
    out.world_pos = world;
    out.aa_coord = in.aa_coord;
    out.aa_feather = in.aa_feather;
    return out;
}

@fragment
fn fs_chart(in: ChartVsOut) -> @location(0) vec4<f32> {
    let d = abs(in.aa_coord);
    var edge: f32;
    if in.aa_feather < 0.0 {
        edge = exp(in.aa_feather * d * d) * (1.0 - smoothstep(0.85, 1.0, d));
    } else {
        edge = 1.0 - smoothstep(max(0.0, 1.0 - in.aa_feather), 1.0, d);
    }
    if edge <= 0.0001 {
        discard;
    }
    let clip_cov = eval_clip(in.world_pos, draw_meta.clip_id);
    let cov = edge * clip_cov;
    if cov <= 0.0001 {
        discard;
    }
    return in.color * cov;
}
