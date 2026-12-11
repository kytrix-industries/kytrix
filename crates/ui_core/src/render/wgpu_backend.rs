use std::{sync::Mutex, time::Instant};

use wgpu::*;

use crate::{
    animation::MotionTable,
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    platform::windows::window::Win32Window,
    render::{
        types::{RenderStats, RendererBackend, RgbaImage},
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
    device: Device,
    queue: Queue,
    surface: Option<(Surface<'static>, SurfaceConfiguration)>,
    pipelines: RenderPipelines,
    plan: BatchPlan,
    plan_dl_gen: u64,
    offscreen: Option<(Texture, TextureView, u32, u32)>,
    fence: u64,
    backend_label: &'static str,
}

static HEADLESS_DEVICES: Mutex<[Option<(Device, Queue, &'static str)>; 3]> =
    Mutex::new([None, None, None]);

impl WgpuRenderer {
    fn from_device(
        device: Device,
        queue: Queue,
        backend_label: &'static str,
        format: TextureFormat,
        surface: Option<(Surface<'static>, SurfaceConfiguration)>,
        off: Option<(u32, u32)>,
    ) -> Self {
        let pipelines = RenderPipelines::new(&device, &queue, format);
        Self {
            offscreen: off.map(|(w, h)| make_offscreen(&device, w, h, format)),
            device,
            queue,
            surface,
            pipelines,
            plan: BatchPlan::default(),
            plan_dl_gen: 0,
            fence: 0,
            backend_label,
        }
    }

    fn request_device(adapter: &Adapter) -> Result<(Device, Queue, &'static str), RenderError> {
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            label: None,
            required_features: Features::empty(),
            required_limits: Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: MemoryHints::Performance,
            ..Default::default()
        }))
        .map_err(|e| RenderError::DeviceInit(e.to_string().into()))?;
        let label = match adapter.get_info().backend {
            Backend::Dx12 => "Wgpu(Dx12)",
            Backend::Metal => "Wgpu(Metal)",
            Backend::Vulkan => "Wgpu(Vulkan)",
            _ => "Wgpu",
        };
        Ok((device, queue, label))
    }

    pub fn new_headless(w: u32, h: u32, mode: WgpuBackendMode) -> Result<Self, RenderError> {
        let slot = mode as usize;
        let (device, queue, label) = {
            let mut g = HEADLESS_DEVICES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(c) = &g[slot] {
                c.clone()
            } else {
                let inst = Instance::new(InstanceDescriptor::new_without_display_handle());
                let dev = Self::request_device(&select_adapter(&inst, None, mode)?)?;
                g[slot] = Some(dev.clone());
                dev
            }
        };
        Ok(Self::from_device(
            device,
            queue,
            label,
            TextureFormat::Rgba8UnormSrgb,
            None,
            Some((w, h)),
        ))
    }

    pub fn new_for_window(
        window: &Win32Window,
        mode: WgpuBackendMode,
        low_lat: bool,
    ) -> Result<Self, RenderError> {
        let rdh = raw_window_handle::RawDisplayHandle::Windows(
            raw_window_handle::WindowsDisplayHandle::new(),
        );
        let rwh = window
            .raw_window_handle()
            .map_err(|e| RenderError::Surface(e.to_string().into()))?;
        let inst = Instance::new(InstanceDescriptor::new_with_display_handle(Box::new(
            StaticDisplayHandle(rdh),
        )));
        let surface = unsafe {
            inst.create_surface_unsafe(SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(rdh),
                raw_window_handle: rwh,
            })
        }
        .map_err(|e| RenderError::Surface(e.to_string().into()))?;
        let (sz, dpr) = (window.size(), window.scale_factor().value().max(1.0));
        let adapter = select_adapter(&inst, Some(&surface), mode)?;
        let config = build_surface_config(
            &surface,
            &adapter,
            (sz.width.0 * dpr).round().max(1.0) as u32,
            (sz.height.0 * dpr).round().max(1.0) as u32,
            low_lat,
        )?;
        let (device, queue, label) = Self::request_device(&adapter)?;
        surface.configure(&device, &config);
        let format = config.format;
        Ok(Self::from_device(
            device,
            queue,
            label,
            format,
            Some((surface, config)),
            None,
        ))
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        if let Some((surf, cfg)) = self.surface.as_mut()
            && (cfg.width, cfg.height) != (w, h)
        {
            (cfg.width, cfg.height) = (w, h);
            surf.configure(&self.device, cfg);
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
        let can_reuse = motion_only
            && self.plan_dl_gen == dl.generation
            && dl.generation != 0
            && !motion
                .slots()
                .iter()
                .skip(1)
                .any(|s| !s.affine().is_identity());
        if !can_reuse {
            self.plan.rebuild(dl, Some(motion));
            self.plan_dl_gen = dl.generation;
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        let (surf_tex, use_inter, (sw, sh)) = match &self.surface {
            Some((surf, cfg)) => {
                let tex = match surf.get_current_texture() {
                    CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => t,
                    CurrentSurfaceTexture::Lost | CurrentSurfaceTexture::Outdated => {
                        surf.configure(&self.device, cfg);
                        match surf.get_current_texture() {
                            CurrentSurfaceTexture::Success(t)
                            | CurrentSurfaceTexture::Suboptimal(t) => t,
                            o => return Err(RenderError::Surface(format!("{o:?}").into())),
                        }
                    }
                    o => return Err(RenderError::Surface(format!("{o:?}").into())),
                };
                let inter = !cfg.usage.contains(TextureUsages::COPY_SRC)
                    && cfg.usage.contains(TextureUsages::COPY_DST)
                    && !dl.backdrop_blurs.is_empty();
                (Some(tex), inter, (cfg.width, cfg.height))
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
                surf_tex
                    .as_ref()
                    .expect("surface")
                    .texture
                    .create_view(&Default::default()),
            )
        };
        let (t_tex, t_view) = direct_view.as_ref().map_or_else(
            || {
                let off = self.offscreen.as_ref().expect("offscreen");
                (&off.0, &off.1)
            },
            |v| (&surf_tex.as_ref().expect("surface").texture, v),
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
        if use_inter && let (Some(ft), Some(off)) = (&surf_tex, &self.offscreen) {
            enc.copy_texture_to_texture(
                tex_copy_info(&off.0, 0, 0),
                tex_copy_info(&ft.texture, 0, 0),
                extent2d(sw.min(off.2), sh.min(off.3)),
            );
        }
        self.queue.submit(std::iter::once(enc.finish()));
        if let Some(ft) = surf_tex {
            self.queue.present(ft);
        }
        self.fence += 1;
        Ok(self.plan.stats(
            chart_tris,
            upload_bytes,
            t0.elapsed().as_micros() as u64,
            self.backend_label,
        ))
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
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.surface.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let off = self
            .offscreen
            .as_ref()
            .ok_or_else(|| RenderError::Readback("no offscreen".into()))?;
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
            .map_err(|_| RenderError::Readback("channel closed".into()))?
            .map_err(|e| RenderError::Readback(e.to_string().into()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Readback(e.to_string().into()))?;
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
                px[..3]
                    .iter_mut()
                    .for_each(|ch| *ch = linear_to_srgb_u8(srgb_u8_to_linear(*ch) * inv));
            }
        }
        Ok(RgbaImage {
            width: w,
            height: h,
            pixels,
        })
    }
}

#[derive(Debug)]
struct StaticDisplayHandle(raw_window_handle::RawDisplayHandle);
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
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| {
            matches!(
                f,
                TextureFormat::Bgra8UnormSrgb | TextureFormat::Rgba8UnormSrgb
            )
        })
        .or_else(|| caps.formats.first().copied())
        .ok_or_else(|| RenderError::Surface("no supported surface formats".into()))?;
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
        color_space: SurfaceColorSpace::Auto,
        width: w.max(1),
        height: h.max(1),
        present_mode,
        desired_maximum_frame_latency: 2,
        alpha_mode,
        view_formats: Vec::new(),
    })
}

fn select_adapter(
    instance: &Instance,
    surface: Option<&Surface<'_>>,
    mode: WgpuBackendMode,
) -> Result<Adapter, RenderError> {
    let req = |fb| {
        pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: fb,
            ..Default::default()
        }))
    };
    match mode {
        WgpuBackendMode::Hardware => req(false),
        WgpuBackendMode::Software => req(true),
        WgpuBackendMode::Auto => req(false).or_else(|_| req(true)),
    }
    .map_err(|_| RenderError::NoAdapter)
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
