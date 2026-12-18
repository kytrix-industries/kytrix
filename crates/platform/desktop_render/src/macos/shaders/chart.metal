struct ChartDrawUniform {
    uint clip_id;
    uint motion_id;
    uint pad0;
    uint pad1;
};

struct ChartVsIn {
    float2 pos [[attribute(0)]];
    float4 color [[attribute(1)]];
    float aa_coord [[attribute(2)]];
    float aa_feather [[attribute(3)]];
};

struct ChartVsOut {
    float4 clip_pos [[position]];
    float4 color;
    float2 world_pos;
    float aa_coord;
    float aa_feather;
    uint clip_id [[flat]];
};

vertex ChartVsOut vs_chart(
    ChartVsIn input [[stage_in]],
    uint sv_ii [[instance_id]],
    constant MetalUniforms& u [[buffer(0)]],
    device const MotionSlot* motions [[buffer(2)]],
    device const ChartDrawUniform* chart_metas [[buffer(3)]]
) {
    uint ii = sv_ii + u.base_instance;
    ChartDrawUniform cm = chart_metas[ii];
    float2 world = apply_motion(input.pos, cm.motion_id, motions);
    MotionSlot m = load_motion(cm.motion_id, motions);
    ChartVsOut res;
    res.clip_pos = to_ndc(world, u.inv_viewport);
    res.color = input.color * m.params.x;
    res.world_pos = world;
    res.aa_coord = input.aa_coord;
    res.aa_feather = input.aa_feather;
    res.clip_id = cm.clip_id;
    return res;
}

fragment float4 fs_chart(
    ChartVsOut input [[stage_in]],
    device const ClipEntry* clips [[buffer(1)]],
    device const MotionSlot* motions [[buffer(2)]]
) {
    float d = abs(input.aa_coord);
    float edge = 0.0;
    if (input.aa_feather < 0.0) {
        edge = exp(input.aa_feather * d * d) * (1.0 - smoothstep(0.85, 1.0, d));
    } else if (input.aa_feather > 0.0) {
        edge = 1.0 - smoothstep(min(max(0.0, 1.0 - input.aa_feather), 0.9999), 1.0, d);
    } else {
        edge = (d <= 1.0) ? 1.0 : 0.0;
    }
    if (edge <= 0.0001) {
        discard_fragment();
    }
    float cov = edge * eval_clip(input.world_pos, input.clip_id, clips, motions);
    if (cov <= 0.0001) {
        discard_fragment();
    }
    return input.color * cov;
}
