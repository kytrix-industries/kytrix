pub mod atlas_gpu;
pub mod pass;
pub mod surface;

use std::time::Instant;

pub use surface::WgpuSurface;

use crate::{
    animation::MotionTable,
    error::RenderError,
    render::{
        RenderStats, RendererBackend, RgbaImage,
        wgpu_backend::{atlas_gpu::GpuAtlasPool, pass::RenderPipelines},
    },
    scene::{BatchPlan, DisplayList},
    text::GlyphAtlas,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WgpuBackendMode {
    Hardware,
    Software,
    #[default]
    Auto,
}

struct OffscreenTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
}

pub struct WgpuRenderer {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    atlas_pool: GpuAtlasPool,
    pipelines: RenderPipelines,
    offscreen: Option<OffscreenTarget>,
    fence: u64,
    backend_label: &'static str,
}

impl WgpuRenderer {
    pub fn new_headless(
        width: u32,
        height: u32,
        mode: WgpuBackendMode,
    ) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = select_adapter(&instance, None, mode)?;
        let (device, queue) = request_device(&adapter)?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let atlas_pool = GpuAtlasPool::new(&device, &queue);
        let pipelines = RenderPipelines::new(&device, format, atlas_pool.bind_group_layout());
        let offscreen = create_offscreen_target(&device, width.max(1), height.max(1), format);
        let backend_label = match adapter.get_info().backend {
            wgpu::Backend::Dx12 => "Wgpu(Dx12)",
            wgpu::Backend::Metal => "Wgpu(Metal)",
            wgpu::Backend::Vulkan => "Wgpu(Vulkan)",
            _ => "Wgpu",
        };
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            atlas_pool,
            pipelines,
            offscreen: Some(offscreen),
            fence: 0,
            backend_label,
        })
    }

    pub fn new_for_window(
        window: &dyn crate::platform::PlatformWindow,
        mode: WgpuBackendMode,
        prefer_low_latency: bool,
    ) -> Result<(Self, WgpuSurface), RenderError> {
        let raw_display_handle = window
            .raw_display_handle()
            .map_err(|e| RenderError::Surface(e.to_string().into()))?;
        let raw_window_handle = window
            .raw_window_handle()
            .map_err(|e| RenderError::Surface(e.to_string().into()))?;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(StaticDisplayHandle(raw_display_handle)),
        ));
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_display_handle),
                raw_window_handle,
            })
        }
        .map_err(|e| RenderError::Surface(e.to_string().into()))?;
        let size = window.size();
        let dpr = window.scale_factor().value().max(1.0);
        let width = (size.width.value() * dpr).round().max(1.0) as u32;
        let height = (size.height.value() * dpr).round().max(1.0) as u32;
        let (renderer, config) =
            Self::new_for_surface(instance, &surface, mode, width, height, prefer_low_latency)?;
        Ok((renderer, WgpuSurface::from_configured(surface, config)))
    }

    pub fn new_for_surface(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'static>,
        mode: WgpuBackendMode,
        width: u32,
        height: u32,
        prefer_low_latency: bool,
    ) -> Result<(Self, wgpu::SurfaceConfiguration), RenderError> {
        let adapter = select_adapter(&instance, Some(surface), mode)?;
        let (device, queue) = request_device(&adapter)?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
                )
            })
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| RenderError::Surface("no supported surface formats".into()))?;
        let present_mode =
            if prefer_low_latency && caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::Fifo
            };
        let alpha_mode = caps
            .alpha_modes
            .iter()
            .copied()
            .find(|m| *m == wgpu::CompositeAlphaMode::PreMultiplied)
            .or_else(|| caps.alpha_modes.first().copied())
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | (caps.usages & wgpu::TextureUsages::COPY_SRC)
                | (caps.usages & wgpu::TextureUsages::COPY_DST),
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: Vec::new(),
        };
        surface.configure(&device, &config);

        let atlas_pool = GpuAtlasPool::new(&device, &queue);
        let pipelines = RenderPipelines::new(&device, format, atlas_pool.bind_group_layout());
        let backend_label = match adapter.get_info().backend {
            wgpu::Backend::Dx12 => "Wgpu(Dx12)",
            wgpu::Backend::Metal => "Wgpu(Metal)",
            wgpu::Backend::Vulkan => "Wgpu(Vulkan)",
            _ => "Wgpu",
        };
        let renderer = Self {
            instance,
            adapter,
            device,
            queue,
            atlas_pool,
            pipelines,
            offscreen: None,
            fence: 0,
            backend_label,
        };
        Ok((renderer, config))
    }

    pub fn instance(&self) -> &wgpu::Instance {
        &self.instance
    }

    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn render_to_surface(
        &mut self,
        surface: &mut WgpuSurface,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        let start = Instant::now();
        if self.pipelines.format != surface.format() {
            self.pipelines = RenderPipelines::new(
                &self.device,
                surface.format(),
                self.atlas_pool.bind_group_layout(),
            );
        }
        let upload_bytes = self
            .atlas_pool
            .sync_from_atlas(&self.device, &self.queue, atlas);
        let frame_tex = match surface.acquire() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                surface.reconfigure(&self.device);
                match surface.acquire() {
                    wgpu::CurrentSurfaceTexture::Success(tex)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
                    other => {
                        return Err(RenderError::Surface(format!("{other:?}").into()));
                    }
                }
            }
            other => return Err(RenderError::Surface(format!("{other:?}").into())),
        };
        let plan = BatchPlan::build(dl);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ui_core_surface_encoder"),
            });
        let (surf_w, surf_h) = surface.size();
        let use_intermediate = !surface.supports_copy_src() && surface.supports_copy_dst();
        let chart_tris = if use_intermediate {
            self.ensure_offscreen(surf_w, surf_h);
            let offscreen = self
                .offscreen
                .as_ref()
                .ok_or_else(|| RenderError::Surface("missing offscreen target".into()))?;
            let tris = self.pipelines.record_frame(
                &self.device,
                &self.queue,
                &mut encoder,
                &offscreen.texture,
                &offscreen.view,
                dl,
                &plan,
                motion,
                &self.atlas_pool,
            );
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &offscreen.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &frame_tex.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: surf_w.min(offscreen.width),
                    height: surf_h.min(offscreen.height),
                    depth_or_array_layers: 1,
                },
            );
            tris
        } else {
            let view = frame_tex
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            self.pipelines.record_frame(
                &self.device,
                &self.queue,
                &mut encoder,
                &frame_tex.texture,
                &view,
                dl,
                &plan,
                motion,
                &self.atlas_pool,
            )
        };
        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(frame_tex);
        self.fence += 1;
        Ok(RenderStats {
            draw_calls: plan.draw_call_count,
            solid_quads: plan.solid_quads.len(),
            effect_quads: plan.effect_quads.len(),
            glyph_quads: plan.glyph_quads.len(),
            chart_triangles: chart_tris,
            atlas_upload_bytes: upload_bytes,
            frame_time_us: start.elapsed().as_micros() as u64,
            backend_name: self.backend_label,
        })
    }

    pub fn update_motion_only(&mut self, motion: &MotionTable) {
        self.pipelines
            .update_motions_only(&self.device, &self.queue, motion);
    }

    fn ensure_offscreen(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        let recreate = self
            .offscreen
            .as_ref()
            .is_none_or(|o| o.width != w || o.height != h);
        if recreate {
            self.offscreen = Some(create_offscreen_target(
                &self.device,
                w,
                h,
                self.pipelines.format,
            ));
        }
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

pub struct WgpuSurfaceBackend<'a> {
    renderer: &'a mut WgpuRenderer,
    surface: &'a mut WgpuSurface,
}

impl<'a> WgpuSurfaceBackend<'a> {
    pub fn new(renderer: &'a mut WgpuRenderer, surface: &'a mut WgpuSurface) -> Self {
        Self { renderer, surface }
    }
}

impl RendererBackend for WgpuSurfaceBackend<'_> {
    fn backend_name(&self) -> &'static str {
        self.renderer.backend_label
    }

    fn completed_fence(&self) -> u64 {
        self.renderer.fence
    }

    fn render_frame(
        &mut self,
        dl: &DisplayList,
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.renderer
            .render_to_surface(self.surface, dl, motion, atlas)
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::Readback(
            "surface backend does not support readback".into(),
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
        motion: &MotionTable,
        atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        let start = Instant::now();
        self.ensure_offscreen(dl.viewport_px[0], dl.viewport_px[1]);
        let upload_bytes = self
            .atlas_pool
            .sync_from_atlas(&self.device, &self.queue, atlas);
        let plan = BatchPlan::build(dl);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ui_core_headless_encoder"),
            });
        let offscreen = self
            .offscreen
            .as_ref()
            .ok_or_else(|| RenderError::Surface("missing offscreen target".into()))?;
        let chart_tris = self.pipelines.record_frame(
            &self.device,
            &self.queue,
            &mut encoder,
            &offscreen.texture,
            &offscreen.view,
            dl,
            &plan,
            motion,
            &self.atlas_pool,
        );
        self.queue.submit(std::iter::once(encoder.finish()));
        self.fence += 1;
        Ok(RenderStats {
            draw_calls: plan.draw_call_count,
            solid_quads: plan.solid_quads.len(),
            effect_quads: plan.effect_quads.len(),
            glyph_quads: plan.glyph_quads.len(),
            chart_triangles: chart_tris,
            atlas_upload_bytes: upload_bytes,
            frame_time_us: start.elapsed().as_micros() as u64,
            backend_name: self.backend_label,
        })
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        let off = self
            .offscreen
            .as_ref()
            .ok_or_else(|| RenderError::Readback("no offscreen render target".into()))?;
        let w = off.width;
        let h = off.height;
        let unpadded_row = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let buffer_size = (padded_row as u64) * (h as u64);

        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui_core_readback_buf"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ui_core_readback_encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &off.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| RenderError::Readback("readback channel closed".into()))?
            .map_err(|e| RenderError::Readback(e.to_string().into()))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Readback(e.to_string().into()))?;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for row in 0..(h as usize) {
            let src_start = row * (padded_row as usize);
            let dst_start = row * (unpadded_row as usize);
            pixels[dst_start..dst_start + (unpadded_row as usize)]
                .copy_from_slice(&mapped[src_start..src_start + (unpadded_row as usize)]);
        }
        drop(mapped);
        readback_buf.unmap();
        unpremultiply_srgba8(&mut pixels);
        Ok(RgbaImage {
            width: w,
            height: h,
            pixels,
        })
    }
}

fn select_adapter(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
    mode: WgpuBackendMode,
) -> Result<wgpu::Adapter, RenderError> {
    let try_req = |fallback: bool| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: fallback,
            ..Default::default()
        }))
    };
    match mode {
        WgpuBackendMode::Hardware => try_req(false).map_err(|_| RenderError::NoAdapter),
        WgpuBackendMode::Software => try_req(true).map_err(|_| RenderError::NoAdapter),
        WgpuBackendMode::Auto => try_req(false)
            .or_else(|_| try_req(true))
            .map_err(|_| RenderError::NoAdapter),
    }
}

fn request_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), RenderError> {
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ui_core_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        memory_hints: wgpu::MemoryHints::Performance,
        ..Default::default()
    }))
    .map_err(|e| RenderError::DeviceInit(e.to_string().into()))
}

fn create_offscreen_target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> OffscreenTarget {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ui_core_headless_target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    OffscreenTarget {
        texture,
        view,
        width,
        height,
    }
}

fn unpremultiply_srgba8(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 || a == 255 {
            continue;
        }
        let af = a as f32 / 255.0;
        let to_lin = |u: u8| {
            let s = u as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        let to_srgb = |l: f32| {
            let c = l.clamp(0.0, 1.0);
            let s = if c <= 0.003_130_8 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
        };
        px[0] = to_srgb(to_lin(px[0]) / af);
        px[1] = to_srgb(to_lin(px[1]) / af);
        px[2] = to_srgb(to_lin(px[2]) / af);
    }
}
