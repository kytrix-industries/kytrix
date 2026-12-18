use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::NonNull,
    sync::Mutex,
    time::{Duration, Instant},
};

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use wgpu::*;

use crate::{
    capacity::{
        AUX_TARGET_QUANTUM, BackendMode, MAX_IN_FLIGHT_FRAMES, device_init_err,
        quantize_aux_capacity, readback_err, select_adapter_mode, should_trim_capacity,
        surface_err,
    },
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    linux::{
        surface::{RenderSurface, WgpuSurface, acquire_with_recovery},
        wgpu_pass::{RenderPipelines, create_tex2d, extent2d, mk_buf, tex_copy_info},
    },
    packet::{
        AtlasSource, BatchPlan, FramePacket, GpuTelemetry, RenderDamage, RenderStats, RgbaImage,
    },
};

const IN_FLIGHT_WAIT_TIMEOUT: Duration = Duration::from_millis(500);
const SUBALLOC_MIN_BLOCK_BYTES: u64 = 8 * 1024 * 1024;
const SUBALLOC_MAX_BLOCK_BYTES: u64 = 32 * 1024 * 1024;

pub struct WgpuRenderer {
    offscreen: Option<(Texture, TextureView, u32, u32)>,
    pipelines: RenderPipelines,
    surface: Option<Box<dyn RenderSurface>>,
    plan: BatchPlan,
    plan_dl_gen: u64,
    batch_rebuilds: u64,
    fence: u64,
    in_flight: VecDeque<SubmissionIndex>,
    max_observed_in_flight: usize,
    backend_label: &'static str,
    queue: Queue,
    device: Device,
}

static HEADLESS_DEVICES: Mutex<[Option<(Device, Queue, &'static str)>; 3]> =
    Mutex::new([None, None, None]);

impl WgpuRenderer {
    pub(crate) fn from_device(
        device: Device,
        queue: Queue,
        backend_label: &'static str,
        surface: Option<Box<dyn RenderSurface>>,
        off: Option<(u32, u32)>,
    ) -> Self {
        let format = surface
            .as_ref()
            .map_or(TextureFormat::Rgba8UnormSrgb, |s| s.format());
        assert!(
            format.has_srgb_suffix(),
            "WgpuRenderer requires an sRGB render target format, got {format:?}"
        );
        let pipelines = RenderPipelines::new(&device, &queue, format);
        Self {
            offscreen: off.map(|(w, h)| make_offscreen(&device, w, h, w, h, format)),
            device,
            queue,
            surface,
            pipelines,
            plan: BatchPlan::default(),
            plan_dl_gen: 0,
            batch_rebuilds: 0,
            fence: 0,
            in_flight: VecDeque::with_capacity(MAX_IN_FLIGHT_FRAMES),
            max_observed_in_flight: 0,
            backend_label,
        }
    }

    fn request_device(adapter: &Adapter) -> Result<(Device, Queue, &'static str), RenderError> {
        pollster::block_on(adapter.request_device(&DeviceDescriptor {
            label: None,
            required_features: Features::empty(),
            required_limits: Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: MemoryHints::Manual {
                suballocated_device_memory_block_size: SUBALLOC_MIN_BLOCK_BYTES
                    ..SUBALLOC_MAX_BLOCK_BYTES,
            },
            ..Default::default()
        }))
        .map_err(device_init_err)
        .map(|(device, queue)| (device, queue, backend_label(adapter.get_info().backend)))
    }

    pub(crate) fn acquire_headless_device(
        mode: BackendMode,
    ) -> Result<(Device, Queue, &'static str), RenderError> {
        let slot = mode as usize;
        let mut g = HEADLESS_DEVICES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = &g[slot] {
            Ok(c.clone())
        } else {
            request_headless_device(mode).inspect(|dev| {
                g[slot] = Some(dev.clone());
            })
        }
    }

    pub fn new_headless(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError> {
        Self::acquire_headless_device(mode).map(|(device, queue, label)| {
            Self::from_device(device, queue, label, None, Some((w, h)))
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
        Self::acquire_headless_device(mode).map(|(device, queue, label)| {
            let mut r = Self::from_device(device, queue, label, None, None);
            let cw = cap_w.max(active_w).max(1);
            let ch = cap_h.max(active_h).max(1);
            r.offscreen = Some(make_offscreen(
                &r.device,
                cw,
                ch,
                active_w.max(1),
                active_h.max(1),
                r.pipelines.format,
            ));
            r
        })
    }

    pub fn new_for_wayland_handles(
        display_ptr: NonNull<c_void>,
        surface_ptr: NonNull<c_void>,
        width_px: u32,
        height_px: u32,
        mode: BackendMode,
        low_lat: bool,
    ) -> Result<Self, RenderError> {
        let raw_display_handle = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_ptr));
        let raw_window_handle = RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_ptr));
        new_for_raw_handles_with_backends(
            raw_display_handle,
            raw_window_handle,
            width_px.max(1),
            height_px.max(1),
            mode,
            low_lat,
            &[Backends::all()],
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_surface(
        mode: BackendMode,
        make_surface: impl FnOnce(&Device) -> Box<dyn RenderSurface>,
    ) -> Result<Self, RenderError> {
        Self::acquire_headless_device(mode).map(|(device, queue, label)| {
            let surface = make_surface(&device);
            Self::from_device(device, queue, label, Some(surface), None)
        })
    }

    #[cfg(test)]
    pub(crate) fn aux_alloc_generation(&self) -> u64 {
        self.pipelines.aux_alloc_generation()
    }

    #[cfg(test)]
    pub(crate) fn layer_ubo_alloc_generation(&self) -> u64 {
        self.pipelines.layer_ubo_alloc_generation()
    }

    #[cfg(test)]
    pub(crate) fn backdrop_copy_count(&self) -> u64 {
        self.pipelines.backdrop_copy_count()
    }

    pub fn kawase_pass_count(&self) -> u64 {
        self.pipelines.kawase_pass_count()
    }

    #[cfg(test)]
    pub(crate) fn backdrop_capacity(&self) -> Option<(u32, u32)> {
        self.pipelines.backdrop_capacity()
    }

    #[cfg(test)]
    pub(crate) fn max_observed_in_flight(&self) -> usize {
        self.max_observed_in_flight
    }

    #[cfg(test)]
    pub(crate) fn allocator_report(&self) -> Option<AllocatorReport> {
        self.device.generate_allocator_report()
    }

    #[cfg(test)]
    pub(crate) fn readback_full_target(&self) -> Result<RgbaImage, RenderError> {
        let off = self
            .offscreen
            .as_ref()
            .ok_or_else(|| RenderError::Readback("no offscreen target".into()))?;
        readback_texture_region(
            &self.device,
            &self.queue,
            &off.0,
            off.0.width(),
            off.0.height(),
        )
    }

    pub fn batch_rebuilds(&self) -> u64 {
        self.batch_rebuilds
    }

    pub fn gpu_telemetry(&self) -> GpuTelemetry {
        GpuTelemetry::default()
    }

    fn drain_in_flight(&mut self) {
        let last = self.in_flight.back().cloned();
        self.in_flight.clear();
        if let Some(idx) = last {
            let _ = self.device.poll(PollType::Wait {
                submission_index: Some(idx),
                timeout: Some(IN_FLIGHT_WAIT_TIMEOUT),
            });
        } else {
            let _ = self.device.poll(PollType::Poll);
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if self
            .surface
            .as_ref()
            .is_some_and(|surf| surf.will_reconfigure_on_resize(w, h))
        {
            self.drain_in_flight();
        }
        if let Some(surf) = self.surface.as_mut() {
            surf.resize(&self.device, w, h);
        }
    }

    pub fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        self.drain_in_flight();
        let active = self.surface.as_ref().map_or_else(
            || self.offscreen.as_ref().map_or((1, 1), |o| (o.2, o.3)),
            |s| s.dimensions(),
        );
        let _ = self.pipelines.trim_idle_targets(active);
        if self.surface.is_some()
            && let Some(off) = self.offscreen.as_ref()
        {
            let cur_cap = (off.0.width(), off.0.height());
            let target = quantize_aux_capacity(active, (0, 0));
            if should_trim_capacity(cur_cap, target, AUX_TARGET_QUANTUM) {
                self.offscreen = None;
            }
        }
        let _ = self.device.poll(PollType::Poll);
        Ok(())
    }

    fn render_impl(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
        motion_only: bool,
    ) -> Result<RenderStats, RenderError> {
        let t0 = Instant::now();
        while self.in_flight.len() >= MAX_IN_FLIGHT_FRAMES {
            let oldest = self.in_flight.pop_front().expect("in-flight submission");
            let _ = self.device.poll(PollType::Wait {
                submission_index: Some(oldest),
                timeout: Some(IN_FLIGHT_WAIT_TIMEOUT),
            });
        }
        let _ = self.device.poll(PollType::Poll);
        let (surf_frame, use_inter, (sw, sh)) = match self.surface.as_mut() {
            Some(surf) => {
                let Some(frame) = acquire_with_recovery(surf.as_mut(), &self.device)? else {
                    return Ok(RenderStats {
                        backend_name: self.backend_label,
                        skipped: true,
                        ..Default::default()
                    });
                };
                let (sw, sh) = surf.dimensions();
                let usage = surf.usage();
                let inter = !usage.contains(TextureUsages::COPY_SRC)
                    && usage.contains(TextureUsages::COPY_DST)
                    && !packet.backdrop_blurs.is_empty();
                (Some(frame), inter, (sw, sh))
            }
            None => (None, true, (packet.viewport_px[0], packet.viewport_px[1])),
        };
        let upload_bytes = if motion_only {
            0
        } else {
            self.pipelines.sync_atlas(&self.device, &self.queue, atlas)
        };
        let can_reuse =
            motion_only && self.plan_dl_gen == packet.generation && packet.generation != 0;
        if !can_reuse {
            self.plan.rebuild(packet);
            self.plan_dl_gen = packet.generation;
            self.batch_rebuilds += 1;
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        let direct_view = if use_inter {
            let (w, h) = (sw.max(1), sh.max(1));
            let cur_cap = self
                .offscreen
                .as_ref()
                .map_or((0, 0), |o| (o.0.width(), o.0.height()));
            let next_cap = if self.surface.is_some() {
                quantize_aux_capacity((w, h), cur_cap)
            } else if w > cur_cap.0 || h > cur_cap.1 {
                (w, h)
            } else {
                cur_cap
            };
            if next_cap != cur_cap {
                self.offscreen = Some(make_offscreen(
                    &self.device,
                    next_cap.0,
                    next_cap.1,
                    w,
                    h,
                    self.pipelines.format,
                ));
            } else if let Some(off) = self.offscreen.as_mut() {
                (off.2, off.3) = (w, h);
            }
            None
        } else {
            Some(
                surf_frame
                    .as_ref()
                    .expect("surface")
                    .texture()
                    .create_view(&Default::default()),
            )
        };
        let (t_tex, t_view) = direct_view.as_ref().map_or_else(
            || {
                let off = self.offscreen.as_ref().expect("offscreen");
                (&off.0, &off.1)
            },
            |v| (surf_frame.as_ref().expect("surface").texture(), v),
        );
        let chart_tris = self.pipelines.record_frame(
            &self.device,
            &self.queue,
            &mut enc,
            t_tex,
            t_view,
            packet,
            &self.plan,
            can_reuse,
        );
        if use_inter && let (Some(frame), Some(off)) = (&surf_frame, &self.offscreen) {
            let cw = sw.min(off.0.width()).min(frame.texture().width());
            let ch = sh.min(off.0.height()).min(frame.texture().height());
            enc.copy_texture_to_texture(
                tex_copy_info(&off.0, 0, 0),
                tex_copy_info(frame.texture(), 0, 0),
                extent2d(cw, ch),
            );
        }
        if let Some(idx) = self.queue.submit(std::iter::once(enc.finish())) {
            self.in_flight.push_back(idx);
            {
                self.max_observed_in_flight = self.max_observed_in_flight.max(self.in_flight.len());
            }
        }
        if let (Some(surf), Some(frame)) = (self.surface.as_mut(), surf_frame) {
            surf.present(&self.queue, frame);
        }
        self.fence += 1;
        let mut stats = self.plan.stats(
            chart_tris,
            upload_bytes,
            t0.elapsed().as_micros() as u64,
            self.backend_label,
        );
        stats.draw_calls += usize::from(packet.ambient_backdrop.is_some());
        Ok(stats)
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend_label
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
        self.render_impl(packet, atlas, false)
    }

    pub fn render_motion_only(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(packet, atlas, true)
    }

    pub fn set_frame_damage(&mut self, _damage: RenderDamage) {}

    pub fn set_in_modal_loop(&mut self, _in_modal: bool) {}

    pub fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|s| s.will_reconfigure_on_resize(width, height))
    }

    pub fn last_gpu_time_us(&self) -> f64 {
        0.0
    }

    pub fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.surface.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let off = self.offscreen.as_ref().expect("headless offscreen");
        readback_texture_region(&self.device, &self.queue, &off.0, off.2, off.3)
    }
}

impl Drop for WgpuRenderer {
    fn drop(&mut self) {
        self.drain_in_flight();
    }
}

fn readback_texture_region(
    device: &Device,
    queue: &Queue,
    tex: &Texture,
    w: u32,
    h: u32,
) -> Result<RgbaImage, RenderError> {
    let (w, h) = (w.max(1).min(tex.width()), h.max(1).min(tex.height()));
    let unpadded = w * 4;
    let padded = unpadded.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let buf = mk_buf(
        device,
        padded as u64 * h as u64,
        BufferUsages::COPY_DST | BufferUsages::MAP_READ,
    );
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex_copy_info(tex, 0, 0),
        TexelCopyBufferInfo {
            buffer: &buf,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        extent2d(w, h),
    );
    queue.submit(std::iter::once(enc.finish()));
    let (slice, (tx, rx)) = (buf.slice(..), std::sync::mpsc::channel());
    slice.map_async(MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(PollType::wait_indefinitely());
    rx.recv()
        .expect("map_async callback fired")
        .map_err(readback_err)
        .and_then(|()| slice.get_mapped_range().map_err(readback_err))
        .map(|mapped| {
            let (u, p) = (unpadded as usize, padded as usize);
            let mut pixels = vec![0u8; w as usize * h as usize * 4];
            for r in 0..h as usize {
                pixels[r * u..(r + 1) * u].copy_from_slice(&mapped[r * p..r * p + u]);
            }
            drop(mapped);
            buf.unmap();
            for px in pixels.as_chunks_mut::<4>().0 {
                if px[3] != 0 && px[3] != 255 {
                    let inv = 255.0 / px[3] as f32;
                    px[..3].iter_mut().for_each(|ch| {
                        *ch = linear_to_srgb_u8(srgb_u8_to_linear(*ch) * inv);
                    });
                }
            }
            RgbaImage {
                width: w,
                height: h,
                pixels,
            }
        })
}

fn make_instance_descriptor(
    display: Option<RawDisplayHandle>,
    backends: Backends,
) -> InstanceDescriptor {
    let mut desc = match display {
        Some(d) => InstanceDescriptor::new_with_display_handle(Box::new(StaticDisplayHandle(d))),
        None => InstanceDescriptor::new_without_display_handle(),
    };
    desc.backends = backends;
    desc
}

fn request_headless_device(
    mode: BackendMode,
) -> Result<(Device, Queue, &'static str), RenderError> {
    let inst = Instance::new(make_instance_descriptor(None, Backends::all()));
    select_adapter(&inst, None, mode).and_then(|a| WgpuRenderer::request_device(&a))
}

fn new_for_raw_handles_with_backends(
    raw_display_handle: RawDisplayHandle,
    raw_window_handle: RawWindowHandle,
    pw: u32,
    ph: u32,
    mode: BackendMode,
    low_lat: bool,
    candidates: &[Backends],
) -> Result<WgpuRenderer, RenderError> {
    let mut last_err = RenderError::NoAdapter;
    for &backends in candidates {
        let inst = Instance::new(make_instance_descriptor(Some(raw_display_handle), backends));
        let attempt = unsafe {
            inst.create_surface_unsafe(SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_display_handle),
                raw_window_handle,
            })
        }
        .map_err(surface_err)
        .and_then(|surface| {
            select_adapter(&inst, Some(&surface), mode).and_then(|adapter| {
                build_surface_config(&surface, &adapter, pw, ph, low_lat).and_then(|config| {
                    WgpuRenderer::request_device(&adapter).map(|(device, queue, label)| {
                        surface.configure(&device, &config);
                        WgpuRenderer::from_device(
                            device,
                            queue,
                            label,
                            Some(Box::new(WgpuSurface::new(surface, config))),
                            None,
                        )
                    })
                })
            })
        });
        match attempt {
            Ok(renderer) => return Ok(renderer),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

pub(crate) fn backend_label(backend: Backend) -> &'static str {
    match backend {
        Backend::Dx12 => "Wgpu(Dx12)",
        Backend::Metal => "Wgpu(Metal)",
        Backend::Vulkan => "Wgpu(Vulkan)",
        _ => "Wgpu",
    }
}

pub(crate) fn choose_surface_config(
    caps: &SurfaceCapabilities,
    w: u32,
    h: u32,
    low_lat: bool,
) -> Result<SurfaceConfiguration, RenderError> {
    let format = caps
        .format_capabilities
        .iter()
        .find_map(|fc| {
            (matches!(
                fc.format,
                TextureFormat::Bgra8UnormSrgb | TextureFormat::Rgba8UnormSrgb
            ) && fc.color_spaces.contains(SurfaceColorSpaces::SRGB))
            .then_some(fc.format)
        })
        .ok_or_else(|| {
            RenderError::Surface(
                "no supported sRGB surface format with SurfaceColorSpace::Srgb".into(),
            )
        })?;
    let present_mode = [(low_lat, PresentMode::Mailbox), (true, PresentMode::Fifo)]
        .into_iter()
        .find_map(|(ok, m)| (ok && caps.present_modes.contains(&m)).then_some(m))
        .or_else(|| caps.present_modes.first().copied())
        .unwrap_or(PresentMode::Fifo);
    let alpha_mode = caps
        .alpha_modes
        .iter()
        .copied()
        .find(|&m| m == CompositeAlphaMode::PreMultiplied)
        .or_else(|| caps.alpha_modes.first().copied())
        .unwrap_or(CompositeAlphaMode::Auto);
    Ok(SurfaceConfiguration {
        usage: TextureUsages::RENDER_ATTACHMENT
            | (caps.usages & (TextureUsages::COPY_SRC | TextureUsages::COPY_DST)),
        format,
        color_space: SurfaceColorSpace::Srgb,
        width: w.max(1),
        height: h.max(1),
        present_mode,
        desired_maximum_frame_latency: 2,
        alpha_mode,
        view_formats: Vec::new(),
    })
}

#[derive(Debug)]
struct StaticDisplayHandle(RawDisplayHandle);
unsafe impl Send for StaticDisplayHandle {}
unsafe impl Sync for StaticDisplayHandle {}
impl raw_window_handle::HasDisplayHandle for StaticDisplayHandle {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(self.0) })
    }
}

fn build_surface_config(
    surface: &Surface<'_>,
    adapter: &Adapter,
    w: u32,
    h: u32,
    low_lat: bool,
) -> Result<SurfaceConfiguration, RenderError> {
    let caps = surface.get_capabilities(adapter);
    choose_surface_config(&caps, w, h, low_lat)
}

fn select_adapter(
    instance: &Instance,
    surface: Option<&Surface<'_>>,
    mode: BackendMode,
) -> Result<Adapter, RenderError> {
    select_adapter_mode(mode, |fb| {
        pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: fb,
            ..Default::default()
        }))
    })
}

fn make_offscreen(
    dev: &Device,
    cap_w: u32,
    cap_h: u32,
    active_w: u32,
    active_h: u32,
    format: TextureFormat,
) -> (Texture, TextureView, u32, u32) {
    let (cw, ch) = (cap_w.max(1), cap_h.max(1));
    let (tex, view) = create_tex2d(
        dev,
        cw,
        ch,
        format,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING,
    );
    (tex, view, active_w.max(1).min(cw), active_h.max(1).min(ch))
}
