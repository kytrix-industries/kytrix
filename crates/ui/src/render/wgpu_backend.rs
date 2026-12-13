use std::{sync::Mutex, time::Instant};

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use wgpu::*;

use crate::{
    animation::MotionTable,
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    headless::{RenderStats, RgbaImage},
    math::{LogicalSize, ScaleFactor},
    render::{
        surface::{RenderSurface, WgpuSurface, acquire_with_recovery},
        types::RendererBackend,
        wgpu_pass::{RenderPipelines, create_tex2d, extent2d, mk_buf, tex_copy_info},
    },
    scene::{BatchPlan, DisplayList},
    text::atlas::GlyphAtlas,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WgpuBackendMode {
    Hardware,
    Software,
    #[default]
    Auto,
}

pub struct WgpuRenderer {
    offscreen: Option<(Texture, TextureView, u32, u32)>,
    pipelines: RenderPipelines,
    surface: Option<Box<dyn RenderSurface>>,
    plan: BatchPlan,
    plan_dl_gen: u64,
    batch_rebuilds: u64,
    fence: u64,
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
            offscreen: off.map(|(w, h)| make_offscreen(&device, w, h, format)),
            device,
            queue,
            surface,
            pipelines,
            plan: BatchPlan::default(),
            plan_dl_gen: 0,
            batch_rebuilds: 0,
            fence: 0,
            backend_label,
        }
    }

    fn request_device(adapter: &Adapter) -> Result<(Device, Queue, &'static str), RenderError> {
        pollster::block_on(adapter.request_device(&DeviceDescriptor {
            label: None,
            required_features: Features::empty(),
            required_limits: Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: MemoryHints::Performance,
            ..Default::default()
        }))
        .map_err(device_init_err)
        .map(|(device, queue)| (device, queue, backend_label(adapter.get_info().backend)))
    }

    pub(crate) fn acquire_headless_device(
        mode: WgpuBackendMode,
    ) -> Result<(Device, Queue, &'static str), RenderError> {
        let slot = mode as usize;
        let mut g = HEADLESS_DEVICES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = &g[slot] {
            Ok(c.clone())
        } else {
            let inst = Instance::new(InstanceDescriptor::new_without_display_handle());
            select_adapter(&inst, None, mode)
                .and_then(|a| Self::request_device(&a))
                .inspect(|dev| {
                    g[slot] = Some(dev.clone());
                })
        }
    }

    pub fn new_headless(w: u32, h: u32, mode: WgpuBackendMode) -> Result<Self, RenderError> {
        Self::acquire_headless_device(mode).map(|(device, queue, label)| {
            Self::from_device(device, queue, label, None, Some((w, h)))
        })
    }

    pub(crate) fn new_for_handles(
        raw_display_handle: RawDisplayHandle,
        raw_window_handle: RawWindowHandle,
        size: LogicalSize,
        scale: ScaleFactor,
        mode: WgpuBackendMode,
        low_lat: bool,
    ) -> Result<Self, RenderError> {
        let inst = Instance::new(InstanceDescriptor::new_with_display_handle(Box::new(
            StaticDisplayHandle(raw_display_handle),
        )));
        let surface = unsafe {
            inst.create_surface_unsafe(SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_display_handle),
                raw_window_handle,
            })
        }
        .map_err(surface_err);
        let dpr = scale.value().max(1.0);
        let pw = (size.width.0 * dpr).round().max(1.0) as u32;
        let ph = (size.height.0 * dpr).round().max(1.0) as u32;
        surface.and_then(|surface| {
            select_adapter(&inst, Some(&surface), mode).and_then(|adapter| {
                build_surface_config(&surface, &adapter, pw, ph, low_lat).and_then(|config| {
                    Self::request_device(&adapter).map(|(device, queue, label)| {
                        surface.configure(&device, &config);
                        Self::from_device(
                            device,
                            queue,
                            label,
                            Some(Box::new(WgpuSurface::new(surface, config))),
                            None,
                        )
                    })
                })
            })
        })
    }

    #[cfg(test)]
    pub(crate) fn new_with_surface(
        mode: WgpuBackendMode,
        make_surface: impl FnOnce(&Device) -> Box<dyn RenderSurface>,
    ) -> Result<Self, RenderError> {
        Self::acquire_headless_device(mode).map(|(device, queue, label)| {
            let surface = make_surface(&device);
            Self::from_device(device, queue, label, Some(surface), None)
        })
    }

    pub fn batch_rebuilds(&self) -> u64 {
        self.batch_rebuilds
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if let Some(surf) = self.surface.as_mut() {
            surf.resize(&self.device, w, h);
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
        let upload_bytes = if motion_only {
            0
        } else {
            self.pipelines.sync_atlas(&self.device, &self.queue, atlas)
        };
        let can_reuse = motion_only && self.plan_dl_gen == dl.generation && dl.generation != 0;
        if !can_reuse {
            self.plan.rebuild(dl, Some(motion));
            self.plan_dl_gen = dl.generation;
            self.batch_rebuilds += 1;
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        let (surf_frame, use_inter, (sw, sh)) = match self.surface.as_mut() {
            Some(surf) => {
                let (sw, sh) = surf.dimensions();
                let usage = surf.usage();
                let frame = acquire_with_recovery(surf.as_mut(), &self.device)?;
                let inter = !usage.contains(TextureUsages::COPY_SRC)
                    && usage.contains(TextureUsages::COPY_DST)
                    && !dl.backdrop_blurs.is_empty();
                (Some(frame), inter, (sw, sh))
            }
            None => (None, true, (dl.viewport_px[0], dl.viewport_px[1])),
        };
        let direct_view = if use_inter {
            let (w, h) = (sw.max(1), sh.max(1));
            if self.offscreen.as_ref().is_none_or(|o| (o.2, o.3) != (w, h)) {
                self.offscreen = Some(make_offscreen(&self.device, w, h, self.pipelines.format));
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
            dl,
            &self.plan,
            motion,
            can_reuse,
        );
        if use_inter && let (Some(frame), Some(off)) = (&surf_frame, &self.offscreen) {
            enc.copy_texture_to_texture(
                tex_copy_info(&off.0, 0, 0),
                tex_copy_info(frame.texture(), 0, 0),
                extent2d(sw.min(off.2), sh.min(off.3)),
            );
        }
        self.queue.submit(std::iter::once(enc.finish()));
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
        stats.draw_calls += usize::from(dl.ambient_backdrop.is_some());
        Ok(stats)
    }
}

impl RendererBackend for WgpuRenderer {
    fn backend_name(&self) -> &'static str {
        self.backend_label
    }
    fn completed_fence(&self) -> u64 {
        self.fence
    }
    fn render_frame(
        &mut self,
        dl: &DisplayList,
        m: &MotionTable,
        a: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(dl, m, a, false)
    }
    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        m: &MotionTable,
        a: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(dl, m, a, true)
    }
    fn resize_surface(&mut self, width: u32, height: u32) {
        self.resize(width, height);
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.surface.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let off = self.offscreen.as_ref().expect("headless offscreen");
        let (w, h, unpadded) = (off.2, off.3, off.2 * 4);
        let padded = unpadded.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = mk_buf(
            &self.device,
            padded as u64 * h as u64,
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex_copy_info(&off.0, 0, 0),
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
        self.queue.submit(std::iter::once(enc.finish()));
        let (slice, (tx, rx)) = (buf.slice(..), std::sync::mpsc::channel());
        slice.map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(PollType::wait_indefinitely());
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

pub(crate) fn device_init_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::DeviceInit(e.to_string().into())
}

pub(crate) fn surface_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Surface(e.to_string().into())
}

pub(crate) fn readback_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Readback(e.to_string().into())
}

pub(crate) fn select_adapter_with<T, E>(
    mode: WgpuBackendMode,
    mut req: impl FnMut(bool) -> Result<T, E>,
) -> Result<T, RenderError> {
    match mode {
        WgpuBackendMode::Hardware => req(false),
        WgpuBackendMode::Software => req(true),
        WgpuBackendMode::Auto => req(false).or_else(|_| req(true)),
    }
    .map_err(|_| RenderError::NoAdapter)
}

fn select_adapter(
    instance: &Instance,
    surface: Option<&Surface<'_>>,
    mode: WgpuBackendMode,
) -> Result<Adapter, RenderError> {
    select_adapter_with(mode, |fb| {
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
    w: u32,
    h: u32,
    format: TextureFormat,
) -> (Texture, TextureView, u32, u32) {
    let (w, h) = (w.max(1), h.max(1));
    let (tex, view) = create_tex2d(
        dev,
        w,
        h,
        format,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING,
    );
    (tex, view, w, h)
}
