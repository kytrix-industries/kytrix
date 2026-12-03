#include <metal_stdlib>
using namespace metal;

struct GpuMotionTrack {
    float4 from;
    float4 to;
    ulong  start_ns;
    ulong  duration_ns;
    ulong  generation;
    uint   slot;
    uint   kind;
    uint   curve;
    uint   effect;
    float  divisor;
    uint   channel;
    float4 spring;
};

struct GpuMotionAlphaPair {
    uint slot;
    uint track;
    uint weights;
    uint pad;
};

struct GpuMotionReportEntry {
    float4 value;
    uint   slot;
    uint   kind;
    uint   pad0;
    uint   pad1;
};

struct MotionRoot {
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
};

#define KYTRIX_MOTION_KIND_ALPHA 0u
#define KYTRIX_MOTION_KIND_TRANSLATE 1u
#define KYTRIX_MOTION_KIND_SCALE 2u
#define KYTRIX_MOTION_KIND_LAYER_ALPHA 3u
#define KYTRIX_MOTION_KIND_LAYER_TRANSFORM 4u

#define KYTRIX_MOTION_CHANNEL_TRANSLATE 0u
#define KYTRIX_MOTION_CHANNEL_SCALE 1u

#define KYTRIX_MOTION_CURVE_LINEAR 0u
#define KYTRIX_MOTION_CURVE_EASE_OUT_CUBIC 1u
#define KYTRIX_MOTION_CURVE_SPRING_UNDER_DAMPED 2u
#define KYTRIX_MOTION_CURVE_SPRING_CRITICALLY_DAMPED 3u
#define KYTRIX_MOTION_CURVE_SPRING_OVER_DAMPED 4u

#define KYTRIX_MOTION_ALPHA_WEIGHT 1u
#define KYTRIX_MOTION_ALPHA_LOCAL_WEIGHT 2u
#define KYTRIX_MOTION_ALPHA_LINEAR_WEIGHT 4u

ulong motion_now(constant MotionRoot& root) {
    return (ulong)root.now_lo | ((ulong)root.now_hi << 32);
}

float motion_seconds(ulong nanos) {
    ulong seconds = nanos / 1000000000ul;
    ulong remainder = nanos % 1000000000ul;
    return float(seconds) + float(remainder) / 1000000000.0f;
}

ulong motion_elapsed(GpuMotionTrack track, constant MotionRoot& root) {
    ulong now = motion_now(root);
    return now > track.start_ns ? now - track.start_ns : 0ul;
}

float motion_elapsed_seconds(GpuMotionTrack track, constant MotionRoot& root) {
    ulong elapsed = motion_elapsed(track, root);
    uint low = (uint)(elapsed & 0xFFFFFFFFul);
    uint high = (uint)(elapsed >> 32);
    return float(low) / 1000000000.0f + float(high) * 4.294967296f;
}

bool motion_started(GpuMotionTrack track, constant MotionRoot& root) {
    return motion_now(root) >= track.start_ns;
}

bool motion_finished(GpuMotionTrack track, constant MotionRoot& root) {
    return motion_now(root) >= track.start_ns + track.duration_ns;
}

float motion_eased_progress(GpuMotionTrack track, constant MotionRoot& root) {
    float total = motion_seconds(track.duration_ns);
    if (total <= 0.0f) {
        return 1.0f;
    }
    float ratio = motion_seconds(motion_elapsed(track, root)) / total;
    ratio = clamp(ratio, 0.0f, 1.0f);
    float progress = ratio;
    if (progress >= 1.0f) {
        return 1.0f;
    }
    if (track.curve == KYTRIX_MOTION_CURVE_EASE_OUT_CUBIC) {
        float inverse = 1.0f - progress;
        return 1.0f - inverse * inverse * inverse;
    }
    return progress;
}

float motion_spring_value(GpuMotionTrack track, float seconds) {
    if (track.curve == KYTRIX_MOTION_CURVE_SPRING_UNDER_DAMPED) {
        float phase = track.spring.y * seconds;
        return 1.0 - exp(-track.spring.x * seconds) * (cos(phase) + track.spring.z * sin(phase));
    }
    if (track.curve == KYTRIX_MOTION_CURVE_SPRING_CRITICALLY_DAMPED) {
        float unit = track.spring.x * seconds;
        return 1.0 - exp(-unit) * (1.0 + unit);
    }
    return 1.0 - (track.spring.x * exp(track.spring.y * seconds) + track.spring.z * exp(track.spring.w * seconds));
}

float motion_curve_progress(GpuMotionTrack track, float tween_progress, float seconds, bool started, bool finished) {
    if (track.curve < KYTRIX_MOTION_CURVE_SPRING_UNDER_DAMPED) {
        return tween_progress;
    }
    if (!started) {
        return 0.0;
    }
    if (finished) {
        return 1.0;
    }
    return motion_spring_value(track, seconds);
}

float motion_progress(GpuMotionTrack track, constant MotionRoot& root) {
    return motion_curve_progress(track, motion_eased_progress(track, root), motion_elapsed_seconds(track, root), motion_started(track, root), motion_finished(track, root));
}

float motion_lerp(float from, float to, float t) {
    if (t == 1.0) {
        return to;
    }
    return from + (to - from) * t;
}

float motion_round(float value) {
    return value >= 0.0 ? floor(value + 0.5) : ceil(value - 0.5);
}

float motion_scale_value(float from, float to, float progress) {
    return max(motion_lerp(from, to, progress), 0.0);
}

float motion_scalar(GpuMotionTrack track, constant MotionRoot& root) {
    return motion_lerp(track.from.x, track.to.x, motion_progress(track, root));
}

uint motion_report_slot(GpuMotionTrack track) {
    return track.kind == KYTRIX_MOTION_KIND_ALPHA ? track.effect : track.slot;
}

float4 motion_track_value(GpuMotionTrack track, constant MotionRoot& root) {
    float progress = motion_progress(track, root);
    if (track.kind == KYTRIX_MOTION_KIND_TRANSLATE || (track.kind == KYTRIX_MOTION_KIND_LAYER_TRANSFORM && track.channel == KYTRIX_MOTION_CHANNEL_TRANSLATE)) {
        return float4(
            motion_round(motion_lerp(track.from.x, track.to.x, progress)),
            motion_round(motion_lerp(track.from.y, track.to.y, progress)),
            0.0f,
            0.0f);
    }
    if (track.kind == KYTRIX_MOTION_KIND_SCALE || (track.kind == KYTRIX_MOTION_KIND_LAYER_TRANSFORM && track.channel == KYTRIX_MOTION_CHANNEL_SCALE)) {
        return float4(
            motion_scale_value(track.from.x, track.to.x, progress),
            motion_scale_value(track.from.y, track.to.y, progress),
            0.0f,
            0.0f);
    }
    return float4(motion_lerp(track.from.x, track.to.x, progress), 0.0f, 0.0f, 0.0f);
}

uint motion_write_report(device const GpuMotionTrack* motion_tracks,
                         device GpuMotionReportEntry* report_entries,
                         constant MotionRoot& root) {
    uint done = 1u;
    for (uint index = 0u; index < root.track_count; ++index) {
        GpuMotionTrack track = motion_tracks[index];
        GpuMotionReportEntry entry;
        entry.value = motion_track_value(track, root);
        entry.slot = motion_report_slot(track);
        entry.kind = track.kind;
        entry.pad0 = track.channel;
        entry.pad1 = 0u;
        report_entries[index] = entry;
        if (!motion_finished(track, root)) {
            done = 0u;
        }
    }
    return done;
}

void motion_write_palette(device const GpuMotionTrack* motion_tracks,
                          device const float4* base_palette,
                          device const uint* transform_slots,
                          device float4* motion_palette,
                          constant MotionRoot& root) {
    for (uint index = 0u; index < root.transform_slot_count; ++index) {
        uint slot = transform_slots[index];
        float4 value = base_palette[slot];
        for (uint track_index = 0u; track_index < root.track_count; ++track_index) {
            GpuMotionTrack track = motion_tracks[track_index];
            if (track.kind == KYTRIX_MOTION_KIND_TRANSLATE && track.slot == slot) {
                float progress = motion_progress(track, root);
                value.x = motion_round(motion_lerp(track.from.x, track.to.x, progress));
                value.y = motion_round(motion_lerp(track.from.y, track.to.y, progress));
            } else if (track.kind == KYTRIX_MOTION_KIND_SCALE && track.slot == slot) {
                float progress = motion_progress(track, root);
                value.z = motion_scale_value(track.from.x, track.to.x, progress);
                value.w = motion_scale_value(track.from.y, track.to.y, progress);
            }
        }
        motion_palette[slot] = value;
    }
}

void motion_write_alpha(device const GpuMotionTrack* motion_tracks,
                        device const float4* base_alpha,
                        device const GpuMotionAlphaPair* alpha_pairs,
                        device float4* motion_alpha,
                        constant MotionRoot& root) {
    uint current = 0xFFFFFFFFu;
    float4 accumulated = float4(0.0f, 0.0f, 0.0f, 0.0f);
    bool content_patched = false;
    for (uint index = 0u; index < root.alpha_pair_count; ++index) {
        GpuMotionAlphaPair pair = alpha_pairs[index];
        if (pair.slot != current) {
            if (current != 0xFFFFFFFFu) {
                motion_alpha[current] = float4(
                    accumulated.x,
                    content_patched ? accumulated.z * accumulated.w : accumulated.y,
                    0.0f,
                    0.0f);
            }
            current = pair.slot;
            accumulated = base_alpha[current];
            content_patched = false;
        }
        GpuMotionTrack track = motion_tracks[pair.track];
        float factor = motion_scalar(track, root) / track.divisor;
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
        motion_alpha[current] = float4(
            accumulated.x,
            content_patched ? accumulated.z * accumulated.w : accumulated.y,
            0.0f,
            0.0f);
    }
}

void motion_write_layer_alpha(device const GpuMotionTrack* motion_tracks,
                              device float4* motion_layer_alpha,
                              constant MotionRoot& root) {
    for (uint slot = 0u; slot < root.layer_slot_count; ++slot) {
        motion_layer_alpha[slot] = float4(1.0f, 1.0f, 1.0f, 1.0f);
    }
    for (uint track_index = 0u; track_index < root.track_count; ++track_index) {
        GpuMotionTrack track = motion_tracks[track_index];
        if (track.kind != KYTRIX_MOTION_KIND_LAYER_ALPHA) {
            continue;
        }
        float factor = motion_scalar(track, root) / track.divisor;
        motion_layer_alpha[track.slot] = float4(factor, factor, factor, factor);
    }
}

void motion_write_layer_transform(device const GpuMotionTrack* motion_tracks,
                                     device const float4* base_palette,
                                     device float4* motion_layer_transform,
                                     constant MotionRoot& root) {
    motion_layer_transform[0] = float4(0.0f, 0.0f, 1.0f, 1.0f);
    for (uint index = 0u; index < root.track_count; ++index) {
        GpuMotionTrack track = motion_tracks[index];
        if (track.kind != KYTRIX_MOTION_KIND_LAYER_TRANSFORM) {
            continue;
        }
        float4 base = base_palette[track.slot];
        float2 translation = float2(base.x, base.y);
        float2 scale = float2(base.z, base.w);
        for (uint other_index = 0u; other_index < root.track_count; ++other_index) {
            GpuMotionTrack other = motion_tracks[other_index];
            if (other.kind != KYTRIX_MOTION_KIND_LAYER_TRANSFORM || other.slot != track.slot) {
                continue;
            }
            float progress = motion_progress(other, root);
            if (other.channel == KYTRIX_MOTION_CHANNEL_TRANSLATE) {
                translation = float2(
                    motion_round(motion_lerp(other.from.x, other.to.x, progress)),
                    motion_round(motion_lerp(other.from.y, other.to.y, progress)));
            } else {
                scale = float2(
                    motion_scale_value(other.from.x, other.to.x, progress),
                    motion_scale_value(other.from.y, other.to.y, progress));
            }
        }
        float2 offset = float2(track.from.w, track.to.w);
        motion_layer_transform[track.slot] = float4(
            offset.x * (1.0f - scale.x) + translation.x,
            offset.y * (1.0f - scale.y) + translation.y,
            scale.x,
            scale.y);
    }
}

kernel void cs_main(device const GpuMotionTrack* motion_tracks [[buffer(0)]],
                    device const float4* base_palette [[buffer(1)]],
                    device const float4* base_alpha [[buffer(2)]],
                    device const GpuMotionAlphaPair* alpha_pairs [[buffer(3)]],
                    device const uint* transform_slots [[buffer(4)]],
                    device float4* motion_palette [[buffer(5)]],
                    device float4* motion_alpha [[buffer(6)]],
                    device GpuMotionReportEntry* report_entries [[buffer(7)]],
                    device uint* report_header [[buffer(8)]],
                    constant MotionRoot& root [[buffer(9)]],
                    device float4* motion_layer_alpha [[buffer(10)]],
                    device float4* motion_layer_transform [[buffer(11)]],
                    uint3 dispatch [[thread_position_in_grid]]) {
    if (dispatch.x != 0u || dispatch.y != 0u || dispatch.z != 0u) {
        return;
    }
    uint done = motion_write_report(motion_tracks, report_entries, root);
    report_header[0] = root.track_count;
    report_header[1] = done;
    report_header[2] = root.generation_lo;
    report_header[3] = root.generation_hi;
    report_header[4] = root.seq_lo;
    report_header[5] = root.seq_hi;
    motion_write_palette(motion_tracks, base_palette, transform_slots, motion_palette, root);
    motion_write_alpha(motion_tracks, base_alpha, alpha_pairs, motion_alpha, root);
    motion_write_layer_alpha(motion_tracks, motion_layer_alpha, root);
    motion_write_layer_transform(motion_tracks, base_palette, motion_layer_transform, root);
}
