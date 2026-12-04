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
        instance::{FrameOp, GeometryDrawGpu, scroll_offset},
    },
    render::{
        RenderStats,
        batch::{FastPathDraws, QuadPath, batch_draw_flags, fast_path_gates, run_is_interp},
        chain::Palettes,
        compositor::{DamageRects, FramePlan, MAX_DRAW_PASSES, Plan},
        damage::MAX_DAMAGE_RECTS,
        frame::{FramePayload, FrameSlot},
        layer::{
            DrawScope, DrawView, LAYER_UNIFORM_DWORDS, LayerOp, LayerPlan, LayerTargetKey,
            layer_composite_bounds, layer_composite_words, layer_slot,
        },
        retire::GpuResourceHandle,
        stats::InstanceUpload,
        timer::{FrameTimings, GpuTimerSample, Section},
        uniform::{ROOT_UNIFORM_DWORDS, RootUniform},
        windows::{
            device::{AtlasRebuildOutcome, SharedGpu},
            diagnostics,
            hresult::PresentOutcome,
            layer::LayerTargets,
            pipeline::{GeometryRegistry, Pipeline, SrvHeap},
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
            motion: &mut renderer.motion,
            alpha_table: 0,
            layer_alpha_table: 0,
            layer_transform_table: 0,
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
            motion: &mut renderer.motion,
            alpha_table: 0,
            layer_alpha_table: 0,
            layer_transform_table: 0,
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
            recorder.upload.slot(slot.index).palette(),
            written.palette,
        );
        written
    };
    recorder.alpha_table = recorder.upload.slot(slot.index).alpha_gpu_va();
    recorder.layer_alpha_table = recorder.alpha_table;
    recorder.layer_transform_table = recorder.alpha_table;
    let mut motion_retired: Vec<GpuResourceHandle> = Vec::new();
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
    #[cfg(feature = "perf-probe")]
    let mut damage_rects = None;
    #[cfg(feature = "perf-probe")]
    let mut copy_rects = None;
    #[cfg(feature = "perf-probe")]
    let mut blit_bytes = None;
    #[cfg(feature = "perf-probe")]
    let mut full_blit = None;
    #[cfg(feature = "perf-probe")]
    let present_full;
    let present;
    {
        let list = recorder.stream.list(slot);
        if let (false, Some(motion)) = (recorder.prime, payload.motion()) {
            let base_palette = recorder.upload.slot(slot.index).palette().clone();
            let base_alpha = recorder.upload.slot(slot.index).alpha().clone();
            let base_palette_count = payload
                .palette()
                .map_or(0, |palette| palette.device_transforms().len() as u32);
            let base_alpha_count = payload
                .palette()
                .map_or(0, |palette| palette.alpha_table_len());
            let layer_slots = layers
                .iter()
                .map(|layer| layer.alpha_slot())
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            let inputs = crate::render::windows::motion::MotionInputs {
                data: motion,
                base_palette: &base_palette,
                base_palette_count,
                base_alpha: &base_alpha,
                base_alpha_count,
                layer_slots,
                layers,
                scale: recorder.scale,
                base_epoch: payload.palette().map(|palette| palette.epoch()),
            };
            let binding = recorder.motion.prepare(
                recorder.shared,
                recorder.pipeline,
                list,
                slot,
                inputs,
                &mut motion_retired,
            )?;
            recorder.shared.srv_heap().write_palette(
                recorder.shared.raw(),
                recorder.descriptors.base(),
                slot.index,
                &binding.palette,
                base_palette_count.max(1),
            );
            recorder.alpha_table = binding.alpha_va;
            recorder.layer_alpha_table = binding.layer_alpha_va;
            recorder.layer_transform_table = binding.layer_transform_va;
        }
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
                    alpha_table: recorder.alpha_table,
                    layer_alpha_table: recorder.layer_alpha_table,
                    layer_transform_table: recorder.layer_transform_table,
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
                    recorder.alpha_table,
                    recorder.layer_alpha_table,
                    recorder.layer_transform_table,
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
                #[cfg(feature = "perf-probe")]
                {
                    let (width, height) = swapchain.buffer();
                    blit_bytes = Some(plan::surface_bytes((width, height)));
                    copy_rects = Some(0);
                    full_blit = Some(true);
                    damage_rects = Some(0);
                }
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
                    recorder.alpha_table,
                    recorder.layer_alpha_table,
                    recorder.layer_transform_table,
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
                    #[cfg(feature = "perf-probe")]
                    {
                        blit_bytes = Some(plan::surface_bytes(recorder.persist.size));
                        copy_rects = Some(1);
                        full_blit = Some(true);
                        damage_rects = Some(0);
                    }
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
                    recorder.alpha_table,
                    recorder.layer_alpha_table,
                    recorder.layer_transform_table,
                );
                let mut rects = [RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                }; MAX_DAMAGE_RECTS];
                for (slot, rect) in rects.iter_mut().zip(damage.as_slice()) {
                    *slot = RECT {
                        left: rect.x0.value(),
                        top: rect.y0.value(),
                        right: rect.x1.value(),
                        bottom: rect.y1.value(),
                    };
                }
                let rects = &rects[..damage.as_slice().len()];
                if !rects.is_empty() {
                    unsafe {
                        list.ClearRenderTargetView(
                            recorder.persist.rtv,
                            &recorder.clear_color,
                            Some(rects),
                        )
                    };
                }
                let bounds_reliable = payload.bounds_reliable();
                if bounds_reliable {
                    recorder
                        .buckets
                        .build(payload.ops(), &damage, payload.scroll());
                }
                let buckets = bounds_reliable.then_some(&*recorder.buckets);
                for scissor in rects {
                    unsafe { list.RSSetScissorRects(&[*scissor]) };
                    draw_calls = draw_calls.saturating_add(draw_scene_pass(
                        list,
                        recorder.pipeline,
                        recorder.layer_targets,
                        recorder.shared,
                        layers,
                        layer_plan.as_ref(),
                        layer_pass,
                        *scissor,
                        buckets,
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
                    #[cfg(feature = "perf-probe")]
                    {
                        blit_bytes = Some(extent.bytes(recorder.persist.size));
                        copy_rects = Some(extent.rects());
                        full_blit = Some(extent.is_full());
                        damage_rects =
                            Some(u32::try_from(damage.as_slice().len()).unwrap_or(u32::MAX));
                    }
                }
                present = Some(damage);
            }
        }
        #[cfg(feature = "perf-probe")]
        {
            present_full = recorder.swapchain.map(|_| present.is_none());
        }
        if let Some(timer) = recorder.timer {
            timer.end(list, slot.index);
        }
    }
    draw_calls = draw_calls.saturating_add(layer_content_draws);
    for handle in recorder.layer_targets.take_retired() {
        recorder.stream.retire(slot.signal_value, handle);
    }
    for handle in motion_retired {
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

    let cache_stats = recorder.layer_targets.frame_cache_stats();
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
        cache_hits: cache_stats.hits,
        cache_misses: cache_stats.misses,
        cache_content_draws: cache_stats.content_draws,
        cache_evictions: cache_stats.evictions,
        #[cfg(feature = "perf-probe")]
        clip_ops: upload.clips,
        #[cfg(feature = "perf-probe")]
        damage_rects,
        #[cfg(feature = "perf-probe")]
        copy_rects,
        #[cfg(feature = "perf-probe")]
        blit_bytes,
        #[cfg(feature = "perf-probe")]
        full_blit,
        #[cfg(feature = "perf-probe")]
        present_full,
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
    Ok(RecordedFrame {
        stats,
        present,
        motion: payload.motion().map(|motion| super::MotionPendingReport {
            window: motion.window,
        }),
    })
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
    alpha_table: u64,
    layer_alpha_table: u64,
    layer_transform_table: u64,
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
        list.SetGraphicsRootShaderResourceView(5, alpha_table);
        list.SetGraphicsRootShaderResourceView(6, layer_alpha_table);
        list.SetGraphicsRootShaderResourceView(7, layer_transform_table);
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
        let Some(entries) = crate::render::batch::batch_entries(bytes, start, len) else {
            continue;
        };
        let mut clipped = false;
        let mut baked = false;
        for primitive in entries {
            clipped |= primitive.params1[0] != 0.0;
            baked |= primitive.params1[3] > crate::paint::instance::CLIP_SINGLE_ITEM_DEPTH as f32;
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
    let gates = fast_path_gates();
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
        if payload.bounds_reliable()
            && !scrolled_bounds(*op, payload.scroll()).overlaps_inclusive(scissor_bounds)
        {
            continue;
        }
        visited = visited.saturating_add(1);
        let alpha_index = match op.effect() {
            crate::paint::scene::CHUNK_EFFECT_NONE => 0,
            effect => effect.saturating_add(1),
        };
        let alpha_content = matches!(view.scope, DrawScope::Layer(_));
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
                    .with_palette_alpha(alpha_index, alpha_content);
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
                let path = QuadPath::select(batch_draw_flags(solid_bytes, start, len), gates);
                let tag = match path {
                    QuadPath::Solid => PsoTag::QuadSolid,
                    QuadPath::Rounded => PsoTag::QuadRounded,
                    QuadPath::Shadow => PsoTag::QuadShadow,
                    QuadPath::ClipInterp => PsoTag::QuadClipInterp,
                    QuadPath::QuadClip => PsoTag::QuadClip,
                    QuadPath::Uber => PsoTag::Quad,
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
                fast_path_draws.note_quad(path);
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
                    .with_palette_alpha(alpha_index, alpha_content);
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
                let text_run = gates.text_run && run_is_interp(run_bytes, run).unwrap_or(false);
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
                }
                fast_path_draws.note_text_run(text_run);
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
                let layer_frame = match view.scope {
                    DrawScope::Layer(_) => root.with_scroll(view.offset),
                    DrawScope::All | DrawScope::Unlayered => root,
                };
                let uniform = geometry_root(layer_frame, draw.clone(), clip_index, clip_rect)
                    .with_palette_alpha(alpha_index, alpha_content);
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
    pub alpha_table: u64,
    pub layer_alpha_table: u64,
    pub layer_transform_table: u64,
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
            if entry.cache.is_some() {
                pass.layer_targets.note_cache_hit();
            } else {
                pass.layer_targets.note_content_reused();
            }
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
            pass.alpha_table,
            pass.layer_alpha_table,
            pass.layer_transform_table,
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
            let child_scissor = crate::render::layer::layer_scroll_scissor(
                payload.scroll_clip(),
                child_layer.scroll,
                [scissor.left, scissor.top, scissor.right, scissor.bottom],
                view.shift(),
            )?;
            let srv = pass
                .layer_targets
                .use_sample(pass.list, pass.shared, child_entry.target)?;
            let words = layer_composite_words(
                child_layer,
                pass.palette,
                payload.scroll(),
                origin,
                pass.scale,
            );
            submit_layer_composite(
                pass.list,
                pass.pipeline,
                srv,
                words,
                RECT {
                    left: child_scissor[0],
                    top: child_scissor[1],
                    right: child_scissor[2],
                    bottom: child_scissor[3],
                },
            );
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
        if entry.cache.is_some() {
            pass.layer_targets.note_cache_miss();
            pass.layer_targets.note_cache_content_draw();
        }
        if let Some(parent) = entry.parent {
            let parent_layer = plan.entry(parent)?.layer;
            forced[parent_layer] = true;
        }
    }
    Some(draws)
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
                payload.scroll(),
                payload.scroll_clip(),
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
    scroll: &[[f32; 2]],
    scroll_clip: &[[i32; 4]],
    scale: f32,
) -> u32 {
    let Some(key) = LayerTargetKey::of(layer.target, layer_slot(layer)) else {
        return 0;
    };
    let bounds_px = layer_composite_bounds(layer, palette, scroll, scale);
    if bounds_px[0] >= scissor.right
        || bounds_px[1] >= scissor.bottom
        || bounds_px[2] <= scissor.left
        || bounds_px[3] <= scissor.top
    {
        return 0;
    }
    let Some(narrowed) = crate::render::layer::layer_scroll_scissor(
        scroll_clip,
        layer.scroll,
        [scissor.left, scissor.top, scissor.right, scissor.bottom],
        [0, 0],
    ) else {
        return 0;
    };
    let Some(srv) = layer_targets.use_sample(list, shared, key) else {
        return 0;
    };
    let words = layer_composite_words(layer, palette, scroll, [0, 0], scale);
    submit_layer_composite(
        list,
        pipeline,
        srv,
        words,
        RECT {
            left: narrowed[0],
            top: narrowed[1],
            right: narrowed[2],
            bottom: narrowed[3],
        },
    );
    1
}
