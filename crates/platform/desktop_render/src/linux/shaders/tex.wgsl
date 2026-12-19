struct TexQuad { rect: vec4<f32>, uv: vec4<f32>, color: vec4<f32>, radii: vec4<f32>, info: vec4<u32>, };
@group(1) @binding(0) var<storage, read> tex_quads: array<TexQuad>;
@group(2) @binding(0) var src_tex: texture_2d<f32>;
@group(2) @binding(1) var src_samp: sampler;
struct TexVsOut {
    @builtin(position) clip_pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) local_pos: vec2<f32>,
    @location(2) world_pos: vec2<f32>, @location(3) @interpolate(flat) idx: u32,
    @location(4) @interpolate(flat) mask_bias: f32,
};
@vertex
fn vs_tex(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> TexVsOut {
    let q = tex_quads[ii];
    let pad = select(0.0, 1.0, q.info.z == 2u);
    let local_abs = expanded_quad(q.rect, pad, vi);
    let half = q.rect.zw * 0.5;
    let lp = local_abs - (q.rect.xy + half);
    let c = (lp + half) / max(q.rect.zw, vec2<f32>(1.0));
    let m = motions[q.info.y];
    let is_pure_translate = abs(m.affine_row0.x - 1.0) <= 0.0001
        && abs(m.affine_row0.y) <= 0.0001
        && abs(m.affine_row1.x) <= 0.0001
        && abs(m.affine_row1.y - 1.0) <= 0.0001;
    let snapped_world = local_abs + floor(vec2<f32>(m.affine_row0.z, m.affine_row1.z) + vec2<f32>(0.5));
    let world = select(apply_motion(local_abs, q.info.y), snapped_world, q.info.z != 2u && is_pure_translate);
    let fg_lin = q.color.rgb / max(q.color.a, 1e-5);
    let fg_t = sqrt(clamp(dot(fg_lin, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0));
    let mask_bias = mix(0.80, -0.60, fg_t);
    return TexVsOut(to_ndc(world), mix(q.uv.xy, q.uv.zw, c), lp, world, ii, mask_bias);
}
@fragment
fn fs_tex(in: TexVsOut) -> @location(0) vec4<f32> {
    let q = tex_quads[in.idx];
    let m = motions[q.info.y];
    let half_tex = 0.5 / vec2<f32>(textureDimensions(src_tex));
    let uv_mid = (q.uv.xy + q.uv.zw) * 0.5;
    let uv_lo = min(q.uv.xy + half_tex, uv_mid);
    let uv_hi = max(q.uv.zw - half_tex, uv_mid);
    let uv = select(in.uv, clamp(in.uv, uv_lo, uv_hi), q.info.z != 0u);
    let s = textureSample(src_tex, src_samp, uv);
    var cov = eval_clip(in.world_pos, q.info.x);
    if q.info.z == 2u { cov *= clamp(0.5 - sd_rounded_rect(in.local_pos, q.rect.zw * 0.5, q.radii), 0.0, 1.0); }
    let op = m.params.x;
    let col = select(q.color, m.color_override, q.info.z == 2u && m.params.y > 0.5);
    if q.info.z == 0u {
        let raw = s.r;
        if raw <= 0.0001 { discard; }
        let adj = raw + in.mask_bias * raw * (1.0 - raw);
        let mask = adj * cov;
        if mask <= 0.0001 { discard; }
        return col * (op * mask);
    }
    let a = clamp(s.a, 0.0, 1.0);
    if a <= 0.0001 || cov <= 0.0001 { discard; }
    let mul = select(col * (op * cov), vec4<f32>(col.a * op * cov), q.info.z == 1u);
    return vec4<f32>(s.rgb, a) * mul;
}
