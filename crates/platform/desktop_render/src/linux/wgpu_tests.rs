use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use wgpu::{
    Backend, CompositeAlphaMode, CurrentSurfaceTexture, Device, Extent3d, PresentMode, Queue,
    SurfaceCapabilities, SurfaceColorSpace, SurfaceColorSpaces, SurfaceFormatCapabilities, Texture,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};

use super::{
    renderer::{WgpuRenderer, backend_label, choose_surface_config},
    surface::{
        AcquiredFrame, RenderSurface, SurfaceAcquire, acquire_with_recovery,
        classify_surface_texture,
    },
};
use crate::{
    capacity::BackendMode,
    color::srgb_u8_to_linear,
    error::RenderError,
    packet::{
        AtlasDirtyRectRef, AtlasKind, AtlasPageRef, AtlasSource, BackdropBlurItem, ChartDrawItem,
        DecodedImage, EffectQuad, FramePacket, GpuAmbientBackdrop, GpuBrandLoader, GpuChartGlow,
        GpuChartVertex, GpuClipEntry, GpuMotionSlot, RenderBatch, RenderDamage, ResourceId,
        TessellatedChart, TexQuad, TexSource,
    },
};

struct TestAtlas {
    seq: u64,
    size: u16,
    pages: Vec<(AtlasKind, u64, u64, Vec<u8>)>,
    dirty: Vec<(u16, u64, u16, u16, u16, u16, Vec<u8>)>,
    incremental: bool,
}

impl TestAtlas {
    fn new(size: u16) -> Self {
        Self {
            seq: 1,
            size,
            pages: vec![
                (
                    AtlasKind::Mask,
                    1,
                    1,
                    vec![255; size as usize * size as usize],
                ),
                (
                    AtlasKind::Color,
                    1,
                    1,
                    vec![200; size as usize * size as usize * 4],
                ),
            ],
            dirty: Vec::new(),
            incremental: true,
        }
    }
}

impl AtlasSource for TestAtlas {
    fn current_seq(&self) -> u64 {
        self.seq
    }

    fn page_size(&self) -> u16 {
        self.size
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_ref(&self, page: u16) -> Option<AtlasPageRef<'_>> {
        self.pages
            .get(page as usize)
            .map(|(kind, epoch, rev, px)| AtlasPageRef {
                kind: *kind,
                size: self.size,
                epoch: *epoch,
                revision: *rev,
                pixels: px,
            })
    }

    fn for_each_dirty_rect_since(
        &self,
        _after_seq: u64,
        f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        if !self.incremental {
            return None;
        }
        for (page, epoch, x, y, width, height, pixels) in &self.dirty {
            f(AtlasDirtyRectRef {
                page: *page,
                epoch: *epoch,
                x: *x,
                y: *y,
                width: *width,
                height: *height,
                pixels,
            });
        }
        Some(())
    }
}

struct MockSurface {
    dims: (u32, u32),
    format: TextureFormat,
    usage: TextureUsages,
    tex: Option<Texture>,
    outcomes: VecDeque<SurfaceAcquire>,
    presents: usize,
    reconfigures: usize,
}

impl MockSurface {
    fn new(device: &Device, dims: (u32, u32)) -> Self {
        let format = TextureFormat::Rgba8UnormSrgb;
        let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
        let tex = make_surface_tex(device, dims, format, usage);
        Self {
            dims,
            format,
            usage,
            tex: Some(tex),
            outcomes: VecDeque::new(),
            presents: 0,
            reconfigures: 0,
        }
    }
}

fn make_surface_tex(
    device: &Device,
    dims: (u32, u32),
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: dims.0.max(1),
            height: dims.1.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

impl RenderSurface for MockSurface {
    fn dimensions(&self) -> (u32, u32) {
        self.dims
    }

    fn usage(&self) -> TextureUsages {
        self.usage
    }

    fn format(&self) -> TextureFormat {
        self.format
    }

    fn resize(&mut self, device: &Device, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if self.dims != (w, h) {
            self.dims = (w, h);
            self.reconfigure(device);
        }
    }

    fn reconfigure(&mut self, device: &Device) {
        self.reconfigures += 1;
        self.tex = Some(make_surface_tex(device, self.dims, self.format, self.usage));
    }

    fn acquire(&mut self) -> SurfaceAcquire {
        self.outcomes.pop_front().unwrap_or_else(|| {
            SurfaceAcquire::Ready(AcquiredFrame::Texture(self.tex.clone().unwrap()))
        })
    }

    fn present(&mut self, _queue: &Queue, frame: AcquiredFrame) {
        self.presents += 1;
        drop(frame);
    }
}

#[test]
fn surface_helpers_and_config_selection() {
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Timeout),
        SurfaceAcquire::Skip
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Occluded),
        SurfaceAcquire::Skip
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Outdated),
        SurfaceAcquire::Recoverable { lost: false }
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Lost),
        SurfaceAcquire::Recoverable { lost: true }
    ));
    assert!(matches!(
        classify_surface_texture(CurrentSurfaceTexture::Validation),
        SurfaceAcquire::Fatal(_)
    ));

    assert_eq!(backend_label(Backend::Dx12), "Wgpu(Dx12)");
    assert_eq!(backend_label(Backend::Metal), "Wgpu(Metal)");
    assert_eq!(backend_label(Backend::Vulkan), "Wgpu(Vulkan)");
    assert_eq!(backend_label(Backend::Gl), "Wgpu");

    let empty_caps = SurfaceCapabilities::default();
    assert!(choose_surface_config(&empty_caps, 100, 100, true).is_err());

    let caps = SurfaceCapabilities {
        formats: vec![TextureFormat::Bgra8UnormSrgb],
        format_capabilities: vec![SurfaceFormatCapabilities {
            format: TextureFormat::Bgra8UnormSrgb,
            color_spaces: SurfaceColorSpaces::SRGB,
        }],
        present_modes: vec![PresentMode::Fifo, PresentMode::Mailbox],
        alpha_modes: vec![
            CompositeAlphaMode::Opaque,
            CompositeAlphaMode::PreMultiplied,
        ],
        usages: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    };
    let cfg = choose_surface_config(&caps, 0, 200, true).unwrap();
    assert_eq!((cfg.width, cfg.height), (1, 200));
    assert_eq!(cfg.present_mode, PresentMode::Mailbox);
    assert_eq!(cfg.alpha_mode, CompositeAlphaMode::PreMultiplied);
    assert_eq!(cfg.color_space, SurfaceColorSpace::Srgb);
}

#[test]
fn wgpu_renderer_renders_full_packet_and_incremental_atlas() {
    let mut r = WgpuRenderer::new_headless(128, 128, BackendMode::Auto).unwrap();
    assert!(!r.backend_name().is_empty());
    r.set_frame_damage(RenderDamage::Full);
    r.set_in_modal_loop(false);
    assert!(!r.will_reconfigure_on_resize(128, 128));
    assert_eq!(r.last_gpu_time_us(), 0.0);
    let _ = r.gpu_telemetry();
    let _ = r.allocator_report();

    let mut atlas = TestAtlas::new(16);
    let clips = [
        GpuClipEntry {
            rect: [0.0, 0.0, 128.0, 128.0],
            radii: [0.0; 4],
            parent: -1,
            motion_id: 0,
            pad: [0; 2],
        },
        GpuClipEntry {
            rect: [8.0, 8.0, 100.0, 100.0],
            radii: [6.0; 4],
            parent: 0,
            motion_id: 1,
            pad: [0; 2],
        },
    ];
    let mut fx_quad = EffectQuad::solid(
        [12.0, 12.0, 48.0, 48.0],
        [4.0; 4],
        [0.2, 0.4, 0.8, 1.0],
        1,
        1,
    );
    fx_quad.meta[3] = 1;
    let quads = [
        EffectQuad::solid(
            [4.0, 4.0, 120.0, 120.0],
            [0.0; 4],
            [0.1, 0.1, 0.2, 1.0],
            0,
            0,
        ),
        fx_quad,
    ];
    let tex_quads = [
        TexQuad::glyph([16.0, 16.0], [0, 0, 8, 8], 16.0, [1.0; 4], 1, 1, false),
        TexQuad::glyph([28.0, 16.0], [0, 0, 8, 8], 16.0, [1.0; 4], 1, 1, true),
        TexQuad {
            rect: [44.0, 16.0, 16.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [2.0; 4],
            meta: [1, 1, TexQuad::MODE_IMAGE, 0],
        },
        TexQuad {
            rect: [68.0, 16.0, 16.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [1, 1, TexQuad::MODE_IMAGE, 0],
        },
    ];
    let chart = ChartDrawItem {
        clip_id: 1,
        motion_id: 1,
        tess: Arc::new(TessellatedChart {
            vertices: vec![
                GpuChartVertex {
                    pos: [20.0, 80.0],
                    color: [1.0, 0.2, 0.2, 1.0],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                },
                GpuChartVertex {
                    pos: [60.0, 80.0],
                    color: [0.2, 1.0, 0.2, 1.0],
                    aa_coord: 0.5,
                    aa_feather: 1.0,
                },
                GpuChartVertex {
                    pos: [40.0, 40.0],
                    color: [0.2, 0.2, 1.0, 1.0],
                    aa_coord: 1.0,
                    aa_feather: 1.0,
                },
            ],
            indices: vec![0, 1, 2],
            glows: vec![],
        }),
    };
    let glows = [GpuChartGlow {
        bounds: [20.0, 40.0, 40.0, 40.0],
        color: [0.1, 0.9, 0.4, 0.6],
        geom_a: [20.0, 80.0, 60.0, 80.0],
        geom_b: [40.0, 40.0, 20.0, 80.0],
        geom_c: [1.0, 4.0, 0.0, 0.0],
        falloff: [1.0, 0.0, 0.0, 0.0],
        kind: 0,
        clip_id: 1,
        motion_id: 1,
        max_r: 4.0,
    }];
    let blurs = [
        BackdropBlurItem {
            rect: [10.0, 10.0, 40.0, 40.0],
            radii: [4.0; 4],
            blur_px: 3.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [50.0, 50.0, 48.0, 48.0],
            radii: [6.0; 4],
            blur_px: 10.0,
            clip_id: 1,
            motion_id: 1,
            pad: 0,
        },
    ];
    let loaders = [GpuBrandLoader {
        rect: [90.0, 90.0, 24.0, 24.0],
        opacity: 0.9,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    }];
    let img_ok = Arc::new(DecodedImage::from_linear_premul_srgba8(
        2,
        2,
        Bytes::from_static(&[255; 16]),
    ));
    let img_bad = Arc::new(DecodedImage::from_linear_premul_srgba8(
        2,
        2,
        Bytes::from_static(&[1, 2]),
    ));
    let images = [(ResourceId(1), img_ok), (ResourceId(99), img_bad)];
    let items = [
        RenderBatch::Quads { start: 0, count: 2 },
        RenderBatch::BackdropBlur(0),
        RenderBatch::BackdropBlur(1),
        RenderBatch::PushLayer {
            bounds: [8.0, 8.0, 80.0, 80.0],
            opacity: 0.8,
            clip_id: 1,
            motion_id: 1,
        },
        RenderBatch::TexQuads {
            start: 0,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::TexQuads {
            start: 1,
            count: 1,
            source: TexSource::Atlas(1),
        },
        RenderBatch::TexQuads {
            start: 2,
            count: 1,
            source: TexSource::Image(1),
        },
        RenderBatch::TexQuads {
            start: 3,
            count: 1,
            source: TexSource::Image(99),
        },
        RenderBatch::Chart(0),
        RenderBatch::ChartGlows { start: 0, count: 1 },
        RenderBatch::BrandLoaders { start: 0, count: 1 },
        RenderBatch::PushLayer {
            bounds: [10.0, 10.0, 20.0, 20.0],
            opacity: 0.0,
            clip_id: 0,
            motion_id: 0,
        },
        RenderBatch::PopLayer,
        RenderBatch::PopLayer,
        RenderBatch::PushLayer {
            bounds: [4.0, 4.0, 16.0, 16.0],
            opacity: 0.5,
            clip_id: 0,
            motion_id: 0,
        },
    ];
    let motion_slots = [GpuMotionSlot::IDENTITY, GpuMotionSlot::IDENTITY];
    let packet = FramePacket {
        viewport_px: [128, 128],
        clear_color_linear: [0.05, 0.05, 0.08, 1.0],
        generation: 1,
        ambient_backdrop: Some(GpuAmbientBackdrop::default()),
        clips: &clips,
        quads: &quads,
        tex_quads: &tex_quads,
        charts: &[chart],
        chart_glows: &glows,
        images: &images,
        backdrop_blurs: &blurs,
        brand_loaders: &loaders,
        items: &items,
        motion_slots: &motion_slots,
        motion_affine_animated: &[false, false],
        motion_generation: 1,
    };

    let stats = r.render_first_frame(&packet, &atlas).unwrap();
    assert!(stats.draw_calls > 0);
    assert_eq!(r.completed_fence(), 1);
    assert!(r.batch_rebuilds() >= 1);
    assert!(r.kawase_pass_count() > 0);
    assert!(r.backdrop_copy_count() > 0);
    assert!(r.backdrop_capacity().is_some());
    assert!(r.max_observed_in_flight() >= 1);
    assert!(r.aux_alloc_generation() >= 1);
    assert!(r.layer_ubo_alloc_generation() >= 1);

    let img = r.readback().unwrap();
    assert_eq!((img.width, img.height), (128, 128));

    atlas.seq = 2;
    atlas.dirty.push((0, 1, 2, 2, 4, 4, vec![128; 16]));
    atlas.dirty.push((1, 1, 0, 0, 2, 2, vec![64; 16]));
    let _ = r.render_motion_only(&packet, &atlas).unwrap();

    atlas.seq = 3;
    atlas.incremental = false;
    atlas.pages[0].2 = 2;
    let _ = r.render_frame(&packet, &atlas).unwrap();
    assert!(r.trim_idle_resources().is_ok());
}

#[test]
fn wgpu_renderer_subregion_and_surface_recovery_paths() {
    let mut r =
        WgpuRenderer::new_headless_with_capacity(64, 64, 512, 512, BackendMode::Auto).unwrap();
    let atlas = TestAtlas::new(8);
    let q = EffectQuad::solid([0.0, 0.0, 64.0, 64.0], [0.0; 4], [1.0, 0.0, 0.0, 1.0], 0, 0);
    let items = [RenderBatch::Quads { start: 0, count: 1 }];
    let pkt = FramePacket {
        viewport_px: [64, 64],
        generation: 1,
        quads: &[q],
        items: &items,
        ..FramePacket::empty()
    };
    let _ = r.render_frame(&pkt, &atlas).unwrap();
    let active_img = r.readback().unwrap();
    let full_img = r.readback_full_target().unwrap();
    assert_eq!((active_img.width, active_img.height), (64, 64));
    assert_eq!((full_img.width, full_img.height), (512, 512));

    let mut sr = WgpuRenderer::new_with_surface(BackendMode::Auto, |dev| {
        let mut ms = MockSurface::new(dev, (64, 64));
        ms.outcomes.push_back(SurfaceAcquire::Skip);
        ms.outcomes
            .push_back(SurfaceAcquire::Recoverable { lost: false });
        Box::new(ms)
    })
    .unwrap();
    assert!(sr.readback().is_err());
    assert!(sr.will_reconfigure_on_resize(128, 128));
    sr.resize(128, 128);
    let s1 = sr.render_frame(&pkt, &atlas).unwrap();
    assert!(s1.skipped);
    let s2 = sr.render_frame(&pkt, &atlas).unwrap();
    assert!(!s2.skipped);
    assert!(sr.trim_idle_resources().is_ok());

    let (dev, _queue, _) = WgpuRenderer::acquire_headless_device(BackendMode::Auto).unwrap();
    let mut err_surf = MockSurface::new(&dev, (32, 32));
    err_surf
        .outcomes
        .push_back(SurfaceAcquire::Recoverable { lost: false });
    err_surf
        .outcomes
        .push_back(SurfaceAcquire::Recoverable { lost: true });
    assert!(matches!(
        acquire_with_recovery(&mut err_surf, &dev),
        Err(RenderError::Surface(_))
    ));
    err_surf
        .outcomes
        .push_back(SurfaceAcquire::Recoverable { lost: true });
    err_surf
        .outcomes
        .push_back(SurfaceAcquire::Fatal("fatal".into()));
    assert!(matches!(
        acquire_with_recovery(&mut err_surf, &dev),
        Err(RenderError::Surface(_))
    ));
}

fn hex_linear(hex: u32) -> [f32; 4] {
    [
        srgb_u8_to_linear(((hex >> 16) & 0xFF) as u8),
        srgb_u8_to_linear(((hex >> 8) & 0xFF) as u8),
        srgb_u8_to_linear((hex & 0xFF) as u8),
        1.0,
    ]
}

#[test]
fn wgpu_r8_mask_bipolar_contrast_readback() {
    let mut atlas = TestAtlas::new(32);
    let mask = &mut atlas.pages[0].3;
    mask.fill(0);
    for (tile_x, val) in [(1usize, 0u8), (11usize, 128u8), (21usize, 255u8)] {
        for y in 1usize..9 {
            let row = y * 32 + tile_x;
            mask[row..row + 8].fill(val);
        }
    }
    let uv = |tx: f32| [tx / 32.0, 1.0 / 32.0, (tx + 8.0) / 32.0, 9.0 / 32.0];

    for (bg_hex, fg_hex, mid_max) in [
        (0xDDD6C7u32, 0x151311u32, 140u8),
        (0x292930u32, 0xEDEBE6u32, 165u8),
    ] {
        let mut r = WgpuRenderer::new_headless(64, 64, BackendMode::Auto).expect("headless");
        let fg = hex_linear(fg_hex);
        let tex_quads = [
            TexQuad {
                rect: [8.0, 8.0, 8.0, 8.0],
                uv: uv(1.0),
                color: fg,
                radii: [0.0; 4],
                meta: [0, 0, TexQuad::MODE_MASK, 0],
            },
            TexQuad {
                rect: [24.0, 8.0, 8.0, 8.0],
                uv: uv(11.0),
                color: fg,
                radii: [0.0; 4],
                meta: [0, 0, TexQuad::MODE_MASK, 0],
            },
            TexQuad {
                rect: [40.0, 8.0, 8.0, 8.0],
                uv: uv(21.0),
                color: fg,
                radii: [0.0; 4],
                meta: [0, 0, TexQuad::MODE_MASK, 0],
            },
        ];
        let items = [RenderBatch::TexQuads {
            start: 0,
            count: 3,
            source: TexSource::Atlas(0),
        }];
        let motions = [GpuMotionSlot::IDENTITY];
        let pkt = FramePacket {
            viewport_px: [64, 64],
            clear_color_linear: hex_linear(bg_hex),
            generation: 1,
            tex_quads: &tex_quads,
            items: &items,
            motion_slots: &motions,
            motion_affine_animated: &[false],
            ..FramePacket::empty()
        };
        let stats = r.render_frame(&pkt, &atlas).expect("render mask");
        assert_eq!(stats.atlas_upload_bytes, 32 * 32);
        let img = r.readback().expect("readback");
        let bg_px = img.pixel_at(12, 12);
        let mid_px = img.pixel_at(28, 12);
        let fg_px = img.pixel_at(44, 12);
        let exp_bg = [
            ((bg_hex >> 16) & 0xFF) as u8,
            ((bg_hex >> 8) & 0xFF) as u8,
            (bg_hex & 0xFF) as u8,
        ];
        let exp_fg = [
            ((fg_hex >> 16) & 0xFF) as u8,
            ((fg_hex >> 8) & 0xFF) as u8,
            (fg_hex & 0xFF) as u8,
        ];
        for c in 0..3 {
            assert!(bg_px[c].abs_diff(exp_bg[c]) <= 1);
            assert!(mid_px[c] <= mid_max);
            assert!(fg_px[c].abs_diff(exp_fg[c]) <= 1);
        }
        assert!(mid_px[0] > exp_fg[0].min(exp_bg[0]) && mid_px[0] < exp_fg[0].max(exp_bg[0]));
    }
}
