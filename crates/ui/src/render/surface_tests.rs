use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use wgpu::{
    Backend, CompositeAlphaMode, CurrentSurfaceTexture, Device, Extent3d, PresentMode, Queue,
    SurfaceCapabilities, SurfaceColorSpace, SurfaceColorSpaces, SurfaceFormatCapabilities,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};

use crate::{
    animation::{MotionTable, NodeMotionSnapshot},
    app::App,
    chart::TessellatedChart,
    color::Color,
    error::RenderError,
    headless::{RenderStats, RgbaImage},
    math::{LogicalSize, ScaleFactor, Vec2, px},
    render::{
        capacity::{BackendMode, device_init_err, readback_err, select_adapter_mode, surface_err},
        surface::{
            AcquiredFrame, RenderSurface, SurfaceAcquire, WgpuSurface, acquire_with_recovery,
            classify_surface_texture,
        },
        types::RendererBackend,
        wgpu_backend::{WgpuRenderer, backend_label, choose_surface_config},
    },
    resources::{DecodedImage, ResourceId},
    scene::{
        BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, GpuAmbientBackdrop, RenderBatch,
        TexQuad, TexSource,
    },
    text::atlas::{AtlasKind, GlyphAtlas},
    theme::blend_over,
};

enum AcquireAction {
    Ready,
    Skip,
    Outdated,
    Lost,
    Fatal(&'static str),
}

struct MockSurface {
    device: Device,
    width: u32,
    height: u32,
    usage: TextureUsages,
    format: TextureFormat,
    actions: VecDeque<AcquireAction>,
    reconfigure_count: usize,
    present_count: usize,
}

impl MockSurface {
    fn new(device: Device, width: u32, height: u32, usage: TextureUsages) -> Self {
        Self {
            device,
            width,
            height,
            usage,
            format: TextureFormat::Rgba8UnormSrgb,
            actions: VecDeque::new(),
            reconfigure_count: 0,
            present_count: 0,
        }
    }

    fn make_texture(&self) -> wgpu::Texture {
        self.device.create_texture(&TextureDescriptor {
            label: Some("mock_surface_tex"),
            size: Extent3d {
                width: self.width.max(1),
                height: self.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: self.format,
            usage: self.usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }
}

impl RenderSurface for MockSurface {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    fn usage(&self) -> TextureUsages {
        self.usage
    }
    fn format(&self) -> TextureFormat {
        self.format
    }
    fn resize(&mut self, _device: &Device, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
    }
    fn reconfigure(&mut self, _device: &Device) {
        self.reconfigure_count += 1;
    }
    fn acquire(&mut self) -> SurfaceAcquire {
        match self.actions.pop_front().unwrap_or(AcquireAction::Ready) {
            AcquireAction::Ready => {
                SurfaceAcquire::Ready(AcquiredFrame::Texture(self.make_texture()))
            }
            AcquireAction::Skip => SurfaceAcquire::Skip,
            AcquireAction::Outdated => SurfaceAcquire::Recoverable { lost: false },
            AcquireAction::Lost => SurfaceAcquire::Recoverable { lost: true },
            AcquireAction::Fatal(msg) => SurfaceAcquire::Fatal(msg.to_owned()),
        }
    }
    fn present(&mut self, _queue: &Queue, _frame: AcquiredFrame) {
        self.present_count += 1;
    }
}

#[test]
fn classify_and_acquire_with_recovery_cover_all_outcomes() {
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Lost),
        SurfaceAcquire::Recoverable { lost: true }
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Outdated),
        SurfaceAcquire::Recoverable { lost: false }
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Timeout),
        SurfaceAcquire::Skip
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Occluded),
        SurfaceAcquire::Skip
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Validation),
        SurfaceAcquire::Fatal(_)
    ));

    let mut renderer = WgpuRenderer::new_with_surface(BackendMode::Auto, |dev| {
        let mut s = MockSurface::new(
            dev.clone(),
            64,
            64,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        );
        s.actions.push_back(AcquireAction::Ready);
        s.actions.push_back(AcquireAction::Skip);
        s.actions.push_back(AcquireAction::Outdated);
        s.actions.push_back(AcquireAction::Ready);
        s.actions.push_back(AcquireAction::Outdated);
        s.actions.push_back(AcquireAction::Outdated);
        s.actions.push_back(AcquireAction::Lost);
        s.actions.push_back(AcquireAction::Skip);
        s.actions.push_back(AcquireAction::Lost);
        s.actions.push_back(AcquireAction::Lost);
        s.actions.push_back(AcquireAction::Outdated);
        s.actions
            .push_back(AcquireAction::Fatal("boom-after-reconfig"));
        s.actions.push_back(AcquireAction::Fatal("boom-direct"));
        Box::new(s)
    })
    .expect("renderer");

    let mut dl = DisplayList::new();
    dl.reset([64, 64], Color::hex(0x0B0E14));
    dl.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 24.0, 24.0],
        [0.0; 4],
        [1.0, 0.5, 0.25, 1.0],
        0,
        0,
    ));
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 32.0, 32.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();

    let s1 = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("ready");
    assert!(!s1.skipped);
    assert_eq!(renderer.completed_fence(), 1);

    let s2 = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("skip");
    assert!(s2.skipped);
    assert_eq!(renderer.completed_fence(), 1);

    let s3 = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("outdated then ready");
    assert!(!s3.skipped);
    assert_eq!(renderer.completed_fence(), 2);

    let s4 = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("double outdated skips");
    assert!(s4.skipped);
    assert_eq!(renderer.completed_fence(), 2);

    let s5 = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("lost then skip");
    assert!(s5.skipped);
    assert_eq!(renderer.completed_fence(), 2);

    assert!(renderer.render_frame(&dl, &motion, &mut atlas).is_err());
    assert!(renderer.render_frame(&dl, &motion, &mut atlas).is_err());
    assert!(renderer.render_frame(&dl, &motion, &mut atlas).is_err());
    renderer.resize_surface(96, 80);
    let s_mot = renderer
        .render_motion_only(&dl, &motion, &mut atlas)
        .expect("motion");
    assert!(!s_mot.skipped);
    assert!(renderer.readback().is_err());
}

#[test]
fn mock_surface_without_copy_src_uses_intermediate_target_and_direct_recovery() {
    let mut renderer = WgpuRenderer::new_with_surface(BackendMode::Auto, |dev| {
        let mut s = MockSurface::new(
            dev.clone(),
            48,
            48,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_DST,
        );
        s.actions.push_back(AcquireAction::Ready);
        Box::new(s)
    })
    .expect("renderer");

    let mut dl = DisplayList::new();
    dl.reset([48, 48], Color::BLACK);
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [2.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    assert!(renderer.render_frame(&dl, &motion, &mut atlas).is_ok());
    assert!(renderer.completed_fence() > 0);

    let (dev, _, _) = {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .unwrap();
        let (d, q) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        (d, q, ())
    };
    let mut s = MockSurface::new(dev.clone(), 16, 16, TextureUsages::RENDER_ATTACHMENT);
    s.actions.push_back(AcquireAction::Outdated);
    s.actions.push_back(AcquireAction::Ready);
    let frame = acquire_with_recovery(&mut s, &dev)
        .unwrap()
        .expect("recovered frame");
    assert_eq!(frame.texture().width(), 16);
    assert_eq!(s.reconfigure_count, 1);
}

#[cfg(target_os = "windows")]
#[test]
fn real_win32_wgpu_surface_renders_and_resizes() {
    use crate::{
        math::{LogicalSize, px},
        platform::windows::window::Win32Window,
        runtime::types::{Dispatcher, WindowConfig},
    };

    let _lock = crate::platform::windows::window::WIN32_GUI_TEST_LOCK.lock();
    let win = Win32Window::create_hidden(
        &WindowConfig {
            title: String::from("WgpuSurface Test"),
            size: LogicalSize::new(px(160.0), px(120.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: false,
            dark_mode: true,
        },
        Dispatcher::new(),
    )
    .expect("win32 hidden window");

    let display = win.raw_display_handle();
    let handle = win.raw_window_handle().expect("raw window handle");
    let mut renderer = WgpuRenderer::new_for_handles(
        display,
        handle,
        win.size(),
        win.scale_factor(),
        BackendMode::Auto,
        true,
    )
    .expect("wgpu surface renderer");
    let mut dl = DisplayList::new();
    dl.reset([160, 120], Color::hex(0x0B0E14));
    dl.emit_quad(EffectQuad::solid(
        [10.0, 10.0, 40.0, 30.0],
        [4.0; 4],
        [0.2, 0.6, 1.0, 1.0],
        0,
        0,
    ));
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    let stats = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("render");
    assert!(stats.draw_calls >= 1);
    renderer.resize_surface(200, 140);
    renderer.resize_surface(200, 140);
    let _ = renderer
        .render_motion_only(&dl, &motion, &mut atlas)
        .expect("motion");
    assert!(!renderer.backend_name().is_empty());

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let surf = unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(display),
                raw_window_handle: handle,
            })
            .expect("surface")
    };
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: Some(&surf),
        apply_limit_buckets: false,
    }))
    .expect("adapter");
    let (dev, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("device");
    let caps = surf.get_capabilities(&adapter);
    let cfg = choose_surface_config(&caps, 160, 120, true).expect("cfg");
    assert_eq!(cfg.color_space, SurfaceColorSpace::Srgb);
    assert!(cfg.format.has_srgb_suffix());
    surf.configure(&dev, &cfg);
    let mut wsurf = WgpuSurface::new(surf, cfg.clone());
    wsurf.reconfigure(&dev);
    let acquired = wsurf.acquire();
    let SurfaceAcquire::Ready(AcquiredFrame::Surface(st)) = acquired else {
        panic!("expected ready surface texture");
    };
    let sub = classify_surface_texture(CurrentSurfaceTexture::Suboptimal(st));
    let SurfaceAcquire::Ready(sub_frame) = sub else {
        panic!("expected ready suboptimal texture");
    };
    wsurf.present(&queue, sub_frame);
    let dummy_tex = dev.create_texture(&TextureDescriptor {
        label: Some("dummy_tex"),
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: cfg.format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    wsurf.present(&queue, AcquiredFrame::Texture(dummy_tex));
}

#[cfg(target_os = "macos")]
#[test]
fn wgpu_surface_lifecycle_on_macos_metal_layer() {
    use std::ffi::c_void;

    use objc2::rc::Retained;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_quartz_core::CAMetalLayer;

    let layer = CAMetalLayer::new();
    layer.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(160.0, 120.0),
    ));
    layer.setDrawableSize(CGSize::new(160.0, 120.0));
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let surf = unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
                Retained::as_ptr(&layer) as *mut c_void,
            ))
            .expect("metal surface")
    };
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: Some(&surf),
        apply_limit_buckets: false,
    }))
    .expect("metal adapter");
    let (dev, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("metal device");
    let caps = surf.get_capabilities(&adapter);
    let cfg = choose_surface_config(&caps, 160, 120, true).expect("cfg");
    assert_eq!(cfg.color_space, SurfaceColorSpace::Srgb);
    assert!(cfg.format.has_srgb_suffix());
    surf.configure(&dev, &cfg);
    let mut wsurf = WgpuSurface::new(surf, cfg.clone());
    assert_eq!(wsurf.dimensions(), (160, 120));
    assert_eq!(wsurf.format(), cfg.format);
    assert_eq!(wsurf.usage(), cfg.usage);
    wsurf.resize(&dev, 160, 120);
    wsurf.resize(&dev, 200, 140);
    wsurf.reconfigure(&dev);
    let acquired = wsurf.acquire();
    let SurfaceAcquire::Ready(AcquiredFrame::Surface(st)) = acquired else {
        panic!("expected ready metal surface texture");
    };
    let sub = classify_surface_texture(CurrentSurfaceTexture::Suboptimal(st));
    let SurfaceAcquire::Ready(sub_frame) = sub else {
        panic!("expected ready suboptimal metal texture");
    };
    let _ = sub_frame.texture();
    wsurf.present(&queue, sub_frame);
    let dummy_tex = dev.create_texture(&TextureDescriptor {
        label: Some("dummy_tex"),
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: cfg.format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    wsurf.present(&queue, AcquiredFrame::Texture(dummy_tex));
    drop(wsurf);
    drop(queue);
    drop(dev);
    drop(adapter);
    drop(instance);
    drop(layer);
}

#[cfg(target_os = "linux")]
#[test]
fn wgpu_renderer_new_for_handles_and_surface_lifecycle_on_linux_wayland() {
    use std::{
        os::unix::net::UnixStream,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    use crate::{
        platform::{linux::window::WaylandHost, types::PlatformHost},
        runtime::types::WindowConfig,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut sway = Command::new("sway")
        .args(["-c", "/dev/null"])
        .env("XDG_RUNTIME_DIR", tmp.path())
        .env("WLR_BACKENDS", "headless")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("WLR_RENDERER", "pixman")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn headless sway");

    let sock_path = tmp.path().join("wayland-1");
    let start = Instant::now();
    while !sock_path.exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(sock_path.exists(), "headless sway socket not created");

    let cfg = WindowConfig {
        title: "kytrix-surface-wayland".into(),
        size: LogicalSize::new(px(160.0), px(120.0)),
        ..WindowConfig::default()
    };
    let stream1 = UnixStream::connect(&sock_path).expect("connect sway 1");
    let host1 = WaylandHost::connect_socket(stream1, &cfg).expect("wayland host 1");
    let display1 = host1.raw_display_handle().expect("display 1");
    let handle1 = host1.raw_window_handle().expect("window 1");
    let mut renderer = WgpuRenderer::new_for_handles(
        display1,
        handle1,
        host1.size(),
        host1.scale_factor(),
        BackendMode::Auto,
        true,
    )
    .expect("wgpu wayland renderer");
    let mut dl = DisplayList::new();
    dl.reset([160, 120], Color::hex(0x0B0E14));
    dl.emit_quad(EffectQuad::solid(
        [10.0, 10.0, 40.0, 30.0],
        [4.0; 4],
        [0.2, 0.6, 1.0, 1.0],
        0,
        0,
    ));
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    let stats = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("render");
    assert!(stats.draw_calls >= 1);
    renderer.resize_surface(200, 140);
    renderer.resize_surface(200, 140);
    let _ = renderer
        .render_motion_only(&dl, &motion, &mut atlas)
        .expect("motion");
    assert!(!renderer.backend_name().is_empty());
    drop(renderer);
    drop(host1);

    let stream2 = UnixStream::connect(&sock_path).expect("connect sway 2");
    let host2 = WaylandHost::connect_socket(stream2, &cfg).expect("wayland host 2");
    {
        let display2 = host2.raw_display_handle().expect("display 2");
        let handle2 = host2.raw_window_handle().expect("window 2");
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surf = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(display2),
                    raw_window_handle: handle2,
                })
                .expect("wayland surface")
        };
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surf),
            apply_limit_buckets: false,
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: true,
                compatible_surface: Some(&surf),
                apply_limit_buckets: false,
            }))
        })
        .expect("wayland adapter");
        let (dev, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("wayland device");
        let caps = surf.get_capabilities(&adapter);
        let scfg = choose_surface_config(&caps, 160, 120, true).expect("cfg");
        assert_eq!(scfg.color_space, SurfaceColorSpace::Srgb);
        assert!(scfg.format.has_srgb_suffix());
        surf.configure(&dev, &scfg);
        let mut wsurf = WgpuSurface::new(surf, scfg.clone());
        wsurf.reconfigure(&dev);
        let acquired = wsurf.acquire();
        let SurfaceAcquire::Ready(AcquiredFrame::Surface(st)) = acquired else {
            panic!("expected ready wayland surface texture");
        };
        let sub = classify_surface_texture(CurrentSurfaceTexture::Suboptimal(st));
        let SurfaceAcquire::Ready(sub_frame) = sub else {
            panic!("expected ready suboptimal wayland texture");
        };
        wsurf.present(&queue, sub_frame);
        let dummy_tex = dev.create_texture(&TextureDescriptor {
            label: Some("dummy_tex"),
            size: Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: scfg.format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        wsurf.present(&queue, AcquiredFrame::Texture(dummy_tex));
        drop(wsurf);
        drop(queue);
        drop(dev);
        drop(adapter);
        drop(instance);
    }
    drop(host2);
    let _ = sway.kill();
    let _ = sway.wait();
}

#[test]
fn backend_helpers_default_trait_and_wgpu_pass_edge_paths_covered() {
    struct MinimalBackend(usize);
    impl RendererBackend for MinimalBackend {
        fn backend_name(&self) -> &'static str {
            "minimal"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.0 += 1;
            Ok(RenderStats::default())
        }
        fn completed_fence(&self) -> u64 {
            self.0 as u64
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Ok(RgbaImage {
                width: 1,
                height: 1,
                pixels: vec![0, 0, 0, 255],
            })
        }
    }
    let mut mb = MinimalBackend(0);
    let dl0 = DisplayList::new();
    let mot0 = MotionTable::new();
    let mut atl0 = GlyphAtlas::default();
    mb.resize_surface(10, 10);
    assert!(mb.render_motion_only(&dl0, &mot0, &mut atl0).is_ok());
    assert_eq!(mb.completed_fence(), 1);
    assert_eq!(mb.backend_name(), "minimal");
    assert!(mb.readback().is_ok());

    assert_eq!(backend_label(Backend::Dx12), "Wgpu(Dx12)");
    assert_eq!(backend_label(Backend::Metal), "Wgpu(Metal)");
    assert_eq!(backend_label(Backend::Vulkan), "Wgpu(Vulkan)");
    assert_eq!(backend_label(Backend::Gl), "Wgpu");
    assert!(matches!(device_init_err("e"), RenderError::DeviceInit(_)));
    assert!(matches!(surface_err("e"), RenderError::Surface(_)));
    assert!(matches!(readback_err("e"), RenderError::Readback(_)));

    assert!(!select_adapter_mode(BackendMode::Hardware, Ok::<bool, ()>).unwrap());
    assert!(select_adapter_mode(BackendMode::Software, Ok::<bool, ()>).unwrap());
    assert!(
        select_adapter_mode(BackendMode::Auto, |fb| if fb { Ok(true) } else { Err(()) }).unwrap()
    );
    assert!(select_adapter_mode(BackendMode::Auto, |_| Err::<(), ()>(())).is_err());

    let empty_caps = SurfaceCapabilities {
        usages: TextureUsages::RENDER_ATTACHMENT,
        ..Default::default()
    };
    assert!(choose_surface_config(&empty_caps, 10, 10, true).is_err());

    let unorm_only = SurfaceCapabilities {
        formats: vec![TextureFormat::Rgba8Unorm, TextureFormat::Bgra8Unorm],
        format_capabilities: vec![
            SurfaceFormatCapabilities {
                format: TextureFormat::Rgba8Unorm,
                color_spaces: SurfaceColorSpaces::SRGB,
            },
            SurfaceFormatCapabilities {
                format: TextureFormat::Bgra8Unorm,
                color_spaces: SurfaceColorSpaces::SRGB,
            },
        ],
        present_modes: vec![PresentMode::Immediate],
        alpha_modes: vec![CompositeAlphaMode::Opaque],
        usages: TextureUsages::RENDER_ATTACHMENT,
    };
    assert!(choose_surface_config(&unorm_only, 10, 10, false).is_err());

    let p3_only = SurfaceCapabilities {
        formats: vec![TextureFormat::Bgra8UnormSrgb],
        format_capabilities: vec![SurfaceFormatCapabilities {
            format: TextureFormat::Bgra8UnormSrgb,
            color_spaces: SurfaceColorSpaces::DISPLAY_P3 | SurfaceColorSpaces::PASS_THROUGH,
        }],
        present_modes: vec![PresentMode::Fifo],
        alpha_modes: vec![CompositeAlphaMode::Opaque],
        usages: TextureUsages::RENDER_ATTACHMENT,
    };
    assert!(choose_surface_config(&p3_only, 10, 10, false).is_err());

    let cfg_srgb = choose_surface_config(
        &SurfaceCapabilities {
            formats: vec![TextureFormat::Rgba8Unorm, TextureFormat::Bgra8UnormSrgb],
            format_capabilities: vec![
                SurfaceFormatCapabilities {
                    format: TextureFormat::Rgba8Unorm,
                    color_spaces: SurfaceColorSpaces::SRGB,
                },
                SurfaceFormatCapabilities {
                    format: TextureFormat::Bgra8UnormSrgb,
                    color_spaces: SurfaceColorSpaces::SRGB | SurfaceColorSpaces::DISPLAY_P3,
                },
            ],
            present_modes: vec![PresentMode::Immediate],
            alpha_modes: vec![CompositeAlphaMode::Opaque],
            usages: TextureUsages::RENDER_ATTACHMENT,
        },
        10,
        10,
        false,
    )
    .unwrap();
    assert_eq!(cfg_srgb.format, TextureFormat::Bgra8UnormSrgb);
    assert_eq!(cfg_srgb.color_space, SurfaceColorSpace::Srgb);
    assert_eq!(cfg_srgb.present_mode, PresentMode::Immediate);
    assert_eq!(cfg_srgb.alpha_mode, CompositeAlphaMode::Opaque);

    let cfg_def = choose_surface_config(
        &SurfaceCapabilities {
            formats: vec![TextureFormat::Rgba8UnormSrgb],
            format_capabilities: vec![SurfaceFormatCapabilities {
                format: TextureFormat::Rgba8UnormSrgb,
                color_spaces: SurfaceColorSpaces::SRGB,
            }],
            present_modes: Vec::new(),
            alpha_modes: Vec::new(),
            usages: TextureUsages::RENDER_ATTACHMENT,
        },
        0,
        0,
        true,
    )
    .unwrap();
    assert_eq!(cfg_def.format, TextureFormat::Rgba8UnormSrgb);
    assert_eq!(cfg_def.color_space, SurfaceColorSpace::Srgb);
    assert_eq!(cfg_def.present_mode, PresentMode::Fifo);
    assert_eq!(cfg_def.alpha_mode, CompositeAlphaMode::Auto);

    let _ = WgpuRenderer::new_headless(16, 16, BackendMode::Hardware);
    let mut hr = WgpuRenderer::new_headless(64, 64, BackendMode::Auto).expect("headless");
    assert!(!hr.backend_name().is_empty());
    hr.resize_surface(64, 64);

    let mut app = App::new();
    let wid = app.create_window("p", LogicalSize::new(px(64.0), px(64.0)), ScaleFactor::ONE);
    let root = app.window(wid).unwrap().root();
    let mut motion = MotionTable::new();
    let (mslot, _) = motion.bind_node_with_parent(
        root,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot {
            opacity: Some(0.5),
            ..NodeMotionSnapshot::IDENTITY
        },
    );

    let mut dl = DisplayList::new();
    dl.reset([64, 64], Color::srgb(0.4, 0.2, 0.8, 0.5));
    for _ in 0..160u32 {
        dl.push_clip([0.0, 0.0, 64.0, 64.0], [0.0; 4], 0);
        dl.pop_clip();
    }
    dl.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, mslot);
    dl.push_layer([0.0, 0.0, 64.0, 64.0], 0.6, 0);
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 24.0, 24.0],
        radii: [2.0; 4],
        blur_px: 3.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 20.0, 20.0],
        [0.0; 4],
        [0.8, 0.2, 0.3, 0.5],
        0,
        0,
    ));
    dl.pop_layer();
    dl.pop_layer();
    dl.pop_layer();
    dl.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl.emit_quad(EffectQuad::solid(
        [20.0, 20.0, 10.0, 10.0],
        [0.0; 4],
        [0.1, 0.9, 0.4, 1.0],
        0,
        0,
    ));

    let empty_img = Arc::new(DecodedImage::from_linear_premul_srgba8(0, 0, Bytes::new()));
    let bad_idx = dl.images.len() as u32;
    dl.images.push((ResourceId(999_000), empty_img));
    dl.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(bad_idx),
    );
    let empty_chart_idx = dl.charts.len() as u32;
    dl.charts.push(ChartDrawItem {
        tess: Arc::new(TessellatedChart::default()),
        clip_id: 0,
        motion_id: 0,
    });
    dl.items.push(RenderBatch::Chart(empty_chart_idx));
    dl.items.push(RenderBatch::BackdropBlur(999));

    let mut small_atlas = GlyphAtlas::new(256, 2);
    small_atlas.begin_frame(1, 0);
    let _ = small_atlas.alloc_upload_for_test(AtlasKind::Mask, 200, 200);
    small_atlas.begin_frame(2, 0);
    let _ = small_atlas.alloc_upload_for_test(AtlasKind::Mask, 200, 200);
    hr.render_frame(&dl, &motion, &mut small_atlas)
        .expect("render 1");
    let img = hr.readback().expect("readback semitransparent");
    assert_eq!((img.width, img.height), (64, 64));

    small_atlas.begin_frame(3, 0);
    let _ = small_atlas.alloc_upload_for_test(AtlasKind::Color, 200, 200);
    let mut dl2 = DisplayList::new();
    dl2.reset([64, 64], Color::BLACK);
    let one_px = Arc::new(DecodedImage::from_linear_premul_srgba8(
        1,
        1,
        Bytes::from(vec![255u8; 4]),
    ));
    for i in 0..520u32 {
        let idx = dl2.images.len() as u32;
        dl2.images
            .push((ResourceId(10_000 + i), Arc::clone(&one_px)));
        if i == 0 {
            dl2.emit_tex_quad(
                TexQuad {
                    rect: [0.0, 0.0, 4.0, 4.0],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: [1.0; 4],
                    radii: [0.0; 4],
                    meta: [0, 0, TexQuad::MODE_IMAGE, 0],
                },
                TexSource::Image(idx),
            );
        }
    }
    hr.render_frame(&dl2, &motion, &mut small_atlas)
        .expect("render 2");
    let mut big_atlas = GlyphAtlas::new(512, 2);
    big_atlas.begin_frame(1, 0);
    let _ = big_atlas.alloc_upload_for_test(AtlasKind::Mask, 4, 4);
    dl2.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    hr.render_frame(&dl2, &motion, &mut big_atlas)
        .expect("render 3 init");
    for _ in 0..530 {
        let _ = big_atlas.alloc_upload_for_test(AtlasKind::Mask, 4, 4);
    }
    hr.render_frame(&dl2, &motion, &mut big_atlas)
        .expect("render 4 full fallback");
}

#[test]
fn mode_image_unscaled_1to1_texel_exact_no_pad_stretch_or_edge_crop() {
    let mut hr = WgpuRenderer::new_headless(64, 64, BackendMode::Auto).expect("renderer");
    let mut atlas = GlyphAtlas::new(256, 2);
    let motion = MotionTable::new();
    let mut dl = DisplayList::new();
    dl.reset([64, 64], Color::BLACK);

    let (w, h) = (14usize, 14usize);
    let mut px_buf = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let on_border = x == 0 || x == w - 1 || y == 0 || y == h - 1;
            let on_cross = (x == 6 || y == 6) && (3..=10).contains(&x) && (3..=10).contains(&y);
            let o = (y * w + x) * 4;
            if on_border || on_cross {
                px_buf[o..o + 4].copy_from_slice(&[255, 255, 255, 255]);
            } else {
                px_buf[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
    let decoded = Arc::new(DecodedImage::from_linear_premul_srgba8(
        w as u32,
        h as u32,
        Bytes::from(px_buf),
    ));
    let idx = dl.images.len() as u32;
    dl.images.push((ResourceId(777_001), decoded));
    dl.emit_tex_quad(
        TexQuad {
            rect: [10.0, 12.0, 14.0, 14.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0, 1.0, 1.0, 1.0],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(idx),
    );

    hr.render_frame(&dl, &motion, &mut atlas).expect("render");
    let out = hr.readback().expect("readback");

    for y in 0..h {
        for x in 0..w {
            let on_border = x == 0 || x == w - 1 || y == 0 || y == h - 1;
            let on_cross = (x == 6 || y == 6) && (3..=10).contains(&x) && (3..=10).contains(&y);
            let p = out.pixel_at(10 + x as u32, 12 + y as u32);
            if on_border || on_cross {
                assert!(
                    p[0] >= 250 && p[1] >= 250 && p[2] >= 250,
                    "expected crisp white at ({x},{y}), got {p:?}"
                );
            } else {
                assert!(
                    p[0] <= 2 && p[1] <= 2 && p[2] <= 2,
                    "expected crisp black without bilinear smear at ({x},{y}), got {p:?}"
                );
            }
        }
    }
    for (ox, oy) in [(9, 12), (24, 12), (10, 11), (10, 26), (9, 11), (24, 26)] {
        let p = out.pixel_at(ox, oy);
        assert!(
            p[0] <= 2 && p[1] <= 2 && p[2] <= 2,
            "bleed at ({ox},{oy}): {p:?}"
        );
    }
}

#[test]
fn mode_image_cover_uv_subrect_clamps_without_bleed_and_rounded_aa_works() {
    let mut hr = WgpuRenderer::new_headless(64, 64, BackendMode::Auto).expect("renderer");
    let mut atlas = GlyphAtlas::new(256, 2);
    let motion = MotionTable::new();
    let mut dl = DisplayList::new();
    dl.reset([64, 64], Color::BLACK);

    let mut px_buf = vec![0u8; 8 * 8 * 4];
    for y in 0..8usize {
        for x in 0..8usize {
            let o = (y * 8 + x) * 4;
            if (2..6).contains(&x) && (2..6).contains(&y) {
                px_buf[o..o + 4].copy_from_slice(&[0, 255, 0, 255]);
            } else {
                px_buf[o..o + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
    }
    let decoded = Arc::new(DecodedImage::from_linear_premul_srgba8(
        8,
        8,
        Bytes::from(px_buf),
    ));
    let idx = dl.images.len() as u32;
    dl.images.push((ResourceId(777_002), decoded));
    dl.emit_tex_quad(
        TexQuad {
            rect: [16.0, 16.0, 16.0, 16.0],
            uv: [0.25, 0.25, 0.75, 0.75],
            color: [1.0, 1.0, 1.0, 1.0],
            radii: [4.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(idx),
    );

    hr.render_frame(&dl, &motion, &mut atlas).expect("render");
    let out = hr.readback().expect("readback");

    for y in 15..33u32 {
        for x in 15..33u32 {
            let p = out.pixel_at(x, y);
            assert!(p[0] <= 2, "red bleed outside sub-UV at ({x},{y}): {p:?}");
        }
    }
    let center = out.pixel_at(24, 24);
    assert!(center[1] >= 250 && center[0] <= 2);
    let corner = out.pixel_at(16, 16);
    assert!(
        corner[1] < 200,
        "rounded corner should clip/AA, got {corner:?}"
    );
}

#[test]
fn mode_mask_subpixel_pure_translate_is_exact_without_duplication_or_truncation() {
    let run_backend = |mode: BackendMode| {
        let mut hr = WgpuRenderer::new_headless(64, 64, mode).ok()?;
        let mut atlas = GlyphAtlas::new(256, 2);
        atlas.begin_frame(1, 0);
        let (gw, gh) = (10u16, 10u16);
        let mut glyph_px = vec![0u8; gw as usize * gh as usize * 4];
        for r in 0..gh as usize {
            let row_alpha = (40 + r * 20) as u8;
            for c in 0..gw as usize {
                let a = if c == r {
                    255
                } else if (1..9).contains(&c) {
                    row_alpha
                } else {
                    0
                };
                let o = (r * gw as usize + c) * 4;
                glyph_px[o..o + 4].copy_from_slice(&[a, a, a, a]);
            }
        }
        let entry = atlas
            .alloc_upload_rgba_for_test(AtlasKind::Mask, gw, gh, &glyph_px)
            .expect("mask glyph");

        let mut app = App::new();
        let wid = app.create_window(
            "glyph-snap",
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
        );
        let root = app.window(wid).expect("win").root();

        let render_at = |hr: &mut WgpuRenderer, atlas: &mut GlyphAtlas, tx: f32, ty: f32| {
            let mut motion = MotionTable::new();
            let (slot, _) = motion.bind_node_with_parent(
                root,
                0,
                Vec2::ZERO,
                1.0,
                NodeMotionSnapshot {
                    translate: Vec2::new(tx, ty),
                    ..NodeMotionSnapshot::IDENTITY
                },
            );
            let mut dl = DisplayList::new();
            dl.reset([64, 64], Color::BLACK);
            dl.emit_tex_quad(
                TexQuad::glyph(
                    [20.0, 20.0],
                    [entry.x, entry.y, entry.width, entry.height],
                    atlas.page_size() as f32,
                    [1.0; 4],
                    0,
                    slot,
                    false,
                ),
                TexSource::Atlas(entry.page),
            );
            hr.render_frame(&dl, &motion, atlas).expect("render");
            hr.readback().expect("readback")
        };

        let baseline = render_at(&mut hr, &mut atlas, 0.0, 0.0);
        for (tx, ty) in [
            (0.0f32, 0.0f32),
            (0.0, 0.25),
            (0.0, 0.49),
            (0.0, 0.5),
            (0.0, 0.51),
            (0.0, 0.75),
            (0.0, 1.5),
            (0.0, 2.5),
            (0.0, -0.5),
            (0.5, 0.0),
            (-0.5, 0.5),
            (1.5, -1.5),
        ] {
            let img = render_at(&mut hr, &mut atlas, tx, ty);
            let dx = (tx + 0.5).floor() as i32;
            let dy = (ty + 0.5).floor() as i32;
            for r in 0..gh as i32 {
                for c in 0..gw as i32 {
                    let expected = baseline.pixel_at((20 + c) as u32, (20 + r) as u32);
                    let actual = img.pixel_at((20 + dx + c) as u32, (20 + dy + r) as u32);
                    for ch in 0..4 {
                        assert!(
                            expected[ch].abs_diff(actual[ch]) <= 1,
                            "mode={mode:?} translate=({tx},{ty}) cell=({c},{r}) expected={expected:?} actual={actual:?}"
                        );
                    }
                }
            }
            for c in -1..=gw as i32 {
                let top_out = img.pixel_at((20 + dx + c) as u32, (19 + dy) as u32);
                let bot_out = img.pixel_at((20 + dx + c) as u32, (20 + dy + gh as i32) as u32);
                assert_eq!(top_out, [0, 0, 0, 255], "top bleed at ({tx},{ty}) col={c}");
                assert_eq!(bot_out, [0, 0, 0, 255], "bot bleed at ({tx},{ty}) col={c}");
            }
        }
        Some(())
    };

    assert!(run_backend(BackendMode::Auto).is_some());
    let _ = run_backend(BackendMode::Software);
}

#[test]
fn mode_mask_and_color_scaled_linear_have_zero_atlas_bleed() {
    let mut hr = WgpuRenderer::new_headless(64, 64, BackendMode::Auto).expect("renderer");
    let mut atlas = GlyphAtlas::new(256, 2);
    atlas.begin_frame(1, 0);

    let red = [255u8, 0, 0, 255].repeat(12 * 12);
    let _sentinel_c = atlas
        .alloc_upload_rgba_for_test(AtlasKind::Color, 12, 12, &red)
        .expect("color sentinel");
    let green = [0u8, 255, 0, 255].repeat(10 * 10);
    let color_entry = atlas
        .alloc_upload_rgba_for_test(AtlasKind::Color, 10, 10, &green)
        .expect("color glyph");
    let _sentinel_c2 = atlas
        .alloc_upload_rgba_for_test(AtlasKind::Color, 12, 12, &red)
        .expect("color sentinel 2");

    let solid_white = vec![255u8; 12 * 12 * 4];
    let _sentinel_m = atlas
        .alloc_upload_rgba_for_test(AtlasKind::Mask, 12, 12, &solid_white)
        .expect("mask sentinel");
    let mask_entry = atlas
        .alloc_upload_rgba_for_test(AtlasKind::Mask, 10, 10, &vec![255u8; 10 * 10 * 4])
        .expect("mask glyph");

    let mut app = App::new();
    let wid = app.create_window(
        "glyph-scale",
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
    );
    let root = app.window(wid).expect("win").root();

    for snap in [
        NodeMotionSnapshot {
            scale: Vec2::new(0.97, 0.97),
            translate: Vec2::new(0.5, 0.5),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            scale: Vec2::new(0.98, 0.98),
            rotate_rad: 0.1,
            ..NodeMotionSnapshot::IDENTITY
        },
    ] {
        let mut motion = MotionTable::new();
        let (slot_c, _) = motion.bind_node_with_parent(root, 0, Vec2::new(15.0, 15.0), 1.0, snap);
        let (slot_m, _) = motion.bind_node_with_parent(root, 0, Vec2::new(45.0, 15.0), 1.0, snap);
        let mut dl = DisplayList::new();
        dl.reset([64, 64], Color::BLACK);
        dl.emit_tex_quad(
            TexQuad::glyph(
                [10.0, 10.0],
                [
                    color_entry.x,
                    color_entry.y,
                    color_entry.width,
                    color_entry.height,
                ],
                atlas.page_size() as f32,
                [1.0; 4],
                0,
                slot_c,
                true,
            ),
            TexSource::Atlas(color_entry.page),
        );
        dl.emit_tex_quad(
            TexQuad::glyph(
                [40.0, 10.0],
                [
                    mask_entry.x,
                    mask_entry.y,
                    mask_entry.width,
                    mask_entry.height,
                ],
                atlas.page_size() as f32,
                [1.0; 4],
                0,
                slot_m,
                false,
            ),
            TexSource::Atlas(mask_entry.page),
        );
        hr.render_frame(&dl, &motion, &mut atlas).expect("render");
        let out = hr.readback().expect("readback");

        for y in 6..26u32 {
            for x in 6..26u32 {
                let p = out.pixel_at(x, y);
                assert!(
                    p[0] <= 2,
                    "red atlas bleed at ({x},{y}) for {snap:?}: {p:?}"
                );
            }
        }
        assert!(out.pixel_at(15, 15)[1] >= 245);
        assert!(out.pixel_at(45, 15)[0] >= 245);
    }
}

#[test]
fn mode_color_glyph_linear_blend_matches_cpu() {
    let mut hr = WgpuRenderer::new_headless(64, 64, BackendMode::Auto).expect("renderer");
    let mut atlas = GlyphAtlas::new(256, 2);
    atlas.begin_frame(1, 0);
    let motion = MotionTable::new();
    let bg = Color::hex(0x18181C);

    let mut glyph_px = [239u8, 110, 120, 128].repeat(10 * 10);
    crate::resources::premultiply_linear_srgba8(&mut glyph_px);
    let glyph_entry = atlas
        .alloc_upload_rgba_for_test(AtlasKind::Color, 10, 10, &glyph_px)
        .expect("color glyph");

    let mut dl = DisplayList::new();
    dl.reset([64, 64], bg);
    dl.emit_tex_quad(
        TexQuad::glyph(
            [20.0, 20.0],
            [
                glyph_entry.x,
                glyph_entry.y,
                glyph_entry.width,
                glyph_entry.height,
            ],
            atlas.page_size() as f32,
            [1.0; 4],
            0,
            0,
            true,
        ),
        TexSource::Atlas(glyph_entry.page),
    );
    hr.render_frame(&dl, &motion, &mut atlas).expect("render");
    let out = hr.readback().expect("readback");

    let got_glyph = out.pixel_at(25, 25);
    let exp_glyph = blend_over(Color::rgba8(239, 110, 120, 128), bg).to_srgb_u8();
    for ch in 0..4 {
        assert!(
            got_glyph[ch].abs_diff(exp_glyph[ch]) <= 2,
            "color glyph ch={ch}: got={got_glyph:?} expected={exp_glyph:?}"
        );
    }
}

#[test]
fn window_step_frame_preserves_dirty_state_when_surface_skips() {
    use crate::{
        animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
        style::{LayoutStyle, VisualStyle},
    };

    struct SkipBackend {
        skips: VecDeque<bool>,
        structural_renders: usize,
        motion_renders: usize,
        fence: u64,
    }

    impl RendererBackend for SkipBackend {
        fn backend_name(&self) -> &'static str {
            "skip-mock"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            let skipped = self.skips.pop_front().unwrap_or(false);
            if !skipped {
                self.structural_renders += 1;
                self.fence += 1;
            }
            Ok(RenderStats {
                draw_calls: usize::from(!skipped),
                backend_name: "skip-mock",
                skipped,
                ..Default::default()
            })
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            let skipped = self.skips.pop_front().unwrap_or(false);
            if !skipped {
                self.motion_renders += 1;
                self.fence += 1;
            }
            Ok(RenderStats {
                draw_calls: usize::from(!skipped),
                backend_name: "skip-mock",
                skipped,
                ..Default::default()
            })
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("mock".into()))
        }
    }

    let mut app = App::new();
    let wid = app.create_window(
        "skip-test",
        LogicalSize::new(px(160.0), px(120.0)),
        ScaleFactor::ONE,
    );
    let node = {
        let w = app.window_mut(wid).expect("window");
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default().with_background(Color::hex(0x224466)),
        )
        .expect("box")
    };
    let mut backend = SkipBackend {
        skips: VecDeque::from([true, false]),
        structural_renders: 0,
        motion_renders: 0,
        fence: 0,
    };

    let f1 = app
        .step_window_with(wid, 0.016, 0.016, &mut backend)
        .expect("f1");
    assert!(f1.render_stats.skipped);
    assert!(!f1.did_render);
    assert!(!f1.idle);
    assert!(app.window_needs_work(wid));
    assert_eq!(backend.structural_renders, 0);

    let f2 = app
        .step_window_with(wid, 0.032, 0.016, &mut backend)
        .expect("f2");
    assert!(!f2.render_stats.skipped);
    assert!(f2.did_render);
    assert_eq!(backend.structural_renders, 1);

    let f3 = app
        .step_window_with(wid, 0.048, 0.016, &mut backend)
        .expect("f3");
    assert!(f3.idle);

    let w = app.window_mut(wid).expect("window");
    let _ = w.animate_scalar(
        Some(node),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        TransitionCurve::Timed {
            duration_s: 0.05,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    backend.skips = VecDeque::from([false, true, false]);
    let f4 = app
        .step_window_with(wid, 0.064, 0.016, &mut backend)
        .expect("bind motion slot");
    assert!(f4.did_render);

    let f5 = app
        .step_window_with(wid, 0.200, 0.136, &mut backend)
        .expect("final motion skipped");
    assert!(f5.render_stats.skipped);
    assert!(!f5.did_render);
    assert!(!f5.idle);
    assert!(app.window_needs_work(wid));

    let f6 = app
        .step_window_with(wid, 0.216, 0.016, &mut backend)
        .expect("final motion retried");
    assert!(!f6.render_stats.skipped);
    assert!(f6.did_render);
    assert!(f6.motion_only_update);
    assert_eq!(backend.motion_renders, 1);
}

#[cfg(target_os = "windows")]
#[test]
fn real_cross_thread_win32_host_wgpu_surface_renders_and_resizes() {
    use crate::{
        platform::{types::PlatformHost, windows::window::Win32Host},
        runtime::types::WindowConfig,
    };

    let _lock = crate::platform::windows::window::WIN32_GUI_TEST_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("CrossThreadWgpuHost"),
        size: LogicalSize::new(px(180.0), px(120.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let host = Win32Host::create(&cfg, false).expect("create threaded host");
    let mut renderer = WgpuRenderer::new_for_handles(
        host.raw_display_handle(),
        host.raw_window_handle().expect("raw window handle"),
        host.size(),
        host.scale_factor(),
        BackendMode::Auto,
        true,
    )
    .expect("cross-thread wgpu renderer");

    let mut dl = DisplayList::new();
    dl.reset([180, 120], Color::hex(0x10141E));
    dl.emit_quad(EffectQuad::solid(
        [8.0, 8.0, 48.0, 32.0],
        [4.0; 4],
        [0.15, 0.75, 0.95, 1.0],
        0,
        0,
    ));
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    let first = renderer
        .render_frame(&dl, &motion, &mut atlas)
        .expect("first render");
    assert!(!first.skipped);

    for step in 0..8u32 {
        let w = 180 + step * 16;
        let h = 120 + step * 8;
        renderer.resize_surface(w, h);
        dl.reset([w, h], Color::hex(0x10141E));
        dl.emit_quad(EffectQuad::solid(
            [8.0, 8.0, 48.0, 32.0],
            [4.0; 4],
            [0.15, 0.75, 0.95, 1.0],
            0,
            0,
        ));
        let _ = renderer
            .render_frame(&dl, &motion, &mut atlas)
            .expect("resized render");
    }

    drop(renderer);
    drop(host);
}

#[test]
fn subviewport_overallocated_target_pixel_exact_parity_with_exact_target() {
    use crate::chart::GpuChartVertex;

    let build_scene = |w: u32, h: u32| -> DisplayList {
        let mut dl = DisplayList::new();
        dl.reset([w, h], Color::hex(0x0B0F17));
        dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
        dl.emit_quad(EffectQuad::solid(
            [12.0, 14.0, 140.0, 96.0],
            [8.0; 4],
            [0.16, 0.42, 0.86, 1.0],
            0,
            0,
        ));
        dl.emit_quad(EffectQuad::solid(
            [180.0, 40.0, 136.0, 152.0],
            [6.0; 4],
            [0.88, 0.32, 0.22, 0.9],
            0,
            0,
        ));
        let checker = {
            let mut px_buf = Vec::with_capacity(16 * 16 * 4);
            for y in 0..16u32 {
                for x in 0..16u32 {
                    if ((x / 4) ^ (y / 4)) & 1 == 0 {
                        px_buf.extend_from_slice(&[240, 200, 64, 255]);
                    } else {
                        px_buf.extend_from_slice(&[32, 168, 196, 255]);
                    }
                }
            }
            Arc::new(DecodedImage::from_linear_premul_srgba8(
                16,
                16,
                Bytes::from(px_buf),
            ))
        };
        let img_idx = dl.images.len() as u32;
        dl.images.push((ResourceId(902_101), checker));
        dl.emit_tex_quad(
            TexQuad {
                rect: [272.0, 156.0, 48.0, 44.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                radii: [4.0; 4],
                meta: [0, 0, TexQuad::MODE_IMAGE, 0],
            },
            TexSource::Image(img_idx),
        );
        let chart_idx = dl.charts.len() as u32;
        dl.charts.push(ChartDrawItem {
            tess: Arc::new(TessellatedChart {
                vertices: vec![
                    GpuChartVertex {
                        pos: [24.0, 170.0],
                        color: [0.1, 0.85, 0.55, 0.95],
                        aa_coord: 1.0,
                        aa_feather: 1.0,
                    },
                    GpuChartVertex {
                        pos: [150.0, 64.0],
                        color: [0.1, 0.85, 0.55, 0.95],
                        aa_coord: 1.0,
                        aa_feather: 1.0,
                    },
                    GpuChartVertex {
                        pos: [260.0, 180.0],
                        color: [0.1, 0.55, 0.95, 0.85],
                        aa_coord: 1.0,
                        aa_feather: 1.0,
                    },
                ],
                indices: vec![0, 1, 2],
                ..Default::default()
            }),
            clip_id: 0,
            motion_id: 0,
        });
        dl.items.push(RenderBatch::Chart(chart_idx));
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [40.0, 30.0, 160.0, 110.0],
            radii: [10.0; 4],
            blur_px: 3.6,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [164.0, 96.0, 156.0, 104.0],
            radii: [8.0; 4],
            blur_px: 10.5,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.push_layer([0.0, 0.0, w as f32, h as f32], 0.72, 0);
        dl.emit_quad(EffectQuad::solid(
            [80.0, 52.0, 224.0, 132.0],
            [12.0; 4],
            [0.95, 0.85, 0.25, 0.8],
            0,
            0,
        ));
        dl.pop_layer();
        dl
    };

    let motion = MotionTable::new();
    let mut exact_atlas = GlyphAtlas::default();
    let mut exact_renderer =
        WgpuRenderer::new_headless(320, 200, BackendMode::Auto).expect("exact renderer");
    let dl = build_scene(320, 200);
    exact_renderer
        .render_frame(&dl, &motion, &mut exact_atlas)
        .expect("exact render");
    let exact_img = exact_renderer.readback().expect("exact readback");

    let mut pooled_atlas = GlyphAtlas::default();
    let mut pooled_renderer =
        WgpuRenderer::new_headless_with_capacity(320, 200, 640, 512, BackendMode::Auto)
            .expect("pooled renderer");
    let mut poison_dl = DisplayList::new();
    poison_dl.reset([640, 512], Color::srgb(1.0, 0.0, 1.0, 1.0));
    poison_dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 640.0, 512.0],
        [0.0; 4],
        [1.0, 0.0, 1.0, 1.0],
        0,
        0,
    ));
    pooled_renderer
        .render_frame(&poison_dl, &motion, &mut pooled_atlas)
        .expect("poison render");

    pooled_renderer
        .render_frame(&dl, &motion, &mut pooled_atlas)
        .expect("pooled subviewport render");
    let pooled_img = pooled_renderer
        .readback()
        .expect("pooled subviewport readback");
    assert_eq!((pooled_img.width, pooled_img.height), (320, 200));

    let mut max_diff = 0u8;
    for y in 0..200u32 {
        for x in 0..320u32 {
            let a = exact_img.pixel_at(x, y);
            let b = pooled_img.pixel_at(x, y);
            for ch in 0..4 {
                max_diff = max_diff.max(a[ch].abs_diff(b[ch]));
            }
            assert!(
                max_diff <= 1,
                "subviewport pixel mismatch at ({x}, {y}): exact={a:?}, pooled={b:?}"
            );
        }
    }

    let full_img = pooled_renderer
        .readback_full_target()
        .expect("full target readback");
    assert_eq!((full_img.width, full_img.height), (640, 512));
    let clear_u8 = Color::hex(0x0B0F17).to_srgb_u8();
    for (x, y) in [
        (320, 0),
        (320, 199),
        (639, 100),
        (0, 200),
        (319, 200),
        (639, 511),
    ] {
        let got = full_img.pixel_at(x, y);
        for ch in 0..4 {
            assert!(
                got[ch].abs_diff(clear_u8[ch]) <= 1,
                "expected cleared outside subviewport at ({x}, {y}), got {got:?} vs {clear_u8:?}"
            );
        }
    }
}

#[test]
fn capacity_pooled_resize_storm_zero_reconfigure_and_zero_aux_realloc() {
    use crate::render::{
        capacity::{AUX_TARGET_QUANTUM, quantize_aux_capacity, should_trim_capacity},
        surface::quantize_surface_capacity,
    };

    assert_eq!(AUX_TARGET_QUANTUM, 512);
    assert_eq!(
        quantize_surface_capacity((800, 600), (2560, 1440), 16384),
        (2560, 1536)
    );
    assert_eq!(
        quantize_surface_capacity((1024, 1024), (1024, 1024), 16384),
        (1536, 1536)
    );
    assert_eq!(
        quantize_surface_capacity((2700, 1600), (2560, 1536), 16384),
        (3072, 2048)
    );
    assert_eq!(
        quantize_surface_capacity((5000, 3000), (2560, 1440), 4096),
        (4096, 3584)
    );
    assert_eq!(quantize_aux_capacity((800, 600), (0, 0)), (1024, 1024));
    assert_eq!(
        quantize_aux_capacity((520, 360), (1024, 1024)),
        (1024, 1024)
    );
    assert_eq!(
        quantize_aux_capacity((1024, 1024), (1024, 1024)),
        (1024, 1024)
    );
    assert_eq!(
        quantize_aux_capacity((1025, 1024), (1024, 1024)),
        (1536, 1024)
    );
    assert_eq!(
        quantize_aux_capacity((320, 200), (2048, 1536)),
        (2048, 1536)
    );
    assert!(should_trim_capacity((2048, 1536), (512, 512), 512));
    assert!(!should_trim_capacity((1024, 1024), (1024, 1024), 512));

    let mut renderer = WgpuRenderer::new_with_surface(BackendMode::Auto, |dev| {
        Box::new(MockSurface::new(
            dev.clone(),
            1536,
            1024,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        ))
    })
    .expect("renderer");

    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    let render_at = |r: &mut WgpuRenderer, atlas: &mut GlyphAtlas, w: u32, h: u32| {
        let mut dl = DisplayList::new();
        dl.reset([w, h], Color::hex(0x0B0F17));
        dl.emit_quad(EffectQuad::solid(
            [8.0, 8.0, (w / 2) as f32, (h / 2) as f32],
            [4.0; 4],
            [0.2, 0.5, 0.9, 1.0],
            0,
            0,
        ));
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [16.0, 16.0, 120.0, 80.0],
            radii: [6.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.push_layer([0.0, 0.0, w as f32, h as f32], 0.85, 0);
        dl.emit_quad(EffectQuad::solid(
            [24.0, 24.0, 64.0, 48.0],
            [4.0; 4],
            [0.9, 0.4, 0.2, 0.8],
            0,
            0,
        ));
        dl.pop_layer();
        r.render_frame(&dl, &motion, atlas).expect("render resized");
    };

    render_at(&mut renderer, &mut atlas, 960, 700);
    let baseline_allocs = renderer.aux_alloc_generation();
    let baseline_ubo_allocs = renderer.layer_ubo_alloc_generation();
    assert!(baseline_allocs >= 2);

    for step in 0..120u32 {
        let w = if step % 2 == 0 {
            1024 - (step * 4) % 700
        } else {
            320 + (step * 5) % 704
        };
        let h = if step % 3 == 0 {
            1024 - (step * 3) % 700
        } else {
            240 + (step * 4) % 784
        };
        render_at(&mut renderer, &mut atlas, w, h);
        assert_eq!(
            renderer.aux_alloc_generation(),
            baseline_allocs,
            "unexpected auxiliary GPU texture reallocation at step {step} ({w}x{h})"
        );
        assert_eq!(
            renderer.layer_ubo_alloc_generation(),
            baseline_ubo_allocs,
            "unexpected layer UBO reallocation at step {step}"
        );
    }
    assert!(renderer.max_observed_in_flight() <= 2);

    render_at(&mut renderer, &mut atlas, 1480, 960);
    let grown_allocs = renderer.aux_alloc_generation();
    assert!(grown_allocs > baseline_allocs);
    for (w, h) in [(1536, 1024), (420, 300), (1100, 820), (360, 260)] {
        render_at(&mut renderer, &mut atlas, w, h);
        assert_eq!(renderer.aux_alloc_generation(), grown_allocs);
        assert_eq!(renderer.layer_ubo_alloc_generation(), baseline_ubo_allocs);
    }
}

#[test]
fn render_pass_zero_transient_gpu_allocs_for_backdrop_and_layers() {
    let mut renderer = WgpuRenderer::new_with_surface(BackendMode::Auto, |dev| {
        Box::new(MockSurface::new(
            dev.clone(),
            1024,
            1024,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        ))
    })
    .expect("renderer");
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    let make_dl = |w: u32, h: u32| {
        let mut dl = DisplayList::new();
        dl.reset([w, h], Color::hex(0x0B0F17));
        dl.emit_quad(EffectQuad::solid(
            [0.0, 0.0, w as f32, h as f32],
            [0.0; 4],
            [0.12, 0.2, 0.35, 1.0],
            0,
            0,
        ));
        for i in 0..4u32 {
            let x = 16.0 + i as f32 * 220.0;
            dl.emit_backdrop_blur(BackdropBlurItem {
                rect: [x, 24.0, 140.0, 90.0],
                radii: [8.0; 4],
                blur_px: 14.0,
                clip_id: 0,
                motion_id: 0,
                pad: 0,
            });
        }
        dl.push_layer([0.0, 0.0, w as f32, h as f32], 0.8, 0);
        dl.push_layer([0.0, 0.0, w as f32, h as f32], 0.75, 0);
        dl.emit_quad(EffectQuad::solid(
            [40.0, 140.0, 200.0, 80.0],
            [6.0; 4],
            [0.9, 0.5, 0.2, 0.9],
            0,
            0,
        ));
        dl.pop_layer();
        dl.pop_layer();
        dl
    };

    let first = make_dl(960, 720);
    renderer
        .render_frame(&first, &motion, &mut atlas)
        .expect("warmup");
    let aux_gen = renderer.aux_alloc_generation();
    let ubo_gen = renderer.layer_ubo_alloc_generation();

    for i in 0..100u32 {
        let w = 640 + (i * 7) % 360;
        let h = 480 + (i * 5) % 480;
        let dl = make_dl(w, h);
        renderer
            .render_frame(&dl, &motion, &mut atlas)
            .expect("steady frame");
    }

    assert_eq!(renderer.aux_alloc_generation(), aux_gen);
    assert_eq!(renderer.layer_ubo_alloc_generation(), ubo_gen);
    assert!(renderer.max_observed_in_flight() <= 2);
}

#[test]
fn backdrop_blur_sibling_coalescing_and_overlap_pixel_parity() {
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();

    let mut disjoint_dl = DisplayList::new();
    disjoint_dl.reset([640, 200], Color::hex(0x0B0F17));
    disjoint_dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 320.0, 200.0],
        [0.0; 4],
        [0.15, 0.45, 0.85, 1.0],
        0,
        0,
    ));
    disjoint_dl.emit_quad(EffectQuad::solid(
        [320.0, 0.0, 320.0, 200.0],
        [0.0; 4],
        [0.85, 0.35, 0.2, 1.0],
        0,
        0,
    ));
    let rects = [
        [20.0, 30.0, 120.0, 120.0],
        [240.0, 30.0, 120.0, 120.0],
        [480.0, 30.0, 120.0, 120.0],
    ];
    for rect in rects {
        disjoint_dl.emit_backdrop_blur(BackdropBlurItem {
            rect,
            radii: [8.0; 4],
            blur_px: 14.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
    }

    let mut coalesced_r =
        WgpuRenderer::new_headless(640, 200, BackendMode::Auto).expect("coalesced renderer");
    coalesced_r
        .render_frame(&disjoint_dl, &motion, &mut atlas)
        .expect("render disjoint");
    assert_eq!(coalesced_r.backdrop_copy_count(), 1);
    assert_eq!(coalesced_r.kawase_pass_count(), 2);
    let coalesced_img = coalesced_r.readback().expect("coalesced readback");

    for rect in rects {
        let mut ref_dl = DisplayList::new();
        ref_dl.reset([640, 200], Color::hex(0x0B0F17));
        ref_dl.emit_quad(EffectQuad::solid(
            [0.0, 0.0, 320.0, 200.0],
            [0.0; 4],
            [0.15, 0.45, 0.85, 1.0],
            0,
            0,
        ));
        ref_dl.emit_quad(EffectQuad::solid(
            [320.0, 0.0, 320.0, 200.0],
            [0.0; 4],
            [0.85, 0.35, 0.2, 1.0],
            0,
            0,
        ));
        ref_dl.emit_backdrop_blur(BackdropBlurItem {
            rect,
            radii: [8.0; 4],
            blur_px: 14.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        let mut ref_r =
            WgpuRenderer::new_headless(640, 200, BackendMode::Auto).expect("ref renderer");
        ref_r
            .render_frame(&ref_dl, &motion, &mut atlas)
            .expect("render ref");
        let ref_img = ref_r.readback().expect("ref readback");
        let x0 = rect[0] as u32;
        let y0 = rect[1] as u32;
        let x1 = (rect[0] + rect[2]) as u32;
        let y1 = (rect[1] + rect[3]) as u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let a = coalesced_img.pixel_at(x, y);
                let b = ref_img.pixel_at(x, y);
                for ch in 0..4 {
                    assert!(
                        a[ch].abs_diff(b[ch]) <= 1,
                        "coalesced blur mismatch at ({x}, {y}): got={a:?}, ref={b:?}"
                    );
                }
            }
        }
    }

    let mut overlap_dl = DisplayList::new();
    overlap_dl.reset([320, 200], Color::hex(0x0B0F17));
    overlap_dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 320.0, 200.0],
        [0.0; 4],
        [0.3, 0.6, 0.9, 1.0],
        0,
        0,
    ));
    overlap_dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [40.0, 30.0, 140.0, 100.0],
        radii: [8.0; 4],
        blur_px: 10.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    overlap_dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [120.0, 60.0, 140.0, 100.0],
        radii: [8.0; 4],
        blur_px: 10.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let mut overlap_r =
        WgpuRenderer::new_headless(320, 200, BackendMode::Auto).expect("overlap renderer");
    overlap_r
        .render_frame(&overlap_dl, &motion, &mut atlas)
        .expect("render overlap");
    assert_eq!(overlap_r.backdrop_copy_count(), 2);
    assert_eq!(overlap_r.kawase_pass_count(), 4);
}

#[test]
fn capacity_pooling_monotonic_during_drag_and_trims_after_idle() {
    let mut renderer = WgpuRenderer::new_with_surface(BackendMode::Auto, |dev| {
        Box::new(MockSurface::new(
            dev.clone(),
            2560,
            1536,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        ))
    })
    .expect("renderer");
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::default();
    let draw = |r: &mut WgpuRenderer, atlas: &mut GlyphAtlas, w: u32, h: u32| {
        r.resize_surface(w, h);
        let mut dl = DisplayList::new();
        dl.reset([w, h], Color::hex(0x0B0F17));
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [16.0, 16.0, (w / 2).max(16) as f32, (h / 2).max(16) as f32],
            radii: [6.0; 4],
            blur_px: 12.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        r.render_frame(&dl, &motion, atlas).expect("render");
    };

    draw(&mut renderer, &mut atlas, 900, 640);
    assert_eq!(renderer.backdrop_capacity(), Some((1024, 1024)));

    draw(&mut renderer, &mut atlas, 2200, 1400);
    assert_eq!(renderer.backdrop_capacity(), Some((2560, 1536)));
    let high_gen = renderer.aux_alloc_generation();
    let high_alloc_bytes = renderer
        .allocator_report()
        .map(|rep| rep.total_allocated_bytes);

    for (w, h) in [(480, 320), (700, 500), (2200, 1400), (420, 300)] {
        draw(&mut renderer, &mut atlas, w, h);
        assert_eq!(renderer.aux_alloc_generation(), high_gen);
        assert_eq!(renderer.backdrop_capacity(), Some((2560, 1536)));
    }

    renderer.trim_idle_resources();
    assert_eq!(renderer.backdrop_capacity(), None);

    draw(&mut renderer, &mut atlas, 420, 300);
    assert_eq!(renderer.backdrop_capacity(), Some((512, 512)));
    if let (Some(high), Some(after)) = (
        high_alloc_bytes,
        renderer
            .allocator_report()
            .map(|rep| rep.total_allocated_bytes),
    ) {
        assert!(
            after < high,
            "expected trim_idle_resources to reduce GPU allocated bytes: before={high}, after={after}"
        );
    }
}
