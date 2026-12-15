#include "common.hlsli"

struct ChartDrawUniform {
    uint clip_id;
    uint motion_id;
    uint pad0;
    uint pad1;
};

struct ChartVsIn {
    float2 pos : POSITION0;
    float4 color : COLOR0;
    float aa_coord : TEXCOORD0;
    float aa_feather : TEXCOORD1;
};

struct ChartVsOut {
    float4 clip_pos : SV_Position;
    float4 color : COLOR0;
    float2 world_pos : TEXCOORD0;
    float aa_coord : TEXCOORD1;
    float aa_feather : TEXCOORD2;
    nointerpolation uint clip_id : TEXCOORD3;
};

ChartVsOut vs_chart(ChartVsIn input, uint sv_ii : SV_InstanceID) {
    uint ii = sv_ii + base_instance;
    StructuredBuffer<ChartDrawUniform> chart_metas = ResourceDescriptorHeap[data_idx];
    ChartDrawUniform cm = chart_metas[ii];
    float2 world = apply_motion(input.pos, cm.motion_id);
    MotionSlot m = load_motion(cm.motion_id);
    ChartVsOut res;
    res.clip_pos = to_ndc(world);
    res.color = input.color * m.params.x;
    res.world_pos = world;
    res.aa_coord = input.aa_coord;
    res.aa_feather = input.aa_feather;
    res.clip_id = cm.clip_id;
    return res;
}

float4 fs_chart(ChartVsOut input) : SV_Target0 {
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
        discard;
    }
    float cov = edge * eval_clip(input.world_pos, input.clip_id);
    if (cov <= 0.0001) {
        discard;
    }
    return input.color * cov;
}
