use std::{
    collections::VecDeque,
    ffi::c_void,
    hash::Hasher,
    mem::size_of,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use etagere::{AllocId, AtlasAllocator, size2};
use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder,
    MTLCommandQueue, MTLCullMode, MTLDevice, MTLIndexType, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineState, MTLResourceOptions, MTLScissorRect, MTLSize, MTLStoreAction,
    MTLTexture, MTLTextureUsage, MTLViewport,
};
use objc2_quartz_core::CAMetalLayer;
use smallvec::SmallVec;

use crate::{
    capacity::{
        AUX_TARGET_QUANTUM, BackendMode, DamageTracker, clamp_u32_rect, expand_u32_rect_for_f32,
        quantize_aux_capacity, readback_err, rect_u32_overlaps_f32_padded, rects_overlap_padded,
        should_trim_capacity, surface_err, union_u32_rect, uv_subregion_params,
    },
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    macos::{
        bootstrap::take_prewarmed_parts,
        device::{SharedMetalContext, acquire_shared_context},
        memory::{
            FrameRing, FrameSlot, GpuMemoryTracker, MAX_SURFACE_DIM, PendingBufferCopy,
            SceneGpuBuffers, TEXTURE_UPLOAD_ROW_ALIGNMENT, TrackedBuffer, TrackedTexture,
            create_buffer, create_private_texture2d, encode_texture_subrect_copy,
            encode_texture_to_readback, encode_upload_to_texture, fallback_rgba8_format,
        },
        pipeline::{
            P_AMBIENT, P_BD_COMP, P_BRAND_LOADER, P_CHART, P_CHART_GLOW, P_KAWASE_DOWN, P_LAYER,
            P_QUAD, P_TEX, PSO_COUNT, PsoBank,
        },
        presenter::{MetalPresenter, RawDrawableTakeFn},
    },
    packet::{
        AtlasKind, AtlasSource, BackdropBlurItem, BatchPlan, EffectQuad, FramePacket,
        GpuAmbientBackdrop, GpuBrandLoader, GpuChartGlow, GpuChartVertex, GpuClipEntry,
        GpuMotionSlot, GpuTelemetry, RenderBatch, RenderDamage, RenderStats, ResourceId, RgbaImage,
        TexQuad, TexSource,
    },
};

const IMAGE_CACHE_MAX_ENTRIES: usize = 512;
const SMALL_IMAGE_MAX_DIM: u32 = 128;
const IMAGE_ATLAS_PAGE_SIZE: u32 = 512;
const BD_BLUR_CACHE_MAX: usize = 8;

fn quantize_aux_capacity_clamped(active: (u32, u32), current_cap: (u32, u32)) -> (u32, u32) {
    let clamped_active = (
        active.0.clamp(1, MAX_SURFACE_DIM),
        active.1.clamp(1, MAX_SURFACE_DIM),
    );
    let (w, h) = quantize_aux_capacity(clamped_active, current_cap);
    (w.min(MAX_SURFACE_DIM), h.min(MAX_SURFACE_DIM))
}

pub(crate) fn backdrop_world_rect(bd: &BackdropBlurItem, packet: &FramePacket<'_>) -> [f32; 4] {
    if bd.motion_id == 0 || packet.motion_slots.is_empty() {
        return bd.rect;
    }
    let m = packet.motion_slot(bd.motion_id).affine_raw();
    if GpuMotionSlot::is_affine_identity_raw(m) {
        return bd.rect;
    }
    GpuMotionSlot::transform_rect_with_raw(bd.rect, m)
}

pub(crate) fn expand_rect_over_backdrops(
    mut r: [u32; 4],
    backdrops: &[BackdropBlurItem],
    packet: &FramePacket<'_>,
    bounds: (u32, u32),
) -> RenderDamage {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    loop {
        let prev = r;
        for bd in backdrops {
            let world_rect = backdrop_world_rect(bd, packet);
            let pad = (bd.blur_px * 2.5).ceil().max(16.0);
            if rect_u32_overlaps_f32_padded(r, world_rect, pad) {
                r = expand_u32_rect_for_f32(r, world_rect, pad, (bw, bh));
            }
        }
        if r == prev {
            break;
        }
    }
    let area = r[2] as u64 * r[3] as u64;
    let total = bw as u64 * bh as u64;
    if area.saturating_mul(4) < total.saturating_mul(3) {
        RenderDamage::Partial(r)
    } else {
        RenderDamage::Full
    }
}

fn expand_damage_over_backdrops(
    damage: RenderDamage,
    backdrops: &[BackdropBlurItem],
    packet: &FramePacket<'_>,
    bounds: (u32, u32),
) -> RenderDamage {
    match damage {
        RenderDamage::Empty => RenderDamage::Empty,
        RenderDamage::Full => RenderDamage::Full,
        RenderDamage::Partial(r) => match clamp_u32_rect(r, bounds) {
            None => RenderDamage::Empty,
            Some(clamped) if backdrops.is_empty() => RenderDamage::Partial(clamped),
            Some(clamped) => expand_rect_over_backdrops(clamped, backdrops, packet, bounds),
        },
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MetalUniforms {
    viewport: [f32; 2],
    inv_viewport: [f32; 2],
    base_instance: u32,
    extra_idx: u32,
    pad0: u32,
    pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BackdropUniform {
    rect: [f32; 4],
    radii: [f32; 4],
    texel_offset: [f32; 2],
    uv_scale: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
}

struct OffscreenTarget {
    tex: TrackedTexture,
    cap: (u32, u32),
    active: (u32, u32),
}

struct BackdropTargets {
    cap: (u32, u32),
    targets: [TrackedTexture; 2],
}

struct BackdropSnapshotState {
    target_depth: usize,
    active_vp: (u32, u32),
    copy_rect: [u32; 4],
    blur_px: Option<f32>,
    composited_rects: SmallVec<[[f32; 4]; 8]>,
}

struct AmbientCache {
    tex: TrackedTexture,
    cap: (u32, u32),
    active_vp: (u32, u32),
    params: [u8; size_of::<GpuAmbientBackdrop>()],
}

struct RootBackdropCache {
    tex: TrackedTexture,
    cap: (u32, u32),
    root_vp: (u32, u32),
    clear_bits: [u32; 4],
    ambient: Option<[u8; size_of::<GpuAmbientBackdrop>()]>,
    bd: BackdropBlurItem,
    clip_bytes: Vec<u8>,
    prefix_quad_bytes: Vec<u8>,
}

struct CachedBackdropTex {
    tex: TrackedTexture,
    cap: (u32, u32),
    active: (u32, u32),
    sub: [u32; 4],
    key: u64,
}

fn compute_backdrop_region_hash(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    tex_quads: &[TexQuad],
    packet: &FramePacket<'_>,
    scan_start: usize,
    end_cur: usize,
    copy_rect: [u32; 4],
    root_vp: (u32, u32),
    clear_bits: [u32; 4],
    ambient: Option<[u8; size_of::<GpuAmbientBackdrop>()]>,
    root_cache: Option<&RootBackdropCache>,
    blur_px: f32,
    aux_alloc_gen: u64,
    atlas_seq: u64,
    image_keys: &[Option<(ResourceId, u32, u32)>],
) -> Option<u64> {
    let mut h = ahash::AHasher::default();
    h.write(bytemuck::bytes_of(&[
        root_vp.0,
        root_vp.1,
        clear_bits[0],
        clear_bits[1],
        clear_bits[2],
        clear_bits[3],
        copy_rect[0],
        copy_rect[1],
        copy_rect[2],
        copy_rect[3],
        blur_px.to_bits(),
    ]));
    h.write_u64(aux_alloc_gen);
    if let Some(amb) = ambient {
        h.write_u8(1);
        h.write(&amb);
    } else {
        h.write_u8(0);
    }
    if let Some(rc) = root_cache {
        h.write_u8(1);
        h.write(bytemuck::bytes_of(&rc.bd));
        h.write(&rc.clip_bytes);
        h.write(&rc.prefix_quad_bytes);
    } else {
        h.write_u8(0);
    }
    let motion_slots = packet.motion_slots;
    let cr = [
        copy_rect[0] as f32,
        copy_rect[1] as f32,
        (copy_rect[0] + copy_rect[2]) as f32,
        (copy_rect[1] + copy_rect[3]) as f32,
    ];
    for &b in &batches[scan_start..end_cur] {
        match b {
            RenderBatch::Quads { start, count } => {
                for q in &quads[start as usize..start as usize + count as usize] {
                    if quad_world_aabb(q, motion_slots).is_some_and(|a| aabb_overlaps_sr(a, cr)) {
                        h.write_u8(1);
                        h.write(bytemuck::bytes_of(q));
                        if q.meta[1] != 0 {
                            let cb = static_clip_chain_bytes(packet, q.meta[1])?;
                            h.write(&cb);
                        }
                        let m = motion_slots
                            .get(q.meta[2] as usize)
                            .copied()
                            .unwrap_or(GpuMotionSlot::IDENTITY);
                        h.write(bytemuck::bytes_of(&m));
                    }
                }
            }
            RenderBatch::TexQuads {
                start,
                count,
                source,
            } => {
                for q in &tex_quads[start as usize..start as usize + count as usize] {
                    if tex_quad_world_aabb(q, motion_slots).is_some_and(|a| aabb_overlaps_sr(a, cr))
                    {
                        h.write_u8(2);
                        h.write(bytemuck::bytes_of(q));
                        match source {
                            TexSource::Atlas(p) => {
                                h.write_u8(0);
                                h.write_u16(p);
                                h.write_u64(atlas_seq);
                            }
                            TexSource::Image(i) => {
                                h.write_u8(1);
                                if let Some(Some(k)) = image_keys.get(i as usize) {
                                    h.write_u32(k.0.0);
                                    h.write_u32(k.1);
                                    h.write_u32(k.2);
                                }
                            }
                        }
                        if q.meta[0] != 0 {
                            let cb = static_clip_chain_bytes(packet, q.meta[0])?;
                            h.write(&cb);
                        }
                        let m = motion_slots
                            .get(q.meta[1] as usize)
                            .copied()
                            .unwrap_or(GpuMotionSlot::IDENTITY);
                        h.write(bytemuck::bytes_of(&m));
                    }
                }
            }
            RenderBatch::BackdropBlur(prev_idx) => {
                let pw = backdrop_world_rect(&packet.backdrop_blurs[prev_idx as usize], packet);
                if aabb_overlaps_sr(
                    [
                        pw[0] - 2.0,
                        pw[1] - 2.0,
                        pw[0] + pw[2] + 2.0,
                        pw[1] + pw[3] + 2.0,
                    ],
                    cr,
                ) {
                    return None;
                }
            }
            RenderBatch::PushLayer { .. }
            | RenderBatch::PopLayer
            | RenderBatch::Chart(_)
            | RenderBatch::ChartGlows { .. }
            | RenderBatch::BrandLoaders { .. } => return None,
        }
    }
    Some(h.finish())
}

fn static_clip_chain_bytes(packet: &FramePacket<'_>, start_clip: u32) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut cid = start_clip;
    let mut guard = 0u32;
    while cid != 0 && guard < 64 {
        let c = packet.clips.get(cid as usize)?;
        if c.motion_id != 0 {
            return None;
        }
        bytes.extend_from_slice(bytemuck::bytes_of(c));
        cid = c.parent.max(0) as u32;
        guard += 1;
    }
    Some(bytes)
}

fn find_static_root_backdrop(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    packet: &FramePacket<'_>,
) -> Option<(usize, BackdropBlurItem, std::ops::Range<usize>, Vec<u8>)> {
    let bd_with_clips = |idx: u32| {
        let bd = packet.backdrop_blurs[idx as usize];
        if bd.motion_id != 0 {
            return None;
        }
        let cb = static_clip_chain_bytes(packet, bd.clip_id)?;
        Some((bd, cb))
    };
    match (batches.first(), batches.get(1)) {
        (Some(RenderBatch::BackdropBlur(idx)), _) => {
            let (bd, cb) = bd_with_clips(*idx)?;
            Some((0, bd, 0..0, cb))
        }
        (Some(RenderBatch::Quads { start, count }), Some(RenderBatch::BackdropBlur(idx))) => {
            let s = *start as usize;
            let e = s + *count as usize;
            if quads[s..e].iter().any(|q| q.meta[1] != 0 || q.meta[2] != 0) {
                return None;
            }
            let (bd, cb) = bd_with_clips(*idx)?;
            Some((1, bd, s..e, cb))
        }
        _ => None,
    }
}

fn encode_texture_region_copy(
    blit: &ProtocolObject<dyn MTLBlitCommandEncoder>,
    dst: &ProtocolObject<dyn MTLTexture>,
    src: &ProtocolObject<dyn MTLTexture>,
    rect: [u32; 4],
) {
    if rect[0] == 0 && rect[1] == 0 {
        encode_texture_subrect_copy(blit, dst, src, rect[2], rect[3]);
        return;
    }
    let origin = MTLOrigin {
        x: rect[0] as usize,
        y: rect[1] as usize,
        z: 0,
    };
    let size = MTLSize {
        width: rect[2].max(1) as usize,
        height: rect[3].max(1) as usize,
        depth: 1,
    };
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            src,
            0,
            0,
            origin,
            size,
            dst,
            0,
            0,
            origin,
        );
    }
}

fn rect_u32_covers(outer: [u32; 4], inner: [u32; 4]) -> bool {
    outer[0] <= inner[0]
        && outer[1] <= inner[1]
        && outer[0] + outer[2] >= inner[0] + inner[2]
        && outer[1] + outer[3] >= inner[1] + inner[3]
}

fn backdrop_pyramid_rects(
    bd_world: [f32; 4],
    blur_pad: f32,
    scissor_rect: Option<[u32; 4]>,
    a0: (u32, u32),
) -> Option<[u32; 4]> {
    let (mut lim_x0, mut lim_y0, mut lim_x1, mut lim_y1) = (0u32, 0u32, a0.0, a0.1);
    if let Some([sx, sy, sw, sh]) = scissor_rect {
        lim_x0 = lim_x0.max(sx).min(a0.0);
        lim_y0 = lim_y0.max(sy).min(a0.1);
        lim_x1 = lim_x1.min(sx.saturating_add(sw));
        lim_y1 = lim_y1.min(sy.saturating_add(sh));
    }
    let rx0 = ((bd_world[0] - 2.0).floor().max(0.0) as u32).max(lim_x0);
    let ry0 = ((bd_world[1] - 2.0).floor().max(0.0) as u32).max(lim_y0);
    let rx1 = ((bd_world[0] + bd_world[2] + 2.0).ceil().max(0.0) as u32).min(lim_x1);
    let ry1 = ((bd_world[1] + bd_world[3] + 2.0).ceil().max(0.0) as u32).min(lim_y1);
    if rx1 <= rx0 || ry1 <= ry0 {
        return None;
    }
    let pad = blur_pad.ceil() as u32 + 8;
    let cx0 = rx0.saturating_sub(pad).max(lim_x0);
    let cy0 = ry0.saturating_sub(pad).max(lim_y0);
    let cx1 = rx1.saturating_add(pad).min(lim_x1);
    let cy1 = ry1.saturating_add(pad).min(lim_y1);
    Some([cx0, cy0, cx1 - cx0, cy1 - cy0])
}

fn subrect_uv_params(
    active: (u32, u32),
    cap: (u32, u32),
    sub: [u32; 4],
) -> ([f32; 2], [f32; 2], [f32; 2]) {
    let (uv_scale, _, _) = uv_subregion_params(active, cap);
    let cw = cap.0.max(1) as f32;
    let ch = cap.1.max(1) as f32;
    let x0 = sub[0] as f32 + 0.5;
    let y0 = sub[1] as f32 + 0.5;
    let x1 = ((sub[0] + sub[2]) as f32 - 0.5).max(x0);
    let y1 = ((sub[1] + sub[3]) as f32 - 0.5).max(y0);
    (uv_scale, [x0 / cw, y0 / ch], [x1 / cw, y1 / ch])
}

fn scale_scissor_down2(rect: [u32; 4], dst_active: (u32, u32)) -> [u32; 4] {
    let x0 = (rect[0] / 2).min(dst_active.0);
    let y0 = (rect[1] / 2).min(dst_active.1);
    let x1 = (rect[0] + rect[2]).div_ceil(2).min(dst_active.0);
    let y1 = (rect[1] + rect[3]).div_ceil(2).min(dst_active.1);
    [
        x0,
        y0,
        x1.saturating_sub(x0).max(1),
        y1.saturating_sub(y0).max(1),
    ]
}

fn aabb_overlaps_sr(aabb: [f32; 4], sr: [f32; 4]) -> bool {
    aabb[0] < sr[2] && aabb[2] > sr[0] && aabb[1] < sr[3] && aabb[3] > sr[1]
}

fn world_aabb_of_rect(rect: [f32; 4], pad: f32, m: &GpuMotionSlot, motion_id: u32) -> [f32; 4] {
    let x0 = rect[0] - pad;
    let y0 = rect[1] - pad;
    let x1 = rect[0] + rect[2] + pad;
    let y1 = rect[1] + rect[3] + pad;
    if motion_id == 0 {
        return [x0, y0, x1, y1];
    }
    let r0 = m.affine_row0;
    let r1 = m.affine_row1;
    let pts = [
        [
            r0[0] * x0 + r0[1] * y0 + r0[2],
            r1[0] * x0 + r1[1] * y0 + r1[2],
        ],
        [
            r0[0] * x1 + r0[1] * y0 + r0[2],
            r1[0] * x1 + r1[1] * y0 + r1[2],
        ],
        [
            r0[0] * x0 + r0[1] * y1 + r0[2],
            r1[0] * x0 + r1[1] * y1 + r1[2],
        ],
        [
            r0[0] * x1 + r0[1] * y1 + r0[2],
            r1[0] * x1 + r1[1] * y1 + r1[2],
        ],
    ];
    let min_x = pts[0][0].min(pts[1][0]).min(pts[2][0]).min(pts[3][0]);
    let min_y = pts[0][1].min(pts[1][1]).min(pts[2][1]).min(pts[3][1]);
    let max_x = pts[0][0].max(pts[1][0]).max(pts[2][0]).max(pts[3][0]);
    let max_y = pts[0][1].max(pts[1][1]).max(pts[2][1]).max(pts[3][1]);
    [min_x, min_y, max_x, max_y]
}

fn resolve_motion_rect(base: [f32; 4], m: &GpuMotionSlot) -> [f32; 4] {
    if m.has_rect_override() {
        m.rect_override
    } else {
        base
    }
}

fn quad_world_aabb(q: &EffectQuad, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(q.meta[2] as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    let rect = resolve_motion_rect(q.rect, &m);
    if rect[2] <= 0.5 || rect[3] <= 0.5 || m.opacity() <= 0.0001 {
        return None;
    }
    let pad = if q.flags() == 0 {
        1.0
    } else {
        (q.metrics[1].max(0.0) * 2.5
            + q.metrics[2].abs()
            + q.metrics[4].abs().max(q.metrics[5].abs())
            + 2.0)
            .max(2.0)
    };
    Some(world_aabb_of_rect(rect, pad, &m, q.meta[2]))
}

fn tex_quad_world_aabb(q: &TexQuad, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(q.meta[1] as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    if q.rect[2] <= 0.0 || q.rect[3] <= 0.0 || m.opacity() <= 0.0001 {
        return None;
    }
    let pad = if q.meta[2] == 2 {
        1.0
    } else if q.meta[1] != 0 {
        0.5
    } else {
        0.0
    };
    Some(world_aabb_of_rect(q.rect, pad, &m, q.meta[1]))
}

fn glow_world_aabb(g: &GpuChartGlow, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(g.motion_id as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    let rect = [
        g.bounds[0],
        g.bounds[1],
        g.bounds[2] - g.bounds[0],
        g.bounds[3] - g.bounds[1],
    ];
    if rect[2] <= 0.0 || rect[3] <= 0.0 || g.color[3] <= 0.0001 || m.opacity() <= 0.0001 {
        return None;
    }
    Some(world_aabb_of_rect(rect, 0.0, &m, g.motion_id))
}

fn loader_world_aabb(loader: &GpuBrandLoader, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(loader.motion_id as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    let rect = resolve_motion_rect(loader.rect, &m);
    if rect[2] <= 0.5 || rect[3] <= 0.5 || loader.opacity <= 0.0001 || m.opacity() <= 0.0001 {
        return None;
    }
    Some(world_aabb_of_rect(rect, 1.0, &m, loader.motion_id))
}

fn union_aabb_opt(dst: &mut Option<[f32; 4]>, add: Option<[f32; 4]>) {
    if let Some(b) = add {
        *dst = Some(match *dst {
            Some(a) => [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ],
            None => b,
        });
    }
}

fn compute_layer_scissors(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    tex_quads: &[TexQuad],
    chart_bounds: &[[f32; 4]],
    packet: &FramePacket<'_>,
    motions: &[GpuMotionSlot],
    vp: (u32, u32),
    out: &mut Vec<Option<[u32; 4]>>,
) {
    out.clear();
    let mut stack: SmallVec<[(usize, Option<[f32; 4]>); 4]> = SmallVec::new();
    let total = (vp.0.max(1) as u64) * (vp.1.max(1) as u64);
    for &b in batches {
        match b {
            RenderBatch::PushLayer { .. } => {
                let idx = out.len();
                out.push(None);
                stack.push((idx, None));
            }
            RenderBatch::PopLayer => {
                if let Some((idx, aabb_opt)) = stack.pop()
                    && let Some(aabb) = aabb_opt
                {
                    if let Some((_, parent_aabb)) = stack.last_mut() {
                        union_aabb_opt(parent_aabb, Some(aabb));
                    }
                    let x0 = ((aabb[0] - 2.0).floor().max(0.0) as u32).min(vp.0);
                    let y0 = ((aabb[1] - 2.0).floor().max(0.0) as u32).min(vp.1);
                    let x1 = ((aabb[2] + 2.0).ceil().max(0.0) as u32).min(vp.0);
                    let y1 = ((aabb[3] + 2.0).ceil().max(0.0) as u32).min(vp.1);
                    let w = x1.saturating_sub(x0);
                    let h = y1.saturating_sub(y0);
                    if w > 0
                        && h > 0
                        && (w as u64 * h as u64).saturating_mul(4) < total.saturating_mul(3)
                    {
                        out[idx] = Some([x0, y0, w, h]);
                    }
                }
            }
            RenderBatch::BackdropBlur(idx) => {
                if let Some((_, top)) = stack.last_mut() {
                    let bd = &packet.backdrop_blurs[idx as usize];
                    let m = motions
                        .get(bd.motion_id as usize)
                        .copied()
                        .unwrap_or(GpuMotionSlot::IDENTITY);
                    union_aabb_opt(
                        top,
                        Some(world_aabb_of_rect(bd.rect, 2.0, &m, bd.motion_id)),
                    );
                }
            }
            RenderBatch::Quads { start, count } => {
                if let Some((_, top)) = stack.last_mut() {
                    for q in &quads[start as usize..start as usize + count as usize] {
                        union_aabb_opt(top, quad_world_aabb(q, motions));
                    }
                }
            }
            RenderBatch::TexQuads { start, count, .. } => {
                if let Some((_, top)) = stack.last_mut() {
                    for q in &tex_quads[start as usize..start as usize + count as usize] {
                        union_aabb_opt(top, tex_quad_world_aabb(q, motions));
                    }
                }
            }
            RenderBatch::Chart(idx) => {
                if let Some((_, top)) = stack.last_mut() {
                    let ch = &packet.charts[idx as usize];
                    let m = motions
                        .get(ch.motion_id as usize)
                        .copied()
                        .unwrap_or(GpuMotionSlot::IDENTITY);
                    union_aabb_opt(
                        top,
                        Some(world_aabb_of_rect(
                            chart_bounds[idx as usize],
                            0.0,
                            &m,
                            ch.motion_id,
                        )),
                    );
                }
            }
            RenderBatch::ChartGlows { start, count } => {
                if let Some((_, top)) = stack.last_mut() {
                    for g in &packet.chart_glows[start as usize..start as usize + count as usize] {
                        union_aabb_opt(top, glow_world_aabb(g, motions));
                    }
                }
            }
            RenderBatch::BrandLoaders { start, count } => {
                if let Some((_, top)) = stack.last_mut() {
                    for l in &packet.brand_loaders[start as usize..start as usize + count as usize]
                    {
                        union_aabb_opt(top, loader_world_aabb(l, motions));
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum CulledInstances {
    Direct(u32, u32),
    Sparse(u32),
}

fn cull_visible_instances<T: Pod>(
    items: &[T],
    start: u32,
    count: u32,
    scissor: Option<[f32; 4]>,
    scratch_bytes: &mut Vec<u8>,
    mut world_aabb: impl FnMut(&T) -> Option<[f32; 4]>,
) -> Option<CulledInstances> {
    let Some(sr_f) = scissor else {
        return Some(CulledInstances::Direct(start, count));
    };
    let base = start as usize;
    let end = base + count as usize;
    let mut vis_count = 0u32;
    let mut first = 0u32;
    let mut last = 0u32;
    for (idx, item) in items[base..end].iter().enumerate() {
        if world_aabb(item).is_some_and(|a| aabb_overlaps_sr(a, sr_f)) {
            let i = idx as u32;
            if vis_count == 0 {
                first = i;
            }
            last = i + 1;
            vis_count += 1;
        }
    }
    if vis_count == 0 {
        return None;
    }
    if vis_count * 2 >= last - first {
        return Some(CulledInstances::Direct(start + first, last - first));
    }
    scratch_bytes.clear();
    scratch_bytes.reserve(vis_count as usize * size_of::<T>());
    for item in &items[base + first as usize..base + last as usize] {
        if world_aabb(item).is_some_and(|a| aabb_overlaps_sr(a, sr_f)) {
            scratch_bytes.extend_from_slice(bytemuck::bytes_of(item));
        }
    }
    Some(CulledInstances::Sparse(vis_count))
}

pub(crate) fn upload_sparse_instance_bytes(
    device: &ProtocolObject<dyn MTLDevice>,
    tracker: &Arc<GpuMemoryTracker>,
    frame_slot: &mut FrameSlot,
    bytes: &[u8],
) -> Result<(Retained<ProtocolObject<dyn MTLBuffer>>, u64), RenderError> {
    frame_slot
        .upload
        .write_bytes(device, tracker, &mut frame_slot.retired_buffers, 16, bytes)
}

fn mtl_scissor_rect(
    scissor: Option<[u32; 4]>,
    vp: (u32, u32),
    tex_w: u32,
    tex_h: u32,
) -> MTLScissorRect {
    match scissor {
        Some([sx, sy, sw, sh]) => {
            let cx = sx.min(tex_w);
            let cy = sy.min(tex_h);
            let cw = sw.min(tex_w.saturating_sub(cx));
            let ch = sh.min(tex_h.saturating_sub(cy));
            MTLScissorRect {
                x: cx as usize,
                y: cy as usize,
                width: cw as usize,
                height: ch as usize,
            }
        }
        None => MTLScissorRect {
            x: 0,
            y: 0,
            width: vp.0.max(1).min(tex_w) as usize,
            height: vp.1.max(1).min(tex_h) as usize,
        },
    }
}

enum PreparedDraw {
    Instanced {
        pso_idx: usize,
        cull: CulledInstances,
        frag_source: Option<TexSource>,
    },
    Chart {
        idx: u32,
        fi: u32,
        ic: u32,
        bv: i32,
    },
}

struct AtlasPageGpu {
    tex: TrackedTexture,
    kind: AtlasKind,
    epoch: u64,
    rev: u64,
}

struct ImageAtlasPage {
    tex: TrackedTexture,
    allocator: AtlasAllocator,
}

enum ImageStorage {
    Atlas {
        page: usize,
        alloc_id: AllocId,
        uv_rect: [f32; 4],
    },
    Dedicated {
        tex: TrackedTexture,
    },
}

struct ImageGpuEntry {
    storage: ImageStorage,
    last_used_frame: u64,
}

struct PendingTexUpload {
    dst: Retained<ProtocolObject<dyn MTLTexture>>,
    dst_x: u32,
    dst_y: u32,
    width: u32,
    height: u32,
    src_buf: Retained<ProtocolObject<dyn MTLBuffer>>,
    src_offset: u64,
    bytes_per_row: u32,
    bytes_per_image: u64,
}

fn pad_srgb_rgba8_1px(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
    let (pw, ph) = (w as usize + 2, h as usize + 2);
    let (sr, dr) = (w as usize * 4, pw * 4);
    let mut padded = vec![0u8; pw * ph * 4];
    for row in 0..h as usize {
        let (so, doff) = (row * sr, (row + 1) * dr + 4);
        padded[doff..doff + sr].copy_from_slice(&pixels[so..so + sr]);
        padded[doff - 4..doff].copy_from_slice(&pixels[so..so + 4]);
        padded[doff + sr..doff + sr + 4].copy_from_slice(&pixels[so + sr - 4..so + sr]);
    }
    padded.copy_within(dr..dr * 2, 0);
    padded.copy_within(
        h as usize * dr..(h as usize + 1) * dr,
        (h as usize + 1) * dr,
    );
    padded
}

#[derive(Clone, Copy)]
enum NonTexBatch {
    Quads { start: u32, count: u32 },
    Chart(u32),
    ChartGlows { start: u32, count: u32 },
    BrandLoaders { start: u32, count: u32 },
}

#[derive(Clone, Copy)]
enum DrawBatch {
    TexQuads {
        start: u32,
        count: u32,
        source: TexSource,
    },
    NonTex(NonTexBatch),
}

fn as_draw_batch(batch: RenderBatch) -> Option<DrawBatch> {
    match batch {
        RenderBatch::Quads { start, count } => {
            Some(DrawBatch::NonTex(NonTexBatch::Quads { start, count }))
        }
        RenderBatch::TexQuads {
            start,
            count,
            source,
        } => Some(DrawBatch::TexQuads {
            start,
            count,
            source,
        }),
        RenderBatch::Chart(idx) => Some(DrawBatch::NonTex(NonTexBatch::Chart(idx))),
        RenderBatch::ChartGlows { start, count } => {
            Some(DrawBatch::NonTex(NonTexBatch::ChartGlows { start, count }))
        }
        RenderBatch::BrandLoaders { start, count } => {
            Some(DrawBatch::NonTex(NonTexBatch::BrandLoaders {
                start,
                count,
            }))
        }
        RenderBatch::PushLayer { .. } | RenderBatch::PopLayer | RenderBatch::BackdropBlur(_) => {
            None
        }
    }
}

fn bind_pso(
    enc: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    active_pso: &mut Option<usize>,
    pso_id: usize,
    pso: &ProtocolObject<dyn MTLRenderPipelineState>,
) {
    if *active_pso != Some(pso_id) {
        enc.setRenderPipelineState(pso);
        *active_pso = Some(pso_id);
    }
}

fn bind_buf3(
    enc: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    active_buf3: &mut Option<usize>,
    buf: &ProtocolObject<dyn MTLBuffer>,
) {
    let key = std::ptr::from_ref(buf) as usize;
    if *active_buf3 != Some(key) {
        unsafe {
            enc.setVertexBuffer_offset_atIndex(Some(buf), 0, 3);
            enc.setFragmentBuffer_offset_atIndex(Some(buf), 0, 3);
        }
        *active_buf3 = Some(key);
    }
}

pub struct MetalRenderer {
    ctx: Arc<SharedMetalContext>,
    tracker: Arc<GpuMemoryTracker>,
    ring: FrameRing,
    scene_bufs: SceneGpuBuffers,
    presenter: Option<MetalPresenter>,
    offscreen: Option<OffscreenTarget>,
    damage_tracker: DamageTracker,
    pending_damage: RenderDamage,
    atlas_pages: Vec<AtlasPageGpu>,
    atlas_seq: u64,
    fallback_tex: TrackedTexture,
    fallback_initialized: bool,
    image_cache: AHashMap<(ResourceId, u32, u32), ImageGpuEntry>,
    image_atlas_pages: Vec<ImageAtlasPage>,
    retired_image_allocs: VecDeque<(u64, usize, AllocId)>,
    image_keys: Vec<Option<(ResourceId, u32, u32)>>,
    frame_seq: u64,
    backdrop: Option<BackdropTargets>,
    ambient_cache: Option<AmbientCache>,
    root_bd_cache: Option<RootBackdropCache>,
    bd_blur_cache: Vec<CachedBackdropTex>,
    layers: (u32, u32, Vec<TrackedTexture>),
    plan: BatchPlan,
    plan_dl_gen: u64,
    uploaded_gen: u64,
    batch_rebuilds: u64,
    chart_ranges: Vec<(u32, u32, i32)>,
    chart_bounds: Vec<[f32; 4]>,
    chart_tris: usize,
    chart_scratch: (Vec<GpuChartVertex>, Vec<u32>),
    scratch_pending_uploads: Vec<PendingTexUpload>,
    scratch_pending_copies: Vec<PendingBufferCopy>,
    scratch_lstack: Vec<(usize, f32, Option<[u32; 4]>)>,
    scratch_layer_cleared: Vec<bool>,
    scratch_layer_dirty: Vec<bool>,
    scratch_layer_scissors: Vec<Option<[u32; 4]>>,
    scratch_vis_bytes: Vec<u8>,
    scratch_chart_metas: Vec<[u32; 4]>,
    scratch_atlas_full_pages: Vec<bool>,
    fence: u64,
    aux_alloc_gen: u64,
    backdrop_copy_count: u64,
    kawase_pass_count: u64,
    partial_scissor_frames: u64,
    full_render_frames: u64,
    fail_encoder_on_op: AtomicU64,
}

impl MetalRenderer {
    fn from_prewarmed_parts(
        ctx: Arc<SharedMetalContext>,
        tracker: Arc<GpuMemoryTracker>,
        ring: FrameRing,
        scene_bufs: SceneGpuBuffers,
        fallback_tex: TrackedTexture,
        presenter: Option<MetalPresenter>,
        offscreen: Option<OffscreenTarget>,
    ) -> Self {
        Self {
            ctx,
            tracker,
            ring,
            scene_bufs,
            presenter,
            offscreen,
            damage_tracker: DamageTracker::new(1),
            pending_damage: RenderDamage::Full,
            atlas_pages: Vec::with_capacity(4),
            atlas_seq: 0,
            fallback_tex,
            fallback_initialized: false,
            image_cache: AHashMap::new(),
            image_atlas_pages: Vec::new(),
            retired_image_allocs: VecDeque::new(),
            image_keys: Vec::new(),
            frame_seq: 0,
            backdrop: None,
            ambient_cache: None,
            root_bd_cache: None,
            bd_blur_cache: Vec::new(),
            layers: (0, 0, Vec::new()),
            plan: BatchPlan::default(),
            plan_dl_gen: 0,
            uploaded_gen: 0,
            batch_rebuilds: 0,
            chart_ranges: Vec::new(),
            chart_bounds: Vec::new(),
            chart_tris: 0,
            chart_scratch: (Vec::new(), Vec::new()),
            scratch_pending_uploads: Vec::new(),
            scratch_pending_copies: Vec::new(),
            scratch_lstack: Vec::new(),
            scratch_layer_cleared: Vec::new(),
            scratch_layer_dirty: Vec::new(),
            scratch_layer_scissors: Vec::new(),
            scratch_vis_bytes: Vec::new(),
            scratch_chart_metas: Vec::new(),
            scratch_atlas_full_pages: Vec::new(),
            fence: 0,
            aux_alloc_gen: 0,
            backdrop_copy_count: 0,
            kawase_pass_count: 0,
            partial_scissor_frames: 0,
            full_render_frames: 0,
            fail_encoder_on_op: AtomicU64::new(0),
        }
    }

    fn from_context_parts(
        ctx: Arc<SharedMetalContext>,
        tracker: Arc<GpuMemoryTracker>,
        ring: FrameRing,
        fb_tex: TrackedTexture,
        presenter: Option<MetalPresenter>,
        off: Option<(u32, u32, u32, u32)>,
    ) -> Result<Self, RenderError> {
        let scene_bufs = SceneGpuBuffers::new(&ctx.device, &tracker, ctx.has_unified_memory)?;
        let offscreen = match off {
            Some((cw, ch, aw, ah)) => Some(make_offscreen(&ctx.device, &tracker, cw, ch, aw, ah)?),
            None => None,
        };
        Ok(Self::from_prewarmed_parts(
            ctx, tracker, ring, scene_bufs, fb_tex, presenter, offscreen,
        ))
    }

    pub(crate) fn build_with_context(
        ctx: Result<Arc<SharedMetalContext>, RenderError>,
        make_target: &mut dyn FnMut(
            &Arc<SharedMetalContext>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<
            (Option<MetalPresenter>, Option<(u32, u32, u32, u32)>),
            RenderError,
        >,
    ) -> Result<Self, RenderError> {
        Self::build_with_ops(
            ctx,
            &mut |c, tr| FrameRing::new(&c.device, tr),
            &mut |c, tr| {
                create_private_texture2d(
                    &c.device,
                    tr,
                    1,
                    1,
                    fallback_rgba8_format(),
                    MTLTextureUsage::ShaderRead,
                )
            },
            make_target,
        )
    }

    pub(crate) fn build_with_ops(
        ctx: Result<Arc<SharedMetalContext>, RenderError>,
        make_ring: &mut dyn FnMut(
            &Arc<SharedMetalContext>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<FrameRing, RenderError>,
        make_fb_tex: &mut dyn FnMut(
            &Arc<SharedMetalContext>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<TrackedTexture, RenderError>,
        make_target: &mut dyn FnMut(
            &Arc<SharedMetalContext>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<
            (Option<MetalPresenter>, Option<(u32, u32, u32, u32)>),
            RenderError,
        >,
    ) -> Result<Self, RenderError> {
        let ctx = ctx?;
        let tracker = Arc::new(GpuMemoryTracker::default());
        let ring = make_ring(&ctx, &tracker)?;
        let fb_tex = make_fb_tex(&ctx, &tracker)?;
        let (presenter, offscreen_spec) = make_target(&ctx, &tracker)?;
        Self::from_context_parts(ctx, tracker, ring, fb_tex, presenter, offscreen_spec)
    }

    pub fn new_headless(width: u32, height: u32, mode: BackendMode) -> Result<Self, RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        Self::build_with_context(acquire_shared_context(mode), &mut |_, _| {
            Ok((None, Some((w, h, w, h))))
        })
    }

    #[cfg(test)]
    pub(crate) fn new_headless_with_capacity(
        active_w: u32,
        active_h: u32,
        cap_w: u32,
        cap_h: u32,
        mode: BackendMode,
    ) -> Result<Self, RenderError> {
        let aw = active_w.clamp(1, MAX_SURFACE_DIM);
        let ah = active_h.clamp(1, MAX_SURFACE_DIM);
        let cw = cap_w.clamp(aw, MAX_SURFACE_DIM);
        let ch = cap_h.clamp(ah, MAX_SURFACE_DIM);
        Self::build_with_context(acquire_shared_context(mode), &mut |_, _| {
            Ok((None, Some((cw, ch, aw, ah))))
        })
    }

    pub fn new_for_layer(
        layer_ptr: NonNull<c_void>,
        width_px: u32,
        height_px: u32,
        scale: f32,
        mode: BackendMode,
        display_link_attached: Option<Arc<AtomicBool>>,
        take_drawable: Option<RawDrawableTakeFn>,
    ) -> Result<Self, RenderError> {
        let layer = unsafe { Retained::retain(layer_ptr.cast::<CAMetalLayer>().as_ptr()) }
            .ok_or_else(|| surface_err("null CAMetalLayer pointer"))?;
        Self::new_for_layer_with_ctx(
            acquire_shared_context(mode),
            layer,
            width_px,
            height_px,
            scale,
            display_link_attached,
            take_drawable,
        )
    }

    pub(crate) fn new_for_layer_with_ctx(
        ctx: Result<Arc<SharedMetalContext>, RenderError>,
        layer: Retained<CAMetalLayer>,
        width_px: u32,
        height_px: u32,
        scale: f32,
        display_link_attached: Option<Arc<AtomicBool>>,
        take_drawable: Option<RawDrawableTakeFn>,
    ) -> Result<Self, RenderError> {
        Self::new_for_layer_with_ops(
            ctx,
            layer,
            width_px,
            height_px,
            scale,
            display_link_attached,
            take_drawable,
            &mut |c, l, pw, ph, dpr, att, td| MetalPresenter::new(c, l, pw, ph, dpr, att, td),
        )
    }

    pub(crate) fn new_for_layer_with_ops(
        ctx: Result<Arc<SharedMetalContext>, RenderError>,
        layer: Retained<CAMetalLayer>,
        width_px: u32,
        height_px: u32,
        scale: f32,
        display_link_attached: Option<Arc<AtomicBool>>,
        take_drawable: Option<RawDrawableTakeFn>,
        make_pres: &mut dyn FnMut(
            &Arc<SharedMetalContext>,
            Retained<CAMetalLayer>,
            u32,
            u32,
            f32,
            Option<Arc<AtomicBool>>,
            Option<RawDrawableTakeFn>,
        ) -> Result<MetalPresenter, RenderError>,
    ) -> Result<Self, RenderError> {
        let dpr = scale.max(1.0);
        let pw = width_px.clamp(1, MAX_SURFACE_DIM);
        let ph = height_px.clamp(1, MAX_SURFACE_DIM);
        let ctx = ctx?;
        if let Some(parts) = take_prewarmed_parts(&ctx) {
            let pres = make_pres(
                &parts.ctx,
                layer,
                pw,
                ph,
                dpr,
                display_link_attached,
                take_drawable,
            )?;
            return Ok(Self::from_prewarmed_parts(
                parts.ctx,
                parts.tracker,
                parts.ring,
                parts.scene_bufs,
                parts.fallback_tex,
                Some(pres),
                None,
            ));
        }
        Self::build_with_context(Ok(ctx), &mut |c, _| {
            let pres = make_pres(
                c,
                Retained::clone(&layer),
                pw,
                ph,
                dpr,
                display_link_attached.clone(),
                take_drawable.clone(),
            )?;
            Ok((Some(pres), None))
        })
    }

    #[cfg(test)]
    pub(crate) fn new_with_presenter(
        mode: BackendMode,
        make_presenter: &mut dyn FnMut(
            &Arc<SharedMetalContext>,
        ) -> Result<MetalPresenter, RenderError>,
    ) -> Result<Self, RenderError> {
        Self::build_with_context(acquire_shared_context(mode), &mut |c, _| {
            let pres = make_presenter(c)?;
            Ok((Some(pres), None))
        })
    }

    pub fn batch_rebuilds(&self) -> u64 {
        self.batch_rebuilds
    }

    pub fn gpu_telemetry(&self) -> GpuTelemetry {
        GpuTelemetry {
            command_allocators: self.command_allocator_count(),
            max_in_flight: self.max_observed_in_flight(),
            committed_gpu_bytes: self.committed_gpu_bytes(),
            gpu_alloc_count: self.gpu_resource_alloc_count(),
            partial_scissor_frames: self.partial_scissor_frames(),
            full_render_frames: self.full_render_frames(),
            swapchain_recreate_count: self.swapchain_recreate_count(),
            resize_buffers_count: self.resize_buffers_count(),
            dirty_present_count: self.dirty_present_count(),
            current_max_latency: self.current_max_latency(),
            last_gpu_time_us: self.last_gpu_time_us(),
            upload_arena_reallocs: self.upload_arena_realloc_count(),
        }
    }

    pub fn upload_arena_realloc_count(&self) -> u64 {
        self.ring.upload_arena_realloc_count()
    }

    #[cfg(test)]
    pub(crate) fn image_atlas_page_count(&self) -> usize {
        self.image_atlas_pages.len()
    }

    pub fn committed_gpu_bytes(&self) -> u64 {
        self.tracker.committed_bytes()
    }

    pub fn gpu_resource_alloc_count(&self) -> u64 {
        self.tracker.alloc_count()
    }

    pub fn command_allocator_count(&self) -> usize {
        self.ring.allocator_count()
    }

    pub fn max_observed_in_flight(&self) -> usize {
        self.ring.max_observed_in_flight()
    }

    pub fn partial_scissor_frames(&self) -> u64 {
        self.partial_scissor_frames
    }

    pub fn full_render_frames(&self) -> u64 {
        self.full_render_frames
    }

    #[cfg(test)]
    pub(crate) fn surface_capacity_dimensions(&self) -> Option<(u32, u32)> {
        self.presenter.as_ref().map(|p| p.active_dimensions())
    }

    pub fn swapchain_recreate_count(&self) -> u64 {
        0
    }

    pub fn resize_buffers_count(&self) -> u64 {
        self.presenter
            .as_ref()
            .map_or(0, |p| p.resize_buffers_count())
    }

    pub fn dirty_present_count(&self) -> u64 {
        0
    }

    pub fn current_max_latency(&self) -> u32 {
        self.presenter
            .as_ref()
            .map_or(1, |p| p.current_max_latency())
    }

    #[cfg(test)]
    pub(crate) fn aux_alloc_generation(&self) -> u64 {
        self.aux_alloc_gen
    }

    #[cfg(test)]
    pub(crate) fn backdrop_copy_count(&self) -> u64 {
        self.backdrop_copy_count
    }

    pub fn kawase_pass_count(&self) -> u64 {
        self.kawase_pass_count
    }

    #[cfg(test)]
    pub(crate) fn backdrop_capacity(&self) -> Option<(u32, u32)> {
        self.backdrop.as_ref().map(|b| b.cap)
    }

    #[cfg(test)]
    pub(crate) fn image_cache_len(&self) -> usize {
        self.image_cache.len()
    }

    #[cfg(test)]
    pub(crate) fn has_cached_image(&self, id: ResourceId) -> bool {
        self.image_cache.keys().any(|k| k.0 == id)
    }

    #[cfg(test)]
    pub(crate) fn tracker_ref(&self) -> &Arc<GpuMemoryTracker> {
        &self.tracker
    }

    #[cfg(test)]
    pub(crate) fn ring_mut(&mut self) -> &mut FrameRing {
        &mut self.ring
    }

    #[cfg(test)]
    pub(crate) fn set_fail_encoder_on_op(&self, n: u64) {
        self.fail_encoder_on_op.store(n, Ordering::Relaxed);
    }

    fn acquire_encoder<T>(
        &self,
        make_enc: impl FnOnce() -> Option<T>,
        make_err: fn(&'static str) -> RenderError,
        msg: &'static str,
    ) -> Result<T, RenderError> {
        let cur = self.fail_encoder_on_op.load(Ordering::Relaxed);
        let enc = if cur > 0 {
            let next = cur - 1;
            self.fail_encoder_on_op.store(next, Ordering::Relaxed);
            if next == 0 { None } else { make_enc() }
        } else {
            make_enc()
        };
        enc.ok_or_else(|| make_err(msg))
    }

    #[cfg(test)]
    pub(crate) fn has_unified_memory(&self) -> bool {
        self.ctx.has_unified_memory
    }

    #[cfg(test)]
    pub(crate) fn context(&self) -> &Arc<SharedMetalContext> {
        &self.ctx
    }

    pub(crate) fn touch_cached_image(&mut self, key: (ResourceId, u32, u32)) {
        if let Some(entry) = self.image_cache.get_mut(&key) {
            entry.last_used_frame = self.frame_seq;
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        if self
            .presenter
            .as_ref()
            .is_some_and(|p| p.will_reconfigure_on_resize(w, h))
        {
            self.ring.drain();
        }
        if let Some(pres) = self.presenter.as_mut()
            && pres.resize(w, h)
        {
            self.damage_tracker.invalidate_all();
        }
        Ok(())
    }

    pub fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        self.ring.drain();
        let active = self.presenter.as_ref().map_or_else(
            || self.offscreen.as_ref().map_or((1, 1), |o| o.active),
            |p| p.active_dimensions(),
        );
        if let Some(off) = self.offscreen.as_ref()
            && should_trim_capacity(off.cap, off.active, AUX_TARGET_QUANTUM)
        {
            let (aw, ah) = off.active;
            self.offscreen = None;
            self.offscreen = Some(make_offscreen(
                &self.ctx.device,
                &self.tracker,
                aw,
                ah,
                aw,
                ah,
            )?);
            self.damage_tracker.invalidate_all();
        }
        let target = quantize_aux_capacity_clamped(active, (0, 0));
        if let Some(bd) = self.backdrop.as_ref()
            && should_trim_capacity(bd.cap, target, AUX_TARGET_QUANTUM)
        {
            self.backdrop = None;
        }
        if let Some(ac) = self.ambient_cache.as_ref()
            && should_trim_capacity(ac.cap, target, AUX_TARGET_QUANTUM)
        {
            self.ambient_cache = None;
        }
        self.root_bd_cache = None;
        self.bd_blur_cache.clear();
        if !self.layers.2.is_empty()
            && should_trim_capacity((self.layers.0, self.layers.1), target, AUX_TARGET_QUANTUM)
        {
            self.layers = (0, 0, Vec::new());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn readback_full_target(&mut self) -> Result<RgbaImage, RenderError> {
        let (tex, cw, ch) = {
            let off = self
                .offscreen
                .as_ref()
                .ok_or_else(|| RenderError::Readback("no offscreen target".into()))?;
            (Retained::clone(&off.tex.texture), off.cap.0, off.cap.1)
        };
        self.readback_texture_region(&tex, cw, ch)
    }

    fn readback_texture_region(
        &mut self,
        tex: &ProtocolObject<dyn MTLTexture>,
        width: u32,
        height: u32,
    ) -> Result<RgbaImage, RenderError> {
        autoreleasepool(|_| {
            self.readback_texture_region_with(
                tex,
                width,
                height,
                &mut |dev, tr, total| {
                    create_buffer(dev, tr, total, MTLResourceOptions::StorageModeShared)
                },
                &mut |ring, queue| ring.begin_frame(queue),
                &mut |ring, cmd_buf| ring.end_and_submit(cmd_buf, &mut |cb| cb.commit()),
                &mut |buf| Ok(buf.contents().as_ptr().cast::<u8>()),
            )
        })
    }

    pub(crate) fn readback_texture_region_with(
        &mut self,
        tex: &ProtocolObject<dyn MTLTexture>,
        width: u32,
        height: u32,
        make_rb: &mut dyn FnMut(
            &ProtocolObject<dyn MTLDevice>,
            &Arc<GpuMemoryTracker>,
            u64,
        ) -> Result<TrackedBuffer, RenderError>,
        begin_fn: &mut dyn FnMut(
            &mut FrameRing,
            &ProtocolObject<dyn MTLCommandQueue>,
        ) -> Result<
            (usize, Retained<ProtocolObject<dyn MTLCommandBuffer>>),
            RenderError,
        >,
        submit_fn: &mut dyn FnMut(
            &mut FrameRing,
            &ProtocolObject<dyn MTLCommandBuffer>,
        ) -> Result<u64, RenderError>,
        map_fn: &mut dyn FnMut(&ProtocolObject<dyn MTLBuffer>) -> Result<*mut u8, RenderError>,
    ) -> Result<RgbaImage, RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let unpadded = u64::from(w) * 4;
        let align = TEXTURE_UPLOAD_ROW_ALIGNMENT;
        let row_pitch = (unpadded.div_ceil(align) * align) as u32;
        let total = u64::from(row_pitch) * u64::from(h);
        let readback = make_rb(&self.ctx.device, &self.tracker, total)?;
        let (_slot, cmd_buf) = begin_fn(&mut self.ring, &self.ctx.queue)?;
        let blit = self.acquire_encoder(
            || cmd_buf.blitCommandEncoder(),
            readback_err,
            "failed to create metal blit encoder for readback",
        )?;
        encode_texture_to_readback(&blit, &readback.buffer, tex, w, h, row_pitch, total);
        blit.endEncoding();
        submit_fn(&mut self.ring, &cmd_buf)?;
        self.ring.drain();
        let ptr = map_fn(&readback.buffer)?;
        let mapped = unsafe { std::slice::from_raw_parts(ptr.cast_const(), total as usize) };
        let (u, p) = (unpadded as usize, row_pitch as usize);
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for r in 0..h as usize {
            pixels[r * u..(r + 1) * u].copy_from_slice(&mapped[r * p..r * p + u]);
        }
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            if px[3] != 0 && px[3] != 255 {
                let inv = 255.0 / px[3] as f32;
                px[..3].iter_mut().for_each(|ch| {
                    *ch = linear_to_srgb_u8(srgb_u8_to_linear(*ch) * inv);
                });
            }
        }
        Ok(RgbaImage {
            width: w,
            height: h,
            pixels,
        })
    }

    fn sync_atlas(
        &mut self,
        slot: usize,
        atlas: &dyn AtlasSource,
        uploads: &mut Vec<PendingTexUpload>,
    ) -> Result<u64, RenderError> {
        if self.atlas_seq == atlas.current_seq() && self.atlas_pages.len() == atlas.page_count() {
            return Ok(0);
        }
        let (mut uploaded, sz) = (0u64, (atlas.page_size() as u32).clamp(1, MAX_SURFACE_DIM));
        let page_count = atlas.page_count();
        let mut full_pages = std::mem::take(&mut self.scratch_atlas_full_pages);
        full_pages.clear();
        full_pages.resize(page_count, false);
        let res = (|| -> Result<u64, RenderError> {
            let mut dirty_count = 0usize;
            let inc_ok = atlas
                .for_each_dirty_rect_since(self.atlas_seq, &mut |_| dirty_count += 1)
                .is_some();
            for (idx, full) in full_pages.iter_mut().enumerate() {
                let page_info = atlas.page_ref(idx as u16).expect("valid atlas page");
                let (kind, s, ep, rev, px) = (
                    page_info.kind,
                    page_info.size,
                    page_info.epoch,
                    page_info.revision,
                    page_info.pixels,
                );
                let fmt = match kind {
                    AtlasKind::Mask => MTLPixelFormat::R8Unorm,
                    AtlasKind::Color => MTLPixelFormat::RGBA8Unorm_sRGB,
                };
                let need_new = idx >= self.atlas_pages.len() || self.atlas_pages[idx].kind != kind;
                if need_new {
                    let tex = create_private_texture2d(
                        &self.ctx.device,
                        &self.tracker,
                        sz,
                        sz,
                        fmt,
                        MTLTextureUsage::ShaderRead,
                    )?;
                    if idx < self.atlas_pages.len() {
                        let old_page = std::mem::replace(
                            &mut self.atlas_pages[idx],
                            AtlasPageGpu {
                                tex,
                                kind,
                                epoch: 0,
                                rev: 0,
                            },
                        );
                        self.ring.slots[slot].retired_textures.push(old_page.tex);
                    } else {
                        self.atlas_pages.push(AtlasPageGpu {
                            tex,
                            kind,
                            epoch: 0,
                            rev: 0,
                        });
                    }
                }
                let p = &mut self.atlas_pages[idx];
                if need_new || p.epoch != ep || (!inc_ok && p.rev != rev) {
                    let used_h = atlas.page_used_height(idx as u16).unwrap_or(s).clamp(1, s);
                    let bpp = kind.bytes_per_pixel();
                    let slice_len = used_h as usize * s as usize * bpp;
                    let frame_slot = &mut self.ring.slots[slot];
                    let (src_buf, src_offset, bytes_per_row, bytes_per_image) =
                        frame_slot.upload.alloc_tex_upload(
                            &self.ctx.device,
                            &self.tracker,
                            &mut frame_slot.retired_buffers,
                            s as u32,
                            used_h as u32,
                            bpp,
                            &px[..slice_len],
                        )?;
                    uploads.push(PendingTexUpload {
                        dst: Retained::clone(&p.tex.texture),
                        dst_x: 0,
                        dst_y: 0,
                        width: s as u32,
                        height: used_h as u32,
                        src_buf,
                        src_offset,
                        bytes_per_row,
                        bytes_per_image,
                    });
                    uploaded += slice_len as u64;
                    p.epoch = ep;
                    *full = true;
                }
                p.rev = rev;
            }
            if inc_ok && dirty_count > 0 {
                let mut upload_err: Option<RenderError> = None;
                let _ = atlas.for_each_dirty_rect_since(self.atlas_seq, &mut |r| {
                    if upload_err.is_some() {
                        return;
                    }
                    let i = r.page as usize;
                    if !full_pages[i]
                        && let Some(p) = self.atlas_pages.get(i)
                        && p.epoch == r.epoch
                        && r.width > 0
                        && r.height > 0
                    {
                        let bpp = p.kind.bytes_per_pixel();
                        let frame_slot = &mut self.ring.slots[slot];
                        match frame_slot.upload.alloc_tex_upload(
                            &self.ctx.device,
                            &self.tracker,
                            &mut frame_slot.retired_buffers,
                            r.width as u32,
                            r.height as u32,
                            bpp,
                            r.pixels,
                        ) {
                            Ok((src_buf, src_offset, bytes_per_row, bytes_per_image)) => {
                                uploads.push(PendingTexUpload {
                                    dst: Retained::clone(&p.tex.texture),
                                    dst_x: r.x as u32,
                                    dst_y: r.y as u32,
                                    width: r.width as u32,
                                    height: r.height as u32,
                                    src_buf,
                                    src_offset,
                                    bytes_per_row,
                                    bytes_per_image,
                                });
                                uploaded += r.pixels.len() as u64;
                            }
                            Err(e) => upload_err = Some(e),
                        }
                    }
                });
                if let Some(e) = upload_err {
                    return Err(e);
                }
            }
            self.atlas_seq = atlas.current_seq();
            Ok(uploaded)
        })();
        self.scratch_atlas_full_pages = full_pages;
        res
    }

    fn upload_charts(
        &mut self,
        slot: usize,
        packet: &FramePacket<'_>,
        pending_copies: &mut Vec<PendingBufferCopy>,
    ) -> Result<(), RenderError> {
        self.chart_ranges.clear();
        self.chart_bounds.clear();
        self.chart_tris = 0;
        self.chart_scratch.0.clear();
        self.chart_scratch.1.clear();
        self.scratch_chart_metas.clear();
        for ch in packet.charts {
            let (bv, fi, ic) = (
                self.chart_scratch.0.len() as i32,
                self.chart_scratch.1.len() as u32,
                ch.tess.indices.len() as u32,
            );
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            );
            for v in &ch.tess.vertices {
                min_x = min_x.min(v.pos[0]);
                min_y = min_y.min(v.pos[1]);
                max_x = max_x.max(v.pos[0]);
                max_y = max_y.max(v.pos[1]);
            }
            let bounds =
                if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite()
                {
                    [
                        min_x,
                        min_y,
                        (max_x - min_x).max(0.0),
                        (max_y - min_y).max(0.0),
                    ]
                } else {
                    [0.0; 4]
                };
            self.chart_tris += ch.tess.indices.len() / 3;
            self.chart_scratch.0.extend_from_slice(&ch.tess.vertices);
            self.chart_scratch.1.extend_from_slice(&ch.tess.indices);
            self.scratch_chart_metas
                .push([ch.clip_id, ch.motion_id, 0u32, 0u32]);
            self.chart_ranges.push((fi, ic, bv));
            self.chart_bounds.push(bounds);
        }
        let frame_slot = &mut self.ring.slots[slot];
        let vb_bytes: &[u8] = bytemuck::cast_slice(&self.chart_scratch.0);
        let ib_bytes: &[u8] = bytemuck::cast_slice(&self.chart_scratch.1);
        let meta_fb = [[0u32; 4]];
        let meta_bytes: &[u8] = bytemuck::cast_slice(if self.scratch_chart_metas.is_empty() {
            &meta_fb[..]
        } else {
            &self.scratch_chart_metas[..]
        });
        let glow_fb = [GpuChartGlow::default()];
        let glow_bytes: &[u8] = bytemuck::cast_slice(if packet.chart_glows.is_empty() {
            &glow_fb[..]
        } else {
            packet.chart_glows
        });
        for (buf, bytes) in [
            (&mut self.scene_bufs.chart_vb, vb_bytes),
            (&mut self.scene_bufs.chart_ib, ib_bytes),
            (&mut self.scene_bufs.chart_metas, meta_bytes),
            (&mut self.scene_bufs.chart_glows, glow_bytes),
        ] {
            buf.upload_bytes(
                &self.ctx.device,
                &self.tracker,
                slot,
                &mut frame_slot.upload,
                &mut frame_slot.retired_buffers,
                pending_copies,
                bytes,
            )?;
        }
        Ok(())
    }

    fn recycle_retired_image_allocs(&mut self, completed_fence: u64) {
        while let Some(&(fence, _, _)) = self.retired_image_allocs.front() {
            if fence > completed_fence {
                break;
            }
            let (_, page_idx, alloc_id) = self
                .retired_image_allocs
                .pop_front()
                .expect("retired image alloc");
            self.image_atlas_pages[page_idx]
                .allocator
                .deallocate(alloc_id);
        }
    }

    fn allocate_in_image_atlas(
        &mut self,
        w: u32,
        h: u32,
        completed_fence: u64,
    ) -> Result<(usize, AllocId, u32, u32), RenderError> {
        self.recycle_retired_image_allocs(completed_fence);
        let req = size2((w + 2) as i32, (h + 2) as i32);
        for (page_idx, page) in self.image_atlas_pages.iter_mut().enumerate() {
            if let Some(alloc) = page.allocator.allocate(req) {
                return Ok((
                    page_idx,
                    alloc.id,
                    alloc.rectangle.min.x as u32,
                    alloc.rectangle.min.y as u32,
                ));
            }
        }
        let tex = create_private_texture2d(
            &self.ctx.device,
            &self.tracker,
            IMAGE_ATLAS_PAGE_SIZE,
            IMAGE_ATLAS_PAGE_SIZE,
            MTLPixelFormat::RGBA8Unorm_sRGB,
            MTLTextureUsage::ShaderRead,
        )?;
        let mut allocator = AtlasAllocator::new(size2(
            IMAGE_ATLAS_PAGE_SIZE as i32,
            IMAGE_ATLAS_PAGE_SIZE as i32,
        ));
        let alloc = allocator
            .allocate(req)
            .expect("small image fits in fresh atlas page");
        let page_idx = self.image_atlas_pages.len();
        self.image_atlas_pages
            .push(ImageAtlasPage { tex, allocator });
        Ok((
            page_idx,
            alloc.id,
            alloc.rectangle.min.x as u32,
            alloc.rectangle.min.y as u32,
        ))
    }

    fn resolve_tex(&self, source: TexSource) -> Option<&ProtocolObject<dyn MTLTexture>> {
        match source {
            TexSource::Atlas(p) => Some(
                self.atlas_pages
                    .get(p as usize)
                    .map_or(&*self.fallback_tex.texture, |x| &*x.tex.texture),
            ),
            TexSource::Image(i) => self.image_keys.get(i as usize).and_then(|k| {
                k.and_then(|k| {
                    self.image_cache.get(&k).map(|entry| match &entry.storage {
                        ImageStorage::Atlas { page, .. } => {
                            &*self.image_atlas_pages[*page].tex.texture
                        }
                        ImageStorage::Dedicated { tex } => &*tex.texture,
                    })
                })
            }),
        }
    }

    fn remap_plan_image_atlas_uvs(&mut self) {
        for batch in &self.plan.batches {
            if let RenderBatch::TexQuads {
                start,
                count,
                source: TexSource::Image(img_idx),
            } = *batch
                && let Some(Some(key)) = self.image_keys.get(img_idx as usize)
                && let Some(entry) = self.image_cache.get(key)
                && let ImageStorage::Atlas { uv_rect, .. } = entry.storage
            {
                let du = uv_rect[2] - uv_rect[0];
                let dv = uv_rect[3] - uv_rect[1];
                let s = start as usize;
                let e = s + count as usize;
                for q in &mut self.plan.tex_quads[s..e] {
                    q.uv = [
                        uv_rect[0] + q.uv[0] * du,
                        uv_rect[1] + q.uv[1] * dv,
                        uv_rect[0] + q.uv[2] * du,
                        uv_rect[1] + q.uv[3] * dv,
                    ];
                }
            }
        }
    }

    fn upload_images(
        &mut self,
        slot: usize,
        packet: &FramePacket<'_>,
        uploads: &mut Vec<PendingTexUpload>,
    ) -> Result<(), RenderError> {
        let pending_fence = self.ring.slots[slot].fence_value.max(self.fence + 1);
        let completed_fence = self.ring.completed_fence();
        let frame_seq = self.frame_seq;
        self.recycle_retired_image_allocs(completed_fence);
        self.image_keys.clear();
        for (rid, img) in packet.images {
            if img.width == 0 || img.height == 0 {
                self.image_keys.push(None);
                continue;
            }
            let (w, h) = (
                img.width.min(MAX_SURFACE_DIM),
                img.height.min(MAX_SURFACE_DIM),
            );
            let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if img.pixels.len() < need {
                self.image_keys.push(None);
                continue;
            }
            let key = (*rid, w, h);
            if let Some(entry) = self.image_cache.get_mut(&key) {
                entry.last_used_frame = frame_seq;
            } else if w <= SMALL_IMAGE_MAX_DIM && h <= SMALL_IMAGE_MAX_DIM {
                let (page_idx, alloc_id, dst_x, dst_y) =
                    self.allocate_in_image_atlas(w, h, completed_fence)?;
                let padded = pad_srgb_rgba8_1px(w, h, &img.pixels[..need]);
                let frame_slot = &mut self.ring.slots[slot];
                let (src_buf, src_offset, bytes_per_row, bytes_per_image) =
                    frame_slot.upload.alloc_tex_upload(
                        &self.ctx.device,
                        &self.tracker,
                        &mut frame_slot.retired_buffers,
                        w + 2,
                        h + 2,
                        4,
                        &padded,
                    )?;
                let page = &self.image_atlas_pages[page_idx];
                uploads.push(PendingTexUpload {
                    dst: Retained::clone(&page.tex.texture),
                    dst_x,
                    dst_y,
                    width: w + 2,
                    height: h + 2,
                    src_buf,
                    src_offset,
                    bytes_per_row,
                    bytes_per_image,
                });
                let inv = 1.0 / IMAGE_ATLAS_PAGE_SIZE as f32;
                let uv_rect = [
                    (dst_x + 1) as f32 * inv,
                    (dst_y + 1) as f32 * inv,
                    (dst_x + 1 + w) as f32 * inv,
                    (dst_y + 1 + h) as f32 * inv,
                ];
                self.image_cache.insert(
                    key,
                    ImageGpuEntry {
                        storage: ImageStorage::Atlas {
                            page: page_idx,
                            alloc_id,
                            uv_rect,
                        },
                        last_used_frame: frame_seq,
                    },
                );
            } else {
                let tex = create_private_texture2d(
                    &self.ctx.device,
                    &self.tracker,
                    w,
                    h,
                    MTLPixelFormat::RGBA8Unorm_sRGB,
                    MTLTextureUsage::ShaderRead,
                )?;
                let frame_slot = &mut self.ring.slots[slot];
                let (src_buf, src_offset, bytes_per_row, bytes_per_image) =
                    frame_slot.upload.alloc_tex_upload(
                        &self.ctx.device,
                        &self.tracker,
                        &mut frame_slot.retired_buffers,
                        w,
                        h,
                        4,
                        &img.pixels[..need],
                    )?;
                uploads.push(PendingTexUpload {
                    dst: Retained::clone(&tex.texture),
                    dst_x: 0,
                    dst_y: 0,
                    width: w,
                    height: h,
                    src_buf,
                    src_offset,
                    bytes_per_row,
                    bytes_per_image,
                });
                self.image_cache.insert(
                    key,
                    ImageGpuEntry {
                        storage: ImageStorage::Dedicated { tex },
                        last_used_frame: frame_seq,
                    },
                );
            }
            self.image_keys.push(Some(key));
        }
        if self.image_cache.len() > IMAGE_CACHE_MAX_ENTRIES {
            let excess = self.image_cache.len() - IMAGE_CACHE_MAX_ENTRIES;
            let mut candidates: Vec<(u64, (ResourceId, u32, u32))> = self
                .image_cache
                .iter()
                .filter(|(_, entry)| entry.last_used_frame < frame_seq)
                .map(|(&key, entry)| (entry.last_used_frame, key))
                .collect();
            candidates.sort_unstable_by_key(|&(used, key)| (used, key.0.0, key.1, key.2));
            for (_, key) in candidates.into_iter().take(excess) {
                let entry = self.image_cache.remove(&key).expect("cached image");
                match entry.storage {
                    ImageStorage::Atlas { page, alloc_id, .. } => {
                        self.retired_image_allocs
                            .push_back((pending_fence, page, alloc_id));
                    }
                    ImageStorage::Dedicated { tex } => {
                        self.ring.slots[slot].retired_textures.push(tex);
                    }
                }
            }
        }
        Ok(())
    }

    fn create_aux_tex(&mut self, w: u32, h: u32) -> Result<TrackedTexture, RenderError> {
        create_private_texture2d(
            &self.ctx.device,
            &self.tracker,
            w,
            h,
            MTLPixelFormat::BGRA8Unorm_sRGB,
            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
        )
    }

    fn reuse_or_create_aux_tex(
        &mut self,
        slot: usize,
        prev: Option<(TrackedTexture, (u32, u32))>,
        cap: (u32, u32),
    ) -> Result<TrackedTexture, RenderError> {
        if let Some((tex, prev_cap)) = prev {
            if prev_cap == cap {
                return Ok(tex);
            }
            self.ring.slots[slot].retired_textures.push(tex);
        }
        self.create_aux_tex(cap.0, cap.1)
    }

    fn ensure_aux_targets(
        &mut self,
        slot: usize,
        tw: u32,
        th: u32,
        has_bd: bool,
        max_layer_depth: usize,
    ) -> Result<(), RenderError> {
        let (tw, th) = (tw.clamp(1, MAX_SURFACE_DIM), th.clamp(1, MAX_SURFACE_DIM));
        if has_bd {
            let cur_cap = self.backdrop.as_ref().map_or((0, 0), |t| t.cap);
            let (cw, ch) = quantize_aux_capacity_clamped((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                if let Some(old) = self.backdrop.take() {
                    for t in old.targets {
                        self.ring.slots[slot].retired_textures.push(t);
                    }
                }
                let targets = [
                    self.create_aux_tex((cw / 2).max(1), (ch / 2).max(1))?,
                    self.create_aux_tex((cw / 4).max(1), (ch / 4).max(1))?,
                ];
                self.backdrop = Some(BackdropTargets {
                    cap: (cw, ch),
                    targets,
                });
                self.aux_alloc_gen += 1;
            }
        }
        if max_layer_depth > 0 {
            let cur_cap = (self.layers.0, self.layers.1);
            let (cw, ch) = quantize_aux_capacity_clamped((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                let (_, _, old_layers) = std::mem::replace(&mut self.layers, (cw, ch, Vec::new()));
                for l in old_layers {
                    self.ring.slots[slot].retired_textures.push(l);
                }
            }
            while self.layers.2.len() < max_layer_depth {
                let aux = self.create_aux_tex(cw, ch)?;
                self.layers.2.push(aux);
                self.aux_alloc_gen += 1;
            }
        }
        Ok(())
    }

    fn ensure_frame_psos<'a>(
        psos_bank: &'a PsoBank,
        batches: &[RenderBatch],
        packet: &FramePacket<'_>,
        need_zero_clear: bool,
    ) -> Result<[Option<&'a ProtocolObject<dyn MTLRenderPipelineState>>; PSO_COUNT], RenderError>
    {
        let mut mask = (1u16 << P_QUAD) | (1u16 << P_TEX);
        if packet.ambient_backdrop.is_some() {
            mask |= 1u16 << P_AMBIENT;
        }
        let has_layers = batches
            .iter()
            .any(|b| matches!(b, RenderBatch::PushLayer { .. } | RenderBatch::PopLayer));
        if !packet.backdrop_blurs.is_empty() || need_zero_clear {
            mask |= 1u16 << P_KAWASE_DOWN;
        }
        if !packet.backdrop_blurs.is_empty() {
            mask |= 1u16 << P_BD_COMP;
        }
        if !packet.charts.is_empty() {
            mask |= 1u16 << P_CHART;
        }
        if !packet.chart_glows.is_empty() {
            mask |= 1u16 << P_CHART_GLOW;
        }
        if !packet.brand_loaders.is_empty() {
            mask |= 1u16 << P_BRAND_LOADER;
        }
        if has_layers {
            mask |= 1u16 << P_LAYER;
        }
        let mut psos: [Option<&'a ProtocolObject<dyn MTLRenderPipelineState>>; PSO_COUNT] =
            [None; PSO_COUNT];
        for (idx, slot) in psos.iter_mut().enumerate() {
            if (mask & (1u16 << idx)) != 0 {
                *slot = Some(psos_bank.try_get(idx)?);
            }
        }
        Ok(psos)
    }

    fn render_impl(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
        motion_only: bool,
    ) -> Result<RenderStats, RenderError> {
        autoreleasepool(|_| {
            let t0 = Instant::now();
            let req_damage = std::mem::replace(&mut self.pending_damage, RenderDamage::Full);
            if let Some(pres) = self.presenter.as_mut() {
                pres.set_needs_backdrop_read(
                    !packet.backdrop_blurs.is_empty() || packet.ambient_backdrop.is_some(),
                );
            }
            let (target_tex, target_cap, active_vp, is_swapchain) = match self.presenter.as_mut() {
                Some(pres) => match pres.acquire() {
                    Some(tex) => {
                        let active = pres.active_dimensions();
                        let cap = ((tex.width() as u32).max(1), (tex.height() as u32).max(1));
                        (tex, cap, active, true)
                    }
                    None => {
                        return Ok(RenderStats {
                            backend_name: self.ctx.backend_label,
                            skipped: true,
                            ..Default::default()
                        });
                    }
                },
                None => {
                    let (w, h) = (
                        packet.viewport_px[0].clamp(1, MAX_SURFACE_DIM),
                        packet.viewport_px[1].clamp(1, MAX_SURFACE_DIM),
                    );
                    if let Some(off) = self.offscreen.as_ref()
                        && (w > off.cap.0 || h > off.cap.1)
                    {
                        self.ring.drain();
                        self.offscreen = None;
                        self.offscreen =
                            Some(make_offscreen(&self.ctx.device, &self.tracker, w, h, w, h)?);
                        self.damage_tracker.invalidate_all();
                    } else if let Some(off) = self.offscreen.as_mut()
                        && off.active != (w, h)
                    {
                        off.active = (w, h);
                        self.damage_tracker.invalidate_all();
                    }
                    let off = self
                        .offscreen
                        .as_ref()
                        .ok_or_else(|| surface_err("missing headless offscreen target"))?;
                    (
                        Retained::clone(&off.tex.texture),
                        off.cap,
                        off.active,
                        false,
                    )
                }
            };

            let can_reuse =
                motion_only && self.plan_dl_gen == packet.generation && packet.generation != 0;
            if !can_reuse {
                self.plan.rebuild(packet);
                self.batch_rebuilds += 1;
            }
            let clear_premul = packet.clear_color_linear;
            let need_zero_clear = packet.ambient_backdrop.is_none() && clear_premul[3] < 0.999;
            let root_vp = (
                packet.viewport_px[0]
                    .clamp(1, MAX_SURFACE_DIM)
                    .min(active_vp.0)
                    .min(target_cap.0),
                packet.viewport_px[1]
                    .clamp(1, MAX_SURFACE_DIM)
                    .min(active_vp.1)
                    .min(target_cap.1),
            );
            let ambient_bytes: Option<[u8; size_of::<GpuAmbientBackdrop>()]> =
                packet.ambient_backdrop.map(bytemuck::cast);
            let clear_bits = clear_premul.map(f32::to_bits);
            let root_bd_prefix =
                find_static_root_backdrop(&self.plan.batches, &self.plan.quads, packet);
            let root_bd_hit =
                root_bd_prefix
                    .as_ref()
                    .and_then(|(bd_cur_idx, bd_item, range, clip_bytes)| {
                        let pq: &[u8] = bytemuck::cast_slice(&self.plan.quads[range.clone()]);
                        self.root_bd_cache
                            .as_ref()
                            .is_some_and(|c| {
                                c.root_vp == root_vp
                                    && c.clear_bits == clear_bits
                                    && c.ambient == ambient_bytes
                                    && c.bd == *bd_item
                                    && c.clip_bytes == *clip_bytes
                                    && c.prefix_quad_bytes.as_slice() == pq
                            })
                            .then_some(*bd_cur_idx)
                    });
            let damage_bds = if root_bd_hit.is_some() && !packet.backdrop_blurs.is_empty() {
                &packet.backdrop_blurs[1..]
            } else {
                packet.backdrop_blurs
            };
            let expanded_req =
                expand_damage_over_backdrops(req_damage, damage_bds, packet, root_vp);
            self.damage_tracker.record_frame_damage(expanded_req);
            let render_dmg = self.damage_tracker.render_rect_for(0, root_vp);
            let scissor_rect = if is_swapchain {
                None
            } else {
                match render_dmg {
                    RenderDamage::Empty => {
                        return Ok(RenderStats {
                            backend_name: self.ctx.backend_label,
                            ..Default::default()
                        });
                    }
                    RenderDamage::Full => None,
                    RenderDamage::Partial(rx) => Some(rx),
                }
            };
            let ctx = Arc::clone(&self.ctx);
            let frame_psos =
                Self::ensure_frame_psos(&ctx.psos, &self.plan.batches, packet, need_zero_clear)?;

            self.frame_seq += 1;
            let (slot, cmd_buf) = self.ring.begin_frame(&self.ctx.queue)?;

            let mut pending_tex_uploads = std::mem::take(&mut self.scratch_pending_uploads);
            pending_tex_uploads.clear();
            let mut pending_buf_copies = std::mem::take(&mut self.scratch_pending_copies);
            pending_buf_copies.clear();

            if !self.fallback_initialized {
                let frame_slot = &mut self.ring.slots[slot];
                let (src_buf, src_offset, bytes_per_row, bytes_per_image) =
                    frame_slot.upload.alloc_tex_upload(
                        &self.ctx.device,
                        &self.tracker,
                        &mut frame_slot.retired_buffers,
                        1,
                        1,
                        4,
                        &[0u8; 4],
                    )?;
                pending_tex_uploads.push(PendingTexUpload {
                    dst: Retained::clone(&self.fallback_tex.texture),
                    dst_x: 0,
                    dst_y: 0,
                    width: 1,
                    height: 1,
                    src_buf,
                    src_offset,
                    bytes_per_row,
                    bytes_per_image,
                });
                self.fallback_initialized = true;
            }

            let upload_bytes = if motion_only {
                0
            } else {
                self.sync_atlas(slot, atlas, &mut pending_tex_uploads)?
            };

            let motion_fallback = [GpuMotionSlot::IDENTITY];
            let motion_slots = if packet.motion_slots.is_empty() {
                &motion_fallback[..]
            } else {
                packet.motion_slots
            };
            let (motions_buf, motions_off) = {
                let frame_slot = &mut self.ring.slots[slot];
                frame_slot.upload.write_bytes(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired_buffers,
                    16,
                    bytemuck::cast_slice(motion_slots),
                )?
            };

            let root_bd_blit =
                root_bd_hit.map(|_| scissor_rect.unwrap_or([0, 0, root_vp.0, root_vp.1]));
            let ambient_blit = if root_bd_blit.is_some() {
                None
            } else if let Some(amb_bytes) = ambient_bytes {
                let cache_valid = self
                    .ambient_cache
                    .as_ref()
                    .is_some_and(|c| c.active_vp == root_vp && c.params == amb_bytes);
                if !cache_valid {
                    let cur_cap = self.ambient_cache.as_ref().map_or((0, 0), |c| c.cap);
                    let (cw, ch) = quantize_aux_capacity_clamped(root_vp, cur_cap);
                    let prev = self.ambient_cache.take().map(|e| (e.tex, e.cap));
                    let tex = self.reuse_or_create_aux_tex(slot, prev, (cw, ch))?;
                    let (amb_buf, amb_off) = {
                        let frame_slot = &mut self.ring.slots[slot];
                        frame_slot.upload.write_bytes(
                            &self.ctx.device,
                            &self.tracker,
                            &mut frame_slot.retired_buffers,
                            16,
                            &amb_bytes,
                        )?
                    };
                    let rpd = MTLRenderPassDescriptor::renderPassDescriptor();
                    let ca = unsafe { rpd.colorAttachments().objectAtIndexedSubscript(0) };
                    ca.setTexture(Some(&tex.texture));
                    ca.setLoadAction(MTLLoadAction::DontCare);
                    ca.setStoreAction(MTLStoreAction::Store);
                    let enc = self.acquire_encoder(
                        || cmd_buf.renderCommandEncoderWithDescriptor(&rpd),
                        surface_err,
                        "failed to create metal render encoder for ambient cache",
                    )?;
                    let (vw, vh) = (root_vp.0.max(1), root_vp.1.max(1));
                    let u_data = MetalUniforms {
                        viewport: [vw as f32, vh as f32],
                        inv_viewport: [1.0 / vw as f32, 1.0 / vh as f32],
                        base_instance: 0,
                        extra_idx: 0,
                        pad0: 0,
                        pad1: 0,
                    };
                    enc.setRenderPipelineState(frame_psos[P_AMBIENT].expect("ambient pso"));
                    enc.setViewport(MTLViewport {
                        originX: 0.0,
                        originY: 0.0,
                        width: f64::from(vw),
                        height: f64::from(vh),
                        znear: 0.0,
                        zfar: 1.0,
                    });
                    enc.setScissorRect(MTLScissorRect {
                        x: 0,
                        y: 0,
                        width: vw as usize,
                        height: vh as usize,
                    });
                    unsafe {
                        enc.setFragmentBytes_length_atIndex(
                            NonNull::from(&u_data).cast(),
                            size_of::<MetalUniforms>(),
                            0,
                        );
                        enc.setFragmentBuffer_offset_atIndex(Some(&amb_buf), amb_off as usize, 3);
                        enc.drawPrimitives_vertexStart_vertexCount(
                            MTLPrimitiveType::Triangle,
                            0,
                            3,
                        );
                    }
                    enc.endEncoding();
                    self.ambient_cache = Some(AmbientCache {
                        tex,
                        cap: (cw, ch),
                        active_vp: root_vp,
                        params: amb_bytes,
                    });
                }
                Some(scissor_rect.unwrap_or([0, 0, root_vp.0, root_vp.1]))
            } else {
                None
            };

            if !(can_reuse && self.uploaded_gen == packet.generation && packet.generation != 0) {
                self.upload_images(slot, packet, &mut pending_tex_uploads)?;
                self.remap_plan_image_atlas_uvs();
                {
                    let frame_slot = &mut self.ring.slots[slot];
                    let clip_fb = [GpuClipEntry::default()];
                    let clip_bytes: &[u8] = bytemuck::cast_slice(if packet.clips.is_empty() {
                        &clip_fb[..]
                    } else {
                        packet.clips
                    });
                    let quad_fb = [EffectQuad::default()];
                    let quad_bytes: &[u8] = bytemuck::cast_slice(if self.plan.quads.is_empty() {
                        &quad_fb[..]
                    } else {
                        &self.plan.quads[..]
                    });
                    let tq_fb = [TexQuad::default()];
                    let tq_bytes: &[u8] = bytemuck::cast_slice(if self.plan.tex_quads.is_empty() {
                        &tq_fb[..]
                    } else {
                        &self.plan.tex_quads[..]
                    });
                    for (buf, bytes) in [
                        (&mut self.scene_bufs.clips, clip_bytes),
                        (&mut self.scene_bufs.quads, quad_bytes),
                        (&mut self.scene_bufs.tex_quads, tq_bytes),
                        (
                            &mut self.scene_bufs.brand_loaders,
                            bytemuck::cast_slice(packet.brand_loaders),
                        ),
                    ] {
                        buf.upload_bytes(
                            &self.ctx.device,
                            &self.tracker,
                            slot,
                            &mut frame_slot.upload,
                            &mut frame_slot.retired_buffers,
                            &mut pending_buf_copies,
                            bytes,
                        )?;
                    }
                }
                self.upload_charts(slot, packet, &mut pending_buf_copies)?;
                self.plan_dl_gen = packet.generation;
                self.uploaded_gen = packet.generation;
            } else {
                for idx in 0..self.image_keys.len() {
                    if let Some(key) = self.image_keys[idx] {
                        self.touch_cached_image(key);
                    }
                }
            }

            let (mut max_bd_slots, mut max_layer_depth, mut cur_depth) = (0usize, 0usize, 0usize);
            for b in &self.plan.batches {
                match b {
                    RenderBatch::PushLayer { .. } => {
                        max_bd_slots += 1;
                        cur_depth += 1;
                        max_layer_depth = max_layer_depth.max(cur_depth);
                    }
                    RenderBatch::PopLayer => {
                        cur_depth = cur_depth.saturating_sub(1);
                    }
                    RenderBatch::BackdropBlur(_) => max_bd_slots += 3,
                    _ => {}
                }
            }
            let (bd_buf, bd_off, bd_ptr) = if max_bd_slots > 0 {
                let frame_slot = &mut self.ring.slots[slot];
                let (res, off, ptr) = frame_slot.upload.reserve_structured::<BackdropUniform>(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired_buffers,
                    max_bd_slots,
                )?;
                (Some(res), off, ptr)
            } else {
                (None, 0, std::ptr::null_mut())
            };
            let mut bd_cursor = 0u32;

            self.ensure_aux_targets(
                slot,
                root_vp.0,
                root_vp.1,
                !packet.backdrop_blurs.is_empty(),
                max_layer_depth,
            )?;

            let blit_res = if !pending_buf_copies.is_empty()
                || !pending_tex_uploads.is_empty()
                || ambient_blit.is_some()
                || root_bd_blit.is_some()
            {
                match self.acquire_encoder(
                    || cmd_buf.blitCommandEncoder(),
                    surface_err,
                    "failed to create metal blit encoder",
                ) {
                    Ok(blit) => {
                        for copy in &pending_buf_copies {
                            unsafe {
                                blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                    &copy.src,
                                    copy.src_offset as usize,
                                    &copy.dst,
                                    0,
                                    copy.size as usize,
                                );
                            }
                        }
                        for up in &pending_tex_uploads {
                            encode_upload_to_texture(
                                &blit,
                                &up.dst,
                                up.dst_x,
                                up.dst_y,
                                up.width,
                                up.height,
                                &up.src_buf,
                                up.src_offset,
                                up.bytes_per_row,
                                up.bytes_per_image,
                            );
                        }
                        if let Some(amb_rect) = ambient_blit {
                            let ac_tex = &self
                                .ambient_cache
                                .as_ref()
                                .expect("ambient cache")
                                .tex
                                .texture;
                            encode_texture_region_copy(&blit, &target_tex, ac_tex, amb_rect);
                        }
                        if let Some(rb_rect) = root_bd_blit {
                            let rc_tex = &self
                                .root_bd_cache
                                .as_ref()
                                .expect("root bd cache")
                                .tex
                                .texture;
                            encode_texture_region_copy(&blit, &target_tex, rc_tex, rb_rect);
                        }
                        blit.endEncoding();
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            } else {
                Ok(())
            };
            pending_tex_uploads.clear();
            pending_buf_copies.clear();
            self.scratch_pending_uploads = pending_tex_uploads;
            self.scratch_pending_copies = pending_buf_copies;
            blit_res?;

            let clear_quad_off =
                if scissor_rect.is_some() && ambient_blit.is_none() && root_bd_blit.is_none() {
                    if let Some([dx, dy, dw, dh]) = scissor_rect
                        && clear_premul != [0.0; 4]
                    {
                        let q = EffectQuad::solid(
                            [dx as f32, dy as f32, dw as f32, dh as f32],
                            [0.0; 4],
                            clear_premul,
                            0,
                            0,
                        );
                        let frame_slot = &mut self.ring.slots[slot];
                        Some(frame_slot.upload.write_bytes(
                            &self.ctx.device,
                            &self.tracker,
                            &mut frame_slot.retired_buffers,
                            16,
                            bytemuck::bytes_of(&q),
                        )?)
                    } else {
                        None
                    }
                } else {
                    None
                };
            let mut layer_scissors = std::mem::take(&mut self.scratch_layer_scissors);
            if scissor_rect.is_none() && max_layer_depth > 0 {
                compute_layer_scissors(
                    &self.plan.batches,
                    &self.plan.quads,
                    &self.plan.tex_quads,
                    &self.chart_bounds,
                    packet,
                    motion_slots,
                    root_vp,
                    &mut layer_scissors,
                );
            } else {
                layer_scissors.clear();
            }
            let clear_zero_bd = if scissor_rect.is_some()
                && ambient_blit.is_none()
                && root_bd_blit.is_none()
                && clear_premul[3] < 0.999
            {
                let zero_u = BackdropUniform {
                    rect: [0.0; 4],
                    radii: [0.0; 4],
                    texel_offset: [0.0; 2],
                    uv_scale: [1.0, 1.0],
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    clip_id: 0,
                    motion_id: 0,
                    pad0: 0,
                    pad1: 0,
                };
                let frame_slot = &mut self.ring.slots[slot];
                Some(frame_slot.upload.write_bytes(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired_buffers,
                    16,
                    bytemuck::bytes_of(&zero_u),
                )?)
            } else {
                None
            };

            let root_needs_full_clear = target_cap.0 > root_vp.0 || target_cap.1 > root_vp.1;
            let _ = root_needs_full_clear;
            let layer_vp = (
                root_vp.0.min(self.layers.0.max(1)),
                root_vp.1.min(self.layers.1.max(1)),
            );
            let sr_f = scissor_rect.map(|sr| {
                [
                    sr[0] as f32,
                    sr[1] as f32,
                    (sr[0] + sr[2]) as f32,
                    (sr[1] + sr[3]) as f32,
                ]
            });
            let mut lstack = std::mem::take(&mut self.scratch_lstack);
            lstack.clear();
            let mut layer_cleared = std::mem::take(&mut self.scratch_layer_cleared);
            layer_cleared.clear();
            layer_cleared.resize(self.layers.2.len(), false);
            let mut layer_dirty = std::mem::take(&mut self.scratch_layer_dirty);
            layer_dirty.clear();
            layer_dirty.resize(self.layers.2.len(), false);
            let mut vis_bytes = std::mem::take(&mut self.scratch_vis_bytes);
            let (mut cleared, mut cur, mut merged_tex_draws) = (
                root_bd_blit.is_some(),
                root_bd_hit.map_or(0, |idx| idx + 1),
                0usize,
            );
            let mut bd_cache: Option<BackdropSnapshotState> = None;

            if scissor_rect.is_some() {
                self.partial_scissor_frames += 1;
            } else {
                self.full_render_frames += 1;
            }

            type ActiveEnc = Option<(
                usize,
                Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>,
                Option<usize>,
                Option<usize>,
            )>;
            let mut active_enc: ActiveEnc = None;
            const TARGET_ROOT: usize = usize::MAX;

            let end_active = |enc: &mut ActiveEnc| {
                if let Some((_, e, _, _)) = enc.take() {
                    e.endEncoding();
                }
            };

            let open_pass = |s: &Self,
                             tex: &ProtocolObject<dyn MTLTexture>,
                             vp: (u32, u32),
                             scissor: Option<[u32; 4]>,
                             load_action: MTLLoadAction,
                             clear_color: [f32; 4],
                             extra_idx: u32|
             -> Result<
                Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>,
                RenderError,
            > {
                let rpd = MTLRenderPassDescriptor::renderPassDescriptor();
                let ca = unsafe { rpd.colorAttachments().objectAtIndexedSubscript(0) };
                ca.setTexture(Some(tex));
                ca.setLoadAction(load_action);
                ca.setStoreAction(MTLStoreAction::Store);
                if load_action == MTLLoadAction::Clear {
                    ca.setClearColor(MTLClearColor {
                        red: f64::from(clear_color[0]),
                        green: f64::from(clear_color[1]),
                        blue: f64::from(clear_color[2]),
                        alpha: f64::from(clear_color[3]),
                    });
                }
                let enc = s.acquire_encoder(
                    || cmd_buf.renderCommandEncoderWithDescriptor(&rpd),
                    surface_err,
                    "failed to create metal render encoder",
                )?;
                let (vw, vh) = (vp.0.max(1), vp.1.max(1));
                let tex_w = (tex.width() as u32).max(1);
                let tex_h = (tex.height() as u32).max(1);
                let u_data = MetalUniforms {
                    viewport: [vw as f32, vh as f32],
                    inv_viewport: [1.0 / vw as f32, 1.0 / vh as f32],
                    base_instance: 0,
                    extra_idx,
                    pad0: 0,
                    pad1: 0,
                };
                enc.setViewport(MTLViewport {
                    originX: 0.0,
                    originY: 0.0,
                    width: f64::from(vw),
                    height: f64::from(vh),
                    znear: 0.0,
                    zfar: 1.0,
                });
                let sr = mtl_scissor_rect(scissor, (vw, vh), tex_w, tex_h);
                enc.setScissorRect(sr);
                enc.setCullMode(MTLCullMode::None);
                let clips_buf = s.scene_bufs.clips.active_buffer();
                unsafe {
                    enc.setFragmentSamplerState_atIndex(Some(&s.ctx.sampler), 0);
                    enc.setVertexBytes_length_atIndex(
                        NonNull::from(&u_data).cast(),
                        size_of::<MetalUniforms>(),
                        0,
                    );
                    enc.setFragmentBytes_length_atIndex(
                        NonNull::from(&u_data).cast(),
                        size_of::<MetalUniforms>(),
                        0,
                    );
                    enc.setVertexBuffer_offset_atIndex(Some(clips_buf), 0, 1);
                    enc.setFragmentBuffer_offset_atIndex(Some(clips_buf), 0, 1);
                    enc.setVertexBuffer_offset_atIndex(Some(&motions_buf), motions_off as usize, 2);
                    enc.setFragmentBuffer_offset_atIndex(
                        Some(&motions_buf),
                        motions_off as usize,
                        2,
                    );
                }
                Ok(enc)
            };

            let ensure_root = |s: &Self,
                               enc: &mut ActiveEnc,
                               cl: &mut bool|
             -> Result<(), RenderError> {
                if let Some((id, _, _, _)) = enc.as_ref()
                    && *id == TARGET_ROOT
                {
                    return Ok(());
                }
                end_active(enc);
                let load = if *cl || scissor_rect.is_some() || ambient_blit.is_some() {
                    MTLLoadAction::Load
                } else {
                    MTLLoadAction::Clear
                };
                let new_enc =
                    open_pass(s, &target_tex, root_vp, scissor_rect, load, clear_premul, 0)?;
                let mut pso_state = None;
                let mut buf3_state = None;
                if !*cl {
                    *cl = true;
                    if scissor_rect.is_some() && ambient_blit.is_none() {
                        if let Some((ref zb, zoff)) = clear_zero_bd {
                            let pso = frame_psos[P_KAWASE_DOWN].expect("kawase pso");
                            bind_pso(&new_enc, &mut pso_state, P_KAWASE_DOWN, pso);
                            buf3_state = None;
                            unsafe {
                                new_enc.setVertexBuffer_offset_atIndex(Some(zb), zoff as usize, 3);
                                new_enc.setFragmentBuffer_offset_atIndex(
                                    Some(zb),
                                    zoff as usize,
                                    3,
                                );
                                new_enc
                                    .setFragmentTexture_atIndex(Some(&s.fallback_tex.texture), 0);
                                new_enc.drawPrimitives_vertexStart_vertexCount(
                                    MTLPrimitiveType::Triangle,
                                    0,
                                    3,
                                );
                            }
                        }
                        if let Some((ref qb, qoff)) = clear_quad_off {
                            let pso = frame_psos[P_QUAD].expect("quad pso");
                            bind_pso(&new_enc, &mut pso_state, P_QUAD, pso);
                            buf3_state = None;
                            unsafe {
                                new_enc.setVertexBuffer_offset_atIndex(Some(qb), qoff as usize, 3);
                                new_enc.setFragmentBuffer_offset_atIndex(
                                    Some(qb),
                                    qoff as usize,
                                    3,
                                );
                                new_enc.drawPrimitives_vertexStart_vertexCount(
                                    MTLPrimitiveType::Triangle,
                                    0,
                                    6,
                                );
                            }
                        }
                    }
                }
                *enc = Some((TARGET_ROOT, new_enc, pso_state, buf3_state));
                Ok(())
            };

            let ensure_layer = |s: &Self,
                                enc: &mut ActiveEnc,
                                lslot: usize,
                                l_cleared: &mut [bool],
                                l_scissor: Option<[u32; 4]>|
             -> Result<(), RenderError> {
                if let Some((id, _, _, _)) = enc.as_ref()
                    && *id == lslot
                {
                    return Ok(());
                }
                end_active(enc);
                let load = if l_cleared[lslot] {
                    MTLLoadAction::Load
                } else {
                    l_cleared[lslot] = true;
                    MTLLoadAction::Clear
                };
                let new_enc = open_pass(
                    s,
                    &s.layers.2[lslot].texture,
                    layer_vp,
                    l_scissor,
                    load,
                    [0.0; 4],
                    0,
                )?;
                *enc = Some((lslot, new_enc, None, None));
                Ok(())
            };

            let pop_layer_pass = |s: &Self,
                                  enc_state: &mut ActiveEnc,
                                  l_cleared: &mut [bool],
                                  cl: &mut bool,
                                  bd_cur: &mut u32,
                                  lslot: usize,
                                  op: f32,
                                  l_scissor: Option<[u32; 4]>,
                                  parent: Option<(usize, Option<[u32; 4]>)>|
             -> Result<(), RenderError> {
                end_active(enc_state);
                let (uv_scale, uv_min, uv_max) =
                    uv_subregion_params(layer_vp, (s.layers.0, s.layers.1));
                let u = BackdropUniform {
                    rect: [0.0; 4],
                    radii: [0.0; 4],
                    texel_offset: [op, 0.0],
                    uv_scale,
                    uv_min,
                    uv_max,
                    clip_id: 0,
                    motion_id: 0,
                    pad0: 0,
                    pad1: 0,
                };
                let u_idx = *bd_cur;
                *bd_cur += 1;
                unsafe {
                    std::ptr::write(bd_ptr.add(u_idx as usize), u);
                }
                let parent_scissor = match parent {
                    Some((ps, p_sc)) => {
                        ensure_layer(s, enc_state, ps, l_cleared, p_sc)?;
                        p_sc
                    }
                    None => {
                        ensure_root(s, enc_state, cl)?;
                        scissor_rect
                    }
                };
                let (_, enc, active_pso, active_buf3) =
                    enc_state.as_mut().expect("active render encoder");
                let (dst_vp, dst_tex_w, dst_tex_h) = match parent {
                    None => (root_vp, target_cap.0, target_cap.1),
                    Some(_) => (layer_vp, s.layers.0, s.layers.1),
                };
                let pso = frame_psos[P_LAYER].expect("layer pso");
                let bdb = bd_buf.as_ref().expect("backdrop uniform buffer");
                let u_data = MetalUniforms {
                    viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                    inv_viewport: [1.0 / dst_vp.0 as f32, 1.0 / dst_vp.1 as f32],
                    base_instance: 0,
                    extra_idx: u_idx,
                    pad0: 0,
                    pad1: 0,
                };
                bind_pso(enc, active_pso, P_LAYER, pso);
                *active_buf3 = None;
                let restore_scissor = l_scissor != parent_scissor;
                if restore_scissor {
                    enc.setScissorRect(mtl_scissor_rect(l_scissor, dst_vp, dst_tex_w, dst_tex_h));
                }
                unsafe {
                    enc.setVertexBytes_length_atIndex(
                        NonNull::from(&u_data).cast(),
                        size_of::<MetalUniforms>(),
                        0,
                    );
                    enc.setFragmentBytes_length_atIndex(
                        NonNull::from(&u_data).cast(),
                        size_of::<MetalUniforms>(),
                        0,
                    );
                    enc.setVertexBuffer_offset_atIndex(Some(bdb), bd_off as usize, 3);
                    enc.setFragmentBuffer_offset_atIndex(Some(bdb), bd_off as usize, 3);
                    enc.setFragmentTexture_atIndex(Some(&s.layers.2[lslot].texture), 0);
                    enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
                }
                if restore_scissor {
                    enc.setScissorRect(mtl_scissor_rect(
                        parent_scissor,
                        dst_vp,
                        dst_tex_w,
                        dst_tex_h,
                    ));
                }
                Ok(())
            };

            let ensure_dst = |s: &Self,
                              enc: &mut ActiveEnc,
                              l_cleared: &mut [bool],
                              l_dirty: &mut [bool],
                              cl: &mut bool,
                              tslot: Option<(usize, Option<[u32; 4]>)>|
             -> Result<(), RenderError> {
                if let Some((lslot, l_scissor)) = tslot {
                    ensure_layer(s, enc, lslot, l_cleared, l_scissor)?;
                    l_dirty[lslot] = true;
                    Ok(())
                } else {
                    ensure_root(s, enc, cl)
                }
            };

            let finish_layer = |s: &Self,
                                enc_state: &mut ActiveEnc,
                                l_cleared: &mut [bool],
                                l_dirty: &mut [bool],
                                cl: &mut bool,
                                bd_cur: &mut u32,
                                ls: &mut Vec<(usize, f32, Option<[u32; 4]>)>|
             -> Result<(), RenderError> {
                if let Some((lslot, op, l_scissor)) = ls.pop()
                    && l_dirty[lslot]
                {
                    let parent = ls.last().map(|&(ps, _, p_sc)| (ps, p_sc));
                    pop_layer_pass(
                        s, enc_state, l_cleared, cl, bd_cur, lslot, op, l_scissor, parent,
                    )?;
                    if let Some((ps, _)) = parent {
                        l_dirty[ps] = true;
                    }
                }
                Ok(())
            };

            let plan_batches = std::mem::take(&mut self.plan.batches);
            let mut push_cursor = 0usize;
            let scan_start = root_bd_hit.map_or(0, |i| i + 1);
            let encode_res = (|| -> Result<(), RenderError> {
                while cur < plan_batches.len() {
                    match plan_batches[cur] {
                        RenderBatch::PushLayer {
                            opacity, motion_id, ..
                        } => {
                            bd_cache = None;
                            let push_idx = push_cursor;
                            push_cursor += 1;
                            let op = if motion_id != 0 {
                                (opacity * packet.motion_slot(motion_id).opacity()).clamp(0.0, 1.0)
                            } else {
                                opacity
                            };
                            if op <= 0.0001 {
                                let mut depth = 1usize;
                                cur += 1;
                                while cur < plan_batches.len() && depth > 0 {
                                    match plan_batches[cur] {
                                        RenderBatch::PushLayer { .. } => {
                                            depth += 1;
                                            push_cursor += 1;
                                        }
                                        RenderBatch::PopLayer => depth -= 1,
                                        _ => {}
                                    }
                                    cur += 1;
                                }
                                continue;
                            }
                            let lslot = lstack.len();
                            layer_cleared[lslot] = false;
                            layer_dirty[lslot] = false;
                            let l_sc = layer_scissors
                                .get(push_idx)
                                .copied()
                                .flatten()
                                .or(scissor_rect);
                            lstack.push((lslot, op, l_sc));
                            cur += 1;
                        }
                        RenderBatch::PopLayer => {
                            bd_cache = None;
                            finish_layer(
                                self,
                                &mut active_enc,
                                &mut layer_cleared,
                                &mut layer_dirty,
                                &mut cleared,
                                &mut bd_cursor,
                                &mut lstack,
                            )?;
                            cur += 1;
                        }
                        RenderBatch::BackdropBlur(idx) => {
                            let bd = packet.backdrop_blurs[idx as usize];
                            let blur_pad = (bd.blur_px * 2.5).ceil().max(16.0);
                            let (c0, at_w, at_h) = {
                                let b = self.backdrop.as_ref().expect("backdrop target");
                                ((b.cap.0.max(1), b.cap.1.max(1)), target_cap.0, target_cap.1)
                            };
                            let c1 = ((c0.0 / 2).max(1), (c0.1 / 2).max(1));
                            let c2 = ((c0.0 / 4).max(1), (c0.1 / 4).max(1));
                            let a0 = (
                                root_vp.0.min(at_w).min(c0.0).max(1),
                                root_vp.1.min(at_h).min(c0.1).max(1),
                            );
                            let a1 = ((a0.0 / 2).max(1).min(c1.0), (a0.1 / 2).max(1).min(c1.1));
                            let a2 = ((a0.0 / 4).max(1).min(c2.0), (a0.1 / 4).max(1).min(c2.1));
                            let bd_world = backdrop_world_rect(&bd, packet);
                            let bd_comp = if let Some(mut copy_rect) =
                                backdrop_pyramid_rects(bd_world, blur_pad, scissor_rect, a0)
                            {
                                let use_quarter = bd.blur_px > 5.0;
                                let k1_scissor = scale_scissor_down2(copy_rect, a1);
                                let k2_scissor = scale_scissor_down2(k1_scissor, a2);
                                let (final_idx, f_active, f_cap, f_sub) = if use_quarter {
                                    (1usize, a2, c2, k2_scissor)
                                } else {
                                    (0usize, a1, c1, k1_scissor)
                                };
                                let is_root_prefix = scissor_rect.is_none()
                                    && lstack.is_empty()
                                    && root_bd_prefix
                                        .as_ref()
                                        .is_some_and(|(i, _, _, _)| *i == cur);
                                let bd_hash = if scissor_rect.is_none()
                                    && lstack.is_empty()
                                    && bd.motion_id == 0
                                    && !is_root_prefix
                                {
                                    compute_backdrop_region_hash(
                                        &plan_batches,
                                        &self.plan.quads,
                                        &self.plan.tex_quads,
                                        packet,
                                        scan_start,
                                        cur,
                                        copy_rect,
                                        root_vp,
                                        clear_bits,
                                        ambient_bytes,
                                        self.root_bd_cache.as_ref(),
                                        bd.blur_px,
                                        self.aux_alloc_gen,
                                        self.atlas_seq,
                                        &self.image_keys,
                                    )
                                } else {
                                    None
                                };
                                let hit_slot = bd_hash.and_then(|key| {
                                    self.bd_blur_cache.iter().position(|c| {
                                        c.key == key
                                            && c.cap == f_cap
                                            && c.active == f_active
                                            && c.sub == f_sub
                                    })
                                });
                                let (uv_scale, uv_min, uv_max) =
                                    subrect_uv_params(f_active, f_cap, f_sub);
                                if let Some(hslot) = hit_slot {
                                    bd_cache = None;
                                    Some((uv_scale, uv_min, uv_max, Err(hslot)))
                                } else {
                                    if !cleared {
                                        ensure_root(self, &mut active_enc, &mut cleared)?;
                                    }
                                    end_active(&mut active_enc);
                                    let target_depth = lstack.len();
                                    let can_reuse_blur = bd.motion_id == 0
                                        && bd_cache.as_ref().is_some_and(|st| {
                                            st.target_depth == target_depth
                                                && st.active_vp == a0
                                                && rect_u32_covers(st.copy_rect, copy_rect)
                                                && st.blur_px.is_some_and(|prev_blur| {
                                                    (prev_blur - bd.blur_px).abs() <= 1e-3
                                                        && (prev_blur > 5.0) == (bd.blur_px > 5.0)
                                                })
                                                && !st.composited_rects.iter().any(|&prev| {
                                                    rects_overlap_padded(prev, bd.rect, blur_pad)
                                                })
                                        });
                                    if !can_reuse_blur {
                                        if bd.motion_id == 0 && bd_hash.is_none() {
                                            let mut seen: SmallVec<[[f32; 4]; 8]> = SmallVec::new();
                                            seen.push(bd.rect);
                                            for next_b in &plan_batches[cur + 1..] {
                                                let RenderBatch::BackdropBlur(nidx) = *next_b
                                                else {
                                                    break;
                                                };
                                                let nbd = packet.backdrop_blurs[nidx as usize];
                                                let nblur_pad =
                                                    (nbd.blur_px * 2.5).ceil().max(16.0);
                                                if nbd.motion_id != 0
                                                    || (bd.blur_px - nbd.blur_px).abs() > 1e-3
                                                    || (bd.blur_px > 5.0) != (nbd.blur_px > 5.0)
                                                    || seen.iter().any(|&prev| {
                                                        rects_overlap_padded(
                                                            prev, nbd.rect, nblur_pad,
                                                        )
                                                    })
                                                {
                                                    break;
                                                }
                                                if let Some(ncopy) = backdrop_pyramid_rects(
                                                    nbd.rect,
                                                    nblur_pad,
                                                    scissor_rect,
                                                    a0,
                                                ) {
                                                    copy_rect = union_u32_rect(copy_rect, ncopy);
                                                    seen.push(nbd.rect);
                                                }
                                            }
                                        }
                                        self.backdrop_copy_count += 1;
                                    }
                                    let off = (bd.blur_px * 0.28).clamp(0.6, 3.5);
                                    let bdb = bd_buf.as_ref().expect("backdrop uniform buffer");
                                    let k1_scissor = scale_scissor_down2(copy_rect, a1);
                                    let k2_scissor = scale_scissor_down2(k1_scissor, a2);
                                    let f_sub = if use_quarter { k2_scissor } else { k1_scissor };
                                    if !can_reuse_blur {
                                        let pso_k = frame_psos[P_KAWASE_DOWN].expect("kawase pso");
                                        let mut run_k = |s: &mut Self,
                                                         src_tex_override: Option<
                                            &ProtocolObject<dyn MTLTexture>,
                                        >,
                                                         src_idx: usize,
                                                         dst_idx: usize,
                                                         src_active: (u32, u32),
                                                         src_cap: (u32, u32),
                                                         dst_active: (u32, u32),
                                                         src_sub: [u32; 4],
                                                         k_scissor: [u32; 4]|
                                         -> Result<(), RenderError> {
                                            let (uv_scale, uv_min, uv_max) =
                                                subrect_uv_params(src_active, src_cap, src_sub);
                                            let u = BackdropUniform {
                                                rect: [0.0; 4],
                                                radii: [0.0; 4],
                                                texel_offset: [
                                                    off / src_cap.0 as f32,
                                                    off / src_cap.1 as f32,
                                                ],
                                                uv_scale,
                                                uv_min,
                                                uv_max,
                                                clip_id: 0,
                                                motion_id: 0,
                                                pad0: 0,
                                                pad1: 0,
                                            };
                                            let u_idx = bd_cursor;
                                            bd_cursor += 1;
                                            unsafe {
                                                std::ptr::write(bd_ptr.add(u_idx as usize), u);
                                            }
                                            let bd_t = s.backdrop.as_ref().expect("backdrop");
                                            let k_enc = open_pass(
                                                s,
                                                &bd_t.targets[dst_idx].texture,
                                                dst_active,
                                                Some(k_scissor),
                                                MTLLoadAction::DontCare,
                                                [0.0; 4],
                                                u_idx,
                                            )?;
                                            k_enc.setRenderPipelineState(pso_k);
                                            let src_t = src_tex_override
                                                .unwrap_or(&bd_t.targets[src_idx].texture);
                                            unsafe {
                                                k_enc.setVertexBuffer_offset_atIndex(
                                                    Some(bdb),
                                                    bd_off as usize,
                                                    3,
                                                );
                                                k_enc.setFragmentBuffer_offset_atIndex(
                                                    Some(bdb),
                                                    bd_off as usize,
                                                    3,
                                                );
                                                k_enc.setFragmentTexture_atIndex(Some(src_t), 0);
                                                k_enc.drawPrimitives_vertexStart_vertexCount(
                                                    MTLPrimitiveType::Triangle,
                                                    0,
                                                    3,
                                                );
                                            }
                                            k_enc.endEncoding();
                                            s.kawase_pass_count += 1;
                                            Ok(())
                                        };
                                        run_k(
                                            self,
                                            Some(&target_tex),
                                            0,
                                            0,
                                            root_vp,
                                            target_cap,
                                            a1,
                                            copy_rect,
                                            k1_scissor,
                                        )?;
                                        if use_quarter {
                                            run_k(
                                                self, None, 0, 1, a1, c1, a2, k1_scissor,
                                                k2_scissor,
                                            )?;
                                        }
                                    }
                                    if let Some(key) = bd_hash {
                                        let prev = if self.bd_blur_cache.len() >= BD_BLUR_CACHE_MAX
                                        {
                                            let old = self.bd_blur_cache.remove(0);
                                            Some((old.tex, old.cap))
                                        } else {
                                            None
                                        };
                                        let tex =
                                            self.reuse_or_create_aux_tex(slot, prev, f_cap)?;
                                        let blit = self.acquire_encoder(
                                            || cmd_buf.blitCommandEncoder(),
                                            surface_err,
                                            "failed to create metal blit encoder for cached backdrop",
                                        )?;
                                        let src_tex =
                                            &self.backdrop.as_ref().expect("backdrop").targets
                                                [final_idx]
                                                .texture;
                                        encode_texture_region_copy(
                                            &blit,
                                            &tex.texture,
                                            src_tex,
                                            f_sub,
                                        );
                                        blit.endEncoding();
                                        self.bd_blur_cache.push(CachedBackdropTex {
                                            tex,
                                            cap: f_cap,
                                            active: f_active,
                                            sub: f_sub,
                                            key,
                                        });
                                    }
                                    let (uv_scale, uv_min, uv_max) =
                                        subrect_uv_params(f_active, f_cap, f_sub);
                                    if bd.motion_id != 0 {
                                        bd_cache = None;
                                    } else if can_reuse_blur {
                                        let st =
                                            bd_cache.as_mut().expect("cached backdrop snapshot");
                                        st.composited_rects.push(bd.rect);
                                    } else {
                                        let mut rects = SmallVec::new();
                                        rects.push(bd.rect);
                                        bd_cache = Some(BackdropSnapshotState {
                                            target_depth,
                                            active_vp: a0,
                                            copy_rect,
                                            blur_px: Some(bd.blur_px),
                                            composited_rects: rects,
                                        });
                                    }
                                    Some((uv_scale, uv_min, uv_max, Ok(final_idx)))
                                }
                            } else {
                                None
                            };
                            if let Some((uv_scale, uv_min, uv_max, src_sel)) = bd_comp {
                                let target_slot = lstack.last().map(|&(i, _, s)| (i, s));
                                let dst_vp = if target_slot.is_some() {
                                    layer_vp
                                } else {
                                    root_vp
                                };
                                let u = BackdropUniform {
                                    rect: bd.rect,
                                    radii: bd.radii,
                                    texel_offset: [0.0; 2],
                                    uv_scale,
                                    uv_min,
                                    uv_max,
                                    clip_id: bd.clip_id,
                                    motion_id: bd.motion_id,
                                    pad0: 0,
                                    pad1: 0,
                                };
                                let u_idx = bd_cursor;
                                bd_cursor += 1;
                                unsafe {
                                    std::ptr::write(bd_ptr.add(u_idx as usize), u);
                                }
                                ensure_dst(
                                    self,
                                    &mut active_enc,
                                    &mut layer_cleared,
                                    &mut layer_dirty,
                                    &mut cleared,
                                    target_slot,
                                )?;
                                let (_, enc, active_pso, active_buf3) =
                                    active_enc.as_mut().expect("active render encoder");
                                let pso_c = frame_psos[P_BD_COMP].expect("bd_comp pso");
                                let bdb = bd_buf.as_ref().expect("backdrop uniform buffer");
                                let src_tex = match src_sel {
                                    Ok(final_idx) => {
                                        &self.backdrop.as_ref().expect("backdrop").targets
                                            [final_idx]
                                            .texture
                                    }
                                    Err(cslot) => &self.bd_blur_cache[cslot].tex.texture,
                                };
                                let u_data = MetalUniforms {
                                    viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                                    inv_viewport: [1.0 / dst_vp.0 as f32, 1.0 / dst_vp.1 as f32],
                                    base_instance: 0,
                                    extra_idx: u_idx,
                                    pad0: 0,
                                    pad1: 0,
                                };
                                bind_pso(enc, active_pso, P_BD_COMP, pso_c);
                                *active_buf3 = None;
                                unsafe {
                                    enc.setVertexBytes_length_atIndex(
                                        NonNull::from(&u_data).cast(),
                                        size_of::<MetalUniforms>(),
                                        0,
                                    );
                                    enc.setFragmentBytes_length_atIndex(
                                        NonNull::from(&u_data).cast(),
                                        size_of::<MetalUniforms>(),
                                        0,
                                    );
                                    enc.setVertexBuffer_offset_atIndex(
                                        Some(bdb),
                                        bd_off as usize,
                                        3,
                                    );
                                    enc.setFragmentBuffer_offset_atIndex(
                                        Some(bdb),
                                        bd_off as usize,
                                        3,
                                    );
                                    enc.setFragmentTexture_atIndex(Some(src_tex), 0);
                                    enc.drawPrimitives_vertexStart_vertexCount(
                                        MTLPrimitiveType::Triangle,
                                        0,
                                        6,
                                    );
                                }
                                if scissor_rect.is_none()
                                    && lstack.is_empty()
                                    && let Some((bd_cur_idx, bd_item, ref range, ref clip_bytes)) =
                                        root_bd_prefix
                                    && cur == bd_cur_idx
                                {
                                    end_active(&mut active_enc);
                                    let pq: Vec<u8> =
                                        bytemuck::cast_slice(&self.plan.quads[range.clone()])
                                            .to_vec();
                                    let prev_cap =
                                        self.root_bd_cache.as_ref().map_or((0, 0), |c| c.cap);
                                    let (rc_w, rc_h) =
                                        quantize_aux_capacity_clamped(root_vp, prev_cap);
                                    let prev = self.root_bd_cache.take().map(|p| (p.tex, p.cap));
                                    let tex =
                                        self.reuse_or_create_aux_tex(slot, prev, (rc_w, rc_h))?;
                                    let blit = self.acquire_encoder(
                                        || cmd_buf.blitCommandEncoder(),
                                        surface_err,
                                        "failed to create metal blit encoder for root backdrop cache",
                                    )?;
                                    encode_texture_region_copy(
                                        &blit,
                                        &tex.texture,
                                        &target_tex,
                                        [0, 0, root_vp.0, root_vp.1],
                                    );
                                    blit.endEncoding();
                                    self.root_bd_cache = Some(RootBackdropCache {
                                        tex,
                                        cap: (rc_w, rc_h),
                                        root_vp,
                                        clear_bits,
                                        ambient: ambient_bytes,
                                        bd: bd_item,
                                        clip_bytes: clip_bytes.clone(),
                                        prefix_quad_bytes: pq,
                                    });
                                }
                            }
                            cur += 1;
                        }
                        first => {
                            bd_cache = None;
                            let target_slot = lstack.last().map(|&(lslot, _, s)| (lslot, s));
                            let dst_vp = if target_slot.is_some() {
                                layer_vp
                            } else {
                                root_vp
                            };
                            let mut next = Some(first);
                            while let Some(draw) = next.and_then(as_draw_batch) {
                                let match_draw = match draw {
                                    DrawBatch::TexQuads {
                                        start,
                                        mut count,
                                        source,
                                    } => {
                                        let tex_ptr =
                                            self.resolve_tex(source).map(std::ptr::from_ref);
                                        cur += 1;
                                        while let Some(DrawBatch::TexQuads {
                                            start: nstart,
                                            count: ncount,
                                            source: nsrc,
                                        }) =
                                            plan_batches.get(cur).copied().and_then(as_draw_batch)
                                        {
                                            if nstart == start + count
                                                && let (Some(a), Some(b)) = (
                                                    tex_ptr,
                                                    self.resolve_tex(nsrc).map(std::ptr::from_ref),
                                                )
                                                && std::ptr::eq(a, b)
                                            {
                                                count += ncount;
                                                merged_tex_draws += 1;
                                                cur += 1;
                                            } else {
                                                break;
                                            }
                                        }
                                        if tex_ptr.is_some() {
                                            cull_visible_instances(
                                                &self.plan.tex_quads,
                                                start,
                                                count,
                                                sr_f,
                                                &mut vis_bytes,
                                                |q| tex_quad_world_aabb(q, motion_slots),
                                            )
                                            .map(
                                                |cull| PreparedDraw::Instanced {
                                                    pso_idx: P_TEX,
                                                    cull,
                                                    frag_source: Some(source),
                                                },
                                            )
                                        } else {
                                            None
                                        }
                                    }
                                    DrawBatch::NonTex(non_tex) => {
                                        cur += 1;
                                        match non_tex {
                                            NonTexBatch::Quads { start, count } => {
                                                cull_visible_instances(
                                                    &self.plan.quads,
                                                    start,
                                                    count,
                                                    sr_f,
                                                    &mut vis_bytes,
                                                    |q| quad_world_aabb(q, motion_slots),
                                                )
                                                .map(|cull| PreparedDraw::Instanced {
                                                    pso_idx: P_QUAD,
                                                    cull,
                                                    frag_source: None,
                                                })
                                            }
                                            NonTexBatch::Chart(idx) => {
                                                let (fi, ic, bv) = self.chart_ranges[idx as usize];
                                                let vis = ic > 0
                                                    && sr_f.is_none_or(|sr| {
                                                        let ch = &packet.charts[idx as usize];
                                                        let m = motion_slots
                                                            .get(ch.motion_id as usize)
                                                            .copied()
                                                            .unwrap_or(GpuMotionSlot::IDENTITY);
                                                        m.opacity() > 0.0001
                                                            && aabb_overlaps_sr(
                                                                world_aabb_of_rect(
                                                                    self.chart_bounds[idx as usize],
                                                                    0.0,
                                                                    &m,
                                                                    ch.motion_id,
                                                                ),
                                                                sr,
                                                            )
                                                    });
                                                vis.then_some(PreparedDraw::Chart {
                                                    idx,
                                                    fi,
                                                    ic,
                                                    bv,
                                                })
                                            }
                                            NonTexBatch::ChartGlows { start, count } => {
                                                cull_visible_instances(
                                                    packet.chart_glows,
                                                    start,
                                                    count,
                                                    sr_f,
                                                    &mut vis_bytes,
                                                    |g| glow_world_aabb(g, motion_slots),
                                                )
                                                .map(|cull| PreparedDraw::Instanced {
                                                    pso_idx: P_CHART_GLOW,
                                                    cull,
                                                    frag_source: None,
                                                })
                                            }
                                            NonTexBatch::BrandLoaders { start, count } => {
                                                cull_visible_instances(
                                                    packet.brand_loaders,
                                                    start,
                                                    count,
                                                    sr_f,
                                                    &mut vis_bytes,
                                                    |loader| {
                                                        loader_world_aabb(loader, motion_slots)
                                                    },
                                                )
                                                .map(|cull| PreparedDraw::Instanced {
                                                    pso_idx: P_BRAND_LOADER,
                                                    cull,
                                                    frag_source: None,
                                                })
                                            }
                                        }
                                    }
                                };
                                if let Some(prepared_draw) = match_draw {
                                    let sparse_upload = match &prepared_draw {
                                        PreparedDraw::Instanced {
                                            cull: CulledInstances::Sparse(_),
                                            ..
                                        } => {
                                            let frame_slot = &mut self.ring.slots[slot];
                                            Some(upload_sparse_instance_bytes(
                                                &self.ctx.device,
                                                &self.tracker,
                                                frame_slot,
                                                &vis_bytes,
                                            )?)
                                        }
                                        _ => None,
                                    };
                                    ensure_dst(
                                        self,
                                        &mut active_enc,
                                        &mut layer_cleared,
                                        &mut layer_dirty,
                                        &mut cleared,
                                        target_slot,
                                    )?;
                                    let (_, enc, active_pso, active_buf3) =
                                        active_enc.as_mut().expect("active render encoder");
                                    match prepared_draw {
                                        PreparedDraw::Instanced {
                                            pso_idx,
                                            cull,
                                            frag_source,
                                        } => {
                                            if let Some(src) = frag_source {
                                                let t =
                                                    self.resolve_tex(src).expect("resolved tex");
                                                unsafe {
                                                    enc.setFragmentTexture_atIndex(Some(t), 0);
                                                }
                                            }
                                            let pso = frame_psos[pso_idx].expect("instanced pso");
                                            let (base_inst, inst_count, buf3, buf3_off) = match cull
                                            {
                                                CulledInstances::Direct(bi, ic) => {
                                                    let b = match pso_idx {
                                                        P_TEX => self
                                                            .scene_bufs
                                                            .tex_quads
                                                            .active_buffer(),
                                                        P_QUAD => {
                                                            self.scene_bufs.quads.active_buffer()
                                                        }
                                                        P_CHART_GLOW => self
                                                            .scene_bufs
                                                            .chart_glows
                                                            .active_buffer(),
                                                        _ => self
                                                            .scene_bufs
                                                            .brand_loaders
                                                            .active_buffer(),
                                                    };
                                                    (bi, ic, b, None)
                                                }
                                                CulledInstances::Sparse(ic) => {
                                                    let (sb, off) = sparse_upload
                                                        .as_ref()
                                                        .expect("sparse upload");
                                                    (0, ic, sb.as_ref(), Some(*off))
                                                }
                                            };
                                            record_instanced_quads(
                                                enc,
                                                active_pso,
                                                active_buf3,
                                                pso_idx,
                                                pso,
                                                dst_vp,
                                                base_inst,
                                                inst_count,
                                                buf3,
                                                buf3_off,
                                            );
                                        }
                                        PreparedDraw::Chart { idx, fi, ic, bv } => {
                                            let pso = frame_psos[P_CHART].expect("chart pso");
                                            let cm_buf =
                                                self.scene_bufs.chart_metas.active_buffer();
                                            let vb_buf = self.scene_bufs.chart_vb.active_buffer();
                                            let ib_buf = self.scene_bufs.chart_ib.active_buffer();
                                            let u_data = MetalUniforms {
                                                viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                                                inv_viewport: [
                                                    1.0 / dst_vp.0 as f32,
                                                    1.0 / dst_vp.1 as f32,
                                                ],
                                                base_instance: idx,
                                                extra_idx: 0,
                                                pad0: 0,
                                                pad1: 0,
                                            };
                                            let chart_switched = *active_pso != Some(P_CHART);
                                            bind_pso(enc, active_pso, P_CHART, pso);
                                            *active_buf3 = None;
                                            unsafe {
                                                enc.setVertexBytes_length_atIndex(
                                                    NonNull::from(&u_data).cast(),
                                                    size_of::<MetalUniforms>(),
                                                    0,
                                                );
                                                enc.setFragmentBytes_length_atIndex(
                                                    NonNull::from(&u_data).cast(),
                                                    size_of::<MetalUniforms>(),
                                                    0,
                                                );
                                                if chart_switched {
                                                    enc.setVertexBuffer_offset_atIndex(
                                                        Some(cm_buf),
                                                        0,
                                                        3,
                                                    );
                                                    enc.setVertexBuffer_offset_atIndex(
                                                        Some(vb_buf),
                                                        0,
                                                        4,
                                                    );
                                                }
                                                enc.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount_baseVertex_baseInstance(
                                                    MTLPrimitiveType::Triangle,
                                                    ic as usize,
                                                    MTLIndexType::UInt32,
                                                    ib_buf,
                                                    (fi as usize) * size_of::<u32>(),
                                                    1,
                                                    bv as isize,
                                                    0,
                                                );
                                            }
                                        }
                                    }
                                }
                                next = plan_batches.get(cur).copied();
                            }
                        }
                    }
                }

                while !lstack.is_empty() {
                    finish_layer(
                        self,
                        &mut active_enc,
                        &mut layer_cleared,
                        &mut layer_dirty,
                        &mut cleared,
                        &mut bd_cursor,
                        &mut lstack,
                    )?;
                }

                if !cleared && ambient_blit.is_none() {
                    ensure_root(self, &mut active_enc, &mut cleared)?;
                }
                Ok(())
            })();
            end_active(&mut active_enc);

            self.plan.batches = plan_batches;
            lstack.clear();
            self.scratch_lstack = lstack;
            layer_cleared.clear();
            self.scratch_layer_cleared = layer_cleared;
            layer_dirty.clear();
            self.scratch_layer_dirty = layer_dirty;
            layer_scissors.clear();
            self.scratch_layer_scissors = layer_scissors;
            vis_bytes.clear();
            self.scratch_vis_bytes = vis_bytes;
            encode_res?;

            let pres = &mut self.presenter;
            self.ring.end_and_submit(&cmd_buf, &mut |cb| {
                if let Some(p) = pres.as_mut() {
                    p.commit_and_present(cb);
                } else {
                    cb.commit();
                }
            })?;

            self.damage_tracker.mark_rendered(0);
            self.damage_tracker.mark_presented();
            self.fence += 1;
            let total_us = t0.elapsed().as_micros() as u64;
            let mut stats = self.plan.stats(
                self.chart_tris,
                upload_bytes,
                total_us,
                self.ctx.backend_label,
            );
            stats.draw_calls = stats.draw_calls.saturating_sub(merged_tex_draws)
                + usize::from(packet.ambient_backdrop.is_some());
            Ok(stats)
        })
    }

    pub fn backend_name(&self) -> &'static str {
        self.ctx.backend_label
    }

    pub fn completed_fence(&self) -> u64 {
        self.fence
    }

    pub fn render_frame(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(packet, atlas, false)
    }

    pub fn render_first_frame(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        let stats = self.render_impl(packet, atlas, false)?;
        if !stats.skipped && self.presenter.is_some() {
            self.ring.drain();
        }
        Ok(stats)
    }

    pub fn render_motion_only(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(packet, atlas, true)
    }

    pub fn set_frame_damage(&mut self, damage: RenderDamage) {
        self.pending_damage = damage;
    }

    pub fn set_in_modal_loop(&mut self, in_modal: bool) {
        if let Some(pres) = self.presenter.as_mut() {
            pres.set_in_modal_loop(in_modal);
        }
    }

    pub fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|p| p.will_reconfigure_on_resize(width, height))
    }

    pub fn last_gpu_time_us(&self) -> f64 {
        self.ring.last_gpu_time_us()
    }

    pub fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.presenter.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let (tex, aw, ah) = {
            let off = self
                .offscreen
                .as_ref()
                .ok_or_else(|| RenderError::Readback("missing headless offscreen target".into()))?;
            (
                Retained::clone(&off.tex.texture),
                off.active.0,
                off.active.1,
            )
        };
        self.readback_texture_region(&tex, aw, ah)
    }
}

fn record_instanced_quads(
    enc: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    active_pso: &mut Option<usize>,
    active_buf3: &mut Option<usize>,
    pso_id: usize,
    pso: &ProtocolObject<dyn MTLRenderPipelineState>,
    vp: (u32, u32),
    base_instance: u32,
    inst_count: u32,
    buf3: &ProtocolObject<dyn MTLBuffer>,
    buf3_off: Option<u64>,
) {
    let u_data = MetalUniforms {
        viewport: [vp.0 as f32, vp.1 as f32],
        inv_viewport: [1.0 / vp.0 as f32, 1.0 / vp.1 as f32],
        base_instance,
        extra_idx: 0,
        pad0: 0,
        pad1: 0,
    };
    bind_pso(enc, active_pso, pso_id, pso);
    match buf3_off {
        Some(off) => {
            *active_buf3 = None;
            unsafe {
                enc.setVertexBuffer_offset_atIndex(Some(buf3), off as usize, 3);
                enc.setFragmentBuffer_offset_atIndex(Some(buf3), off as usize, 3);
            }
        }
        None => bind_buf3(enc, active_buf3, buf3),
    }
    unsafe {
        enc.setVertexBytes_length_atIndex(
            NonNull::from(&u_data).cast(),
            size_of::<MetalUniforms>(),
            0,
        );
        enc.setFragmentBytes_length_atIndex(
            NonNull::from(&u_data).cast(),
            size_of::<MetalUniforms>(),
            0,
        );
        enc.drawPrimitives_vertexStart_vertexCount_instanceCount(
            MTLPrimitiveType::Triangle,
            0,
            6,
            inst_count as usize,
        );
    }
}

impl Drop for MetalRenderer {
    fn drop(&mut self) {
        self.ring.drain();
    }
}

fn make_offscreen(
    device: &ProtocolObject<dyn MTLDevice>,
    tracker: &Arc<GpuMemoryTracker>,
    cap_w: u32,
    cap_h: u32,
    active_w: u32,
    active_h: u32,
) -> Result<OffscreenTarget, RenderError> {
    let (cw, ch) = (
        cap_w.clamp(1, MAX_SURFACE_DIM),
        cap_h.clamp(1, MAX_SURFACE_DIM),
    );
    let tex = create_private_texture2d(
        device,
        tracker,
        cw,
        ch,
        MTLPixelFormat::BGRA8Unorm_sRGB,
        MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
    )?;
    Ok(OffscreenTarget {
        tex,
        cap: (cw, ch),
        active: (active_w.clamp(1, cw), active_h.clamp(1, ch)),
    })
}
