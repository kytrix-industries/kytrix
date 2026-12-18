struct ChartDrawUniform { clip_id: u32, motion_id: u32, pad0: u32, pad1: u32, };
@group(1) @binding(0) var<storage, read> chart_metas: array<ChartDrawUniform>;
struct ChartVsIn { @location(0) pos: vec2<f32>, @location(1) color: vec4<f32>, @location(2) aa_coord: f32, @location(3) aa_feather: f32, };
struct ChartVsOut {
    @builtin(position) clip_pos: vec4<f32>, @location(0) color: vec4<f32>, @location(1) world_pos: vec2<f32>,
    @location(2) aa_coord: f32, @location(3) aa_feather: f32, @location(4) @interpolate(flat) clip_id: u32,
};
@vertex
fn vs_chart(in: ChartVsIn, @builtin(instance_index) ii: u32) -> ChartVsOut {
    let cm = chart_metas[ii];
    let world = apply_motion(in.pos, cm.motion_id);
    return ChartVsOut(to_ndc(world), in.color * motions[cm.motion_id].params.x, world, in.aa_coord, in.aa_feather, cm.clip_id);
}
@fragment
fn fs_chart(in: ChartVsOut) -> @location(0) vec4<f32> {
    let d = abs(in.aa_coord);
    var edge = 0.0;
    if in.aa_feather < 0.0 {
        edge = exp(in.aa_feather * d * d) * (1.0 - smoothstep(0.85, 1.0, d));
    } else if in.aa_feather > 0.0 {
        edge = 1.0 - smoothstep(min(max(0.0, 1.0 - in.aa_feather), 0.9999), 1.0, d);
    } else if d <= 1.0 {
        edge = 1.0;
    }
    if edge <= 0.0001 { discard; }
    let cov = edge * eval_clip(in.world_pos, in.clip_id);
    if cov <= 0.0001 { discard; }
    return in.color * cov;
}
