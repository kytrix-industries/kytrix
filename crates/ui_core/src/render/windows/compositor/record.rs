use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::RECT,
    Graphics::{
        Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP},
        Direct3D12::*,
    },
};

use super::{
    FrameRecorder, GpuRenderer, RecordedFrame,
    plan::{
        self, BufferSyncs, CopyExtent, FrameDraw, TargetState, clamp_damage, copy_to_back,
        transition,
    },
    timings::elapsed_ns,
};
use crate::{
    error::EngineError,
    math::{DevicePoint, DeviceRect, dp},
    paint::{
        atlas::AtlasKind,
        geometry::GeometryPipeline,
        instance::{
            CLIP_SINGLE_ITEM_DEPTH, FrameOp, GLYPH_RUN_BYTES, GRADIENT_NONE, GeometryDrawGpu,
            GpuPrimitive, KIND_QUAD, KIND_SHADOW, scroll_offset,
        },
    },
    render::{
        RenderStats,
        chain::Palettes,
        compositor::{DamageRects, FramePlan, MAX_DRAW_PASSES, Plan},
        frame::{FramePayload, FrameSlot},
        layer::LayerOp,
        retire::GpuResourceHandle,
        stats::InstanceUpload,
        timer::{FrameTimings, GpuTimerSample, Section},
        uniform::{ROOT_UNIFORM_DWORDS, RootUniform},
        windows::{
            device::{AtlasRebuildOutcome, SharedGpu},
            diagnostics,
            hresult::PresentOutcome,
            layer::{LayerPlan, LayerTargetKey, LayerTargets, layer_slot},
            pipeline::{GeometryRegistry, LAYER_UNIFORM_DWORDS, Pipeline, SrvHeap},
            swapchain::Swapchain,
        },
    },
    window::FrameIndex,
};

const ATLAS_REBUILD_DEFER_RETRY: Duration = Duration::from_millis(1);

const ATLAS_REBUILD_DEFER_LIMIT: Duration = Duration::from_secs(1);

pub(super) fn prime_detached(
    renderer: &mut GpuRenderer,
    swapchain: &mut Swapchain,
) -> Result<(), EngineError> {
    let slot = renderer.stream.acquire_slot();
    if !renderer
        .stream
        .wait_slot_fence(slot.wait_value)
        .map_err(|error| renderer.classify(error))?
        .is_signaled()
    {
        return Err(EngineError::AppInit {
            detail: smol_str::SmolStr::new_static(
                "prime requires an idle frame slot (device healthy but GPU did not respond)",
            ),
        });
    }
    renderer
        .stream
        .reset_slot(slot)
        .map_err(|error| renderer.classify(error))?;
    let payload = FramePayload::empty();
    let mut frame = FramePlan::new(Plan::Full, true);
    let mut timings = FrameTimings::new();
    let mut target = TargetState::Fresh;
    let mut syncs = BufferSyncs::new();
    let mut buckets = OpBuckets::new();
    let shared = Arc::clone(&renderer.shared);
    let atlas = shared.atlas();
    let recorded = {
        let mut recorder = FrameRecorder {
            shared: &shared,
            stream: &mut renderer.stream,
            pipeline: shared.pipeline(),
            descriptors: &renderer.descriptors,
            atlas: &atlas,
            atlas_uploads: &mut renderer.atlas_uploads,
            persist: &renderer.persist,
            upload: &mut renderer.upload,
            geometry_upload: &mut renderer.geometry_upload,
            mirror: &mut renderer.mirror,
            geometry: &mut renderer.geometry,
            layer_targets: &mut renderer.layer_targets,
            timer: None,
            swapchain: Some(swapchain),
            clear_color: renderer.clear_color,
            content: swapchain.buffer(),
            scale: renderer.scale,
            target: &mut target,
            syncs: &mut syncs,
            buckets: &mut buckets,
            palette: &mut renderer.palette,
            layer_ops: &mut renderer.layer_ops,
            prime: true,
        };
        recorder.record(slot, &payload, &mut frame, &mut timings, Instant::now())?
    };
    renderer
        .stream
        .submit(slot)
        .map_err(|error| renderer.classify(error))?;
    match swapchain.present1(recorded.present.as_ref(), 0) {
        PresentOutcome::Presented | PresentOutcome::Clipped | PresentOutcome::Occluded => {}
        other => {
            return Err(EngineError::Swapchain {
                detail: smol_str::format_smolstr!("prime Present1: {other:?}"),
            });
        }
    }
    if !renderer
        .stream
        .wait_slot_fence(slot.signal_value)
        .map_err(|error| renderer.classify(error))?
        .is_signaled()
    {
        return Err(EngineError::Swapchain {
            detail: smol_str::SmolStr::new_static(
                "prime Present1 did not complete (device healthy but GPU did not respond)",
            ),
        });
    }
    Ok(())
}
pub(super) fn submit_recorded(
    renderer: &mut GpuRenderer,
    slot: FrameSlot,
    index: FrameIndex,
    payload: &FramePayload,
    frame: &mut FramePlan,
    timings: &mut FrameTimings,
) -> Result<(RecordedFrame, FrameSlot), EngineError> {
    if let Some(error) = renderer.shared.lost_error() {
        return Err(error);
    }
    timings.reset(index);
    debug_assert_eq!(
        timings.frame(),
        index,
        "timings must be reset for this frame"
    );
    let frame_started = Instant::now();
    let shared = Arc::clone(&renderer.shared);
    let mut defer_deadline: Option<Instant> = None;
    loop {
        if let Some(error) = shared.lost_error() {
            return Err(error);
        }
        let rebuild = {
            let atlas = shared.atlas();
            renderer.atlas_uploads.reconcile_pages([
                atlas.spec(AtlasKind::Glyph),
                atlas.spec(AtlasKind::Image),
                atlas.spec(AtlasKind::ColorGlyph),
            ])?
        };
        if !rebuild.is_empty() {
            let mut atlas = shared.atlas_write();
            match shared
                .rebuild_atlas_pages_locked(&mut atlas, &rebuild)
                .map_err(|error| renderer.classify(error))?
            {
                AtlasRebuildOutcome::Applied => {}
                AtlasRebuildOutcome::Deferred => {
                    drop(atlas);
                    let deadline = *defer_deadline
                        .get_or_insert_with(|| Instant::now() + ATLAS_REBUILD_DEFER_LIMIT);
                    if Instant::now() >= deadline {
                        return Err(EngineError::Swapchain {
                            detail: smol_str::SmolStr::new_static(
                                "atlas page rebuild kept waiting for a free descriptor generation",
                            ),
                        });
                    }
                    std::thread::sleep(ATLAS_REBUILD_DEFER_RETRY);
                    continue;
                }
            }
            return record_and_submit(
                renderer,
                &shared,
                &atlas,
                slot,
                payload,
                frame,
                timings,
                frame_started,
            );
        }
        let atlas = shared.atlas();
        return record_and_submit(
            renderer,
            &shared,
            &atlas,
            slot,
            payload,
            frame,
            timings,
            frame_started,
        );
    }
}

fn record_and_submit(
    renderer: &mut GpuRenderer,
    shared: &Arc<SharedGpu>,
    atlas: &crate::render::windows::atlas::SharedAtlas,
    slot: FrameSlot,
    payload: &FramePayload,
    frame: &mut FramePlan,
    timings: &mut FrameTimings,
    frame_started: Instant,
) -> Result<(RecordedFrame, FrameSlot), EngineError> {
    let shared_gpu = shared.as_ref();
    let mut staging_retired: Vec<GpuResourceHandle> = Vec::new();
    renderer
        .atlas_uploads
        .sync_staging(shared_gpu, atlas, &mut staging_retired)
        .map_err(|error| renderer.classify(error))?;

    renderer
        .stream
        .reset_slot(slot)
        .map_err(|error| renderer.classify(error))?;

    let recorded = {
        let swapchain = renderer.swapchain.as_ref();
        let mut recorder = FrameRecorder {
            shared: shared_gpu,
            stream: &mut renderer.stream,
            pipeline: shared_gpu.pipeline(),
            descriptors: &renderer.descriptors,
            atlas,
            atlas_uploads: &mut renderer.atlas_uploads,
            persist: &renderer.persist,
            upload: &mut renderer.upload,
            geometry_upload: &mut renderer.geometry_upload,
            mirror: &mut renderer.mirror,
            geometry: &mut renderer.geometry,
            layer_targets: &mut renderer.layer_targets,
            timer: renderer.timer.as_ref(),
            swapchain,
            clear_color: renderer.clear_color,
            content: renderer.surface,
            scale: renderer.scale,
            target: &mut renderer.target,
            syncs: &mut renderer.buffer_syncs,
            buckets: &mut renderer.op_buckets,
            palette: &mut renderer.palette,
            layer_ops: &mut renderer.layer_ops,
            prime: false,
        };
        recorder.record(slot, payload, frame, timings, frame_started)
    }
    .map_err(|error| renderer.classify(error))?;

    renderer
        .stream
        .submit(slot)
        .map_err(|error| renderer.classify(error))?;
    renderer.last_sequence = slot.signal_value;
    for handle in staging_retired {
        renderer.stream.retire(slot.signal_value, handle);
    }
    Ok((recorded, slot))
}

pub(super) fn record(
    recorder: &mut FrameRecorder<'_>,
    slot: FrameSlot,
    payload: &FramePayload,
    frame: &mut FramePlan,
    timings: &mut FrameTimings,
    frame_started: Instant,
) -> Result<RecordedFrame, EngineError> {
    let upload = if recorder.prime {
        InstanceUpload::default()
    } else {
        let written = recorder.upload.write(
            recorder.mirror,
            recorder.shared,
            recorder.stream,
            slot.signal_value,
            slot.index,
            payload,
        )?;
        recorder.shared.srv_heap().write_slot(
            recorder.shared.raw(),
            recorder.descriptors.base(),
            slot.index,
            recorder.upload.slot(slot.index).instances(),
            written.instances,
            recorder.upload.slot(slot.index).clips(),
            written.clips,
            recorder.upload.slot(slot.index).runs(),
            written.runs,
            recorder.upload.slot(slot.index).quads(),
            written.quads,
        );
        written
    };
    let srv_heap = recorder.shared.srv_heap();
    if let Some(palette) = payload.palette() {
        *recorder.palette = Some(Arc::clone(palette));
    }
    if let Some(layers) = payload.layers() {
        *recorder.layer_ops = if layers.is_empty() {
            None
        } else {
            Some(Arc::clone(layers))
        };
    }
    let palette = recorder.palette.as_deref();
    let layers: &[LayerOp] = recorder.layer_ops.as_deref().unwrap_or(&[]);

    timings.push(GpuTimerSample {
        section: Section::Upload,
        cpu_ns: elapsed_ns(frame_started),
        gpu_ns: 0,
    });

    let root = root_uniform(
        recorder.content.0 as f32,
        recorder.content.1 as f32,
        recorder.scale,
    );
    let content = recorder.content;
    debug_assert!(
        recorder.swapchain.is_none() || frame.is_fresh() == recorder.target.is_fresh(),
        "FramePlan::fresh must be derived from TargetState (R08-11)"
    );
    let damage = clamp_damage(frame.present_dirty().as_ref(), content);
    let mut draw = if plan::requires_full_draw(*frame, damage.as_ref()) {
        plan::frame_draw(*recorder.target, Plan::Full, recorder.swapchain.is_some())
    } else {
        plan::frame_draw(*recorder.target, frame.plan(), recorder.swapchain.is_some())
    };
    let completed = recorder.stream.completed_value();
    let signal = slot.signal_value;
    let layer_plan = palette.and_then(|palette| {
        LayerPlan::new(
            layers,
            palette,
            payload.ops(),
            payload.scroll(),
            recorder.scale,
        )
    });
    let mut layer_pass = match &layer_plan {
        Some(plan) => recorder
            .layer_targets
            .sync(recorder.shared, completed, signal, plan),
        None => {
            recorder.layer_targets.release_all(signal);
            false
        }
    };
    if layer_pass
        && matches!(draw, FrameDraw::Incremental)
        && layer_plan
            .as_ref()
            .is_some_and(|plan| plan.needs_full_damage(recorder.layer_targets))
    {
        draw = plan::frame_draw(*recorder.target, Plan::Full, recorder.swapchain.is_some());
    }
    let scissor_whole = RECT {
        left: 0,
        top: 0,
        right: content.0 as i32,
        bottom: content.1 as i32,
    };
    let mut draw_calls = 0u32;
    let mut layer_content_draws = 0u32;
    let atlas_retired: Vec<GpuResourceHandle>;
    let mut geometry_retired: Vec<GpuResourceHandle> = Vec::new();
    if !recorder.prime {
        recorder.geometry.begin_frame();
    }
    let mut geometry_uploaded_bytes = 0usize;
    let instance_bytes: &[u8] = if recorder.prime {
        &[]
    } else {
        recorder.mirror.instances().bytes()
    };
    let run_bytes: &[u8] = if recorder.prime {
        &[]
    } else {
        recorder.mirror.runs().bytes()
    };
    let mut fast_path_draws = FastPathDraws::default();
    #[cfg(feature = "perf-probe")]
    let clip_stats = clip_frame_stats(payload, instance_bytes);
    let present;
    {
        let list = recorder.stream.list(slot);
        if let Some(timer) = recorder.timer {
            timer.begin(list, slot.index);
        }
        atlas_retired = if recorder.prime {
            Vec::new()
        } else {
            recorder.atlas_uploads.record_uploads(
                recorder.shared,
                recorder.atlas,
                list,
                slot.index,
            )?
        };
        if !recorder.prime {
            geometry_uploaded_bytes = recorder.geometry.prepare(
                recorder.shared,
                list,
                recorder.geometry_upload,
                payload.geometry(),
                slot.index,
                &mut geometry_retired,
            )?;
        }
        if let (true, Some(plan)) = (layer_pass, layer_plan.as_ref()) {
            match draw_layer_contents(
                LayerContentPass {
                    list,
                    pipeline: recorder.pipeline,
                    srv_heap,
                    descriptors: recorder.descriptors.base(),
                    atlas_generation: recorder.shared.atlas_generation(),
                    shared: recorder.shared,
                    layer_targets: recorder.layer_targets,
                    geometry: recorder.geometry,
                    palette,
                    scale: recorder.scale,
                    slot: slot.index,
                    solid_bytes: instance_bytes,
                    run_bytes,
                    fast_path_draws: &mut fast_path_draws,
                },
                payload,
                layers,
                plan,
            ) {
                Some(draws) => layer_content_draws = draws,
                None => {
                    layer_pass = false;
                    recorder.layer_targets.release_all(signal);
                }
            }
        }
        match draw {
            FrameDraw::Direct => {
                let swapchain = recorder.swapchain.ok_or_else(|| EngineError::Swapchain {
                    detail: smol_str::SmolStr::new_static(
                        "direct draw requires a composition swapchain",
                    ),
                })?;
                let (buffer_index, back) = swapchain.back_buffer()?;
                transition(
                    list,
                    &back,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
                let rtv = swapchain.rtv(buffer_index);
                unsafe { list.ClearRenderTargetView(rtv, &recorder.clear_color, None) };
                bind_frame(
                    list,
                    recorder.pipeline,
                    srv_heap,
                    recorder.descriptors.base(),
                    recorder.shared.atlas_generation(),
                    rtv,
                    slot.index,
                    root,
                    content,
                );
                unsafe { list.RSSetScissorRects(&[scissor_whole]) };
                draw_calls = draw_scene_pass(
                    list,
                    recorder.pipeline,
                    recorder.layer_targets,
                    recorder.shared,
                    layers,
                    layer_plan.as_ref(),
                    layer_pass,
                    scissor_whole,
                    None,
                    recorder.geometry,
                    payload,
                    root,
                    palette,
                    recorder.scale,
                    instance_bytes,
                    run_bytes,
                    &mut fast_path_draws,
                )?;
                transition(
                    list,
                    &back,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                );
                recorder.target.on_direct_draw();
                recorder.syncs.invalidate();
                present = None;
            }
            FrameDraw::Full => {
                let content_rect = [RECT {
                    left: 0,
                    top: 0,
                    right: content.0 as i32,
                    bottom: content.1 as i32,
                }];
                unsafe {
                    list.ClearRenderTargetView(
                        recorder.persist.rtv,
                        &recorder.clear_color,
                        Some(&content_rect),
                    )
                };
                bind_frame(
                    list,
                    recorder.pipeline,
                    srv_heap,
                    recorder.descriptors.base(),
                    recorder.shared.atlas_generation(),
                    recorder.persist.rtv,
                    slot.index,
                    root,
                    content,
                );
                unsafe { list.RSSetScissorRects(&[scissor_whole]) };
                draw_calls = draw_scene_pass(
                    list,
                    recorder.pipeline,
                    recorder.layer_targets,
                    recorder.shared,
                    layers,
                    layer_plan.as_ref(),
                    layer_pass,
                    scissor_whole,
                    None,
                    recorder.geometry,
                    payload,
                    root,
                    palette,
                    recorder.scale,
                    instance_bytes,
                    run_bytes,
                    &mut fast_path_draws,
                )?;
                if let Some(swapchain) = recorder.swapchain {
                    let (buffer_index, back) = swapchain.back_buffer()?;
                    copy_to_back(list, recorder.persist, &back, CopyExtent::Full)?;
                    let _ = recorder.syncs.take_copy(buffer_index, None, content);
                    recorder.syncs.record_missed_others(buffer_index, None);
                } else {
                    recorder.syncs.invalidate();
                }
                recorder.target.on_full_persist_draw();
                present = None;
            }
            FrameDraw::Incremental => {
                let Some(damage) = damage else {
                    debug_assert!(false, "incremental frame requires a clamped damage set");
                    return Err(EngineError::AppInit {
                        detail: smol_str::SmolStr::new_static(
                            "incremental frame without a clamped damage set",
                        ),
                    });
                };
                bind_frame(
                    list,
                    recorder.pipeline,
                    srv_heap,
                    recorder.descriptors.base(),
                    recorder.shared.atlas_generation(),
                    recorder.persist.rtv,
                    slot.index,
                    root,
                    content,
                );
                recorder
                    .buckets
                    .build(payload.ops(), &damage, payload.scroll());
                for rect in damage.as_slice() {
                    let scissor = RECT {
                        left: rect.x0.value(),
                        top: rect.y0.value(),
                        right: rect.x1.value(),
                        bottom: rect.y1.value(),
                    };
                    unsafe { list.RSSetScissorRects(&[scissor]) };
                    draw_calls = draw_calls.saturating_add(draw_scene_pass(
                        list,
                        recorder.pipeline,
                        recorder.layer_targets,
                        recorder.shared,
                        layers,
                        layer_plan.as_ref(),
                        layer_pass,
                        scissor,
                        Some(&*recorder.buckets),
                        recorder.geometry,
                        payload,
                        root,
                        palette,
                        recorder.scale,
                        instance_bytes,
                        run_bytes,
                        &mut fast_path_draws,
                    )?);
                }
                diagnostics::op_visits(recorder.buckets.visits, recorder.buckets.budget);
                if let Some(swapchain) = recorder.swapchain {
                    let (buffer_index, back) = swapchain.back_buffer()?;
                    let extent = recorder
                        .syncs
                        .take_copy(buffer_index, Some(&damage), content);
                    copy_to_back(list, recorder.persist, &back, extent)?;
                    recorder
                        .syncs
                        .record_missed_others(buffer_index, Some(&damage));
                }
                present = Some(damage);
            }
        }
        if let Some(timer) = recorder.timer {
            timer.end(list, slot.index);
        }
    }
    draw_calls = draw_calls.saturating_add(layer_content_draws);
    for handle in recorder.layer_targets.take_retired() {
        recorder.stream.retire(slot.signal_value, handle);
    }
    if !recorder.prime {
        recorder.geometry.retain_recent(&mut geometry_retired);
        for handle in atlas_retired {
            recorder.stream.retire(slot.signal_value, handle);
        }
        for handle in geometry_retired {
            recorder.stream.retire(slot.signal_value, handle);
        }
    }

    #[cfg(not(feature = "perf-probe"))]
    let _ = upload;

    let stats = RenderStats {
        draw_calls,
        instances: payload.drawn_instances() + payload.drawn_runs(),
        glyph_runs: payload.drawn_runs(),
        glyph_quads: payload.drawn_quads(),
        solid_draws: fast_path_draws.solid,
        rounded_draws: fast_path_draws.rounded,
        shadow_draws: fast_path_draws.shadow,
        clip_interp_draws: fast_path_draws.clip_interp,
        text_run_draws: fast_path_draws.text_run,
        #[cfg(feature = "perf-probe")]
        clip_draws: clip_stats.0,
        #[cfg(feature = "perf-probe")]
        clip_baked_draws: clip_stats.1,
        #[cfg(feature = "perf-probe")]
        clipped_px: clip_stats.2,
        #[cfg(feature = "perf-probe")]
        approximate_clips: clip_stats.3,
        #[cfg(feature = "perf-probe")]
        instance_bytes_uploaded: upload.instance_bytes,
        #[cfg(feature = "perf-probe")]
        glyph_run_bytes_uploaded: upload.glyph_run_bytes,
        #[cfg(feature = "perf-probe")]
        glyph_quad_bytes_uploaded: upload.glyph_quad_bytes,
        geometry_uploaded_bytes,
        #[cfg(feature = "perf-probe")]
        clip_ops: upload.clips,
        #[cfg(feature = "perf-probe")]
        frame: None,
    };
    debug_assert!(
        stats.solid_draws <= stats.draw_calls,
        "solid 快路径的 draw 数不得超过总 draw 数"
    );
    debug_assert!(
        stats.rounded_draws <= stats.draw_calls && stats.shadow_draws <= stats.draw_calls,
        "rounded/shadow 快路径的 draw 数不得超过总 draw 数"
    );
    debug_assert!(
        stats.clip_interp_draws <= stats.draw_calls,
        "clip 插值器快路径的 draw 数不得超过总 draw 数"
    );
    debug_assert!(
        stats.text_run_draws <= stats.glyph_runs && stats.text_run_draws <= stats.draw_calls,
        "text run 插值器快路径的 draw 数不得超过字形 run 数与总 draw 数"
    );
    Ok(RecordedFrame { stats, present })
}

pub(super) fn bind_frame(
    list: &ID3D12GraphicsCommandList,
    pipeline: &Pipeline,
    srv_heap: &SrvHeap,
    descriptor_base: u32,
    atlas_generation: u8,
    rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    slot: usize,
    root: RootUniform,
    content: (u32, u32),
) {
    unsafe {
        list.SetDescriptorHeaps(&[Some(srv_heap.heap().clone())]);
        list.SetGraphicsRootSignature(pipeline.root_signature());
        list.SetPipelineState(pipeline.quad());
        list.SetGraphicsRoot32BitConstants(
            0,
            ROOT_UNIFORM_DWORDS as u32,
            root.words().as_ptr().cast(),
            0,
        );
        list.SetGraphicsRootDescriptorTable(1, srv_heap.slot_table(descriptor_base, slot));
        list.SetGraphicsRootDescriptorTable(2, srv_heap.atlas_table(atlas_generation));
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: content.0 as f32,
            Height: content.1 as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PsoTag {
    Quad,
    QuadSolid,
    QuadRounded,
    QuadShadow,
    QuadClip,
    QuadClipInterp,
    QuadRun,
    QuadRunInterp,
    Geometry(GeometryPipeline),
}

fn clip_single_item() -> bool {
    #[cfg(feature = "perf-probe")]
    {
        crate::perf::gate::clip_single_item()
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        true
    }
}

fn solid_fast_path() -> bool {
    #[cfg(feature = "perf-probe")]
    {
        crate::perf::gate::solid_fast_path()
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        true
    }
}

fn rounded_fast_path() -> bool {
    #[cfg(feature = "perf-probe")]
    {
        crate::perf::gate::rounded_fast_path()
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        true
    }
}

fn shadow_fast_path() -> bool {
    #[cfg(feature = "perf-probe")]
    {
        crate::perf::gate::shadow_fast_path()
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        true
    }
}

fn clip_interp_fast_path() -> bool {
    #[cfg(feature = "perf-probe")]
    {
        crate::perf::gate::clip_interp_fast_path()
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        true
    }
}

fn text_run_interp_fast_path() -> bool {
    #[cfg(feature = "perf-probe")]
    {
        crate::perf::gate::text_run_interp()
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        true
    }
}

fn run_is_interp(bytes: &[u8], run: u32) -> Option<bool> {
    let stride = GLYPH_RUN_BYTES;
    let begin = (run as usize).checked_mul(stride)?;
    let meta = bytes.get(begin..begin.checked_add(stride)?)?.get(32..40)?;
    let head = u32::from_ne_bytes(meta[0..4].try_into().ok()?);
    let clip_index = head & 0xFFFF;
    let clip_depth = (head >> 16) & 0xFF;
    Some(clip_index == 0 || clip_depth <= CLIP_SINGLE_ITEM_DEPTH)
}

fn instance_is_solid(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_QUAD
        && primitive.params1[0] == 0.0
        && primitive.params0[0] <= 0.0
        && primitive.params0[2] == GRADIENT_NONE
        && primitive.corner_radius == [0.0; 4]
}

fn instance_is_rounded(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_QUAD
        && primitive.params1[0] == 0.0
        && primitive.params0[2] == GRADIENT_NONE
}

fn instance_is_shadow(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_SHADOW && primitive.params1[0] == 0.0
}

fn instance_is_clip_interp(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_QUAD
        && primitive.params1[0] != 0.0
        && primitive.params1[3] <= CLIP_SINGLE_ITEM_DEPTH as f32
        && primitive.params0[2] == GRADIENT_NONE
}

#[derive(Clone, Copy, Debug, Default)]
struct BatchDrawFlags {
    solid: bool,
    rounded: bool,
    shadow: bool,
    single_clip: bool,
    clip_interp: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FastPathDraws {
    pub solid: u32,
    pub rounded: u32,
    pub shadow: u32,
    pub clip_interp: u32,
    pub text_run: u32,
}

fn batch_draw_flags(bytes: &[u8], start: u32, len: u32) -> Option<BatchDrawFlags> {
    let mut flags = BatchDrawFlags {
        solid: true,
        rounded: true,
        shadow: true,
        single_clip: true,
        clip_interp: true,
    };
    for primitive in batch_entries(bytes, start, len)? {
        flags.solid &= instance_is_solid(&primitive);
        flags.rounded &= instance_is_rounded(&primitive);
        flags.shadow &= instance_is_shadow(&primitive);
        flags.single_clip &= primitive.params1[3] <= CLIP_SINGLE_ITEM_DEPTH as f32;
        flags.clip_interp &= instance_is_clip_interp(&primitive);
    }
    Some(flags)
}

fn batch_entries(
    bytes: &[u8],
    start: u32,
    len: u32,
) -> Option<impl Iterator<Item = GpuPrimitive> + '_> {
    if len == 0 {
        return None;
    }
    let stride = core::mem::size_of::<GpuPrimitive>();
    let begin = (start as usize).checked_mul(stride)?;
    let span = (len as usize).checked_mul(stride)?;
    let end = begin.checked_add(span)?;
    Some(
        bytes
            .get(begin..end)?
            .chunks_exact(stride)
            .map(bytemuck::pod_read_unaligned::<GpuPrimitive>),
    )
}

#[cfg(feature = "perf-probe")]
fn clip_frame_stats(payload: &FramePayload, bytes: &[u8]) -> (u32, u32, u64, u32) {
    let clips = payload.clips();
    let mut clip_draws = 0u32;
    let mut clip_baked_draws = 0u32;
    let mut clipped_px = 0u64;
    let mut approximate_heads: Vec<u32> = Vec::new();
    for op in payload.ops() {
        let FrameOp::Instances { start, len, .. } = *op else {
            continue;
        };
        let Some(entries) = batch_entries(bytes, start, len) else {
            continue;
        };
        let mut clipped = false;
        let mut baked = false;
        for primitive in entries {
            clipped |= primitive.params1[0] != 0.0;
            baked |= primitive.params1[3] > CLIP_SINGLE_ITEM_DEPTH as f32;
            let head = primitive.params1[0] as u32;
            if head != 0
                && clips.get(head as usize).is_some_and(|entry| {
                    entry.meta[2] & crate::paint::instance::CLIP_FLAG_ROUNDED_APPROXIMATE != 0
                })
            {
                approximate_heads.push(head);
            }
        }
        if !clipped {
            continue;
        }
        let bounds = scrolled_bounds(*op, payload.scroll());
        let area = u64::from(bounds.width().value().max(0) as u32)
            .saturating_mul(u64::from(bounds.height().value().max(0) as u32));
        clipped_px = clipped_px.saturating_add(area);
        if baked {
            clip_baked_draws = clip_baked_draws.saturating_add(1);
        } else {
            clip_draws = clip_draws.saturating_add(1);
        }
    }
    approximate_heads.sort_unstable();
    approximate_heads.dedup();
    (
        clip_draws,
        clip_baked_draws,
        clipped_px,
        approximate_heads.len() as u32,
    )
}

#[derive(Default)]
pub(super) struct OpBuckets {
    buckets: Vec<(DeviceRect, Vec<u32>)>,
    visits: u32,
    budget: u32,
}

impl OpBuckets {
    pub(super) fn new() -> Self {
        Self {
            buckets: Vec::with_capacity(MAX_DRAW_PASSES),
            visits: 0,
            budget: 0,
        }
    }

    fn build(&mut self, ops: &[FrameOp], damage: &DamageRects, scroll: &[[f32; 2]]) {
        let rects = damage.as_slice();
        self.buckets.truncate(rects.len());
        self.buckets
            .resize_with(rects.len(), || (DeviceRect::default(), Vec::new()));
        self.visits = 0;
        for (slot, rect) in self.buckets.iter_mut().zip(rects) {
            slot.0 = *rect;
            slot.1.clear();
            for (index, op) in ops.iter().enumerate() {
                if scrolled_bounds(*op, scroll).overlaps_inclusive(*rect) {
                    slot.1.push(index as u32);
                }
            }
            self.visits = self.visits.saturating_add(slot.1.len() as u32);
        }
        self.budget = (ops.len().saturating_mul(rects.len())) as u32;
    }

    fn hits(&self, scissor: RECT) -> Option<&[u32]> {
        self.buckets
            .iter()
            .find(|(bounds, _)| {
                bounds.x0 == scissor.left
                    && bounds.y0 == scissor.top
                    && bounds.x1 == scissor.right
                    && bounds.y1 == scissor.bottom
            })
            .map(|(_, bucket)| bucket.as_slice())
    }
}

fn scrolled_bounds(op: FrameOp, scroll: &[[f32; 2]]) -> DeviceRect {
    let offset = scroll_offset(scroll, op);
    op.bounds().translate(DevicePoint::new(
        dp(offset[0].round() as i32),
        dp(offset[1].round() as i32),
    ))
}

pub(super) fn draw_ops(
    list: &ID3D12GraphicsCommandList,
    pipeline: &Pipeline,
    ops: &[FrameOp],
    buckets: Option<&OpBuckets>,
    geometry: &mut GeometryRegistry,
    payload: &FramePayload,
    root: RootUniform,
    scissor: RECT,
    palette: Option<&crate::render::chain::Palettes>,
    view: DrawView,
    solid_bytes: &[u8],
    run_bytes: &[u8],
    fast_path_draws: &mut FastPathDraws,
) -> Result<(u32, u32), EngineError> {
    let mut draw_calls = 0u32;
    let mut visited = 0u32;
    let solid_enabled = solid_fast_path();
    let mut last_pipeline: Option<PsoTag> = None;
    let mut last_topology: Option<i32> = None;
    let hits = buckets.and_then(|buckets| buckets.hits(scissor));
    let count = hits.map_or(ops.len(), <[u32]>::len);
    let shift = view.shift();
    let device_scissor = [
        scissor.left - shift[0],
        scissor.top - shift[1],
        scissor.right - shift[0],
        scissor.bottom - shift[1],
    ];
    let scissor_bounds = DeviceRect::new(
        dp(device_scissor[0]),
        dp(device_scissor[1]),
        dp(device_scissor[2]),
        dp(device_scissor[3]),
    );
    for position in 0..count {
        let index = match hits {
            Some(hits) => hits[position],
            None => position as u32,
        };
        let Some(op) = ops.get(index as usize) else {
            continue;
        };
        if (index as usize) < view.start || (index as usize) >= view.end {
            continue;
        }
        let layer_of_op = palette.map_or(0, |palette| palette.layer_of(op.effect()));
        match view.scope {
            DrawScope::All => {}
            DrawScope::Unlayered => {
                if layer_of_op != 0 {
                    continue;
                }
            }
            DrawScope::Layer(index) => {
                if layer_of_op != index {
                    continue;
                }
            }
        }
        if !scrolled_bounds(*op, payload.scroll()).overlaps_inclusive(scissor_bounds) {
            continue;
        }
        visited = visited.saturating_add(1);
        let alpha = match view.scope {
            DrawScope::Layer(_) => {
                palette.map_or(1.0, |palette| palette.content_alpha(op.effect()))
            }
            DrawScope::All | DrawScope::Unlayered => {
                palette.map_or(1.0, |palette| palette.alpha(op.effect()))
            }
        };
        match *op {
            FrameOp::Instances {
                start, len, scroll, ..
            } => {
                if len == 0 {
                    continue;
                }
                let base_scroll = payload
                    .scroll()
                    .get(scroll as usize)
                    .copied()
                    .unwrap_or([0.0, 0.0]);
                let scroll_offset = [
                    base_scroll[0] + view.offset[0],
                    base_scroll[1] + view.offset[1],
                ];
                let uniform = root
                    .with_instance_base(start)
                    .with_scroll(scroll_offset)
                    .with_alpha(alpha);
                let narrowed = crate::paint::instance::scrolled_scissor(
                    payload.scroll_clip(),
                    scroll,
                    device_scissor,
                )
                .map(|rect| {
                    [
                        rect[0] + shift[0],
                        rect[1] + shift[1],
                        rect[2] + shift[0],
                        rect[3] + shift[1],
                    ]
                });
                if let Some(rect) = narrowed {
                    if rect[0] >= rect[2] || rect[1] >= rect[3] {
                        continue;
                    }
                    let narrow = RECT {
                        left: rect[0],
                        top: rect[1],
                        right: rect[2],
                        bottom: rect[3],
                    };
                    unsafe { list.RSSetScissorRects(&[narrow]) };
                }
                let flags = batch_draw_flags(solid_bytes, start, len);
                let solid = solid_enabled && flags.is_some_and(|flags| flags.solid);
                let rounded =
                    !solid && rounded_fast_path() && flags.is_some_and(|flags| flags.rounded);
                let shadow = !solid
                    && !rounded
                    && shadow_fast_path()
                    && flags.is_some_and(|flags| flags.shadow);
                let clip_interp = !solid
                    && !rounded
                    && !shadow
                    && clip_interp_fast_path()
                    && flags.is_some_and(|flags| flags.clip_interp);
                let single = !solid
                    && !rounded
                    && !shadow
                    && !clip_interp
                    && clip_single_item()
                    && flags.is_some_and(|flags| flags.single_clip);
                let tag = if solid {
                    PsoTag::QuadSolid
                } else if rounded {
                    PsoTag::QuadRounded
                } else if shadow {
                    PsoTag::QuadShadow
                } else if clip_interp {
                    PsoTag::QuadClipInterp
                } else if single {
                    PsoTag::QuadClip
                } else {
                    PsoTag::Quad
                };
                unsafe {
                    if last_pipeline != Some(tag) {
                        match tag {
                            PsoTag::QuadSolid => list.SetPipelineState(pipeline.quad_solid()),
                            PsoTag::QuadRounded => list.SetPipelineState(pipeline.quad_rounded()),
                            PsoTag::QuadShadow => list.SetPipelineState(pipeline.quad_shadow()),
                            PsoTag::QuadClipInterp => {
                                list.SetPipelineState(pipeline.quad_clip_interp())
                            }
                            PsoTag::QuadClip => list.SetPipelineState(pipeline.quad_clip()),
                            _ => list.SetPipelineState(pipeline.quad()),
                        }
                        last_pipeline = Some(tag);
                    }
                    list.SetGraphicsRoot32BitConstants(
                        0,
                        ROOT_UNIFORM_DWORDS as u32,
                        uniform.words().as_ptr().cast(),
                        0,
                    );
                    if last_topology != Some(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP.0) {
                        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                        last_topology = Some(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP.0);
                    }
                }
                unsafe { list.DrawInstanced(4, len, 0, 0) };
                if narrowed.is_some() {
                    unsafe { list.RSSetScissorRects(&[scissor]) };
                }
                if solid {
                    fast_path_draws.solid = fast_path_draws.solid.saturating_add(1);
                } else if rounded {
                    fast_path_draws.rounded = fast_path_draws.rounded.saturating_add(1);
                } else if shadow {
                    fast_path_draws.shadow = fast_path_draws.shadow.saturating_add(1);
                } else if clip_interp {
                    fast_path_draws.clip_interp = fast_path_draws.clip_interp.saturating_add(1);
                }
                draw_calls = draw_calls.saturating_add(1);
            }
            FrameOp::GlyphRun {
                run,
                quad_base,
                quads,
                scroll,
                ..
            } => {
                if quads == 0 {
                    continue;
                }
                let base_scroll = payload
                    .scroll()
                    .get(scroll as usize)
                    .copied()
                    .unwrap_or([0.0, 0.0]);
                let scroll_offset = [
                    base_scroll[0] + view.offset[0],
                    base_scroll[1] + view.offset[1],
                ];
                let uniform = root
                    .with_instance_base(run)
                    .with_quad_base(quad_base)
                    .with_scroll(scroll_offset)
                    .with_alpha(alpha);
                let narrowed = crate::paint::instance::scrolled_scissor(
                    payload.scroll_clip(),
                    scroll,
                    device_scissor,
                )
                .map(|rect| {
                    [
                        rect[0] + shift[0],
                        rect[1] + shift[1],
                        rect[2] + shift[0],
                        rect[3] + shift[1],
                    ]
                });
                if let Some(rect) = narrowed {
                    if rect[0] >= rect[2] || rect[1] >= rect[3] {
                        continue;
                    }
                    let narrow = RECT {
                        left: rect[0],
                        top: rect[1],
                        right: rect[2],
                        bottom: rect[3],
                    };
                    unsafe { list.RSSetScissorRects(&[narrow]) };
                }
                let text_run =
                    text_run_interp_fast_path() && run_is_interp(run_bytes, run).unwrap_or(false);
                unsafe {
                    let tag = if text_run {
                        PsoTag::QuadRunInterp
                    } else {
                        PsoTag::QuadRun
                    };
                    if last_pipeline != Some(tag) {
                        match tag {
                            PsoTag::QuadRunInterp => {
                                list.SetPipelineState(pipeline.quad_run_interp())
                            }
                            _ => list.SetPipelineState(pipeline.quad_run()),
                        }
                        last_pipeline = Some(tag);
                    }
                    list.SetGraphicsRoot32BitConstants(
                        0,
                        ROOT_UNIFORM_DWORDS as u32,
                        uniform.words().as_ptr().cast(),
                        0,
                    );
                    if last_topology != Some(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST.0) {
                        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                        last_topology = Some(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST.0);
                    }
                    if text_run {
                        fast_path_draws.text_run = fast_path_draws.text_run.saturating_add(1);
                    }
                }
                unsafe { list.DrawInstanced(6 * quads, 1, 0, 0) };
                if narrowed.is_some() {
                    unsafe { list.RSSetScissorRects(&[scissor]) };
                }
                draw_calls = draw_calls.saturating_add(1);
            }
            FrameOp::Geometry {
                index: draw_index,
                clip_index,
                clip_rect,
                ..
            } => {
                let draw = payload.geometry().get(draw_index as usize).ok_or_else(|| {
                    EngineError::GeometryRegister {
                        detail: smol_str::format_smolstr!(
                            "geometry op index {draw_index} out of range"
                        ),
                    }
                })?;
                geometry.touch(draw.id);
                let entry = geometry
                    .get(draw.id)
                    .ok_or_else(|| EngineError::GeometryRegister {
                        detail: smol_str::format_smolstr!(
                            "geometry {}:{} was not prepared before drawing",
                            draw.id.index(),
                            draw.id.generation()
                        ),
                    })?;
                let args = draw.draw_indexed(entry.index_count())?;
                let uniform =
                    geometry_root(root, draw.clone(), clip_index, clip_rect).with_alpha(alpha);
                unsafe {
                    if last_pipeline != Some(PsoTag::Geometry(entry.pipeline())) {
                        list.SetPipelineState(pipeline.geometry(entry.pipeline()));
                        last_pipeline = Some(PsoTag::Geometry(entry.pipeline()));
                    }
                    list.SetGraphicsRoot32BitConstants(
                        0,
                        ROOT_UNIFORM_DWORDS as u32,
                        uniform.words().as_ptr().cast(),
                        0,
                    );
                    if last_topology != Some(entry.topology().0) {
                        list.IASetPrimitiveTopology(entry.topology());
                        last_topology = Some(entry.topology().0);
                    }
                    list.IASetVertexBuffers(0, Some(&[entry.vertex()]));
                    list.IASetIndexBuffer(Some(&entry.index()));
                    list.DrawIndexedInstanced(args.count, 1, args.first_index, args.base_vertex, 0);
                }
                draw_calls = draw_calls.saturating_add(1);
            }
        }
    }
    Ok((draw_calls, visited))
}

pub(super) fn root_uniform(width: f32, height: f32, scale: f32) -> RootUniform {
    RootUniform::frame(width, height, scale)
}

pub(super) fn geometry_root(
    frame: RootUniform,
    draw: GeometryDrawGpu,
    clip_index: u32,
    clip_rect: [u32; 4],
) -> RootUniform {
    let rect = if clip_index == 0 {
        [0.0, 0.0, frame.words()[0], frame.words()[1]]
    } else {
        let x0 = f32::from_bits(clip_rect[0]);
        let y0 = f32::from_bits(clip_rect[1]);
        let x1 = f32::from_bits(clip_rect[2]);
        let y1 = f32::from_bits(clip_rect[3]);
        [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
    };
    RootUniform::geometry(frame, draw.transform, draw.color, clip_index, rect)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DrawScope {
    All,
    Unlayered,
    Layer(u32),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DrawView {
    scope: DrawScope,
    offset: [f32; 2],
    start: usize,
    end: usize,
}

impl DrawView {
    pub(super) const ALL: Self = Self {
        scope: DrawScope::All,
        offset: [0.0; 2],
        start: 0,
        end: usize::MAX,
    };

    pub(super) const fn unlayered() -> Self {
        Self {
            scope: DrawScope::Unlayered,
            offset: [0.0; 2],
            start: 0,
            end: usize::MAX,
        }
    }

    pub(super) const fn layer(index: u32, offset: [f32; 2]) -> Self {
        Self {
            scope: DrawScope::Layer(index),
            offset,
            start: 0,
            end: usize::MAX,
        }
    }

    pub(super) const fn range(self, start: usize, end: usize) -> Self {
        Self { start, end, ..self }
    }

    fn shift(self) -> [i32; 2] {
        [self.offset[0].round() as i32, self.offset[1].round() as i32]
    }
}

pub(super) struct LayerContentPass<'a> {
    pub list: &'a ID3D12GraphicsCommandList,
    pub pipeline: &'a Pipeline,
    pub srv_heap: &'a SrvHeap,
    pub descriptors: u32,
    pub atlas_generation: u8,
    pub shared: &'a SharedGpu,
    pub layer_targets: &'a mut LayerTargets,
    pub geometry: &'a mut GeometryRegistry,
    pub palette: Option<&'a Palettes>,
    pub scale: f32,
    pub slot: usize,
    pub solid_bytes: &'a [u8],
    pub run_bytes: &'a [u8],
    pub fast_path_draws: &'a mut FastPathDraws,
}

pub(super) fn draw_layer_contents(
    pass: LayerContentPass<'_>,
    payload: &FramePayload,
    layers: &[LayerOp],
    plan: &LayerPlan,
) -> Option<u32> {
    if !pass.layer_targets.active() {
        return None;
    }
    let mut draws = 0u32;
    let mut forced = vec![false; layers.len()];
    for entry in plan.draw_order() {
        let needs_content = forced[entry.layer]
            || pass
                .layer_targets
                .needs_content(entry.target, entry.content);
        if !needs_content {
            pass.layer_targets.note_content_reused();
            continue;
        }
        let layer = layers.get(entry.layer)?;
        let size = layer.target.physical_size();
        if size[0] == 0 || size[1] == 0 {
            return None;
        }
        let origin = layer.target.physical_origin();
        let offset = [-(origin[0] as f32), -(origin[1] as f32)];
        let scissor = RECT {
            left: 0,
            top: 0,
            right: size[0] as i32,
            bottom: size[1] as i32,
        };
        let root = root_uniform(size[0] as f32, size[1] as f32, pass.scale);
        let rtv = pass
            .layer_targets
            .use_render(pass.list, pass.shared, entry.target)?;
        unsafe {
            pass.list.OMSetRenderTargets(1, Some(&rtv), false, None);
            pass.list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: size[0] as f32,
                Height: size[1] as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]);
        }
        bind_frame(
            pass.list,
            pass.pipeline,
            pass.srv_heap,
            pass.descriptors,
            pass.atlas_generation,
            rtv,
            pass.slot,
            root,
            (size[0], size[1]),
        );
        unsafe {
            pass.list.RSSetScissorRects(&[scissor]);
            pass.list
                .ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0], None);
        }
        let index = layer.effect.index().saturating_add(1);
        let view = DrawView::layer(index, offset);
        let ops = payload.ops();
        let mut cursor = 0usize;
        for &(boundary, child) in &entry.insertions {
            if cursor < boundary {
                draws = draws.saturating_add(
                    draw_ops(
                        pass.list,
                        pass.pipeline,
                        ops,
                        None,
                        pass.geometry,
                        payload,
                        root,
                        scissor,
                        pass.palette,
                        view.range(cursor, boundary),
                        pass.solid_bytes,
                        pass.run_bytes,
                        &mut *pass.fast_path_draws,
                    )
                    .ok()?
                    .0,
                );
            }
            let child_entry = plan.entry(child)?;
            let child_layer = layers.get(child_entry.layer)?;
            let srv = pass
                .layer_targets
                .use_sample(pass.list, pass.shared, child_entry.target)?;
            let words = layer_composite_words(child_layer, pass.palette, origin, pass.scale);
            submit_layer_composite(pass.list, pass.pipeline, srv, words, scissor);
            draws = draws.saturating_add(1);
            cursor = boundary;
        }
        if cursor < ops.len() {
            draws = draws.saturating_add(
                draw_ops(
                    pass.list,
                    pass.pipeline,
                    ops,
                    None,
                    pass.geometry,
                    payload,
                    root,
                    scissor,
                    pass.palette,
                    view.range(cursor, ops.len()),
                    pass.solid_bytes,
                    pass.run_bytes,
                    &mut *pass.fast_path_draws,
                )
                .ok()?
                .0,
            );
        }
        pass.layer_targets
            .note_content_drawn(entry.target, entry.content);
        if let Some(parent) = entry.parent {
            let parent_layer = plan.entry(parent)?.layer;
            forced[parent_layer] = true;
        }
    }
    Some(draws)
}

fn layer_composite_words(
    layer: &LayerOp,
    palette: Option<&Palettes>,
    shift: [i32; 2],
    scale: f32,
) -> [f32; LAYER_UNIFORM_DWORDS as usize] {
    let origin = layer.target.physical_origin();
    let size = layer.target.physical_size();
    let x0 = (origin[0] - shift[0]) as f32;
    let y0 = (origin[1] - shift[1]) as f32;
    let [tx, ty] = palette.map_or([0.0, 0.0], |palette| palette.transform(layer.transform));
    let clip = palette.map(|palette| palette.clip(layer.clip));
    let (kind, clip_rect, clip_radius) = match clip {
        Some(item) if !item.is_unbounded() => {
            let rounded = item.kind() != 0;
            (
                if rounded { 2.0 } else { 1.0 },
                [
                    item.rect[0] - shift[0] as f32,
                    item.rect[1] - shift[1] as f32,
                    item.rect[2],
                    item.rect[3],
                ],
                if rounded {
                    item.corner_radius
                } else {
                    [0.0; 4]
                },
            )
        }
        _ => (0.0, [0.0; 4], [0.0; 4]),
    };
    [
        x0,
        y0,
        x0 + size[0] as f32,
        y0 + size[1] as f32,
        layer.composite,
        tx * scale,
        ty * scale,
        kind,
        clip_rect[0],
        clip_rect[1],
        clip_rect[2],
        clip_rect[3],
        clip_radius[0],
        clip_radius[1],
        clip_radius[2],
        clip_radius[3],
    ]
}

fn submit_layer_composite(
    list: &ID3D12GraphicsCommandList,
    pipeline: &Pipeline,
    srv: D3D12_GPU_DESCRIPTOR_HANDLE,
    words: [f32; LAYER_UNIFORM_DWORDS as usize],
    scissor: RECT,
) {
    unsafe {
        list.SetPipelineState(pipeline.layer());
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        list.RSSetScissorRects(&[scissor]);
        list.SetGraphicsRoot32BitConstants(3, LAYER_UNIFORM_DWORDS, words.as_ptr().cast(), 0);
        list.SetGraphicsRootDescriptorTable(4, srv);
        list.DrawInstanced(4, 1, 0, 0);
    }
}

pub(super) fn draw_scene_pass(
    list: &ID3D12GraphicsCommandList,
    pipeline: &Pipeline,
    layer_targets: &mut LayerTargets,
    shared: &SharedGpu,
    layers: &[LayerOp],
    plan: Option<&LayerPlan>,
    layer_pass: bool,
    scissor: RECT,
    buckets: Option<&OpBuckets>,
    geometry: &mut GeometryRegistry,
    payload: &FramePayload,
    root: RootUniform,
    palette: Option<&Palettes>,
    scale: f32,
    solid_bytes: &[u8],
    run_bytes: &[u8],
    fast_path_draws: &mut FastPathDraws,
) -> Result<u32, EngineError> {
    let view = if layer_pass {
        DrawView::unlayered()
    } else {
        DrawView::ALL
    };
    let ops = payload.ops();
    let mut draws = 0u32;
    let mut cursor = 0usize;
    if layer_pass && let Some(plan) = plan {
        for entry in plan.root_order() {
            let boundary = entry.first_op.min(ops.len());
            if cursor < boundary {
                draws = draws.saturating_add(
                    draw_ops(
                        list,
                        pipeline,
                        ops,
                        buckets,
                        geometry,
                        payload,
                        root,
                        scissor,
                        palette,
                        view.range(cursor, boundary),
                        solid_bytes,
                        run_bytes,
                        &mut *fast_path_draws,
                    )?
                    .0,
                );
                cursor = boundary;
            }
            let Some(layer) = layers.get(entry.layer) else {
                continue;
            };
            draws = draws.saturating_add(draw_root_composite(
                list,
                pipeline,
                layer_targets,
                shared,
                layer,
                scissor,
                palette,
                scale,
            ));
        }
    }
    if cursor < ops.len() {
        draws = draws.saturating_add(
            draw_ops(
                list,
                pipeline,
                ops,
                buckets,
                geometry,
                payload,
                root,
                scissor,
                palette,
                view.range(cursor, ops.len()),
                solid_bytes,
                run_bytes,
                &mut *fast_path_draws,
            )?
            .0,
        );
    }
    Ok(draws)
}

pub(super) fn draw_root_composite(
    list: &ID3D12GraphicsCommandList,
    pipeline: &Pipeline,
    layer_targets: &mut LayerTargets,
    shared: &SharedGpu,
    layer: &LayerOp,
    scissor: RECT,
    palette: Option<&Palettes>,
    scale: f32,
) -> u32 {
    let Some(key) = LayerTargetKey::of(layer.target, layer_slot(layer)) else {
        return 0;
    };
    let bounds = layer.absolute_bounds();
    let bounds_px = [
        (bounds.origin.x.value() * scale).floor() as i32,
        (bounds.origin.y.value() * scale).floor() as i32,
        ((bounds.origin.x.value() + bounds.size.width.value()) * scale).ceil() as i32,
        ((bounds.origin.y.value() + bounds.size.height.value()) * scale).ceil() as i32,
    ];
    if bounds_px[0] >= scissor.right
        || bounds_px[1] >= scissor.bottom
        || bounds_px[2] <= scissor.left
        || bounds_px[3] <= scissor.top
    {
        return 0;
    }
    let Some(srv) = layer_targets.use_sample(list, shared, key) else {
        return 0;
    };
    let words = layer_composite_words(layer, palette, [0, 0], scale);
    submit_layer_composite(list, pipeline, srv, words, scissor);
    1
}
#[cfg(test)]
mod tests {
    use super::{
        batch_draw_flags, instance_is_clip_interp, instance_is_rounded, instance_is_shadow,
        instance_is_solid, run_is_interp,
    };
    use crate::paint::instance::{
        GRADIENT_NONE, GpuGlyphRun, GpuPrimitive, KIND_IMAGE, KIND_QUAD, KIND_SHADOW,
    };

    fn run_bytes(clip_index: u32, clip_depth: u32) -> Vec<u8> {
        let run = GpuGlyphRun {
            color: [0.5, 0.25, 0.125, 1.0],
            clip_rect: [4.0, 6.0, 32.0, 24.0],
            meta: [clip_index | (clip_depth << 16), 3],
        };
        bytemuck::cast_slice(std::slice::from_ref(&run)).to_vec()
    }

    #[test]
    fn a_run_without_a_clip_or_with_a_single_item_takes_the_interp_run_pso() {
        assert_eq!(run_is_interp(&run_bytes(0, 0), 0), Some(true));
        assert_eq!(run_is_interp(&run_bytes(7, 1), 0), Some(true));
        assert_eq!(
            run_is_interp(&run_bytes(7, 2), 0),
            Some(false),
            "ClipBaked（链长 > 1）必须整 run 回退旧 quad_run"
        );
        assert_eq!(
            run_is_interp(&run_bytes(7, 9), 0),
            Some(false),
            "9 层链同样回退，不拆条"
        );
    }

    #[test]
    fn a_run_outside_the_cpu_mirror_image_never_takes_the_interp_run_pso() {
        let runs = run_bytes(0, 0);
        assert_eq!(run_is_interp(&[], 0), None);
        assert_eq!(run_is_interp(&runs, 1), None, "越界 run 不得被当作 interp");
        assert_eq!(
            run_is_interp(&runs[..39], 0),
            None,
            "不足一个 run 头的镜像必须回退"
        );
    }

    fn solid_primitive() -> GpuPrimitive {
        GpuPrimitive {
            bounds: [8.0, 8.0, 32.0, 24.0],
            corner_radius: [0.0; 4],
            color0: [1.0, 0.5, 0.25, 1.0],
            color1: [0.0; 4],
            params0: [0.0, 0.0, GRADIENT_NONE, 1.0],
            params1: [0.0, 0.0, KIND_QUAD, 0.0],
            uv: [0.0; 4],
            clip_rect: [0.0, 0.0, 1.0e30, 1.0e30],
        }
    }

    fn bytes(primitives: &[GpuPrimitive]) -> Vec<u8> {
        bytemuck::cast_slice(primitives).to_vec()
    }

    fn solid_flags(bytes: &[u8], start: u32, len: u32) -> bool {
        batch_draw_flags(bytes, start, len).is_some_and(|flags| flags.solid)
    }

    #[test]
    fn a_plain_unrounded_unclipped_quad_is_a_solid_instance() {
        assert!(instance_is_solid(&solid_primitive()));
        assert!(solid_flags(&bytes(&[solid_primitive()]), 0, 1));
    }

    #[test]
    fn rounded_bordered_gradient_clipped_and_shadow_instances_are_not_solid() {
        let mut rounded = solid_primitive();
        rounded.corner_radius = [4.0, 0.0, 0.0, 0.0];
        assert!(!instance_is_solid(&rounded));

        let mut bordered = solid_primitive();
        bordered.params0[0] = 2.0;
        assert!(!instance_is_solid(&bordered));

        let mut gradient = solid_primitive();
        gradient.params0[2] = 1.0;
        assert!(!instance_is_solid(&gradient));

        let mut clipped = solid_primitive();
        clipped.params1[0] = 3.0;
        assert!(!instance_is_solid(&clipped));

        let mut shadow = solid_primitive();
        shadow.params1[2] = KIND_SHADOW;
        assert!(!instance_is_solid(&shadow));
    }

    #[test]
    fn a_batch_is_solid_only_when_every_instance_in_the_range_is() {
        let mut rounded = solid_primitive();
        rounded.corner_radius = [4.0; 4];
        let entries = [solid_primitive(), rounded, solid_primitive()];
        let all = bytes(&entries);
        assert!(!solid_flags(&all, 0, 3), "混入一个圆角实例就必须整体回退");
        assert!(solid_flags(&all, 0, 1));
        assert!(!solid_flags(&all, 1, 1));
        assert!(solid_flags(&all, 2, 1));
    }

    #[test]
    fn a_batch_outside_the_cpu_mirror_image_is_never_solid() {
        let all = bytes(&[solid_primitive()]);
        assert!(!solid_flags(&[], 0, 1), "空镜像必须回退 uber-quad");
        assert!(!solid_flags(&all, 1, 1), "越界实例不得被当作 solid");
        assert!(!solid_flags(&all, 0, 2), "越界长度不得被当作 solid");
        assert!(!solid_flags(&all, 0, 0), "零长度批次不产生 solid draw");
    }

    #[test]
    fn one_batch_scan_reports_the_solid_and_single_clip_conditions() {
        let mut clipped = solid_primitive();
        clipped.params1[0] = 1.0;
        clipped.params1[3] = 1.0;
        let single = batch_draw_flags(&bytes(&[clipped]), 0, 1).expect("批次必须可读");
        assert!(!single.solid, "有 clip 索引的批次不得走 solid");
        assert!(single.single_clip, "链长 1 是单条预合成 clip 条件");

        let mut baked = solid_primitive();
        baked.params1[0] = 1.0;
        baked.params1[3] = 2.0;
        let baked = batch_draw_flags(&bytes(&[baked]), 0, 1).expect("批次必须可读");
        assert!(!baked.solid);
        assert!(!baked.single_clip, "链长 > 1 必须回退 uber-quad 的逐条链");

        let mut mixed = solid_primitive();
        mixed.params1[0] = 1.0;
        mixed.params1[3] = 2.0;
        let both = bytes(&[clipped, mixed]);
        let flags = batch_draw_flags(&both, 0, 2).expect("批次必须可读");
        assert!(!flags.solid);
        assert!(
            !flags.single_clip,
            "批次内任一链长 > 1 都不得整体切单条 PSO"
        );
    }

    #[test]
    fn a_clipped_quad_batch_enters_the_clip_interp_variant_only_for_plain_quads() {
        let mut clipped = rounded_primitive([6.0; 4]);
        clipped.params0[0] = 2.0;
        clipped.params1[0] = 1.0;
        clipped.params1[3] = 1.0;
        assert!(instance_is_clip_interp(&clipped));
        let flags = batch_draw_flags(&bytes(&[clipped]), 0, 1).expect("批次必须可读");
        assert!(
            flags.clip_interp,
            "圆角+边框+单条 clip 的 Quad 必须走 clip 插值器"
        );
        assert!(flags.single_clip);

        assert!(
            !instance_is_clip_interp(&rounded_primitive([6.0; 4])),
            "无 clip 的批次由 rounded/solid 接管"
        );

        let mut gradient = clipped;
        gradient.params0[2] = 1.0;
        assert!(
            !instance_is_clip_interp(&gradient),
            "渐变实例不得走 clip 插值器"
        );

        let mut baked = clipped;
        baked.params1[3] = 2.0;
        assert!(
            !instance_is_clip_interp(&baked),
            "ClipBaked 链必须回退 uber 的逐条链"
        );

        let mut image = clipped;
        image.params1[2] = KIND_IMAGE;
        assert!(
            !instance_is_clip_interp(&image),
            "非 KIND_QUAD 图元不得走 clip 插值器"
        );

        let mut shadow = clipped;
        shadow.params1[2] = KIND_SHADOW;
        assert!(!instance_is_clip_interp(&shadow));

        let mixed = batch_draw_flags(&bytes(&[clipped, gradient]), 0, 2).expect("批次必须可读");
        assert!(!mixed.clip_interp, "混入渐变实例必须整段回退（不拆条）");
        assert!(mixed.single_clip, "整段单条 clip 的回退仍是 quad_clip 通道");
    }

    fn rounded_primitive(radius: [f32; 4]) -> GpuPrimitive {
        let mut primitive = solid_primitive();
        primitive.corner_radius = radius;
        primitive
    }

    fn shadow_primitive() -> GpuPrimitive {
        let mut primitive = solid_primitive();
        primitive.params0 = [0.0, 12.0, GRADIENT_NONE, 7.0];
        primitive.params1 = [0.0, 0.0, KIND_SHADOW, 0.0];
        primitive
    }

    #[test]
    fn a_clip_free_gradient_free_quad_is_a_rounded_instance() {
        let rounded = rounded_primitive([6.0; 4]);
        assert!(instance_is_rounded(&rounded));
        assert!(!instance_is_solid(&rounded));
        assert!(!solid_flags(&bytes(&[rounded]), 0, 1));
        let flags = batch_draw_flags(&bytes(&[rounded]), 0, 1).expect("批次必须可读");
        assert!(flags.rounded);
        let bordered = {
            let mut primitive = rounded_primitive([6.0; 4]);
            primitive.params0[0] = 2.0;
            primitive
        };
        assert!(
            instance_is_rounded(&bordered),
            "边框由 nointerpolation 变体承载"
        );
        assert!(
            instance_is_rounded(&solid_primitive()),
            "方角实例也可走 rounded 变体"
        );
        let negative = {
            let mut primitive = rounded_primitive([6.0; 4]);
            primitive.bounds[2] = -12.0;
            primitive.bounds[3] = -4.0;
            primitive
        };
        assert!(
            instance_is_rounded(&negative),
            "负尺寸实例的分类只看 kind/clip/gradient"
        );
    }

    #[test]
    fn gradient_and_clipped_quads_do_not_enter_the_rounded_variant() {
        let mut gradient = rounded_primitive([6.0; 4]);
        gradient.params0[2] = 1.0;
        assert!(!instance_is_rounded(&gradient));
        let mut clipped = rounded_primitive([6.0; 4]);
        clipped.params1[0] = 1.0;
        assert!(!instance_is_rounded(&clipped));
        let mut shadow = shadow_primitive();
        shadow.corner_radius = [6.0; 4];
        assert!(!instance_is_rounded(&shadow));
        let glyph = {
            let mut primitive = rounded_primitive([6.0; 4]);
            primitive.params1[2] = 1.0;
            primitive
        };
        assert!(
            !instance_is_rounded(&glyph),
            "非 KIND_QUAD 不得走 rounded 变体"
        );
    }

    #[test]
    fn an_unclipped_shadow_instance_enters_the_shadow_variant() {
        let shadow = shadow_primitive();
        assert!(instance_is_shadow(&shadow));
        assert!(!instance_is_solid(&shadow));
        assert!(
            batch_draw_flags(&bytes(&[shadow]), 0, 1)
                .expect("批次")
                .shadow
        );
        let mut clipped = shadow_primitive();
        clipped.params1[0] = 1.0;
        clipped.params1[3] = 1.0;
        assert!(
            !instance_is_shadow(&clipped),
            "有 clip 链的阴影走 uber/clip 变体"
        );
        assert!(!instance_is_shadow(&solid_primitive()));
    }

    #[test]
    fn a_mixed_batch_only_takes_a_variant_when_every_instance_matches() {
        let rounded = rounded_primitive([6.0; 4]);
        let shadow = shadow_primitive();
        let mixed = bytes(&[rounded, shadow]);
        let flags = batch_draw_flags(&mixed, 0, 2).expect("批次必须可读");
        assert!(!flags.solid);
        assert!(!flags.rounded, "混入阴影实例不得整体切 rounded PSO");
        assert!(!flags.shadow, "混入圆角实例不得整体切 shadow PSO");
        assert!(flags.single_clip, "无 clip 的混合批次仍可走单条 clip 通道");
        let all_rounded = bytes(&[rounded, rounded_primitive([3.0; 4])]);
        let flags = batch_draw_flags(&all_rounded, 0, 2).expect("批次必须可读");
        assert!(flags.rounded, "整段圆角（含不同半径）必须走 rounded PSO");
        let solid_and_rounded = bytes(&[solid_primitive(), rounded]);
        let flags = batch_draw_flags(&solid_and_rounded, 0, 2).expect("批次必须可读");
        assert!(!flags.solid);
        assert!(flags.rounded, "方角与圆角混批由 rounded 变体整体接管");
    }
}
