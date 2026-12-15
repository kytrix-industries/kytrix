use std::{ffi::c_void, mem::size_of, sync::Arc, time::Instant};

use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use smallvec::SmallVec;
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        Direct3D12::{
            D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_HEAP_TYPE_READBACK, D3D12_INDEX_BUFFER_VIEW,
            D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_SUBRESOURCE_FOOTPRINT, D3D12_TEXTURE_DATA_PITCH_ALIGNMENT,
            D3D12_VERTEX_BUFFER_VIEW, D3D12_VIEWPORT, ID3D12GraphicsCommandList, ID3D12Resource,
        },
        Dxgi::Common::{
            DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R32_UINT,
        },
    },
};

use crate::{
    animation::{GpuMotionSlot, MotionTable},
    chart::GpuChartVertex,
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    headless::{GpuTelemetry, RenderStats, RgbaImage},
    math::{LogicalSize, ScaleFactor},
    render::{
        capacity::{
            AUX_TARGET_QUANTUM, BackendMode, DamageTracker, expand_u32_rect_for_f32,
            quantize_aux_capacity, rect_u32_overlaps_f32_padded, rects_overlap_padded,
            should_trim_capacity, uv_subregion_params,
        },
        d3d12::{
            device::{SharedD3d12Context, acquire_shared_context},
            memory::{
                DescriptorTable, FrameRing, GpuMemoryTracker, SceneGpuBuffers, TrackedResource,
                copy_texture_subrect, copy_texture_to_readback, copy_upload_to_texture,
                create_committed_buffer, create_committed_texture2d, fallback_rgba8_format,
                transition_resource,
            },
            pipeline::{
                P_AMBIENT, P_BD_COMP, P_CHART, P_CHART_GLOW, P_KAWASE_DOWN, P_LAYER, P_QUAD, P_TEX,
                ROOT_CONSTANT_DWORDS,
            },
            swapchain::{
                D3d12Presenter, DCompSwapChainPresenter, DirectFlipHwndPresenter, PresentAcquire,
            },
        },
        types::RendererBackend,
    },
    resources::ResourceId,
    scene::{BackdropBlurItem, BatchPlan, DisplayList, RenderBatch, TexSource},
    text::atlas::{AtlasKind, GlyphAtlas},
};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RootConstants {
    viewport: [f32; 2],
    inv_viewport: [f32; 2],
    clips_idx: u32,
    motions_idx: u32,
    data_idx: u32,
    tex_idx: u32,
    extra_idx: u32,
    base_instance: u32,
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
    tex: TrackedResource,
    rtv_slot: u32,
    cap: (u32, u32),
    active: (u32, u32),
}

struct AuxTexture {
    tex: TrackedResource,
    rtv_slot: u32,
    srv_slot: u32,
}

struct BackdropTargets {
    cap: (u32, u32),
    targets: [AuxTexture; 3],
}

struct BackdropSnapshotState {
    target_depth: usize,
    active_vp: (u32, u32),
    blur_px: Option<f32>,
    composited_rects: SmallVec<[[f32; 4]; 8]>,
}

struct AtlasPageGpu {
    tex: TrackedResource,
    srv_slot: u32,
    kind: AtlasKind,
    epoch: u64,
    rev: u64,
}

#[derive(Clone, Copy)]
enum DrawBatch {
    Quads {
        start: u32,
        count: u32,
    },
    TexQuads {
        start: u32,
        count: u32,
        source: TexSource,
    },
    Chart(u32),
    ChartGlows {
        start: u32,
        count: u32,
    },
}

fn as_draw_batch(batch: RenderBatch) -> Option<DrawBatch> {
    match batch {
        RenderBatch::Quads { start, count } => Some(DrawBatch::Quads { start, count }),
        RenderBatch::TexQuads {
            start,
            count,
            source,
        } => Some(DrawBatch::TexQuads {
            start,
            count,
            source,
        }),
        RenderBatch::Chart(idx) => Some(DrawBatch::Chart(idx)),
        RenderBatch::ChartGlows { start, count } => Some(DrawBatch::ChartGlows { start, count }),
        RenderBatch::PushLayer { .. } | RenderBatch::PopLayer | RenderBatch::BackdropBlur(_) => {
            None
        }
    }
}

pub struct D3d12Renderer {
    ctx: Arc<SharedD3d12Context>,
    tracker: Arc<GpuMemoryTracker>,
    ring: FrameRing,
    descriptors: DescriptorTable,
    scene_bufs: SceneGpuBuffers,
    presenter: Option<Box<dyn D3d12Presenter>>,
    offscreen: Option<OffscreenTarget>,
    damage_tracker: DamageTracker,
    pending_damage: Option<[u32; 4]>,
    atlas_pages: Vec<AtlasPageGpu>,
    atlas_seq: u64,
    fallback_tex: (TrackedResource, u32),
    fallback_initialized: bool,
    image_cache: AHashMap<(ResourceId, u32, u32), (TrackedResource, u32)>,
    image_keys: Vec<Option<(ResourceId, u32, u32)>>,
    backdrop: Option<BackdropTargets>,
    layers: (u32, u32, Vec<AuxTexture>),
    plan: BatchPlan,
    plan_dl_gen: u64,
    uploaded_gen: u64,
    batch_rebuilds: u64,
    chart_ranges: Vec<(u32, u32, i32)>,
    chart_tris: usize,
    chart_scratch: (Vec<GpuChartVertex>, Vec<u32>),
    fence: u64,
    aux_alloc_gen: u64,
    backdrop_copy_count: u64,
    kawase_pass_count: u64,
    partial_scissor_frames: u64,
    full_render_frames: u64,
}

impl D3d12Renderer {
    fn from_context(
        ctx: Arc<SharedD3d12Context>,
        presenter: Option<Box<dyn D3d12Presenter>>,
        off: Option<(u32, u32, u32, u32)>,
        descriptors: DescriptorTable,
    ) -> Self {
        let tracker = Arc::new(GpuMemoryTracker::default());
        let ring = FrameRing::new(&ctx.device, &tracker);
        let mut descriptors = descriptors;
        let scene_bufs = SceneGpuBuffers::new(&ctx.device, &tracker, &mut descriptors);
        let fb_tex = create_committed_texture2d(
            &ctx.device,
            &tracker,
            1,
            1,
            fallback_rgba8_format(),
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
        );
        let fb_srv = descriptors.alloc_persistent_srv();
        descriptors.write_tex2d_srv(
            &ctx.device,
            fb_srv,
            &fb_tex.resource,
            fallback_rgba8_format(),
        );
        let offscreen = off.map(|(cw, ch, aw, ah)| {
            make_offscreen(&ctx.device, &tracker, &mut descriptors, cw, ch, aw, ah)
        });
        let buf_count = presenter.as_ref().map_or(1, |p| p.buffer_count());
        Self {
            ctx,
            tracker,
            ring,
            descriptors,
            scene_bufs,
            presenter,
            offscreen,
            damage_tracker: DamageTracker::new(buf_count),
            pending_damage: None,
            atlas_pages: Vec::with_capacity(4),
            atlas_seq: 0,
            fallback_tex: (fb_tex, fb_srv),
            fallback_initialized: false,
            image_cache: AHashMap::new(),
            image_keys: Vec::new(),
            backdrop: None,
            layers: (0, 0, Vec::new()),
            plan: BatchPlan::default(),
            plan_dl_gen: 0,
            uploaded_gen: 0,
            batch_rebuilds: 0,
            chart_ranges: Vec::new(),
            chart_tris: 0,
            chart_scratch: (Vec::new(), Vec::new()),
            fence: 0,
            aux_alloc_gen: 0,
            backdrop_copy_count: 0,
            kawase_pass_count: 0,
            partial_scissor_frames: 0,
            full_render_frames: 0,
        }
    }

    pub(crate) fn build_with_context(
        ctx: Result<Arc<SharedD3d12Context>, RenderError>,
        make_target: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &mut DescriptorTable,
        ) -> Result<
            (
                Option<Box<dyn D3d12Presenter>>,
                Option<(u32, u32, u32, u32)>,
            ),
            RenderError,
        >,
    ) -> Result<Self, RenderError> {
        let ctx = ctx?;
        let mut descriptors = DescriptorTable::new(&ctx.device);
        let (presenter, offscreen_spec) = make_target(&ctx, &mut descriptors)?;
        Ok(Self::from_context(
            ctx,
            presenter,
            offscreen_spec,
            descriptors,
        ))
    }

    pub fn new_headless(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError> {
        let (w, h) = (w.max(1), h.max(1));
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
        let aw = active_w.max(1);
        let ah = active_h.max(1);
        let cw = cap_w.max(aw);
        let ch = cap_h.max(ah);
        Self::build_with_context(acquire_shared_context(mode), &mut |_, _| {
            Ok((None, Some((cw, ch, aw, ah))))
        })
    }

    pub(crate) fn new_for_win32_window(
        hwnd: HWND,
        size: LogicalSize,
        scale: ScaleFactor,
        mode: BackendMode,
        direct_flip: bool,
    ) -> Result<Self, RenderError> {
        let dpr = scale.value().max(1.0);
        let pw = (size.width.0 * dpr).round().max(1.0) as u32;
        let ph = (size.height.0 * dpr).round().max(1.0) as u32;
        Self::build_with_context(acquire_shared_context(mode), &mut |ctx, descriptors| {
            let pres: Box<dyn D3d12Presenter> = if direct_flip {
                Box::new(DirectFlipHwndPresenter::new(
                    ctx,
                    descriptors,
                    hwnd,
                    pw,
                    ph,
                )?)
            } else {
                Box::new(DCompSwapChainPresenter::new(
                    ctx,
                    descriptors,
                    hwnd,
                    pw,
                    ph,
                )?)
            };
            Ok((Some(pres), None))
        })
    }

    #[cfg(test)]
    pub(crate) fn new_with_presenter(
        mode: BackendMode,
        make_presenter: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &mut DescriptorTable,
        ) -> Result<Box<dyn D3d12Presenter>, RenderError>,
    ) -> Result<Self, RenderError> {
        Self::build_with_context(acquire_shared_context(mode), &mut |ctx, descriptors| {
            let pres = make_presenter(ctx, descriptors)?;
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
        }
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

    pub fn last_gpu_time_us(&self) -> f64 {
        self.ring.last_gpu_time_us()
    }

    pub fn partial_scissor_frames(&self) -> u64 {
        self.partial_scissor_frames
    }

    pub fn full_render_frames(&self) -> u64 {
        self.full_render_frames
    }

    #[cfg(test)]
    pub(crate) fn surface_capacity_dimensions(&self) -> Option<(u32, u32)> {
        self.presenter.as_ref().map(|p| p.capacity_dimensions())
    }

    pub fn swapchain_recreate_count(&self) -> u64 {
        self.presenter
            .as_ref()
            .map_or(0, |p| p.swapchain_recreate_count())
    }

    pub fn resize_buffers_count(&self) -> u64 {
        self.presenter
            .as_ref()
            .map_or(0, |p| p.resize_buffers_count())
    }

    pub fn dirty_present_count(&self) -> u64 {
        self.presenter
            .as_ref()
            .map_or(0, |p| p.dirty_present_count())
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

    #[cfg(test)]
    pub(crate) fn kawase_pass_count(&self) -> u64 {
        self.kawase_pass_count
    }

    #[cfg(test)]
    pub(crate) fn backdrop_capacity(&self) -> Option<(u32, u32)> {
        self.backdrop.as_ref().map(|b| b.cap)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if self
            .presenter
            .as_ref()
            .is_some_and(|p| p.will_reconfigure_on_resize(width, height))
        {
            self.ring.drain(self.ctx.timestamp_freq);
        }
        if let Some(pres) = self.presenter.as_mut()
            && let Ok(changed) = pres.resize(&self.ctx.device, &self.descriptors, width, height)
            && changed
        {
            self.damage_tracker.invalidate_all();
        }
    }

    pub fn trim_idle_resources(&mut self) {
        self.ring.drain(self.ctx.timestamp_freq);
        let active = self.presenter.as_ref().map_or_else(
            || self.offscreen.as_ref().map_or((1, 1), |o| o.active),
            |p| p.active_dimensions(),
        );
        if let Some(pres) = self.presenter.as_mut()
            && let Ok(true) = pres.trim_capacity(&self.ctx.device, &self.descriptors)
        {
            self.damage_tracker.invalidate_all();
        }
        let target = quantize_aux_capacity(active, (0, 0));
        if let Some(bd) = self.backdrop.as_ref()
            && should_trim_capacity(bd.cap, target, AUX_TARGET_QUANTUM)
            && let Some(old) = self.backdrop.take()
        {
            for t in old.targets {
                self.descriptors.free_rtv(t.rtv_slot);
                self.descriptors.free_persistent_srv(t.srv_slot);
            }
        }
        if !self.layers.2.is_empty()
            && should_trim_capacity((self.layers.0, self.layers.1), target, AUX_TARGET_QUANTUM)
        {
            let (_, _, old_layers) = std::mem::take(&mut self.layers);
            for l in old_layers {
                self.descriptors.free_rtv(l.rtv_slot);
                self.descriptors.free_persistent_srv(l.srv_slot);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn readback_full_target(&mut self) -> Result<RgbaImage, RenderError> {
        let (res, cw, ch) = {
            let off = self
                .offscreen
                .as_ref()
                .ok_or_else(|| RenderError::Readback("no offscreen target".into()))?;
            (off.tex.resource.clone(), off.cap.0, off.cap.1)
        };
        self.readback_texture_region(&res, cw, ch)
    }

    fn readback_texture_region(
        &mut self,
        tex: &ID3D12Resource,
        width: u32,
        height: u32,
    ) -> Result<RgbaImage, RenderError> {
        let (w, h) = (width.max(1), height.max(1));
        let unpadded = w * 4;
        let row_pitch = unpadded.div_ceil(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT)
            * D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
        let total = row_pitch as u64 * h as u64;
        let readback = create_committed_buffer(
            &self.ctx.device,
            &self.tracker,
            total,
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                Width: w,
                Height: h,
                Depth: 1,
                RowPitch: row_pitch,
            },
        };
        let _slot = self.ring.begin_frame(self.ctx.timestamp_freq);
        let cmd = self.ring.cmd_list.clone();
        transition_resource(
            &cmd,
            tex,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        copy_texture_to_readback(&cmd, &readback.resource, footprint, tex, w, h);
        transition_resource(
            &cmd,
            tex,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        self.ring.end_and_submit(&self.ctx.queue);
        self.ring.drain(self.ctx.timestamp_freq);
        let mut ptr: *mut c_void = std::ptr::null_mut();
        unsafe { readback.resource.Map(0, None, Some(&mut ptr)) }.expect("map readback buffer");
        let mapped = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), total as usize) };
        let (u, p) = (unpadded as usize, row_pitch as usize);
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        for r in 0..h as usize {
            pixels[r * u..(r + 1) * u].copy_from_slice(&mapped[r * p..r * p + u]);
        }
        unsafe { readback.resource.Unmap(0, None) };
        for px in pixels.as_chunks_mut::<4>().0 {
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

    fn sync_atlas(&mut self, slot: usize, atlas: &mut GlyphAtlas) -> u64 {
        if self.atlas_seq == atlas.current_seq() && self.atlas_pages.len() == atlas.page_count() {
            return 0;
        }
        let (mut uploaded, sz) = (0u64, atlas.page_size() as u32);
        let mut full_pages = vec![false; atlas.page_count()];
        let inc_ok = atlas.dirty_since(self.atlas_seq).is_some();
        let cmd = self.ring.cmd_list.clone();
        for (idx, full) in full_pages.iter_mut().enumerate() {
            let (kind, s, ep, rev, px) = atlas.page_info(idx as u16).expect("valid atlas page");
            let fmt = match kind {
                AtlasKind::Mask => DXGI_FORMAT_R8G8B8A8_UNORM,
                AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            };
            let need_new = idx >= self.atlas_pages.len() || self.atlas_pages[idx].kind != kind;
            if need_new {
                let tex = create_committed_texture2d(
                    &self.ctx.device,
                    &self.tracker,
                    sz,
                    sz,
                    fmt,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                );
                let srv_slot = if idx < self.atlas_pages.len() {
                    let prev_slot = self.atlas_pages[idx].srv_slot;
                    let old_page = std::mem::replace(
                        &mut self.atlas_pages[idx],
                        AtlasPageGpu {
                            tex,
                            srv_slot: prev_slot,
                            kind,
                            epoch: 0,
                            rev: 0,
                        },
                    );
                    self.ring.slots[slot].retired.push(old_page.tex);
                    prev_slot
                } else {
                    let srv_slot = self.descriptors.alloc_persistent_srv();
                    self.atlas_pages.push(AtlasPageGpu {
                        tex,
                        srv_slot,
                        kind,
                        epoch: 0,
                        rev: 0,
                    });
                    srv_slot
                };
                self.descriptors.write_tex2d_srv(
                    &self.ctx.device,
                    srv_slot,
                    &self.atlas_pages[idx].tex.resource,
                    fmt,
                );
            }
            let p = &mut self.atlas_pages[idx];
            if need_new || p.epoch != ep || (!inc_ok && p.rev != rev) {
                let frame_slot = &mut self.ring.slots[slot];
                let (src, fp) = frame_slot.upload.alloc_rgba8_upload(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired,
                    s as u32,
                    s as u32,
                    fmt,
                    px,
                );
                if !need_new {
                    transition_resource(
                        &cmd,
                        &p.tex.resource,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    );
                }
                copy_upload_to_texture(&cmd, &p.tex.resource, 0, 0, &src, fp);
                transition_resource(
                    &cmd,
                    &p.tex.resource,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
                p.epoch = ep;
                uploaded += px.len() as u64;
                *full = true;
            }
            p.rev = rev;
        }
        if let Some(rects) = atlas.dirty_since(self.atlas_seq) {
            for r in rects {
                let i = r.page as usize;
                if !full_pages[i]
                    && let Some(p) = self.atlas_pages.get(i)
                    && p.epoch == r.epoch
                    && r.width > 0
                    && r.height > 0
                {
                    let fmt = match p.kind {
                        AtlasKind::Mask => DXGI_FORMAT_R8G8B8A8_UNORM,
                        AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    };
                    let frame_slot = &mut self.ring.slots[slot];
                    let (src, fp) = frame_slot.upload.alloc_rgba8_upload(
                        &self.ctx.device,
                        &self.tracker,
                        &mut frame_slot.retired,
                        r.width as u32,
                        r.height as u32,
                        fmt,
                        &r.pixels,
                    );
                    transition_resource(
                        &cmd,
                        &p.tex.resource,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    );
                    copy_upload_to_texture(&cmd, &p.tex.resource, r.x as u32, r.y as u32, &src, fp);
                    transition_resource(
                        &cmd,
                        &p.tex.resource,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    );
                    uploaded += r.pixels.len() as u64;
                }
            }
        }
        self.atlas_seq = atlas.current_seq();
        uploaded
    }

    fn upload_charts(&mut self, slot: usize, dl: &DisplayList) {
        self.chart_ranges.clear();
        self.chart_tris = 0;
        self.chart_scratch.0.clear();
        self.chart_scratch.1.clear();
        let mut cmeta = Vec::with_capacity(dl.charts.len());
        for ch in &dl.charts {
            let (bv, fi, ic) = (
                self.chart_scratch.0.len() as i32,
                self.chart_scratch.1.len() as u32,
                ch.tess.indices.len() as u32,
            );
            self.chart_tris += ch.tess.indices.len() / 3;
            self.chart_scratch.0.extend_from_slice(&ch.tess.vertices);
            self.chart_scratch.1.extend_from_slice(&ch.tess.indices);
            cmeta.push([ch.clip_id, ch.motion_id, 0u32, 0u32]);
            self.chart_ranges.push((fi, ic, bv));
        }
        let cmd = self.ring.cmd_list.clone();
        let frame_slot = &mut self.ring.slots[slot];
        self.scene_bufs.chart_vb.upload_bytes(
            &self.ctx.device,
            &self.tracker,
            &self.descriptors,
            &cmd,
            &mut frame_slot.upload,
            &mut frame_slot.retired,
            bytemuck::cast_slice(&self.chart_scratch.0),
        );
        self.scene_bufs.chart_ib.upload_bytes(
            &self.ctx.device,
            &self.tracker,
            &self.descriptors,
            &cmd,
            &mut frame_slot.upload,
            &mut frame_slot.retired,
            bytemuck::cast_slice(&self.chart_scratch.1),
        );
        self.scene_bufs.chart_metas.upload_slice(
            &self.ctx.device,
            &self.tracker,
            &self.descriptors,
            &cmd,
            &mut frame_slot.upload,
            &mut frame_slot.retired,
            &cmeta,
        );
        self.scene_bufs.chart_glows.upload_slice(
            &self.ctx.device,
            &self.tracker,
            &self.descriptors,
            &cmd,
            &mut frame_slot.upload,
            &mut frame_slot.retired,
            &dl.chart_glows,
        );
    }

    fn upload_images(&mut self, slot: usize, dl: &DisplayList) {
        if self.image_cache.len() > 512 {
            let drained: Vec<_> = self.image_cache.drain().collect();
            for (_, (tex, srv)) in drained {
                self.ring.slots[slot].retired.push(tex);
                self.descriptors.free_persistent_srv(srv);
            }
        }
        let cmd = self.ring.cmd_list.clone();
        self.image_keys.clear();
        for (rid, img) in &dl.images {
            let need = (img.width as usize)
                .saturating_mul(img.height as usize)
                .saturating_mul(4);
            if need == 0 || img.pixels.len() < need {
                self.image_keys.push(None);
                continue;
            }
            let key = (*rid, img.width, img.height);
            if !self.image_cache.contains_key(&key) {
                let tex = create_committed_texture2d(
                    &self.ctx.device,
                    &self.tracker,
                    img.width,
                    img.height,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                );
                let srv = self.descriptors.alloc_persistent_srv();
                self.descriptors.write_tex2d_srv(
                    &self.ctx.device,
                    srv,
                    &tex.resource,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                );
                let frame_slot = &mut self.ring.slots[slot];
                let (src, fp) = frame_slot.upload.alloc_rgba8_upload(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired,
                    img.width,
                    img.height,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    &img.pixels[..need],
                );
                copy_upload_to_texture(&cmd, &tex.resource, 0, 0, &src, fp);
                transition_resource(
                    &cmd,
                    &tex.resource,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
                self.image_cache.insert(key, (tex, srv));
            }
            self.image_keys.push(Some(key));
        }
    }

    fn ensure_aux_targets(
        &mut self,
        slot: usize,
        tw: u32,
        th: u32,
        has_bd: bool,
        batches: &[RenderBatch],
    ) {
        if has_bd {
            let cur_cap = self.backdrop.as_ref().map_or((0, 0), |t| t.cap);
            let (cw, ch) = quantize_aux_capacity((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                if let Some(old) = self.backdrop.take() {
                    for t in old.targets {
                        self.ring.slots[slot].retired.push(t.tex);
                        self.descriptors.free_rtv(t.rtv_slot);
                        self.descriptors.free_persistent_srv(t.srv_slot);
                    }
                }
                let mk = |w: u32, h: u32, d: &mut DescriptorTable| -> AuxTexture {
                    let tex = create_committed_texture2d(
                        &self.ctx.device,
                        &self.tracker,
                        w,
                        h,
                        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        None,
                    );
                    let rtv_slot = d.alloc_rtv();
                    let srv_slot = d.alloc_persistent_srv();
                    d.write_rtv(
                        &self.ctx.device,
                        rtv_slot,
                        &tex.resource,
                        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    );
                    d.write_tex2d_srv(
                        &self.ctx.device,
                        srv_slot,
                        &tex.resource,
                        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    );
                    AuxTexture {
                        tex,
                        rtv_slot,
                        srv_slot,
                    }
                };
                let targets = [
                    mk(cw, ch, &mut self.descriptors),
                    mk((cw / 2).max(1), (ch / 2).max(1), &mut self.descriptors),
                    mk((cw / 4).max(1), (ch / 4).max(1), &mut self.descriptors),
                ];
                self.backdrop = Some(BackdropTargets {
                    cap: (cw, ch),
                    targets,
                });
                self.aux_alloc_gen += 1;
            }
        }
        let mut md = 0usize;
        batches.iter().fold(0usize, |d, b| {
            let n = match b {
                RenderBatch::PushLayer { .. } => d + 1,
                RenderBatch::PopLayer => d.saturating_sub(1),
                _ => d,
            };
            md = md.max(n);
            n
        });
        if md > 0 {
            let cur_cap = (self.layers.0, self.layers.1);
            let (cw, ch) = quantize_aux_capacity((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                let (_, _, old_layers) = std::mem::replace(&mut self.layers, (cw, ch, Vec::new()));
                for l in old_layers {
                    self.ring.slots[slot].retired.push(l.tex);
                    self.descriptors.free_rtv(l.rtv_slot);
                    self.descriptors.free_persistent_srv(l.srv_slot);
                }
            }
            while self.layers.2.len() < md {
                let tex = create_committed_texture2d(
                    &self.ctx.device,
                    &self.tracker,
                    cw,
                    ch,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    Some([0.0; 4]),
                );
                let rtv_slot = self.descriptors.alloc_rtv();
                let srv_slot = self.descriptors.alloc_persistent_srv();
                self.descriptors.write_rtv(
                    &self.ctx.device,
                    rtv_slot,
                    &tex.resource,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                );
                self.descriptors.write_tex2d_srv(
                    &self.ctx.device,
                    srv_slot,
                    &tex.resource,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                );
                self.layers.2.push(AuxTexture {
                    tex,
                    rtv_slot,
                    srv_slot,
                });
                self.aux_alloc_gen += 1;
            }
        }
    }

    fn render_impl(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
        motion_only: bool,
    ) -> Result<RenderStats, RenderError> {
        let t0 = Instant::now();
        let req_damage = self.pending_damage.take();
        let (target_res, target_rtv, target_cap, active_vp, bb_idx, is_swapchain) =
            match self.presenter.as_mut() {
                Some(pres) => match pres.acquire(&self.descriptors) {
                    PresentAcquire::Ready(frame) => {
                        let active = pres.active_dimensions();
                        (
                            frame.resource,
                            frame.rtv,
                            frame.cap,
                            active,
                            frame.back_buffer_index,
                            true,
                        )
                    }
                    PresentAcquire::Skip => {
                        return Ok(RenderStats {
                            backend_name: self.ctx.backend_label,
                            skipped: true,
                            ..Default::default()
                        });
                    }
                    #[cfg(test)]
                    PresentAcquire::DeviceLost(msg) => {
                        return Err(RenderError::Surface(msg.into()));
                    }
                },
                None => {
                    let (w, h) = (dl.viewport_px[0].max(1), dl.viewport_px[1].max(1));
                    let cur_cap = self.offscreen.as_ref().map_or((0, 0), |o| o.cap);
                    if w > cur_cap.0 || h > cur_cap.1 {
                        self.ring.drain(self.ctx.timestamp_freq);
                        let old = self.offscreen.take().expect("headless offscreen");
                        self.descriptors.free_rtv(old.rtv_slot);
                        self.offscreen = Some(make_offscreen(
                            &self.ctx.device,
                            &self.tracker,
                            &mut self.descriptors,
                            w,
                            h,
                            w,
                            h,
                        ));
                        self.damage_tracker.invalidate_all();
                    } else if let Some(off) = self.offscreen.as_mut()
                        && off.active != (w, h)
                    {
                        off.active = (w, h);
                        self.damage_tracker.invalidate_all();
                    }
                    let off = self.offscreen.as_ref().expect("headless offscreen");
                    (
                        off.tex.resource.clone(),
                        self.descriptors.rtv_cpu(off.rtv_slot),
                        off.cap,
                        off.active,
                        0,
                        false,
                    )
                }
            };
        let can_reuse = motion_only && self.plan_dl_gen == dl.generation && dl.generation != 0;
        if !can_reuse {
            self.plan.rebuild(dl, Some(motion));
            self.plan_dl_gen = dl.generation;
            self.batch_rebuilds += 1;
        }
        let has_layers = self
            .plan
            .batches
            .iter()
            .any(|b| matches!(b, RenderBatch::PushLayer { .. }));
        let has_animated_shadow = self
            .plan
            .quads
            .iter()
            .any(|q| q.meta[2] != 0 && q.border_shadow[1][3] > 0.0001);
        let effective_req_dmg = if has_layers || has_animated_shadow {
            None
        } else {
            req_damage
        };
        self.damage_tracker.record_frame_damage(effective_req_dmg);
        let root_vp = (
            dl.viewport_px[0].max(1).min(active_vp.0).min(target_cap.0),
            dl.viewport_px[1].max(1).min(active_vp.1).min(target_cap.1),
        );
        let mut scissor_rect = self.damage_tracker.render_rect_for(bb_idx, root_vp);
        if let Some(mut r) = scissor_rect
            && !dl.backdrop_blurs.is_empty()
        {
            for bd in &dl.backdrop_blurs {
                let pad = (bd.blur_px * 2.5).ceil().max(16.0);
                if rect_u32_overlaps_f32_padded(r, bd.rect, pad) {
                    r = expand_u32_rect_for_f32(r, bd.rect, pad, root_vp);
                }
            }
            let area = r[2] as u64 * r[3] as u64;
            let total = root_vp.0 as u64 * root_vp.1 as u64;
            scissor_rect = (area.saturating_mul(4) < total.saturating_mul(3)).then_some(r);
        }

        let slot = self.ring.begin_frame(self.ctx.timestamp_freq);
        self.descriptors.reset_transient_srv(slot);
        let cmd = self.ring.cmd_list.clone();

        if !self.fallback_initialized {
            let frame_slot = &mut self.ring.slots[slot];
            let (src, fp) = frame_slot.upload.alloc_rgba8_upload(
                &self.ctx.device,
                &self.tracker,
                &mut frame_slot.retired,
                1,
                1,
                fallback_rgba8_format(),
                &[0u8; 4],
            );
            copy_upload_to_texture(&cmd, &self.fallback_tex.0.resource, 0, 0, &src, fp);
            transition_resource(
                &cmd,
                &self.fallback_tex.0.resource,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
            self.fallback_initialized = true;
        }

        let upload_bytes = if motion_only {
            0
        } else {
            self.sync_atlas(slot, atlas)
        };

        let motions_srv = {
            let frame_slot = &mut self.ring.slots[slot];
            let data = motion.slots();
            let (res, first, count) = frame_slot.upload.alloc_structured(
                &self.ctx.device,
                &self.tracker,
                &mut frame_slot.retired,
                data,
            );
            let srv = self.descriptors.alloc_transient_srv(slot);
            self.descriptors.write_structured_srv(
                &self.ctx.device,
                srv,
                &res,
                first,
                count,
                size_of::<GpuMotionSlot>() as u32,
            );
            srv
        };

        let ambient_srv = dl.ambient_backdrop.map(|amb| {
            let frame_slot = &mut self.ring.slots[slot];
            let (res, first, count) = frame_slot.upload.alloc_structured(
                &self.ctx.device,
                &self.tracker,
                &mut frame_slot.retired,
                &[amb],
            );
            let srv = self.descriptors.alloc_transient_srv(slot);
            self.descriptors.write_structured_srv(
                &self.ctx.device,
                srv,
                &res,
                first,
                count,
                size_of::<crate::scene::GpuAmbientBackdrop>() as u32,
            );
            srv
        });

        if !(can_reuse && self.uploaded_gen == dl.generation && dl.generation != 0) {
            let frame_slot = &mut self.ring.slots[slot];
            self.scene_bufs.clips.upload_slice(
                &self.ctx.device,
                &self.tracker,
                &self.descriptors,
                &cmd,
                &mut frame_slot.upload,
                &mut frame_slot.retired,
                &dl.clips,
            );
            self.scene_bufs.quads.upload_slice(
                &self.ctx.device,
                &self.tracker,
                &self.descriptors,
                &cmd,
                &mut frame_slot.upload,
                &mut frame_slot.retired,
                &self.plan.quads,
            );
            self.scene_bufs.tex_quads.upload_slice(
                &self.ctx.device,
                &self.tracker,
                &self.descriptors,
                &cmd,
                &mut frame_slot.upload,
                &mut frame_slot.retired,
                &self.plan.tex_quads,
            );
            self.upload_charts(slot, dl);
            self.upload_images(slot, dl);
            self.uploaded_gen = dl.generation;
        }

        let (tw, th) = (dl.viewport_px[0].max(1), dl.viewport_px[1].max(1));
        let mut max_bd_slots = 0usize;
        for b in &self.plan.batches {
            match b {
                RenderBatch::PushLayer { .. } => max_bd_slots += 1,
                RenderBatch::BackdropBlur(_) => max_bd_slots += 3,
                _ => {}
            }
        }
        let (bd_srv, bd_ptr) = if max_bd_slots > 0 {
            let frame_slot = &mut self.ring.slots[slot];
            let (res, first, ptr) = frame_slot.upload.reserve_structured::<BackdropUniform>(
                &self.ctx.device,
                &self.tracker,
                &mut frame_slot.retired,
                max_bd_slots,
            );
            let srv = self.descriptors.alloc_transient_srv(slot);
            self.descriptors.write_structured_srv(
                &self.ctx.device,
                srv,
                &res,
                first,
                max_bd_slots as u32,
                size_of::<BackdropUniform>() as u32,
            );
            (srv, ptr)
        } else {
            (0, std::ptr::null_mut())
        };
        let mut bd_cursor = 0u32;

        let plan_batches: Vec<RenderBatch> = self.plan.batches.clone();
        self.ensure_aux_targets(slot, tw, th, !dl.backdrop_blurs.is_empty(), &plan_batches);

        if is_swapchain {
            transition_resource(
                &cmd,
                &target_res,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
        }

        unsafe {
            cmd.SetDescriptorHeaps(&[Some(self.descriptors.srv_heap().clone())]);
            cmd.SetGraphicsRootSignature(&self.ctx.root_sig);
            cmd.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        }

        let (vp_w, vp_h) = (tw as f32, th as f32);
        let base_rc = RootConstants {
            viewport: [vp_w, vp_h],
            inv_viewport: [1.0 / vp_w, 1.0 / vp_h],
            clips_idx: self.scene_bufs.clips.srv_slot.expect("clips srv"),
            motions_idx: motions_srv,
            data_idx: 0,
            tex_idx: 0,
            extra_idx: 0,
            base_instance: 0,
            pad0: 0,
            pad1: 0,
        };
        set_root_constants(&cmd, &base_rc);

        let clear_premul = dl.clear_color.to_premul_linear();
        let root_needs_full_clear = target_cap.0 > root_vp.0 || target_cap.1 > root_vp.1;
        let layer_vp = (tw.min(self.layers.0.max(1)), th.min(self.layers.1.max(1)));
        let (mut lstack, mut cleared, mut cur) = (Vec::<(usize, f32)>::new(), false, 0usize);
        let mut bd_cache: Option<BackdropSnapshotState> = None;

        if scissor_rect.is_some() {
            self.partial_scissor_frames += 1;
        } else {
            self.full_render_frames += 1;
        }

        let bind_root = |s: &Self, cmd: &ID3D12GraphicsCommandList, cl: &mut bool| {
            bind_render_target(cmd, target_rtv, root_vp, scissor_rect);
            if !*cl {
                *cl = true;
                if let Some([dx, dy, dw, dh]) = scissor_rect {
                    if ambient_srv.is_none() {
                        let rect = RECT {
                            left: dx as i32,
                            top: dy as i32,
                            right: (dx + dw) as i32,
                            bottom: (dy + dh) as i32,
                        };
                        unsafe {
                            cmd.ClearRenderTargetView(target_rtv, &clear_premul, Some(&[rect]));
                        }
                    }
                } else if ambient_srv.is_none() || root_needs_full_clear {
                    unsafe {
                        cmd.ClearRenderTargetView(target_rtv, &clear_premul, None);
                    }
                }
                if let Some(amb_idx) = ambient_srv {
                    unsafe {
                        cmd.SetPipelineState(&s.ctx.psos[P_AMBIENT]);
                        cmd.SetGraphicsRoot32BitConstant(0, amb_idx, 6);
                        cmd.DrawInstanced(3, 1, 0, 0);
                    }
                }
            }
        };

        while cur < plan_batches.len() {
            match plan_batches[cur] {
                RenderBatch::PushLayer {
                    opacity, motion_id, ..
                } => {
                    bd_cache = None;
                    let op = if motion_id != 0 {
                        (opacity * motion.get(motion_id).opacity()).clamp(0.0, 1.0)
                    } else {
                        opacity
                    };
                    if op <= 0.0001 {
                        let mut depth = 1usize;
                        cur += 1;
                        while cur < plan_batches.len() && depth > 0 {
                            match plan_batches[cur] {
                                RenderBatch::PushLayer { .. } => depth += 1,
                                RenderBatch::PopLayer => depth -= 1,
                                _ => {}
                            }
                            cur += 1;
                        }
                        continue;
                    }
                    let lslot = lstack.len();
                    let layer = &self.layers.2[lslot];
                    transition_resource(
                        &cmd,
                        &layer.tex.resource,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    );
                    let rtv = self.descriptors.rtv_cpu(layer.rtv_slot);
                    unsafe {
                        cmd.ClearRenderTargetView(rtv, &[0.0; 4], None);
                    }
                    lstack.push((lslot, op));
                    cur += 1;
                }
                RenderBatch::PopLayer => {
                    bd_cache = None;
                    if let Some((lslot, op)) = lstack.pop() {
                        let layer = &self.layers.2[lslot];
                        transition_resource(
                            &cmd,
                            &layer.tex.resource,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        );
                        let (uv_scale, uv_min, uv_max) =
                            uv_subregion_params(layer_vp, (self.layers.0, self.layers.1));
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
                        let u_idx = bd_cursor;
                        bd_cursor += 1;
                        unsafe {
                            std::ptr::write(bd_ptr.add(u_idx as usize), u);
                        }
                        if let Some(&(parent_slot, _)) = lstack.last() {
                            let parent_rtv = self
                                .descriptors
                                .rtv_cpu(self.layers.2[parent_slot].rtv_slot);
                            bind_render_target(&cmd, parent_rtv, layer_vp, None);
                        } else {
                            bind_root(self, &cmd, &mut cleared);
                        }
                        unsafe {
                            cmd.SetPipelineState(&self.ctx.psos[P_LAYER]);
                            cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
                            cmd.SetGraphicsRoot32BitConstant(0, layer.srv_slot, 7);
                            cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
                            cmd.DrawInstanced(3, 1, 0, 0);
                        }
                    }
                    cur += 1;
                }
                RenderBatch::BackdropBlur(idx) => {
                    if lstack.is_empty() && !cleared {
                        bind_root(self, &cmd, &mut cleared);
                    }
                    if let Some(bd) = dl.backdrop_blurs.get(idx as usize) {
                        let target_slot = lstack.last().map(|&(i, _)| i);
                        let (active_vp, dst_scissor) = if target_slot.is_some() {
                            (layer_vp, None)
                        } else {
                            (root_vp, scissor_rect)
                        };
                        self.record_backdrop(
                            &cmd,
                            &target_res,
                            target_rtv,
                            target_cap,
                            target_slot,
                            lstack.len(),
                            active_vp,
                            dst_scissor,
                            bd,
                            bd_srv,
                            bd_ptr,
                            &mut bd_cursor,
                            &mut bd_cache,
                        );
                    }
                    cur += 1;
                }
                first => {
                    bd_cache = None;
                    if let Some(&(lslot, _)) = lstack.last() {
                        let rtv = self.descriptors.rtv_cpu(self.layers.2[lslot].rtv_slot);
                        bind_render_target(&cmd, rtv, layer_vp, None);
                    } else {
                        bind_root(self, &cmd, &mut cleared);
                    }
                    let mut next = Some(first);
                    while let Some(draw) = next.and_then(as_draw_batch) {
                        self.record_batch(&cmd, draw);
                        cur += 1;
                        next = plan_batches.get(cur).copied();
                    }
                }
            }
        }
        while let Some((lslot, op)) = lstack.pop() {
            let layer = &self.layers.2[lslot];
            transition_resource(
                &cmd,
                &layer.tex.resource,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
            let (uv_scale, uv_min, uv_max) =
                uv_subregion_params(layer_vp, (self.layers.0, self.layers.1));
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
            let u_idx = bd_cursor;
            bd_cursor += 1;
            unsafe {
                std::ptr::write(bd_ptr.add(u_idx as usize), u);
            }
            if let Some(&(parent_slot, _)) = lstack.last() {
                let parent_rtv = self
                    .descriptors
                    .rtv_cpu(self.layers.2[parent_slot].rtv_slot);
                bind_render_target(&cmd, parent_rtv, layer_vp, None);
            } else {
                bind_root(self, &cmd, &mut cleared);
            }
            unsafe {
                cmd.SetPipelineState(&self.ctx.psos[P_LAYER]);
                cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
                cmd.SetGraphicsRoot32BitConstant(0, layer.srv_slot, 7);
                cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
                cmd.DrawInstanced(3, 1, 0, 0);
            }
        }
        if !cleared {
            bind_root(self, &cmd, &mut cleared);
        }

        if is_swapchain {
            transition_resource(
                &cmd,
                &target_res,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            );
        }

        let _submitted_fv = self.ring.end_and_submit(&self.ctx.queue);

        if let Some(pres) = self.presenter.as_mut() {
            let present_dirty = if pres.supports_dirty_rect_present() {
                self.damage_tracker
                    .present_rect_for(effective_req_dmg, root_vp)
            } else {
                None
            };
            let presented = pres.present(present_dirty)?;
            if !presented {
                return Ok(RenderStats {
                    backend_name: self.ctx.backend_label,
                    skipped: true,
                    ..Default::default()
                });
            }
        }
        self.damage_tracker.mark_rendered(bb_idx);
        self.fence += 1;
        let mut stats = self.plan.stats(
            self.chart_tris,
            upload_bytes,
            t0.elapsed().as_micros() as u64,
            self.ctx.backend_label,
        );
        stats.draw_calls += usize::from(dl.ambient_backdrop.is_some());
        Ok(stats)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_backdrop(
        &mut self,
        cmd: &ID3D12GraphicsCommandList,
        root_res: &ID3D12Resource,
        root_rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
        root_cap: (u32, u32),
        target_slot: Option<usize>,
        target_depth: usize,
        active_vp: (u32, u32),
        dst_scissor: Option<[u32; 4]>,
        bd: &BackdropBlurItem,
        bd_srv: u32,
        bd_ptr: *mut BackdropUniform,
        bd_cursor: &mut u32,
        cache: &mut Option<BackdropSnapshotState>,
    ) {
        let (c0, at_w, at_h) = {
            let b = self.backdrop.as_ref().expect("backdrop target");
            let (w, h) = if target_slot.is_some() {
                (self.layers.0, self.layers.1)
            } else {
                root_cap
            };
            ((b.cap.0.max(1), b.cap.1.max(1)), w, h)
        };
        let c1 = ((c0.0 / 2).max(1), (c0.1 / 2).max(1));
        let c2 = ((c0.0 / 4).max(1), (c0.1 / 4).max(1));
        let a0 = (
            active_vp.0.min(at_w).min(c0.0).max(1),
            active_vp.1.min(at_h).min(c0.1).max(1),
        );
        let a1 = ((a0.0 / 2).max(1).min(c1.0), (a0.1 / 2).max(1).min(c1.1));
        let a2 = ((a0.0 / 4).max(1).min(c2.0), (a0.1 / 4).max(1).min(c2.1));
        let blur_pad = (bd.blur_px * 2.5).ceil().max(16.0);
        let can_reuse_snap = bd.motion_id == 0
            && cache.as_ref().is_some_and(|st| {
                st.target_depth == target_depth
                    && st.active_vp == a0
                    && !st
                        .composited_rects
                        .iter()
                        .any(|&prev| rects_overlap_padded(prev, bd.rect, blur_pad))
            });
        let can_reuse_blur = can_reuse_snap
            && cache.as_ref().is_some_and(|st| {
                st.blur_px.is_some_and(|prev_blur| {
                    (prev_blur - bd.blur_px).abs() <= 1e-3
                        && (prev_blur > 5.0) == (bd.blur_px > 5.0)
                })
            });
        if !can_reuse_snap {
            let src_res = target_slot.map_or(root_res, |i| &self.layers.2[i].tex.resource);
            let snap_res = &self.backdrop.as_ref().expect("backdrop").targets[0]
                .tex
                .resource;
            transition_resource(
                cmd,
                src_res,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            transition_resource(
                cmd,
                snap_res,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            copy_texture_subrect(cmd, snap_res, 0, 0, src_res, a0.0, a0.1);
            transition_resource(
                cmd,
                snap_res,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
            transition_resource(
                cmd,
                src_res,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            self.backdrop_copy_count += 1;
        }
        let off = (bd.blur_px * 0.28).clamp(0.6, 3.5);
        let use_quarter = bd.blur_px > 5.0;
        if !can_reuse_blur {
            let mut run_k = |src_idx: usize,
                             dst_idx: usize,
                             src_active: (u32, u32),
                             src_cap: (u32, u32),
                             dst_active: (u32, u32)| {
                let (uv_scale, uv_min, uv_max) = uv_subregion_params(src_active, src_cap);
                let u = BackdropUniform {
                    rect: [0.0; 4],
                    radii: [0.0; 4],
                    texel_offset: [off / src_cap.0 as f32, off / src_cap.1 as f32],
                    uv_scale,
                    uv_min,
                    uv_max,
                    clip_id: 0,
                    motion_id: 0,
                    pad0: 0,
                    pad1: 0,
                };
                let u_idx = *bd_cursor;
                *bd_cursor += 1;
                unsafe {
                    std::ptr::write(bd_ptr.add(u_idx as usize), u);
                }
                let bd_t = self.backdrop.as_ref().expect("backdrop");
                let src_srv = bd_t.targets[src_idx].srv_slot;
                let dst_tex = &bd_t.targets[dst_idx];
                let dst_rtv = self.descriptors.rtv_cpu(dst_tex.rtv_slot);
                transition_resource(
                    cmd,
                    &dst_tex.tex.resource,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
                bind_render_target(cmd, dst_rtv, dst_active, None);
                unsafe {
                    cmd.SetPipelineState(&self.ctx.psos[P_KAWASE_DOWN]);
                    cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
                    cmd.SetGraphicsRoot32BitConstant(0, src_srv, 7);
                    cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
                    cmd.DrawInstanced(3, 1, 0, 0);
                }
                transition_resource(
                    cmd,
                    &dst_tex.tex.resource,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
                self.kawase_pass_count += 1;
            };
            run_k(0, 1, a0, c0, a1);
            if use_quarter {
                run_k(1, 2, a1, c1, a2);
            }
        }
        let (final_idx, f_active, f_cap) = if use_quarter {
            (2usize, a2, c2)
        } else {
            (1usize, a1, c1)
        };
        let (uv_scale, uv_min, uv_max) = uv_subregion_params(f_active, f_cap);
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
        let u_idx = *bd_cursor;
        *bd_cursor += 1;
        unsafe {
            std::ptr::write(bd_ptr.add(u_idx as usize), u);
        }
        let dst_rtv = target_slot.map_or(root_rtv, |i| {
            self.descriptors.rtv_cpu(self.layers.2[i].rtv_slot)
        });
        let src_srv = self.backdrop.as_ref().expect("backdrop").targets[final_idx].srv_slot;
        bind_render_target(cmd, dst_rtv, a0, dst_scissor);
        unsafe {
            cmd.SetPipelineState(&self.ctx.psos[P_BD_COMP]);
            cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
            cmd.SetGraphicsRoot32BitConstant(0, src_srv, 7);
            cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
            cmd.DrawInstanced(6, 1, 0, 0);
        }
        if bd.motion_id != 0 {
            *cache = None;
        } else if can_reuse_snap {
            let st = cache.as_mut().expect("cached backdrop snapshot");
            st.blur_px = Some(bd.blur_px);
            st.composited_rects.push(bd.rect);
        } else {
            let mut rects = SmallVec::new();
            rects.push(bd.rect);
            *cache = Some(BackdropSnapshotState {
                target_depth,
                active_vp: a0,
                blur_px: Some(bd.blur_px),
                composited_rects: rects,
            });
        }
    }

    fn record_batch(&self, cmd: &ID3D12GraphicsCommandList, batch: DrawBatch) {
        match batch {
            DrawBatch::Quads { start, count } => {
                let q_srv = self.scene_bufs.quads.srv_slot.expect("quads srv");
                unsafe {
                    cmd.SetPipelineState(&self.ctx.psos[P_QUAD]);
                    cmd.SetGraphicsRoot32BitConstant(0, q_srv, 6);
                    cmd.SetGraphicsRoot32BitConstant(0, start, 9);
                    cmd.DrawInstanced(6, count, 0, 0);
                }
            }
            DrawBatch::TexQuads {
                start,
                count,
                source,
            } => {
                let tex_srv = match source {
                    TexSource::Atlas(p) => Some(
                        self.atlas_pages
                            .get(p as usize)
                            .map_or(self.fallback_tex.1, |x| x.srv_slot),
                    ),
                    TexSource::Image(i) => self.image_keys.get(i as usize).and_then(|k| {
                        k.and_then(|k| self.image_cache.get(&k).map(|&(_, srv)| srv))
                    }),
                };
                if let Some(t_srv) = tex_srv {
                    let tq_srv = self.scene_bufs.tex_quads.srv_slot.expect("tex_quads srv");
                    unsafe {
                        cmd.SetPipelineState(&self.ctx.psos[P_TEX]);
                        cmd.SetGraphicsRoot32BitConstant(0, tq_srv, 6);
                        cmd.SetGraphicsRoot32BitConstant(0, t_srv, 7);
                        cmd.SetGraphicsRoot32BitConstant(0, start, 9);
                        cmd.DrawInstanced(6, count, 0, 0);
                    }
                }
            }
            DrawBatch::Chart(idx) => {
                if let Some(&(fi, ic, bv)) = self.chart_ranges.get(idx as usize)
                    && ic > 0
                {
                    let cm_srv = self
                        .scene_bufs
                        .chart_metas
                        .srv_slot
                        .expect("chart_metas srv");
                    let vbv = D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: unsafe {
                            self.scene_bufs.chart_vb.buf.resource.GetGPUVirtualAddress()
                        },
                        SizeInBytes: self.scene_bufs.chart_vb.cap_bytes as u32,
                        StrideInBytes: size_of::<GpuChartVertex>() as u32,
                    };
                    let ibv = D3D12_INDEX_BUFFER_VIEW {
                        BufferLocation: unsafe {
                            self.scene_bufs.chart_ib.buf.resource.GetGPUVirtualAddress()
                        },
                        SizeInBytes: self.scene_bufs.chart_ib.cap_bytes as u32,
                        Format: DXGI_FORMAT_R32_UINT,
                    };
                    unsafe {
                        cmd.SetPipelineState(&self.ctx.psos[P_CHART]);
                        cmd.SetGraphicsRoot32BitConstant(0, cm_srv, 6);
                        cmd.SetGraphicsRoot32BitConstant(0, idx, 9);
                        cmd.IASetVertexBuffers(0, Some(&[vbv]));
                        cmd.IASetIndexBuffer(Some(&ibv));
                        cmd.DrawIndexedInstanced(ic, 1, fi, bv, 0);
                    }
                }
            }
            DrawBatch::ChartGlows { start, count } => {
                let cg_srv = self
                    .scene_bufs
                    .chart_glows
                    .srv_slot
                    .expect("chart_glows srv");
                unsafe {
                    cmd.SetPipelineState(&self.ctx.psos[P_CHART_GLOW]);
                    cmd.SetGraphicsRoot32BitConstant(0, cg_srv, 6);
                    cmd.SetGraphicsRoot32BitConstant(0, start, 9);
                    cmd.DrawInstanced(6, count, 0, 0);
                }
            }
        }
    }
}

impl Drop for D3d12Renderer {
    fn drop(&mut self) {
        self.ring.drain(self.ctx.timestamp_freq);
    }
}

impl RendererBackend for D3d12Renderer {
    fn backend_name(&self) -> &'static str {
        self.ctx.backend_label
    }

    fn completed_fence(&self) -> u64 {
        self.fence
    }

    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(dl, motion, atlas, false)
    }

    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(dl, motion, atlas, true)
    }

    fn set_frame_damage(&mut self, damage_px: Option<[u32; 4]>) {
        self.pending_damage = damage_px;
    }

    fn set_in_modal_loop(&mut self, in_modal: bool) {
        if let Some(pres) = self.presenter.as_mut() {
            pres.set_in_modal_loop(in_modal);
        }
    }

    fn resize_surface(&mut self, width: u32, height: u32) {
        self.resize(width, height);
    }

    fn trim_idle_resources(&mut self) {
        Self::trim_idle_resources(self);
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.presenter.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let (res, aw, ah) = {
            let off = self.offscreen.as_ref().expect("headless offscreen");
            (off.tex.resource.clone(), off.active.0, off.active.1)
        };
        self.readback_texture_region(&res, aw, ah)
    }
}

fn set_root_constants(cmd: &ID3D12GraphicsCommandList, rc: &RootConstants) {
    const _: () = assert!(size_of::<RootConstants>() == ROOT_CONSTANT_DWORDS as usize * 4);
    unsafe {
        cmd.SetGraphicsRoot32BitConstants(
            0,
            ROOT_CONSTANT_DWORDS,
            (rc as *const RootConstants).cast::<c_void>(),
            0,
        );
    }
}

fn bind_render_target(
    cmd: &ID3D12GraphicsCommandList,
    rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    vp: (u32, u32),
    scissor: Option<[u32; 4]>,
) {
    let (w, h) = (vp.0.max(1), vp.1.max(1));
    let viewport = D3D12_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: w as f32,
        Height: h as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };
    let rect = match scissor {
        Some([x, y, sw, sh]) => RECT {
            left: x as i32,
            top: y as i32,
            right: (x + sw) as i32,
            bottom: (y + sh) as i32,
        },
        None => RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        },
    };
    unsafe {
        cmd.OMSetRenderTargets(1, Some(&rtv), false, None);
        cmd.RSSetViewports(&[viewport]);
        cmd.RSSetScissorRects(&[rect]);
    }
}

fn make_offscreen(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    descriptors: &mut DescriptorTable,
    cap_w: u32,
    cap_h: u32,
    active_w: u32,
    active_h: u32,
) -> OffscreenTarget {
    let (cw, ch) = (cap_w.max(1), cap_h.max(1));
    let tex = create_committed_texture2d(
        device,
        tracker,
        cw,
        ch,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
        None,
    );
    let rtv_slot = descriptors.alloc_rtv();
    descriptors.write_rtv(
        device,
        rtv_slot,
        &tex.resource,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    );
    OffscreenTarget {
        tex,
        rtv_slot,
        cap: (cw, ch),
        active: (active_w.max(1).min(cw), active_h.max(1).min(ch)),
    }
}
