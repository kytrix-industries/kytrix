#version 450

struct GpuMotionTrack {
    vec4  from;
    vec4  to;
    uvec2 start_ns;
    uvec2 duration_ns;
    uvec2 generation;
    uint  slot;
    uint  kind;
    uint  easing;
    uint  effect;
    float divisor;
    uint  channel;
};

struct GpuMotionAlphaPair {
    uint slot;
    uint track;
    uint weights;
    uint pad;
};

struct GpuMotionReportEntry {
    vec4 value;
    uint slot;
    uint kind;
    uint pad0;
    uint pad1;
};

layout(push_constant) uniform MotionRoot {
    uint now_lo;
    uint now_hi;
    uint generation_lo;
    uint generation_hi;
    uint track_count;
    uint transform_slot_count;
    uint alpha_pair_count;
    uint seq_lo;
    uint seq_hi;
    uint layer_slot_count;
    uint pad0;
    uint pad1;
    uint pad2;
    uint pad3;
    uint pad4;
    uint pad5;
} root;

layout(std430, set = 0, binding = 0) readonly buffer MotionTracks { GpuMotionTrack motion_tracks[]; };
layout(std430, set = 0, binding = 1) readonly buffer BasePalette { vec4 base_palette[]; };
layout(std430, set = 0, binding = 2) readonly buffer BaseAlpha { vec4 base_alpha[]; };
layout(std430, set = 0, binding = 3) readonly buffer AlphaPairs { GpuMotionAlphaPair alpha_pairs[]; };
layout(std430, set = 0, binding = 4) readonly buffer TransformSlots { uint transform_slots[]; };
layout(std430, set = 0, binding = 5) writeonly buffer MotionPalette { vec4 motion_palette[]; };
layout(std430, set = 0, binding = 6) writeonly buffer MotionAlpha { vec4 motion_alpha[]; };
layout(std430, set = 0, binding = 7) writeonly buffer ReportEntries { GpuMotionReportEntry report_entries[]; };
layout(std430, set = 0, binding = 8) writeonly buffer ReportHeader { uint report_header[]; };
layout(std430, set = 0, binding = 9) writeonly buffer MotionLayerAlpha { vec4 motion_layer_alpha[]; };
layout(std430, set = 0, binding = 10) writeonly buffer MotionLayerTransform { vec4 motion_layer_transform[]; };

#define KYTRIX_MOTION_KIND_ALPHA 0u
#define KYTRIX_MOTION_KIND_TRANSLATE 1u
#define KYTRIX_MOTION_KIND_SCALE 2u
#define KYTRIX_MOTION_KIND_LAYER_ALPHA 3u
#define KYTRIX_MOTION_KIND_LAYER_TRANSFORM 4u

#define KYTRIX_MOTION_CHANNEL_TRANSLATE 0u
#define KYTRIX_MOTION_CHANNEL_SCALE 1u

#define KYTRIX_MOTION_EASING_LINEAR 0u
#define KYTRIX_MOTION_EASING_EASE_OUT_CUBIC 1u

#define KYTRIX_MOTION_ALPHA_WEIGHT 1u
#define KYTRIX_MOTION_ALPHA_LOCAL_WEIGHT 2u
#define KYTRIX_MOTION_ALPHA_LINEAR_WEIGHT 4u

layout(local_size_x = 1, local_size_y = 1, local_size_z = 1) in;

uvec2 motion_now() {
    return uvec2(root.now_lo, root.now_hi);
}

bool motion_at_least(uvec2 left, uvec2 right) {
    return left.y > right.y || (left.y == right.y && left.x >= right.x);
}

uvec2 motion_minus(uvec2 left, uvec2 right) {
    return uvec2(left.x - right.x, left.y - right.y - (left.x < right.x ? 1u : 0u));
}

uvec2 motion_plus(uvec2 left, uvec2 right) {
    uint low = left.x + right.x;
    return uvec2(low, left.y + right.y + (low < left.x ? 1u : 0u));
}

float motion_seconds(uvec2 nanos) {
    return float(nanos.x) + float(nanos.y) * 4294967296.0;
}

float motion_eased(GpuMotionTrack track) {
    float total = motion_seconds(track.duration_ns);
    if (total <= 0.0) {
        return 1.0;
    }
    uvec2 now = motion_now();
    uvec2 elapsed_ns = motion_at_least(now, track.start_ns)
        ? motion_minus(now, track.start_ns)
        : uvec2(0u, 0u);
    float progress = clamp(motion_seconds(elapsed_ns) / total, 0.0, 1.0);
    if (progress >= 1.0) {
        return 1.0;
    }
    if (track.easing == KYTRIX_MOTION_EASING_EASE_OUT_CUBIC) {
        float inverse = 1.0 - progress;
        return 1.0 - inverse * inverse * inverse;
    }
    return progress;
}

float motion_lerp(float from, float to, float t) {
    if (t >= 1.0) {
        return to;
    }
    return from + (to - from) * t;
}

float motion_round(float value) {
    return value >= 0.0 ? floor(value + 0.5) : ceil(value - 0.5);
}

float motion_scalar(GpuMotionTrack track) {
    return motion_lerp(track.from.x, track.to.x, motion_eased(track));
}

uint motion_report_slot(GpuMotionTrack track) {
    return track.kind == KYTRIX_MOTION_KIND_ALPHA ? track.effect : track.slot;
}

bool motion_finished(GpuMotionTrack track) {
    return motion_at_least(motion_now(), motion_plus(track.start_ns, track.duration_ns));
}

vec4 motion_track_value(GpuMotionTrack track) {
    float eased = motion_eased(track);
    if (track.kind == KYTRIX_MOTION_KIND_TRANSLATE || (track.kind == KYTRIX_MOTION_KIND_LAYER_TRANSFORM && track.channel == KYTRIX_MOTION_CHANNEL_TRANSLATE)) {
        return vec4(
            motion_round(motion_lerp(track.from.x, track.to.x, eased)),
            motion_round(motion_lerp(track.from.y, track.to.y, eased)),
            0.0,
            0.0);
    }
    return vec4(motion_lerp(track.from.x, track.to.x, eased), 0.0, 0.0, 0.0);
}

uint motion_write_report() {
    uint done = 1u;
    for (uint index = 0u; index < root.track_count; ++index) {
        GpuMotionTrack track = motion_tracks[index];
        GpuMotionReportEntry entry;
        entry.value = motion_track_value(track);
        entry.slot = motion_report_slot(track);
        entry.kind = track.kind;
        entry.pad0 = track.channel;
        entry.pad1 = 0u;
        report_entries[index] = entry;
        if (!motion_finished(track)) {
            done = 0u;
        }
    }
    return done;
}

void motion_write_palette() {
    for (uint index = 0u; index < root.transform_slot_count; ++index) {
        uint slot = transform_slots[index];
        vec4 value = base_palette[slot];
        for (uint track_index = 0u; track_index < root.track_count; ++track_index) {
            GpuMotionTrack track = motion_tracks[track_index];
            if (track.kind == KYTRIX_MOTION_KIND_TRANSLATE && track.slot == slot) {
                float eased = motion_eased(track);
                value.x = motion_round(motion_lerp(track.from.x, track.to.x, eased));
                value.y = motion_round(motion_lerp(track.from.y, track.to.y, eased));
            } else if (track.kind == KYTRIX_MOTION_KIND_SCALE && track.slot == slot) {
                float scale = motion_scalar(track);
                value.z = scale;
                value.w = scale;
            }
        }
        motion_palette[slot] = value;
    }
}

void motion_write_alpha() {
    uint current = 0xFFFFFFFFu;
    vec4 accumulated = vec4(0.0, 0.0, 0.0, 0.0);
    bool content_patched = false;
    for (uint index = 0u; index < root.alpha_pair_count; ++index) {
        GpuMotionAlphaPair pair = alpha_pairs[index];
        if (pair.slot != current) {
            if (current != 0xFFFFFFFFu) {
                motion_alpha[current] = vec4(accumulated.x,
                                             content_patched
                                                 ? accumulated.z * accumulated.w
                                                 : accumulated.y,
                                             0.0,
                                             0.0);
            }
            current = pair.slot;
            accumulated = base_alpha[current];
            content_patched = false;
        }
        GpuMotionTrack track = motion_tracks[pair.track];
        float factor = motion_scalar(track) / track.divisor;
        if ((pair.weights & KYTRIX_MOTION_ALPHA_WEIGHT) != 0u) {
            accumulated.x *= factor;
        }
        if ((pair.weights & KYTRIX_MOTION_ALPHA_LOCAL_WEIGHT) != 0u) {
            accumulated.z *= factor;
            content_patched = true;
        }
        if ((pair.weights & KYTRIX_MOTION_ALPHA_LINEAR_WEIGHT) != 0u) {
            accumulated.w *= factor;
            content_patched = true;
        }
    }
    if (current != 0xFFFFFFFFu) {
        motion_alpha[current] = vec4(accumulated.x,
                                     content_patched
                                         ? accumulated.z * accumulated.w
                                         : accumulated.y,
                                     0.0,
                                     0.0);
    }
}

void motion_write_layer_alpha() {
    for (uint slot = 0u; slot < root.layer_slot_count; ++slot) {
        motion_layer_alpha[slot] = vec4(1.0, 1.0, 1.0, 1.0);
    }
    for (uint track_index = 0u; track_index < root.track_count; ++track_index) {
        GpuMotionTrack track = motion_tracks[track_index];
        if (track.kind != KYTRIX_MOTION_KIND_LAYER_ALPHA) {
            continue;
        }
        float factor = motion_scalar(track) / track.divisor;
        motion_layer_alpha[track.slot] = vec4(factor, factor, factor, factor);
    }
}

void motion_write_layer_transform() {
    motion_layer_transform[0] = vec4(0.0, 0.0, 1.0, 1.0);
    for (uint index = 0u; index < root.track_count; ++index) {
        GpuMotionTrack track = motion_tracks[index];
        if (track.kind != KYTRIX_MOTION_KIND_LAYER_TRANSFORM) {
            continue;
        }
        vec4 base = base_palette[track.slot];
        vec2 translation = vec2(base.x, base.y);
        float scale = base.z;
        for (uint other_index = 0u; other_index < root.track_count; ++other_index) {
            GpuMotionTrack other = motion_tracks[other_index];
            if (other.kind != KYTRIX_MOTION_KIND_LAYER_TRANSFORM || other.slot != track.slot) {
                continue;
            }
            float eased = motion_eased(other);
            if (other.channel == KYTRIX_MOTION_CHANNEL_TRANSLATE) {
                translation = vec2(
                    motion_round(motion_lerp(other.from.x, other.to.x, eased)),
                    motion_round(motion_lerp(other.from.y, other.to.y, eased)));
            } else {
                scale = motion_lerp(other.from.x, other.to.x, eased);
            }
        }
        vec2 offset = vec2(track.from.w, track.to.w);
        motion_layer_transform[track.slot] = vec4(
            offset.x * (1.0 - scale) + translation.x,
            offset.y * (1.0 - scale) + translation.y,
            scale,
            scale);
    }
}

void main() {
    if (gl_GlobalInvocationID.x != 0u || gl_GlobalInvocationID.y != 0u || gl_GlobalInvocationID.z != 0u) {
        return;
    }
    uint done = motion_write_report();
    report_header[0] = root.track_count;
    report_header[1] = done;
    report_header[2] = root.generation_lo;
    report_header[3] = root.generation_hi;
    report_header[4] = root.seq_lo;
    report_header[5] = root.seq_hi;
    motion_write_palette();
    motion_write_alpha();
    motion_write_layer_alpha();
    motion_write_layer_transform();
}
