use windows::Win32::{Foundation::RECT, Graphics::Direct3D12::D3D12_VIEWPORT};

use super::{
    GpuRenderer,
    persist::rtv_handle,
    plan::TargetState,
    record::{bind_frame, draw_ops, draw_root_composite, geometry_root, root_uniform},
};
use crate::{
    error::EngineError,
    math::{
        DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, LogicalSize, Transform, dp, px,
    },
    paint::{
        atlas::{AtlasKind, AtlasTile},
        color::{Color, ColorResolver},
        geometry::{GeometryId, GeometryPipeline, IndexType, Topology},
        instance::{FrameOp, GeometryDrawGpu, InstanceEncoder},
        primitive::{
            CanvasDraw, GeometryDraw, GlyphRun, Image, PositionedGlyph, Primitive, Quad, QuadPaint,
            Shadow,
        },
        scene::ChunkStore,
    },
    render::{
        batch::FastPathDraws,
        chain::{ChainId, ClipId, EffectId, Palettes, TransformId},
        compositor::{FramePlan, Plan, plan},
        damage::DamageSummary,
        frame::FramePayload,
        layer::{DrawView, LayerOp, LayerPlan, LayerTarget, LayerTargetKey, layer_slot},
        timer::FrameTimings,
    },
    window::FrameIndex,
};

fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::render::windows::device::gpu_test_lock()
}

fn spec(page: u32, layers: u32) -> crate::render::AtlasArraySpec {
    crate::render::AtlasArraySpec { page, layers }
}

fn warp_renderer(size: (u32, u32)) -> Option<GpuRenderer> {
    match GpuRenderer::new_warp_offscreen(size) {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            eprintln!("skip: WARP renderer unavailable: {error}");
            None
        }
    }
}

#[test]
fn dropping_a_renderer_releases_its_shared_device_resources() {
    let _guard = lock();
    let shared = crate::render::windows::device::SharedGpu::new_warp().expect("WARP shared gpu");
    assert_eq!(shared.live_resources(), 0, "共享 GPU 创建时不注册资源");
    {
        let mut renderer =
            GpuRenderer::with_shared(std::sync::Arc::clone(&shared), (16, 16)).expect("renderer");
        let rects = crate::render::DirtyRects::full();
        renderer.queue_atlas_upload(
            AtlasKind::Glyph,
            0,
            spec(super::TEST_ATLAS_PAGE, 1),
            vec![0u8; (super::TEST_ATLAS_PAGE * super::TEST_ATLAS_PAGE) as usize],
            rects,
        );
        let scene = ChunkStore::empty();
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                &scene,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        let mut frame = full_plan((16, 16));
        let mut timings = FrameTimings::new();
        renderer
            .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
            .expect("submit");
        assert!(
            shared.live_resources() > 0,
            "渲染器必须持有 persist / upload / staging 资源"
        );
    }
    assert_eq!(
        shared.live_resources(),
        0,
        "关窗后渲染器注册的所有资源句柄必须注销"
    );
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_offscreen_submit_leaves_the_render_stats_and_gpu_stage_timings() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    renderer.queue_atlas_upload(
        AtlasKind::Glyph,
        0,
        spec(super::TEST_ATLAS_PAGE, 1),
        vec![0u8; (super::TEST_ATLAS_PAGE * super::TEST_ATLAS_PAGE) as usize],
        crate::render::DirtyRects::full(),
    );
    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(2.0), px(2.0), px(16.0), px(16.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");

    let observed = renderer.observed_stats();
    assert_eq!(observed, stats, "离屏同步提交必须留下同一帧的 RenderStats");
    assert_eq!(
        observed.frame,
        Some(FrameIndex::from_raw(1)),
        "离屏观测必须带提交帧号"
    );
    assert_eq!(observed.draw_calls, 1, "一个 chunk 一条 draw");
    assert_eq!(observed.instances, 1);
    assert_eq!(
        observed.instance_bytes_uploaded,
        observed.instances as usize * 128,
        "首帧整份上传按 128 B/实例计"
    );
    assert_eq!(
        observed.clip_ops, 1,
        "clip 表恒含 0 号 sentinel：无裁剪帧也上传 1 条"
    );

    let snapshot = renderer
        .observed_timings()
        .expect("离屏同步路径的 timestamp 必须接回");
    assert_eq!(snapshot.frame, FrameIndex::from_raw(1));
    assert!(snapshot.upload_cpu_ns.is_some(), "Upload 段必须可读");
    assert!(snapshot.present_cpu_ns.is_some(), "Present 段必须可读");
    assert!(
        snapshot.gpu_ns.is_some_and(|ns| ns > 0),
        "GPU timestamp 必须解析出正数"
    );
}

#[test]
fn offscreen_renderers_share_the_process_gpu() {
    let _guard = lock();
    let Some(first) = warp_renderer((8, 8)) else {
        return;
    };
    let Some(second) = warp_renderer((8, 8)) else {
        return;
    };
    assert!(
        std::sync::Arc::ptr_eq(&first.shared, &second.shared),
        "两个窗口必须共享同一个 SharedGpu（device / queue / PSO / 图集纹理）"
    );
    assert_ne!(
        first.descriptors.base(),
        second.descriptors.base(),
        "每个窗口在共享 SRV 堆里必须有各自的段"
    );
}

#[test]
fn two_renderers_render_concurrently_on_one_shared_gpu() {
    let _guard = lock();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let page = super::TEST_ATLAS_PAGE;
    let mut threads = Vec::with_capacity(2);
    for _ in 0..2 {
        let barrier = std::sync::Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            let mut renderer =
                GpuRenderer::new_warp_offscreen((8, 8)).expect("shared WARP renderer");
            let mut pixels = vec![0u8; (page * page) as usize];
            for row in pixels.chunks_mut(page as usize) {
                row.fill(0x40);
            }
            let rects = crate::render::DirtyRects::full();
            renderer.queue_atlas_upload(AtlasKind::Glyph, 0, spec(page, 1), pixels, rects);

            let text_free = one_chunk_scene(quad(
                LogicalRect::new(px(2.0), px(2.0), px(2.0), px(2.0)),
                Color::srgb(1.0, 0.0, 0.0, 1.0),
            ));
            let mut encoder = InstanceEncoder::new();
            let buffer = encoder
                .encode(
                    &text_free,
                    DevicePixelRatio::ONE,
                    resolver(),
                    &crate::paint::geometry_store::GeometryStore::new(),
                )
                .expect("encode");
            barrier.wait();
            let mut timings = FrameTimings::new();
            for frame in 1..=6u32 {
                let mut plan = full_plan((8, 8));
                renderer
                    .submit_buffer(FrameIndex::from_raw(frame), buffer, &mut plan, &mut timings)
                    .expect("concurrent submit");
            }
            let image = renderer.readback().expect("readback");
            assert_eq!(pixel(&image, 8, 3, 3), [255, 0, 0, 255]);
            assert_eq!(pixel(&image, 8, 0, 0), [0, 0, 0, 0]);
        }));
    }
    for thread in threads {
        thread.join().expect("concurrent gpu thread must not panic");
    }
}
fn resolver() -> ColorResolver {
    ColorResolver
}

fn full_plan(size: (u32, u32)) -> FramePlan {
    FramePlan::new(
        plan(
            DamageSummary {
                full: true,
                rects: 0,
            },
            &[],
            DeviceRect::new(dp(0), dp(0), dp(size.0 as i32), dp(size.1 as i32)),
        ),
        true,
    )
}

fn partial_plan(rects: &[DeviceRect], surface: (u32, u32)) -> FramePlan {
    FramePlan::new(
        plan(
            DamageSummary {
                full: false,
                rects: rects.len(),
            },
            rects,
            DeviceRect::new(dp(0), dp(0), dp(surface.0 as i32), dp(surface.1 as i32)),
        ),
        false,
    )
}

fn one_chunk_scene(primitive: Primitive) -> ChunkStore {
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(chunk, primitive));
    scene.set_order(&[chunk]);
    scene
}

fn quad(bounds: LogicalRect, fill: Color) -> Primitive {
    Primitive::Quad(Quad {
        bounds,
        corner_radius: [px(0.0); 4],
        paint: QuadPaint::Solid { fill, border: None },
    })
}

fn pixel(image: &super::ReadbackImage, width: u32, x: u32, y: u32) -> [u8; 4] {
    let index = ((y * width + x) * 4) as usize;
    [
        image.rgba8[index],
        image.rgba8[index + 1],
        image.rgba8[index + 2],
        image.rgba8[index + 3],
    ]
}

#[test]
fn root_uniform_matches_the_contract() {
    let uniform = root_uniform(800.0, 600.0, 1.25);
    let words = uniform.words();
    assert_eq!(words[0], 800.0);
    assert_eq!(words[1], 600.0);
    assert_eq!(words[2], 2.0 / 800.0);
    assert_eq!(words[3], 2.0 / 600.0);
    assert_eq!(words[4], 1.25, "frame.params.x 是 DPI scale");
    assert_eq!(words[8], 1.0);
    assert_eq!(words[11], 1.0);
    assert_eq!(words.len(), 28);
}

#[test]
fn instance_segments_use_the_uniform_base_not_the_hardware_base() {
    let uniform = root_uniform(64.0, 64.0, 1.0).with_instance_base(7);
    assert_eq!(uniform.words()[25], 7.0, "draw.clip.y = instance_base");

    let source = include_str!("record.rs");
    let call = ["Draw", "Instanced(4, len, 0, "].concat();
    assert!(
        source.contains(&format!("{call}0)")),
        "硬件实例基址必须恒 0（D3D12 的 StartInstanceLocation 不加到 SV_InstanceID）"
    );
    assert!(
        !source.contains(&format!("{call}start)")),
        "回退到硬件基址会让第二段之后的实例全部错位"
    );
}

fn test_snapshot() -> std::sync::Arc<crate::paint::geometry::GeometrySnapshot> {
    crate::paint::geometry_store::snapshot_for_test(crate::paint::geometry::GeometryDesc {
        vertex_bytes: bytes::Bytes::from_static(&[0u8; 36]),
        index_bytes: bytes::Bytes::from_static(&[0, 0, 1, 0, 2, 0]),
        vertex_stride: 12,
        index_type: IndexType::U16,
        topology: Topology::TriangleList,
        bounds: LogicalRect::new(px(0.0), px(0.0), px(1.0), px(1.0)),
        pipeline: GeometryPipeline::Ui,
    })
}

#[test]
fn geometry_root_matches_common_hlsl_layout() {
    let frame = root_uniform(800.0, 600.0, 1.0);
    let clip_rect = [4.0f32, 5.0, 100.0, 120.0].map(f32::to_bits);
    let draw = GeometryDrawGpu {
        id: GeometryId::for_test(0, 1),
        range: 0..3,
        transform: Transform::translate(px(11.0), px(13.0)),
        color: resolver().resolve(Color::WHITE).to_array(),
        snapshot: test_snapshot(),
    };
    let uniform = geometry_root(frame, draw.clone(), 3, clip_rect);
    let words = uniform.words();
    assert_eq!(
        &words[..8],
        &frame.words()[..8],
        "frame block is copied verbatim"
    );
    assert_eq!(&words[8..12], &[1.0, 0.0, 0.0, 1.0]);
    assert_eq!(&words[12..14], &[11.0, 13.0]);
    assert_eq!(&words[16..20], &[1.0, 1.0, 1.0, 1.0]);
    assert_eq!(&words[20..24], &[4.0, 5.0, 96.0, 115.0]);
    assert_eq!(words[24], 3.0);
    assert_eq!(words[25], 0.0);
    assert_eq!(words[26], 0.0);
    assert_eq!(words[27], 1.0, "draw.clip.w 默认 α_content = 1");
    assert_eq!(
        geometry_root(frame, draw, 3, clip_rect)
            .with_alpha(0.25)
            .words()[27],
        0.25,
        "组 α 只经 draw.clip.w 进入几何绘制"
    );
}

#[test]
fn geometry_root_consumes_transform_and_color() {
    let frame = root_uniform(64.0, 32.0, 2.0);
    let draw = GeometryDrawGpu {
        id: GeometryId::for_test(0, 1),
        range: 0..3,
        transform: Transform::scale(3.0, 4.0),
        color: resolver()
            .resolve(Color::srgb(1.0, 0.0, 0.0, 1.0))
            .to_array(),
        snapshot: test_snapshot(),
    };
    let uniform = geometry_root(frame, draw, 0, [0; 4]);
    let words = uniform.words();
    assert_eq!(&words[8..12], &[3.0, 0.0, 0.0, 4.0], "transform 进 basis");
    assert!(
        words[16] > 0.0 && words[17] == 0.0 && words[18] == 0.0,
        "红色填充必须进 color0（linear premultiplied）"
    );
    assert_eq!(words[19], 1.0, "不透明 alpha");
    assert_eq!(words[4], 2.0, "DPI scale 进 frame.params.x");
}

#[test]
fn geometry_root_without_clip_uses_the_viewport() {
    let frame = root_uniform(64.0, 32.0, 1.0);
    let draw = GeometryDrawGpu {
        id: GeometryId::for_test(0, 1),
        range: 0..3,
        transform: Transform::IDENTITY,
        color: resolver().resolve(Color::WHITE).to_array(),
        snapshot: test_snapshot(),
    };
    let uniform = geometry_root(frame, draw, 0, [0; 4]);
    let words = uniform.words();
    assert_eq!(&words[20..24], &[0.0, 0.0, 64.0, 32.0]);
    assert_eq!(words[24], 0.0);
}

#[test]
fn instance_bytes_are_128_per_primitive() {
    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
        Color::WHITE,
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    assert_eq!(buffer.as_bytes().len(), 128);
    assert_eq!(buffer.ops().len(), 1);
    assert!(matches!(
        buffer.ops()[0],
        FrameOp::Instances {
            start: 0,
            len: 1,
            ..
        }
    ));
}

#[test]
fn clear_half_encodes_once_to_srgb() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((8, 8)) else {
        return;
    };
    renderer.set_background_color([0.5, 0.5, 0.5, 0.5]);
    let scene = ChunkStore::empty();
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((8, 8));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!(pixel(&image, 8, 4, 4), [188, 188, 188, 128]);
}

#[test]
fn a_background_change_marks_the_layer_dirty_until_the_refresh() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((16, 16)) else {
        return;
    };
    assert!(!renderer.background_dirty);
    renderer.set_background_color([0.1, 0.2, 0.3, 1.0]);
    assert!(renderer.background_dirty, "改色必须请求背景层重建");
    renderer
        .refresh_background()
        .expect("an offscreen renderer has no background layer to rebuild");
    assert!(
        !renderer.background_dirty,
        "没有背景层的目标也必须消费标记，否则每帧都会尝试重建"
    );
    renderer
        .refresh_background()
        .expect("a clean background layer is a no-op");
}

#[test]
fn quad_pixels_are_srgb_encoded_and_clipped_by_bounds() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(16.0), px(16.0), px(16.0), px(16.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(stats.draw_calls, 1, "one non-empty instance op = one draw");
    assert_eq!(stats.instances, 1);
    let image = renderer.readback().expect("readback");
    assert_eq!(pixel(&image, 64, 24, 24), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 64, 4, 4), [0, 0, 0, 0]);
}

#[test]
fn the_scroll_offset_reaches_the_gpu() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(16.0), px(16.0), px(16.0), px(16.0)),
            Color::srgb(1.0, 0.0, 0.0, 1.0),
        )
    ));
    scene.set_order(&[chunk]);
    assert!(scene.set_chunk_scroll(chunk, 1), "chunk 必须存在");
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    assert!(
        buffer
            .ops()
            .iter()
            .any(|op| matches!(op, FrameOp::Instances { scroll: 1, .. })),
        "本用例的前提：quad 的 op 必须落在滚动槽 1（实际 {:?}）",
        buffer.ops()
    );
    let payload = FramePayload::full(buffer, vec![[0.0, 0.0], [0.0, -16.0]], Vec::new());
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_snapshot(FrameIndex::from_raw(1), &payload, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(
        (stats.draw_calls, stats.instances),
        (1, 1),
        "本用例的前提：一帧一个非空实例 op（实际 {stats:?}）"
    );
    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 24, 8),
        [255, 0, 0, 255],
        "偏移 (0,-16) 之后 quad 必须画在 y = 0..16；仍是烘焙位置说明 frame 块（words 5/6）没上传"
    );
    assert_eq!(
        pixel(&image, 64, 24, 24),
        [0, 0, 0, 0],
        "烘焙位置的下半段（y = 16..32）必须留空：内容真的移动了，不是被画了两遍"
    );
}

#[test]
fn draw_calls_follow_full_and_partial_scissor_passes() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut timings = FrameTimings::new();

    let mut first = full_plan((64, 64));
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut first, &mut timings)
        .expect("full frame");
    assert_eq!(stats.draw_calls, 1, "full frame has one scissor pass");

    let damage = [
        DeviceRect::new(dp(0), dp(0), dp(32), dp(64)),
        DeviceRect::new(dp(32), dp(0), dp(64), dp(64)),
    ];
    let mut second = partial_plan(&damage, (64, 64));
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut second, &mut timings)
        .expect("partial frame");
    assert_eq!(
        stats.draw_calls, 2,
        "op 覆盖整个窗口 ⇒ 两个 damage 都与它相交，各画一次（裁剪不适用）"
    );
}

#[test]
fn ops_outside_the_damage_are_skipped() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    #[rustfmt::skip]
    let vertices: [f32; 9] = [0.0, 0.0, -1.0, 8.0, 0.0, -1.0, 0.0, 8.0, -1.0];
    let indices: [u16; 3] = [0, 1, 2];
    let vertex_bytes: Vec<u8> = vertices.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let index_bytes: Vec<u8> = indices.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let mut store = crate::paint::geometry_store::GeometryStore::new();
    let id = store
        .insert(crate::paint::geometry::GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from(index_bytes),
            vertex_stride: GeometryPipeline::Ui.vertex_stride(),
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            pipeline: GeometryPipeline::Ui,
        })
        .expect("注册几何");

    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(32.0), px(64.0)),
            Color::srgb(1.0, 0.0, 0.0, 1.0),
        )
    ));
    assert!(scene.push(
        chunk,
        Primitive::Geometry(GeometryDraw::full(id, Transform::IDENTITY, Color::WHITE))
    ));
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(40.0), px(0.0), px(24.0), px(64.0)),
            Color::srgb(0.0, 0.0, 1.0, 1.0),
        )
    ));
    scene.set_order(&[chunk]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(&scene, DevicePixelRatio::ONE, resolver(), &store)
        .expect("encode");
    let mut timings = FrameTimings::new();

    let mut first = full_plan((64, 64));
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut first, &mut timings)
        .expect("full frame");
    assert_eq!(stats.draw_calls, 3, "两个实例 op + 一个几何 op");

    let before = crate::render::windows::diagnostics::snapshot();
    let mut second = partial_plan(&[DeviceRect::new(dp(0), dp(0), dp(32), dp(64))], (64, 64));
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut second, &mut timings)
        .expect("partial frame");
    assert_eq!(
        stats.draw_calls, 2,
        "只有与 damage 相交的 op 才产生 draw call（旧的『整份重放』实现会是 3）"
    );
    let after = crate::render::windows::diagnostics::snapshot();
    assert_eq!(
        after.op_visits - before.op_visits,
        2,
        "只访问命中的 2 个 op"
    );
    assert_eq!(
        after.op_replay_budget - before.op_replay_budget,
        3,
        "整份重放的预算 = 3 op × 1 个 damage 矩形"
    );
}

#[test]
fn a_rendered_frame_produces_no_corruption_messages() {
    use crate::render::windows::debug;

    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let page = super::TEST_ATLAS_PAGE;
    let mut pixels = vec![0u8; (page * page) as usize];
    for y in 1..11u32 {
        for x in 1..11u32 {
            pixels[(y * page + x) as usize] = 255;
        }
    }
    let rects = crate::render::DirtyRects::full();
    renderer.queue_atlas_upload(AtlasKind::Glyph, 0, spec(page, 1), pixels, rects);

    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut timings = FrameTimings::new();
    let mut full = full_plan((64, 64));
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut full, &mut timings)
        .expect("full frame");
    let mut partial = partial_plan(&[DeviceRect::new(dp(0), dp(0), dp(16), dp(16))], (64, 64));
    renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut partial, &mut timings)
        .expect("partial frame");
    let _ = renderer.readback().expect("readback");

    let _ = debug::drain_messages(renderer.shared.raw());
    let mut after = full_plan((64, 64));
    renderer
        .submit_buffer(FrameIndex::from_raw(3), buffer, &mut after, &mut timings)
        .expect("verify frame");
    let counts = debug::drain_messages(renderer.shared.raw());
    assert_eq!(
        counts.corruption, 0,
        "调试层报告了 CORRUPTION 级消息（资源状态 / 描述符 / 命令列表误用）"
    );
}

#[test]
fn damage_isolates_pixels_across_two_real_frames() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    renderer.set_background_color([1.0, 1.0, 1.0, 1.0]);
    let size = (64, 64);

    let blue = one_chunk_scene(quad(
        LogicalRect::new(px(32.0), px(0.0), px(32.0), px(64.0)),
        Color::srgb(0.0, 0.0, 1.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &blue,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut first = full_plan(size);
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut first, &mut timings)
        .expect("first frame");

    let red = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(32.0), px(64.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &red,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let damage = [DeviceRect::new(dp(0), dp(0), dp(32), dp(64))];
    let mut second = partial_plan(&damage, size);
    assert!(matches!(second.plan(), Plan::Partial(_)));
    renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut second, &mut timings)
        .expect("second frame");

    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 8, 32),
        [255, 0, 0, 255],
        "damage area repainted"
    );
    assert_eq!(
        pixel(&image, 64, 56, 32),
        [0, 0, 255, 255],
        "outside damage must keep the previous frame"
    );
}

#[test]
fn geometry_ui_triangle_renders_white() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    #[rustfmt::skip]
    let vertices: [f32; 9] = [0.0, 0.0, -1.0, 32.0, 0.0, -1.0, 0.0, 32.0, -1.0];
    let indices: [u16; 3] = [0, 1, 2];
    let vertex_bytes: Vec<u8> = vertices.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let index_bytes: Vec<u8> = indices.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let mut store = crate::paint::geometry_store::GeometryStore::new();
    let id = store
        .insert(crate::paint::geometry::GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from(index_bytes),
            vertex_stride: GeometryPipeline::Ui.vertex_stride(),
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
            pipeline: GeometryPipeline::Ui,
        })
        .expect("注册几何");

    let scene = one_chunk_scene(Primitive::Geometry(GeometryDraw::full(
        id,
        Transform::IDENTITY,
        Color::WHITE,
    )));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(&scene, DevicePixelRatio::ONE, resolver(), &store)
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 6, 6),
        [255, 255, 255, 255],
        "inside the triangle"
    );
    assert_eq!(
        pixel(&image, 64, 48, 48),
        [0, 0, 0, 0],
        "outside the triangle"
    );
}

#[test]
fn geometry_incremental_page_upload_updates_pixels() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };

    fn triangle(points: [[f32; 2]; 3]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(36);
        for point in points {
            bytes.extend_from_slice(&point[0].to_ne_bytes());
            bytes.extend_from_slice(&point[1].to_ne_bytes());
            bytes.extend_from_slice(&(-1.0f32).to_ne_bytes());
        }
        bytes
    }

    let mut store = crate::paint::geometry_store::GeometryStore::new();
    let id = store
        .insert(crate::paint::geometry::GeometryDesc {
            vertex_bytes: bytes::Bytes::from(triangle([[0.0, 0.0], [32.0, 0.0], [0.0, 32.0]])),
            index_bytes: bytes::Bytes::from_static(&[0, 0, 1, 0, 2, 0]),
            vertex_stride: GeometryPipeline::Ui.vertex_stride(),
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(64.0), px(32.0)),
            pipeline: GeometryPipeline::Ui,
        })
        .expect("注册几何");
    let scene = || {
        one_chunk_scene(Primitive::Geometry(GeometryDraw::full(
            id,
            Transform::IDENTITY,
            Color::WHITE,
        )))
    };
    let mut timings = FrameTimings::new();

    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(&scene(), DevicePixelRatio::ONE, resolver(), &store)
        .expect("encode 1");
    let mut frame = full_plan((64, 64));
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit 1");
    let image = renderer.readback().expect("readback 1");
    assert_eq!(pixel(&image, 64, 8, 8), [255, 255, 255, 255], "帧 1 旧位置");
    assert_eq!(pixel(&image, 64, 28, 8), [0, 0, 0, 0], "帧 1 新位置为空");

    store
        .update_vertices(
            id,
            0..36,
            &triangle([[20.0, 0.0], [52.0, 0.0], [20.0, 32.0]]),
        )
        .expect("移动三角形");
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(&scene(), DevicePixelRatio::ONE, resolver(), &store)
        .expect("encode 2");
    let mut frame = full_plan((64, 64));
    renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut frame, &mut timings)
        .expect("submit 2");
    let image = renderer.readback().expect("readback 2");
    assert_eq!(
        pixel(&image, 64, 8, 8),
        [0, 0, 0, 0],
        "旧位置必须变空（增量页上传把新顶点写进了 DEFAULT 缓冲）"
    );
    assert_eq!(
        pixel(&image, 64, 28, 8),
        [255, 255, 255, 255],
        "新位置必须被画出来"
    );
}

#[test]
fn geometry_subrange_draws_only_the_selected_triangles() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    #[rustfmt::skip]
    let vertices: [f32; 27] = [
        0.0, 0.0, -1.0,  20.0, 0.0, -1.0,  0.0, 20.0, -1.0,
        24.0, 0.0, -1.0, 44.0, 0.0, -1.0,  24.0, 20.0, -1.0,
        0.0, 24.0, -1.0, 20.0, 24.0, -1.0, 0.0, 44.0, -1.0,
    ];
    let indices: [u16; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 8];
    let vertex_bytes: Vec<u8> = vertices.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let index_bytes: Vec<u8> = indices.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let mut store = crate::paint::geometry_store::GeometryStore::new();
    let id = store
        .insert(crate::paint::geometry::GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from(index_bytes),
            vertex_stride: GeometryPipeline::Ui.vertex_stride(),
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(44.0), px(44.0)),
            pipeline: GeometryPipeline::Ui,
        })
        .expect("注册几何");

    let scene = one_chunk_scene(Primitive::Geometry(GeometryDraw {
        id,
        transform: Transform::IDENTITY,
        color: Color::WHITE,
        range: 3..6,
    }));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(&scene, DevicePixelRatio::ONE, resolver(), &store)
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 30, 6),
        [255, 255, 255, 255],
        "range 3..6 必须画出 B（`first_index = 3`、`count = 3`）"
    );
    assert_eq!(
        pixel(&image, 64, 6, 6),
        [0, 0, 0, 0],
        "A 在 range 之外：`first_index` 不能被忽略成 0"
    );
    assert_eq!(
        pixel(&image, 64, 6, 30),
        [0, 0, 0, 0],
        "C 在 range 之外：`count` 不能把区间尾之后一起画出来"
    );
}

#[test]
fn image_primitive_samples_the_image_atlas() {
    let _guard = lock();
    let page = super::TEST_ATLAS_PAGE;
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let mut pixels = vec![0u8; (page * page * 4) as usize];
    for texel in pixels.as_chunks_mut::<4>().0 {
        texel[0] = 0xFF;
        texel[1] = 0x00;
        texel[2] = 0x00;
        texel[3] = 0xFF;
    }
    let rects = crate::render::atlas::DirtyRects::full();
    renderer.queue_atlas_upload(AtlasKind::Image, 0, spec(page, 1), pixels, rects);

    let tile = AtlasTile {
        atlas: AtlasKind::Image,
        page: 0,
        u0: 0.25,
        v0: 0.25,
        u1: 0.5,
        v1: 0.5,
        generation: 0,
        slot: 0,
        slot_epoch: 0,
    };
    let scene = one_chunk_scene(Primitive::Image(Image {
        bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
        tile,
        modulation: Color::WHITE,
    }));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!(pixel(&image, 64, 16, 16), [0, 0, 255, 255], "blue texel");
    assert_eq!(
        pixel(&image, 64, 48, 16),
        [0, 0, 0, 0],
        "outside the image bounds"
    );
}

#[test]
fn image_primitive_samples_its_texture_array_layer() {
    let _guard = lock();
    let page = super::TEST_ATLAS_PAGE;
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let mut blue = vec![0u8; (page * page * 4) as usize];
    for texel in blue.as_chunks_mut::<4>().0 {
        *texel = [0xFF, 0x00, 0x00, 0xFF];
    }
    let mut red = vec![0u8; (page * page * 4) as usize];
    for texel in red.as_chunks_mut::<4>().0 {
        *texel = [0x00, 0x00, 0xFF, 0xFF];
    }
    let rects = crate::render::atlas::DirtyRects::full();
    renderer.queue_atlas_upload(AtlasKind::Image, 0, spec(page, 2), blue, rects.clone());
    renderer.queue_atlas_upload(AtlasKind::Image, 1, spec(page, 2), red, rects);

    let tile = AtlasTile {
        atlas: AtlasKind::Image,
        page: 1,
        u0: 0.25,
        v0: 0.25,
        u1: 0.5,
        v1: 0.5,
        generation: 0,
        slot: 0,
        slot_epoch: 0,
    };
    let scene = one_chunk_scene(Primitive::Image(Image {
        bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
        tile,
        modulation: Color::WHITE,
    }));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 16, 16),
        [255, 0, 0, 255],
        "第 1 页的 tile 必须采样 layer 1（红），不是 layer 0（蓝）"
    );
}

#[test]
fn growing_the_shared_image_array_in_place_uses_the_production_rebuild_path() {
    let _guard = lock();
    let page = super::TEST_ATLAS_PAGE;
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let rects = crate::render::atlas::DirtyRects::full();
    let blue = {
        let mut pixels = vec![0u8; (page * page * 4) as usize];
        for texel in pixels.as_chunks_mut::<4>().0 {
            *texel = [0xFF, 0x00, 0x00, 0xFF];
        }
        pixels
    };
    let red = {
        let mut pixels = vec![0u8; (page * page * 4) as usize];
        for texel in pixels.as_chunks_mut::<4>().0 {
            *texel = [0x00, 0x00, 0xFF, 0xFF];
        }
        pixels
    };

    renderer.queue_atlas_upload(
        AtlasKind::Image,
        0,
        spec(page, 1),
        blue.clone(),
        rects.clone(),
    );
    submit_image_layers(&mut renderer, 1);
    {
        let atlas = renderer.shared.atlas();
        assert_eq!(atlas.layers(AtlasKind::Image), 1, "首帧是 1 层数组");
        assert_eq!(
            atlas.resource_array_size(AtlasKind::Image),
            1,
            "资源 DepthOrArraySize 必须是 1"
        );
    }
    let image = renderer.readback().expect("readback frame 1");
    assert_eq!(pixel(&image, 64, 16, 16), [0, 0, 255, 255], "layer 0 = 蓝");

    renderer.queue_atlas_upload(AtlasKind::Image, 0, spec(page, 2), blue, rects.clone());
    renderer.queue_atlas_upload(AtlasKind::Image, 1, spec(page, 2), red, rects);
    submit_image_layers(&mut renderer, 2);
    {
        let atlas = renderer.shared.atlas();
        assert_eq!(
            atlas.layers(AtlasKind::Image),
            2,
            "同页扩层后记账层数必须是 2"
        );
        assert_eq!(
            atlas.resource_array_size(AtlasKind::Image),
            2,
            "同页扩层必须真的重建资源（DepthOrArraySize = 2）"
        );
    }
    let image = renderer.readback().expect("readback frame 2");
    assert_eq!(
        pixel(&image, 64, 16, 16),
        [0, 0, 255, 255],
        "重建后 layer 0（旧层内容）仍必须正确（App 整组重传）"
    );
    assert_eq!(
        pixel(&image, 64, 48, 16),
        [255, 0, 0, 255],
        "同页扩层后 layer 1 必须可采样（SRV 指向新纹理）"
    );
}

fn submit_image_layers(renderer: &mut super::GpuRenderer, layers: u16) {
    let mut encoder = InstanceEncoder::new();
    {
        let mut canvas = crate::paint::canvas::Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(64.0),
            px(32.0),
        ));
        for layer in 0..layers {
            let tile = AtlasTile {
                atlas: AtlasKind::Image,
                page: layer,
                u0: 0.25,
                v0: 0.25,
                u1: 0.5,
                v1: 0.5,
                generation: 0,
                slot: 0,
                slot_epoch: 0,
            };
            canvas.push_image(Image {
                bounds: LogicalRect::new(px(f32::from(layer) * 32.0), px(0.0), px(32.0), px(32.0)),
                tile,
                modulation: Color::WHITE,
            });
        }
        let scene = one_chunk_scene(Primitive::Canvas(CanvasDraw::new(std::sync::Arc::new(
            canvas,
        ))));
        encoder
            .encode(
                &scene,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
    }
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(
            FrameIndex::from_raw(2),
            encoder.buffer(),
            &mut frame,
            &mut timings,
        )
        .expect("submit");
}

fn glyph_probe(page: u32) -> bool {
    let Some(mut renderer) = super::GpuRenderer::new_warp_offscreen((64, 64)).ok() else {
        return false;
    };
    let mut pixels = vec![0u8; (page * page) as usize];
    for y in 1..11u32 {
        for x in 1..11u32 {
            pixels[(y * page + x) as usize] = 255;
        }
    }
    let rects = crate::render::atlas::DirtyRects::full();
    renderer.queue_atlas_upload(AtlasKind::Glyph, 0, spec(page, 1), pixels, rects);
    let tile = AtlasTile {
        atlas: AtlasKind::Glyph,
        page: 0,
        u0: 1.0 / page as f32,
        v0: 1.0 / page as f32,
        u1: 11.0 / page as f32,
        v1: 11.0 / page as f32,
        generation: 0,
        slot: 0,
        slot_epoch: 0,
    };
    let scene = one_chunk_scene(Primitive::GlyphRun(GlyphRun {
        color: Color::WHITE,
        glyphs: vec![PositionedGlyph {
            tile,
            position: LogicalPoint::new(px(16.0), px(16.0)),
            size: LogicalSize::new(px(16.0), px(16.0)),
        }],
    }));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    if renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .is_err()
    {
        return false;
    }
    let Ok(image) = renderer.readback() else {
        return false;
    };
    pixel(&image, 64, 24, 24)[3] > 0
}

#[test]
fn glyph_run_samples_the_uploaded_glyph_page() {
    let _guard = lock();
    for page in [64u32, 256, 512, 1024, 2048] {
        let visible = glyph_probe(page);
        println!("page {page}: glyph visible = {visible}");
        assert!(visible, "page {page}: glyph coverage was not sampled");
    }
}
#[test]
fn odd_surface_readback_has_no_row_padding() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((63, 17)) else {
        return;
    };
    let scene = ChunkStore::empty();
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((63, 17));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!((image.width, image.height), (63, 17));
    assert_eq!(image.rgba8.len(), 63 * 17 * 4);
    assert_eq!(pixel(&image, 63, 62, 16), [0, 0, 0, 0]);
    assert_eq!(pixel(&image, 63, 0, 16), [0, 0, 0, 0]);
}

#[test]
fn resize_then_submit_keeps_the_capacity_contract() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    assert_eq!(renderer.surface(), (32, 32));
    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(16.0), px(16.0)),
        Color::srgb(0.0, 1.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((32, 32));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("first submit");

    renderer.resize((96, 64)).expect("resize");
    assert_eq!(renderer.surface(), (96, 64));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((96, 64));
    renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut frame, &mut timings)
        .expect("submit after resize");
    let image = renderer.readback().expect("readback");
    assert_eq!((image.width, image.height), (96, 64));
    assert_eq!(pixel(&image, 96, 8, 8), [0, 255, 0, 255]);
}

#[test]
fn render_snapshot_returns_the_surface_pixels() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((16, 8)) else {
        return;
    };
    let scene = ChunkStore::empty();
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let image = renderer
        .render_snapshot(buffer, None, None)
        .expect("snapshot");
    assert_eq!((image.width, image.height), (16, 8));
    assert_eq!(image.rgba8.len(), 16 * 8 * 4);
}

#[test]
fn an_offscreen_target_keeps_persist_equal_to_the_surface() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    assert_eq!(renderer.buffer(), (64, 64));
    renderer
        .set_content_size((32, 24))
        .expect("resize the content");
    assert_eq!(renderer.surface(), (32, 24));
    assert_eq!(renderer.buffer(), (32, 24), "离屏目标没有 buffer 桶");

    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((32, 24));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("content frame");
    let image = renderer.readback().expect("readback");
    assert_eq!((image.width, image.height), (32, 24), "读回范围 = 内容尺寸");
    assert_eq!(pixel(&image, 32, 20, 16), [255, 0, 0, 255]);
}

#[test]
fn content_beyond_the_maximum_buffer_is_an_error() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    match renderer.set_content_size((16_385, 32)) {
        Err(EngineError::Swapchain { detail }) => {
            assert!(detail.contains("16385"), "{detail}");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn the_resize_bucket_sequence_only_changes_at_alignment_boundaries() {
    use crate::platform::windows::composition::buffer_size;

    let sequence = [1000u32, 1100, 1200, 1280, 1281, 1400];
    let buckets: Vec<(u32, u32)> = sequence
        .iter()
        .map(|width| buffer_size((*width, 700)).expect("inside the limit"))
        .collect();
    let mut changes = 0;
    for pair in buckets.windows(2) {
        if pair[0] != pair[1] {
            changes += 1;
        }
    }
    assert!(changes <= 3, "拖动 400 px 至多换 3 次桶：{buckets:?}");
    assert_eq!(
        buffer_size((1000, 700)).expect("fits"),
        (1280, 768),
        "1000 + 64 对齐到 1280"
    );
    assert_eq!(buffer_size((1281, 700)).expect("fits"), (1536, 768));
    assert_eq!(
        buffer_size((1200, 640)).expect("fits"),
        buffer_size((1210, 648)).expect("fits")
    );
    assert!(buffer_size((0, 0)).expect("fits").0 >= 256);
}

#[test]
fn the_rtv_heap_holds_only_the_persist_descriptor() {
    let _guard = lock();
    let Some(renderer) = warp_renderer((8, 8)) else {
        return;
    };
    let persist = rtv_handle(renderer.shared.raw(), &renderer.rtv_heap, 0);
    assert_ne!(persist.ptr, 0, "持久目标必须有 RTV");
    let desc = unsafe { renderer.rtv_heap.GetDesc() };
    assert_eq!(desc.NumDescriptors, 1);
}

#[test]
fn a_background_refresh_never_touches_the_main_content_persist() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let red = one_chunk_scene(quad(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &red,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("content frame");

    renderer.set_background_color([0.1, 0.2, 0.3, 1.0]);
    assert!(renderer.background_dirty);
    renderer
        .refresh_background()
        .expect("an offscreen renderer has no background layer to rebuild");
    assert!(!renderer.background_dirty, "标记必须被消费");
    assert!(
        renderer.background_swapchain.is_none(),
        "离屏目标不创建 1×1 背景交换链"
    );

    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 32, 32),
        [255, 0, 0, 255],
        "改背景色不得清掉主持久目标"
    );
}

#[test]
fn the_offscreen_target_alternates_between_full_and_incremental_frames() {
    use super::plan::{FrameDraw, frame_draw};

    let _guard = lock();
    let Some(mut renderer) = warp_renderer((16, 16)) else {
        return;
    };
    assert_eq!(renderer.target_state(), TargetState::Fresh);
    assert_eq!(
        frame_draw(renderer.target_state(), Plan::Full, false),
        FrameDraw::Full,
        "没有 back buffer 时全量帧只能画进 persist"
    );

    let scene = ChunkStore::empty();
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut timings = FrameTimings::new();
    let mut first = full_plan((16, 16));
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut first, &mut timings)
        .expect("full frame");
    assert_eq!(
        renderer.target_state(),
        TargetState::PersistValid,
        "整帧画进 persist 之后它可以继续服务局部帧"
    );
    assert_eq!(
        frame_draw(
            renderer.target_state(),
            partial_plan(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))], (16, 16)).plan(),
            false
        ),
        FrameDraw::Incremental
    );

    let mut second = partial_plan(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))], (16, 16));
    renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut second, &mut timings)
        .expect("partial frame");
    assert_eq!(renderer.target_state(), TargetState::PersistValid);
}
#[test]
fn incremental_instance_upload_matches_a_full_upload() {
    let _guard = lock();
    let Some(mut incremental) = warp_renderer((64, 64)) else {
        return;
    };
    let store = crate::paint::geometry_store::GeometryStore::new();

    let mut scene = ChunkStore::empty();
    let red = scene.new_chunk();
    assert!(scene.push(
        red,
        quad(
            LogicalRect::new(px(8.0), px(8.0), px(16.0), px(16.0)),
            Color::srgb(1.0, 0.0, 0.0, 1.0)
        )
    ));
    let blue = scene.new_chunk();
    assert!(scene.push(
        blue,
        quad(
            LogicalRect::new(px(32.0), px(8.0), px(16.0), px(16.0)),
            Color::srgb(0.0, 0.0, 1.0, 1.0)
        )
    ));
    scene.set_order(&[red, blue]);

    let mut encoder = InstanceEncoder::new();
    encoder
        .encode(&scene, DevicePixelRatio::ONE, resolver(), &store)
        .expect("初帧");
    let mut timings = FrameTimings::new();
    let mut frame = full_plan((64, 64));
    let first = crate::render::frame::FramePayload::from_buffer_delta(
        encoder.buffer_mut(),
        Vec::new(),
        Vec::new(),
    );
    let stats = incremental
        .submit_snapshot(FrameIndex::from_raw(1), &first, &mut frame, &mut timings)
        .expect("首帧");
    assert_eq!(stats.instances, 2);

    assert!(scene.clear_chunk(blue));
    assert!(scene.push(
        blue,
        quad(
            LogicalRect::new(px(32.0), px(32.0), px(16.0), px(16.0)),
            Color::srgb(0.0, 1.0, 0.0, 1.0)
        )
    ));
    encoder
        .encode(&scene, DevicePixelRatio::ONE, resolver(), &store)
        .expect("增量帧");
    let payload = crate::render::frame::FramePayload::from_buffer_delta(
        encoder.buffer_mut(),
        Vec::new(),
        Vec::new(),
    );
    assert_eq!(payload.instance_count(), 2);
    assert_eq!(
        payload
            .chunks()
            .iter()
            .map(|chunk| chunk.bytes().len())
            .sum::<usize>(),
        128,
        "只改一条 chunk 的增量载荷必须只有它的实例段"
    );
    let mut frame = full_plan((64, 64));
    incremental
        .submit_snapshot(FrameIndex::from_raw(2), &payload, &mut frame, &mut timings)
        .expect("增量帧");
    let incremental_image = incremental.readback().expect("readback(增量)");

    let Some(mut reference) = warp_renderer((64, 64)) else {
        return;
    };
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let full = crate::render::frame::FramePayload::full(encoder.buffer(), Vec::new(), Vec::new());
    reference
        .submit_snapshot(FrameIndex::from_raw(1), &full, &mut frame, &mut timings)
        .expect("全量参考帧");
    let reference_image = reference.readback().expect("readback(全量)");

    assert_eq!(
        incremental_image.rgba8, reference_image.rgba8,
        "增量上传与全量上传的像素必须逐字节一致"
    );
    assert_eq!(
        pixel(&reference_image, 64, 40, 40),
        [0, 255, 0, 255],
        "绿块必须真的画出来了（否则比较没有意义）"
    );
}

fn layer_composite_op(alpha: f32) -> LayerOp {
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0));
    LayerOp {
        scroll: 0,
        effect: EffectId::new(0, 1),
        base: ChainId::NONE,
        transform: TransformId::NONE,
        pivot: [0.0, 0.0],
        clip: ClipId::NONE,
        target: LayerTarget::bucket(bounds, DevicePixelRatio::ONE),
        composite: alpha,
        alpha_animated: false,
        transform_animated: false,
        depth: 0,
        nested: 0,
        parent: 0,
        bounds,
        content_epoch: 0,
        structure_epoch: 0,
        cache: false,
        content: smallvec::SmallVec::from_vec(vec![crate::render::layer::LayerContent {
            chunk: crate::paint::scene::ChunkId::for_test(0, 1),
            translate: [0.0, 0.0],
            clips: smallvec::SmallVec::new(),
        }]),
    }
}

fn composite_plan(op: &LayerOp) -> LayerPlan {
    let palette = Palettes::for_test(&[op.composite], &[layer_slot(op)]);
    let ops = [FrameOp::Instances {
        start: 0,
        len: 1,
        bounds: DeviceRect::new(dp(0), dp(0), dp(32), dp(32)),
        scroll: 0,
        effect: op.effect.index(),
    }];
    LayerPlan::new(std::slice::from_ref(op), &palette, &ops, &[], 1.0).expect("层图")
}

enum LayerFill<'a> {
    ClearOpaque,
    Reuse,
    Instances(&'a crate::paint::instance::InstanceBuffer),
}

fn target_key(layer: &LayerOp) -> LayerTargetKey {
    LayerTargetKey::of(layer.target, layer_slot(layer)).expect("layer target key")
}

fn render_layer_composite(
    renderer: &mut GpuRenderer,
    op: &LayerOp,
    fill: LayerFill<'_>,
) -> super::ReadbackImage {
    let shared = std::sync::Arc::clone(&renderer.shared);
    let plan = composite_plan(op);
    assert!(
        renderer
            .layer_targets
            .sync(shared.as_ref(), u64::MAX, 1, &plan),
        "单层层图必须启用离屏 pass"
    );
    let slot = renderer.stream.acquire_slot();
    assert!(
        renderer
            .stream
            .wait_slot_fence(slot.wait_value)
            .expect("slot fence")
            .is_signaled(),
        "手动录制需要空闲帧槽"
    );
    renderer.stream.reset_slot(slot).expect("reset slot");
    let (width, height) = renderer.buffer();
    let root = root_uniform(width as f32, height as f32, 1.0);
    let layer_size = op.target.physical_size();
    let layer_scissor = RECT {
        left: 0,
        top: 0,
        right: layer_size[0] as i32,
        bottom: layer_size[1] as i32,
    };
    let scissor = RECT {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    };
    let payload = match fill {
        LayerFill::Instances(buffer) => {
            let payload = FramePayload::full(buffer, Vec::new(), Vec::new());
            let written = super::upload::write_uploads(
                &mut renderer.upload,
                &mut renderer.mirror,
                &shared,
                &mut renderer.stream,
                slot.signal_value,
                slot.index,
                &payload,
            )
            .expect("layer content upload");
            shared.srv_heap().write_slot(
                shared.raw(),
                renderer.descriptors.base(),
                slot.index,
                renderer.upload.slot(slot.index).instances(),
                written.instances,
                renderer.upload.slot(slot.index).clips(),
                written.clips,
                renderer.upload.slot(slot.index).runs(),
                written.runs,
                renderer.upload.slot(slot.index).quads(),
                written.quads,
                renderer.upload.slot(slot.index).palette(),
                written.palette,
            );
            Some(payload)
        }
        LayerFill::ClearOpaque | LayerFill::Reuse => None,
    };
    {
        let list = renderer.stream.list(slot);
        let layer_key = target_key(op);
        let layer_rtv = renderer
            .layer_targets
            .use_render(list, shared.as_ref(), layer_key)
            .expect("layer rtv");
        unsafe {
            list.OMSetRenderTargets(1, Some(&layer_rtv), false, None);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: layer_size[0] as f32,
                Height: layer_size[1] as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]);
            list.RSSetScissorRects(&[layer_scissor]);
        }
        match &payload {
            Some(payload) => {
                let layer_root = root_uniform(layer_size[0] as f32, layer_size[1] as f32, 1.0);
                bind_frame(
                    list,
                    shared.pipeline(),
                    shared.srv_heap(),
                    renderer.descriptors.base(),
                    shared.atlas_generation(),
                    layer_rtv,
                    slot.index,
                    layer_root,
                    (layer_size[0], layer_size[1]),
                    renderer.upload.slot(slot.index).alpha_gpu_va(),
                    renderer.upload.slot(slot.index).alpha_gpu_va(),
                    renderer.upload.slot(slot.index).alpha_gpu_va(),
                );
                unsafe { list.RSSetScissorRects(&[layer_scissor]) };
                draw_ops(
                    list,
                    shared.pipeline(),
                    payload.ops(),
                    None,
                    &mut renderer.geometry,
                    payload,
                    layer_root,
                    layer_scissor,
                    None,
                    DrawView::ALL,
                    &[],
                    &[],
                    &mut FastPathDraws::default(),
                )
                .expect("layer content ops");
            }
            None => {
                if matches!(fill, LayerFill::ClearOpaque) {
                    unsafe {
                        list.ClearRenderTargetView(layer_rtv, &[1.0, 1.0, 1.0, 1.0], None);
                    }
                }
            }
        }
        unsafe {
            list.ClearRenderTargetView(renderer.persist.rtv, &[0.0, 0.0, 0.0, 0.0], None);
        }
        bind_frame(
            list,
            shared.pipeline(),
            shared.srv_heap(),
            renderer.descriptors.base(),
            shared.atlas_generation(),
            renderer.persist.rtv,
            slot.index,
            root,
            (width, height),
            renderer.upload.slot(slot.index).alpha_gpu_va(),
            renderer.upload.slot(slot.index).alpha_gpu_va(),
            renderer.upload.slot(slot.index).alpha_gpu_va(),
        );
        unsafe { list.RSSetScissorRects(&[scissor]) };
        let draws = draw_root_composite(
            list,
            shared.pipeline(),
            &mut renderer.layer_targets,
            shared.as_ref(),
            op,
            scissor,
            None,
            &[],
            &[],
            1.0,
        );
        assert_eq!(draws, 1, "单层必须发一个合成 quad");
    }
    renderer.stream.submit(slot).expect("submit layer frame");
    renderer.readback().expect("readback layer frame")
}

fn overlapping_opaque_quads_scene() -> ChunkStore {
    let mut scene = ChunkStore::empty();
    let first = scene.new_chunk();
    assert!(scene.push(
        first,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(48.0), px(48.0)),
            Color::WHITE,
        )
    ));
    let second = scene.new_chunk();
    assert!(scene.push(
        second,
        quad(
            LogicalRect::new(px(16.0), px(16.0), px(48.0), px(48.0)),
            Color::WHITE,
        )
    ));
    scene.set_order(&[first, second]);
    scene
}

fn encode_layer_content<'a>(
    encoder: &'a mut InstanceEncoder,
    scene: &ChunkStore,
) -> &'a crate::paint::instance::InstanceBuffer {
    encoder
        .encode(
            scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode layer content")
}

#[test]
fn the_layer_composite_multiplies_the_group_alpha_exactly_once() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let op = layer_composite_op(0.5);
    let image = render_layer_composite(&mut renderer, &op, LayerFill::ClearOpaque);
    let center = pixel(&image, 128, 16, 16);
    assert!(
        (185..=190).contains(&center[0]),
        "层 target 不透明 + α_composite=0.5 ⇒ 0.5（sRGB 编码 ≈ 188），实际 {center:?}"
    );
    assert!(
        (127..=128).contains(&center[3]),
        "α 只在合成 quad 乘一次（0.5，不是两次的 0.25），实际 {center:?}"
    );
    assert_eq!(
        pixel(&image, 128, 96, 96),
        [0, 0, 0, 0],
        "层 target 之外的像素不得被合成 quad 触碰（16,16={:?} 48,16={:?} 16,48={:?}）",
        pixel(&image, 128, 16, 16),
        pixel(&image, 128, 48, 16),
        pixel(&image, 128, 16, 48)
    );
}

#[test]
fn two_opaque_rects_inside_a_layer_composite_to_one_half() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let scene = overlapping_opaque_quads_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let op = layer_composite_op(0.5);
    let image = render_layer_composite(&mut renderer, &op, LayerFill::Instances(buffer));
    let overlap = pixel(&image, 128, 24, 24);
    assert!(
        (185..=190).contains(&overlap[0]),
        "层内两个不透明重叠矩形在 target 里仍是 1.0，合成 α=0.5 后必须 ≈0.5（sRGB ≈188），实际 {overlap:?}"
    );
    assert!(
        (127..=128).contains(&overlap[3]),
        "α_composite 只乘一次：重叠区不得是 0.75，实际 {overlap:?}"
    );
    assert_eq!(
        pixel(&image, 128, 100, 100),
        [0, 0, 0, 0],
        "层 target 之外的像素不得被合成 quad 触碰"
    );
}

#[test]
fn baked_per_primitive_alpha_on_two_overlapping_rects_overshoots_to_three_quarters() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let first = scene.new_chunk();
    assert!(scene.push(
        first,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(48.0), px(48.0)),
            Color::srgb(1.0, 1.0, 1.0, 0.5),
        )
    ));
    let second = scene.new_chunk();
    assert!(scene.push(
        second,
        quad(
            LogicalRect::new(px(16.0), px(16.0), px(48.0), px(48.0)),
            Color::srgb(1.0, 1.0, 1.0, 0.5),
        )
    ));
    scene.set_order(&[first, second]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode baked content");
    let mut frame = full_plan((128, 128));
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit baked frame");
    let image = renderer.readback().expect("readback baked frame");
    let overlap = pixel(&image, 128, 24, 24);
    assert!(
        (222..=228).contains(&overlap[0]),
        "逐图元 α 烘焙时 0.5 over 0.5 = 0.75（sRGB ≈225）——这是离屏层要消除的过冲，实际 {overlap:?}"
    );
    assert!(
        (190..=193).contains(&overlap[3]),
        "烘焙路径 alpha 应为 0.75，实际 {overlap:?}"
    );
}

#[test]
fn a_composite_alpha_change_reuses_the_layer_target() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let half = layer_composite_op(0.5);
    render_layer_composite(&mut renderer, &half, LayerFill::ClearOpaque);
    let opaque = layer_composite_op(1.0);
    let image = render_layer_composite(&mut renderer, &opaque, LayerFill::Reuse);
    assert_eq!(
        pixel(&image, 64, 16, 16),
        [255, 255, 255, 255],
        "α 动画只改合成 quad，层 target 内容必须原样复用"
    );
}

fn layered_overlap_scene() -> (ChunkStore, Vec<crate::paint::scene::ChunkId>) {
    let mut scene = overlapping_opaque_quads_scene();
    let chunks: Vec<_> = scene.order().to_vec();
    for chunk in &chunks {
        assert!(
            scene.set_chunk_effect(*chunk, 1),
            "层内 chunk 必须带 effect 索引"
        );
    }
    (scene, chunks)
}

fn layer_op_for(chunks: &[crate::paint::scene::ChunkId]) -> LayerOp {
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
    LayerOp {
        scroll: 0,
        effect: EffectId::new(0, 1),
        base: ChainId::NONE,
        transform: TransformId::NONE,
        pivot: [0.0, 0.0],
        clip: ClipId::NONE,
        target: LayerTarget::bucket(bounds, DevicePixelRatio::ONE),
        composite: 0.5,
        alpha_animated: false,
        transform_animated: false,
        depth: 0,
        nested: 0,
        parent: 0,
        bounds,
        content_epoch: 0,
        structure_epoch: 0,
        cache: false,
        content: chunks
            .iter()
            .map(|chunk| crate::render::layer::LayerContent {
                chunk: *chunk,
                translate: [0.0, 0.0],
                clips: smallvec::SmallVec::new(),
            })
            .collect(),
    }
}

#[test]
fn the_layer_pass_draws_content_into_the_target_then_composites_at_half_alpha() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let (scene, chunks) = layered_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = layer_op_for(&chunks);
    let mut payload = FramePayload::full(buffer, Vec::new(), Vec::new());
    payload.set_palette(Some(std::sync::Arc::new(Palettes::for_test(
        &[0.5, 1.0],
        &[0, 1],
    ))));
    payload.set_layers(Some(std::sync::Arc::from(vec![layer].as_slice())));
    let mut frame = full_plan((128, 128));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_snapshot(FrameIndex::from_raw(1), &payload, &mut frame, &mut timings)
        .expect("离屏层帧");
    let image = renderer.readback().expect("readback(离屏层)");
    let overlap = pixel(&image, 128, 24, 24);
    assert!(
        (185..=190).contains(&overlap[0]),
        "层内容先画进 target（不透明 1.0），合成只乘一次 0.5（sRGB ≈188），实际 {overlap:?}"
    );
    assert!(
        (127..=128).contains(&overlap[3]),
        "α_composite 只乘一次：重叠区不得是 0.75，实际 {overlap:?}"
    );
    let single = pixel(&image, 128, 4, 4);
    assert!(
        (185..=190).contains(&single[0]) && (127..=128).contains(&single[3]),
        "层内非重叠区同样是 0.5，实际 {single:?}"
    );
    assert_eq!(
        pixel(&image, 128, 100, 100),
        [0, 0, 0, 0],
        "层 target 之外的像素不得被合成 quad 触碰"
    );
    assert!(
        stats.draw_calls >= 2,
        "层内容 op 与合成 quad 都必须真的发 draw，实际 {}",
        stats.draw_calls
    );
}

#[test]
fn a_disabled_layer_pass_leaves_the_main_target_untouched() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let op = layer_composite_op(0.5);
    let shared = std::sync::Arc::clone(&renderer.shared);
    let slot = renderer.stream.acquire_slot();
    assert!(
        renderer
            .stream
            .wait_slot_fence(slot.wait_value)
            .expect("slot fence")
            .is_signaled()
    );
    renderer.stream.reset_slot(slot).expect("reset slot");
    let (width, height) = renderer.buffer();
    let root = root_uniform(width as f32, height as f32, 1.0);
    let scissor = RECT {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    };
    {
        let list = renderer.stream.list(slot);
        unsafe {
            list.ClearRenderTargetView(renderer.persist.rtv, &[0.0, 0.0, 0.0, 0.0], None);
        }
        bind_frame(
            list,
            shared.pipeline(),
            shared.srv_heap(),
            renderer.descriptors.base(),
            shared.atlas_generation(),
            renderer.persist.rtv,
            slot.index,
            root,
            (width, height),
            renderer.upload.slot(slot.index).alpha_gpu_va(),
            renderer.upload.slot(slot.index).alpha_gpu_va(),
            renderer.upload.slot(slot.index).alpha_gpu_va(),
        );
        unsafe { list.RSSetScissorRects(&[scissor]) };
        let draws = draw_root_composite(
            list,
            shared.pipeline(),
            &mut renderer.layer_targets,
            shared.as_ref(),
            &op,
            scissor,
            None,
            &[],
            &[],
            1.0,
        );
        assert_eq!(draws, 0, "门禁未启用时不得发合成 quad（回退烘焙）");
    }
    renderer.stream.submit(slot).expect("submit");
    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 16, 16),
        [0, 0, 0, 0],
        "禁用路径不得留下任何合成像素"
    );
}

fn chain_layer_palette(
    alpha: f32,
    target: LayerTarget,
    clip: Option<(LogicalRect, [f32; 4])>,
) -> (std::sync::Arc<Palettes>, EffectId, ClipId) {
    use crate::render::chain::{ChainOwn, ChainStore, Channel, ClipNode, EffectNode};
    let mut chains = ChainStore::new();
    let clip_chain = clip.map(|(rect, corner_radius)| {
        chains.extend_chain(
            ChainId::NONE,
            ChainOwn {
                clip: Some(ClipNode {
                    parent: ClipId::NONE,
                    rect,
                    corner_radius,
                    flags: 0,
                }),
                ..ChainOwn::default()
            },
        )
    });
    let effect = chains.alloc_effect(EffectNode::new(EffectId::NONE, alpha, 0));
    chains.extend_chain(
        ChainId::NONE,
        ChainOwn {
            effect: Some(effect),
            ..ChainOwn::default()
        },
    );
    let clip_id = clip_chain
        .and_then(|chain| chains.chain_value(chain).map(|chain| chain.clip))
        .unwrap_or(ClipId::NONE);
    let _ = chains.set_effect_layer(effect, Channel::Layer, 0, target);
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    (chains.palette_payload(), effect, clip_id)
}

fn production_layer(
    effect: EffectId,
    clip: ClipId,
    target: LayerTarget,
    bounds: LogicalRect,
    _origin: [f32; 2],
    alpha: f32,
    epoch: u32,
    chunks: &[crate::paint::scene::ChunkId],
) -> LayerOp {
    LayerOp {
        scroll: 0,
        effect,
        base: ChainId::NONE,
        transform: TransformId::NONE,
        pivot: [0.0, 0.0],
        clip,
        target,
        composite: alpha,
        alpha_animated: false,
        transform_animated: false,
        depth: 0,
        nested: 0,
        parent: 0,
        bounds,
        content_epoch: epoch,
        structure_epoch: 0,
        cache: false,
        content: chunks
            .iter()
            .map(|chunk| crate::render::layer::LayerContent {
                chunk: *chunk,
                translate: [0.0, 0.0],
                clips: smallvec::SmallVec::new(),
            })
            .collect(),
    }
}

fn layer_payload(
    buffer: &crate::paint::instance::InstanceBuffer,
    palette: std::sync::Arc<Palettes>,
    layer: LayerOp,
) -> FramePayload {
    let mut payload = FramePayload::full(buffer, Vec::new(), Vec::new());
    payload.set_palette(Some(palette));
    payload.set_layers(Some(std::sync::Arc::from(vec![layer].as_slice())));
    payload
}

fn submit_frame(
    renderer: &mut GpuRenderer,
    index: u32,
    payload: &FramePayload,
    plan: FramePlan,
) -> super::ReadbackImage {
    let mut frame = plan;
    let mut timings = FrameTimings::new();
    renderer
        .submit_snapshot(
            FrameIndex::from_raw(index),
            payload,
            &mut frame,
            &mut timings,
        )
        .expect("submit layer frame");
    renderer.readback().expect("readback layer frame")
}

#[test]
fn a_layer_bucket_is_anchored_to_the_absolute_page_origin() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((256, 128)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(128.0), px(0.0), px(32.0), px(32.0)),
            Color::WHITE,
        )
    ));
    scene.set_order(&[chunk]);
    let target = LayerTarget::bucket(
        LogicalRect::new(px(128.0), px(0.0), px(32.0), px(32.0)),
        DevicePixelRatio::ONE,
    );
    assert_eq!(target.origin(), [128.0, 0.0], "桶原点必须是绝对页坐标");
    assert_eq!(target.physical_origin(), [128, 0]);
    let (palette, effect, clip) = chain_layer_palette(1.0, target, None);
    assert!(scene.set_chunk_effect(chunk, effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = production_layer(
        effect,
        clip,
        target,
        LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
        [128.0, 0.0],
        1.0,
        0,
        &[chunk],
    );
    let payload = layer_payload(buffer, palette, layer);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((256, 128)));
    assert_eq!(
        pixel(&image, 256, 144, 16),
        [255, 255, 255, 255],
        "层内容必须落在绝对位置 128..160（组局部原点 0 只用于内容编码）"
    );
    assert_eq!(
        pixel(&image, 256, 16, 16),
        [0, 0, 0, 0],
        "组局部原点位置不得出现层内容：target 原点必须是绝对页坐标"
    );
    assert_eq!(
        pixel(&image, 256, 200, 16),
        [0, 0, 0, 0],
        "绝对桶右边界之外不得被合成 quad 触碰"
    );
}

#[test]
fn a_layer_composite_applies_its_clip_once_with_rounded_aa() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
            Color::WHITE,
        )
    ));
    scene.set_order(&[chunk]);
    let target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        DevicePixelRatio::ONE,
    );
    let rounded = chain_layer_palette(
        1.0,
        target,
        Some((
            LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
            [8.0; 4],
        )),
    );
    assert!(scene.set_chunk_effect(chunk, rounded.1.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = production_layer(
        rounded.1,
        rounded.2,
        target,
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        [0.0, 0.0],
        1.0,
        0,
        &[chunk],
    );
    let payload = layer_payload(buffer, rounded.0, layer);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((128, 128)));
    assert_eq!(
        pixel(&image, 128, 16, 16),
        [255, 255, 255, 255],
        "圆角 clip 内部必须保留层内容"
    );
    assert_eq!(
        pixel(&image, 128, 40, 16),
        [0, 0, 0, 0],
        "层组 clip 之外必须被裁掉（clip 只在合成施加一次）"
    );
    assert_eq!(
        pixel(&image, 128, 1, 1),
        [0, 0, 0, 0],
        "圆角外角必须由合成 PS 的 sd_rounded_rect AA 裁掉"
    );
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let square = chain_layer_palette(
        1.0,
        target,
        Some((
            LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
            [0.0; 4],
        )),
    );
    let layer = production_layer(
        square.1,
        square.2,
        target,
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        [0.0, 0.0],
        1.0,
        0,
        &[chunk],
    );
    let payload = layer_payload(buffer, square.0, layer);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((128, 128)));
    assert_eq!(
        pixel(&image, 128, 1, 1),
        [255, 255, 255, 255],
        "矩形 clip 不得有圆角 AA（kind=rect 走整数像素判定）"
    );
}

#[test]
fn an_alpha_animation_reuses_the_cached_layer_content() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
            Color::WHITE,
        )
    ));
    scene.set_order(&[chunk]);
    let target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        DevicePixelRatio::ONE,
    );
    let (palette, effect, clip) = chain_layer_palette(0.5, target, None);
    assert!(scene.set_chunk_effect(chunk, effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
    let first = production_layer(effect, clip, target, bounds, [0.0, 0.0], 0.5, 0, &[chunk]);
    let payload = layer_payload(buffer, std::sync::Arc::clone(&palette), first);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    assert!(
        (127..=129).contains(&pixel(&image, 64, 16, 16)[3]),
        "α=0.5 合成后必须约为 0.5，实际 {:?}",
        pixel(&image, 64, 16, 16)
    );
    assert_eq!(renderer.layer_targets.content_draws(), 1);
    let second = production_layer(effect, clip, target, bounds, [0.0, 0.0], 0.25, 0, &[chunk]);
    let payload = layer_payload(buffer, std::sync::Arc::clone(&palette), second);
    let image = submit_frame(&mut renderer, 2, &payload, full_plan((64, 64)));
    assert!(
        (63..=65).contains(&pixel(&image, 64, 16, 16)[3]),
        "α 动画必须只改合成 quad（0.25），实际 {:?}",
        pixel(&image, 64, 16, 16)
    );
    assert_eq!(
        renderer.layer_targets.content_draws(),
        1,
        "α 动画不得重画层内容（缓存命中）"
    );
    assert_eq!(renderer.layer_targets.content_reuses(), 1);
    let damage = DeviceRect::new(dp(0), dp(0), dp(16), dp(64));
    let third = production_layer(effect, clip, target, bounds, [0.0, 0.0], 1.0, 0, &[chunk]);
    let payload = layer_payload(buffer, palette, third);
    let image = submit_frame(
        &mut renderer,
        3,
        &payload,
        partial_plan(&[damage], (64, 64)),
    );
    assert_eq!(
        pixel(&image, 64, 8, 16),
        [255, 255, 255, 255],
        "增量帧必须按 damage 重新合成已有 target（α=1 覆盖旧像素）"
    );
    assert_eq!(
        pixel(&image, 64, 24, 16)[3],
        64,
        "damage 之外的像素不得被增量帧的合成 quad 触碰"
    );
    assert_eq!(renderer.layer_targets.content_reuses(), 2);
}

#[test]
fn a_dirty_layer_content_epoch_redraws_the_cached_target() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
            Color::WHITE,
        )
    ));
    scene.set_order(&[chunk]);
    let target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        DevicePixelRatio::ONE,
    );
    let (palette, effect, clip) = chain_layer_palette(1.0, target, None);
    assert!(scene.set_chunk_effect(chunk, effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
    let first = production_layer(effect, clip, target, bounds, [0.0, 0.0], 1.0, 0, &[chunk]);
    let payload = layer_payload(buffer, std::sync::Arc::clone(&palette), first);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    assert_eq!(pixel(&image, 64, 16, 16), [255, 255, 255, 255]);
    assert_eq!(renderer.layer_targets.content_draws(), 1);
    let mut redrawn_scene = ChunkStore::empty();
    let redrawn = redrawn_scene.new_chunk();
    assert!(redrawn_scene.push(
        redrawn,
        quad(
            LogicalRect::new(px(32.0), px(32.0), px(32.0), px(32.0)),
            Color::WHITE,
        )
    ));
    redrawn_scene.set_order(&[redrawn]);
    assert!(redrawn_scene.set_chunk_effect(redrawn, effect.index()));
    let mut encoder = InstanceEncoder::new();
    let redrawn_buffer = encode_layer_content(&mut encoder, &redrawn_scene);
    let dirty = production_layer(effect, clip, target, bounds, [0.0, 0.0], 1.0, 1, &[redrawn]);
    let payload = layer_payload(redrawn_buffer, palette, dirty);
    let image = submit_frame(&mut renderer, 2, &payload, full_plan((64, 64)));
    assert_eq!(
        renderer.layer_targets.content_draws(),
        2,
        "层内容版本变化必须重画 target"
    );
    assert_eq!(
        pixel(&image, 64, 16, 16),
        [0, 0, 0, 0],
        "重画必须清掉旧内容（左上角不再有白色）"
    );
    assert_eq!(
        pixel(&image, 64, 40, 40),
        [255, 255, 255, 255],
        "新内容必须出现在新位置"
    );
}

#[test]
fn a_layer_without_a_target_falls_back_to_baked_per_primitive_alpha() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let scene = overlapping_opaque_quads_scene();
    let chunks: Vec<_> = scene.order().to_vec();
    let target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        DevicePixelRatio::ONE,
    );
    let (palette, effect, clip) = chain_layer_palette(0.5, target, None);
    let mut scene = scene;
    for chunk in &chunks {
        assert!(scene.set_chunk_effect(*chunk, effect.index()));
    }
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = production_layer(
        effect,
        clip,
        LayerTarget::NONE,
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        [0.0, 0.0],
        0.5,
        0,
        &chunks,
    );
    let payload = layer_payload(buffer, palette, layer);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((128, 128)));
    assert!(
        !renderer.layer_targets.active(),
        "没有 target 的层必须回退烘焙"
    );
    assert_eq!(renderer.layer_targets.content_draws(), 0);
    let overlap = pixel(&image, 128, 24, 24);
    assert!(
        (222..=228).contains(&overlap[0]) && (190..=193).contains(&overlap[3]),
        "回退路径必须与烘焙逐图元 α 完全一致（0.75 过冲），实际 {overlap:?}"
    );
}

#[test]
fn a_layer_origin_change_escalates_an_incremental_frame_to_full_damage() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
            Color::WHITE,
        )
    ));
    scene.set_order(&[chunk]);
    let target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
        DevicePixelRatio::ONE,
    );
    let (palette, effect, clip) = chain_layer_palette(1.0, target, None);
    assert!(scene.set_chunk_effect(chunk, effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0));
    let first = production_layer(effect, clip, target, bounds, [0.0, 0.0], 1.0, 0, &[chunk]);
    let payload = layer_payload(buffer, std::sync::Arc::clone(&palette), first);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((128, 128)));
    assert_eq!(pixel(&image, 128, 16, 16), [255, 255, 255, 255]);
    let mut moved_scene = ChunkStore::empty();
    let moved_chunk = moved_scene.new_chunk();
    assert!(moved_scene.push(
        moved_chunk,
        quad(
            LogicalRect::new(px(64.0), px(0.0), px(32.0), px(32.0)),
            Color::WHITE,
        )
    ));
    moved_scene.set_order(&[moved_chunk]);
    assert!(moved_scene.set_chunk_effect(moved_chunk, effect.index()));
    let mut encoder = InstanceEncoder::new();
    let moved_buffer = encode_layer_content(&mut encoder, &moved_scene);
    let moved_target = LayerTarget::bucket(
        LogicalRect::new(px(64.0), px(0.0), px(32.0), px(32.0)),
        DevicePixelRatio::ONE,
    );
    assert_eq!(moved_target.physical_origin(), [64, 0]);
    let moved = production_layer(
        effect,
        clip,
        moved_target,
        bounds,
        [64.0, 0.0],
        1.0,
        0,
        &[moved_chunk],
    );
    let payload = layer_payload(moved_buffer, palette, moved);
    let damage = DeviceRect::new(dp(64), dp(0), dp(96), dp(32));
    let image = submit_frame(
        &mut renderer,
        2,
        &payload,
        partial_plan(&[damage], (128, 128)),
    );
    assert_eq!(
        pixel(&image, 128, 16, 16),
        [0, 0, 0, 0],
        "target 原点变化必须重建旧位置（合成 quad 绝对 bounds 旧∪新）"
    );
    assert_eq!(
        pixel(&image, 128, 80, 16),
        [255, 255, 255, 255],
        "原点变化后内容必须出现在新位置"
    );
    assert_eq!(renderer.layer_targets.content_draws(), 2);
}

fn layer_rect(x: f32, y: f32, width: f32, height: f32) -> LogicalRect {
    LogicalRect::new(px(x), px(y), px(width), px(height))
}

fn layer_target(bounds: LogicalRect) -> LayerTarget {
    LayerTarget::bucket(bounds, DevicePixelRatio::ONE)
}

struct NestedEffect {
    effect: EffectId,
    chain: ChainId,
}

fn nested_effect(
    store: &mut crate::render::chain::ChainStore,
    parent: Option<&NestedEffect>,
    alpha: f32,
    layer: Option<LayerTarget>,
) -> NestedEffect {
    use crate::render::chain::{ChainOwn, Channel, EffectNode};
    let (parent_effect, parent_chain) = parent.map_or((EffectId::NONE, ChainId::NONE), |parent| {
        (parent.effect, parent.chain)
    });
    let effect = store.alloc_effect(EffectNode::new(parent_effect, alpha, 0));
    let chain = store.extend_chain(
        parent_chain,
        ChainOwn {
            effect: Some(effect),
            ..ChainOwn::default()
        },
    );
    if let Some(target) = layer {
        assert!(store.set_effect_layer(effect, Channel::Layer, 0, target));
    }
    NestedEffect { effect, chain }
}

fn nested_layer(
    effect: EffectId,
    target: LayerTarget,
    composite: f32,
    depth: u8,
    parent: u32,
    bounds: LogicalRect,
    _origin: [f32; 2],
    chunks: &[crate::paint::scene::ChunkId],
) -> LayerOp {
    LayerOp {
        scroll: 0,
        effect,
        base: ChainId::NONE,
        transform: TransformId::NONE,
        pivot: [0.0, 0.0],
        clip: ClipId::NONE,
        target,
        composite,
        alpha_animated: false,
        transform_animated: false,
        depth,
        nested: 0,
        parent,
        bounds,
        content_epoch: 0,
        structure_epoch: 0,
        cache: false,
        content: chunks
            .iter()
            .map(|chunk| crate::render::layer::LayerContent {
                chunk: *chunk,
                translate: [0.0, 0.0],
                clips: smallvec::SmallVec::new(),
            })
            .collect(),
    }
}

fn nested_payload(
    buffer: &crate::paint::instance::InstanceBuffer,
    palette: std::sync::Arc<Palettes>,
    layers: Vec<LayerOp>,
) -> FramePayload {
    let mut payload = FramePayload::full(buffer, Vec::new(), Vec::new());
    payload.set_palette(Some(palette));
    payload.set_layers(Some(std::sync::Arc::from(layers.as_slice())));
    payload
}

fn assert_alpha_between(pixel: [u8; 4], expected: u8, tolerance: u8, label: &str) {
    let actual = pixel[3];
    assert!(
        actual.abs_diff(expected) <= tolerance,
        "{label}: α 期望 {expected}±{tolerance}，实际 {pixel:?}"
    );
}

#[test]
fn a2_a_linear_wrapper_multiplies_the_child_layer_composite_once() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let bounds = layer_rect(0.0, 0.0, 16.0, 16.0);
    let target = layer_target(bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let wrapper = nested_effect(&mut chains, None, 0.5, None);
    let child = nested_effect(&mut chains, Some(&wrapper), 0.5, Some(target));
    let composited = chains.effect_alpha(child.effect).composite();
    assert_eq!(composited, 0.25, "A2: wrapper 0.5 × layer 0.5 = 0.25");
    assert_eq!(
        chains.effect_alpha(child.effect).content(),
        1.0,
        "INV-A2: 层内容 α_content ≡ 1（不含本层与层之上的 Linear α）"
    );
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    assert_eq!(
        palette.layer_of(child.effect.index()),
        child.effect.index() + 1,
        "层内的 effect 必须归到该层"
    );
    assert_eq!(
        palette.layer_of(wrapper.effect.index()),
        0,
        "层之上的 Linear wrapper 不属于任何层"
    );
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(chunk, quad(bounds, Color::WHITE)));
    scene.set_order(&[chunk]);
    assert!(scene.set_chunk_effect(chunk, child.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = nested_layer(
        child.effect,
        target,
        composited,
        0,
        0,
        bounds,
        [0.0, 0.0],
        &[chunk],
    );
    let payload = nested_payload(buffer, palette, vec![layer]);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    let center = pixel(&image, 64, 8, 8);
    assert!(
        (135..=139).contains(&center[0]),
        "A2 颜色必须 ≈0.25（sRGB ≈137），实际 {center:?}"
    );
    assert_alpha_between(center, 64, 1, "A2 合成 α 必须只乘一次");
}

#[test]
fn a3_mixed_nesting_multiplies_three_composite_alphas_and_keeps_content_flat() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let outer_bounds = layer_rect(0.0, 0.0, 16.0, 16.0);
    let inner_bounds = layer_rect(32.0, 0.0, 16.0, 16.0);
    let outer_target = layer_target(outer_bounds);
    let inner_target = layer_target(inner_bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let outer = nested_effect(&mut chains, None, 0.5, Some(outer_target));
    let linear = nested_effect(&mut chains, Some(&outer), 0.5, None);
    let inner = nested_effect(&mut chains, Some(&linear), 0.5, Some(inner_target));
    let outer_composite = chains.effect_alpha(outer.effect).composite();
    let inner_composite = chains.effect_alpha(inner.effect).composite();
    assert_eq!(outer_composite, 0.5);
    assert_eq!(inner_composite, 0.25, "A3: 0.5 × 0.5 = 0.25");
    assert_eq!(chains.effect_alpha(inner.effect).content(), 1.0);
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let outer_chunk = scene.new_chunk();
    assert!(scene.push(outer_chunk, quad(outer_bounds, Color::WHITE)));
    let inner_chunk = scene.new_chunk();
    assert!(scene.push(inner_chunk, quad(inner_bounds, Color::WHITE)));
    scene.set_order(&[outer_chunk, inner_chunk]);
    assert!(scene.set_chunk_effect(outer_chunk, outer.effect.index()));
    assert!(scene.set_chunk_effect(inner_chunk, inner.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let inner_op = nested_layer(
        inner.effect,
        inner_target,
        inner_composite,
        1,
        outer.effect.index() + 1,
        layer_rect(0.0, 0.0, 16.0, 16.0),
        [32.0, 0.0],
        &[inner_chunk],
    );
    let mut outer_op = nested_layer(
        outer.effect,
        outer_target,
        outer_composite,
        0,
        0,
        outer_bounds,
        [0.0, 0.0],
        &[outer_chunk],
    );
    outer_op.nested = 1;
    let payload = nested_payload(
        buffer,
        std::sync::Arc::clone(&palette),
        vec![inner_op, outer_op],
    );
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    let outer_pixel = pixel(&image, 64, 8, 8);
    let inner_pixel = pixel(&image, 64, 40, 8);
    assert_alpha_between(outer_pixel, 128, 1, "A3 外层 0.5");
    assert_alpha_between(inner_pixel, 32, 1, "A3 三层 0.5³ = 0.125");
    assert!(
        (99..=103).contains(&inner_pixel[0]),
        "A3 内层颜色 ≈0.125，实际 {inner_pixel:?}"
    );
    assert_eq!(
        renderer.layer_targets.content_draws(),
        2,
        "子层必须先在它自己的 target 里画，父层再合成"
    );
}

#[test]
fn a4_a_nested_parent_layer_multiplies_its_own_alpha_again() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let outer_bounds = layer_rect(0.0, 0.0, 16.0, 16.0);
    let inner_bounds = layer_rect(32.0, 0.0, 16.0, 16.0);
    let outer_target = layer_target(outer_bounds);
    let inner_target = layer_target(inner_bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let outer = nested_effect(&mut chains, None, 0.5, Some(outer_target));
    let inner = nested_effect(&mut chains, Some(&outer), 0.5, Some(inner_target));
    let outer_composite = chains.effect_alpha(outer.effect).composite();
    let inner_composite = chains.effect_alpha(inner.effect).composite();
    assert_eq!(outer_composite, 0.5);
    assert_eq!(inner_composite, 0.5);
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let outer_chunk = scene.new_chunk();
    assert!(scene.push(outer_chunk, quad(outer_bounds, Color::WHITE)));
    let inner_chunk = scene.new_chunk();
    assert!(scene.push(inner_chunk, quad(inner_bounds, Color::WHITE)));
    scene.set_order(&[outer_chunk, inner_chunk]);
    assert!(scene.set_chunk_effect(outer_chunk, outer.effect.index()));
    assert!(scene.set_chunk_effect(inner_chunk, inner.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let inner_op = nested_layer(
        inner.effect,
        inner_target,
        inner_composite,
        1,
        outer.effect.index() + 1,
        layer_rect(0.0, 0.0, 16.0, 16.0),
        [32.0, 0.0],
        &[inner_chunk],
    );
    let mut outer_op = nested_layer(
        outer.effect,
        outer_target,
        outer_composite,
        0,
        0,
        outer_bounds,
        [0.0, 0.0],
        &[outer_chunk],
    );
    outer_op.nested = 1;
    let payload = nested_payload(buffer, palette, vec![inner_op, outer_op]);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    assert_alpha_between(pixel(&image, 64, 8, 8), 128, 1, "A4 父层 0.5");
    assert_alpha_between(
        pixel(&image, 64, 40, 8),
        64,
        1,
        "A4 父层 α 必须在父 composite 再乘一次（0.25，不是 0.5）",
    );
}

#[test]
fn nested_sibling_layers_composite_into_the_parent_target_in_op_order() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let parent_bounds = layer_rect(0.0, 0.0, 32.0, 32.0);
    let child_bounds = layer_rect(0.0, 0.0, 32.0, 32.0);
    let parent_target = layer_target(parent_bounds);
    let first_target = layer_target(child_bounds);
    let second_target = layer_target(child_bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let parent = nested_effect(&mut chains, None, 0.5, Some(parent_target));
    let first = nested_effect(&mut chains, Some(&parent), 0.5, Some(first_target));
    let second = nested_effect(&mut chains, Some(&parent), 0.5, Some(second_target));
    let parent_composite = chains.effect_alpha(parent.effect).composite();
    let first_composite = chains.effect_alpha(first.effect).composite();
    let second_composite = chains.effect_alpha(second.effect).composite();
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let first_chunk = scene.new_chunk();
    assert!(scene.push(
        first_chunk,
        quad(child_bounds, Color::srgb(1.0, 0.0, 0.0, 1.0))
    ));
    let second_chunk = scene.new_chunk();
    assert!(scene.push(
        second_chunk,
        quad(child_bounds, Color::srgb(0.0, 1.0, 0.0, 1.0))
    ));
    scene.set_order(&[first_chunk, second_chunk]);
    assert!(scene.set_chunk_effect(first_chunk, first.effect.index()));
    assert!(scene.set_chunk_effect(second_chunk, second.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let first_op = nested_layer(
        first.effect,
        first_target,
        first_composite,
        1,
        parent.effect.index() + 1,
        child_bounds,
        [0.0, 0.0],
        &[first_chunk],
    );
    let second_op = nested_layer(
        second.effect,
        second_target,
        second_composite,
        1,
        parent.effect.index() + 1,
        child_bounds,
        [0.0, 0.0],
        &[second_chunk],
    );
    let mut parent_op = nested_layer(
        parent.effect,
        parent_target,
        parent_composite,
        0,
        0,
        parent_bounds,
        [0.0, 0.0],
        &[],
    );
    parent_op.nested = 2;
    let payload = nested_payload(buffer, palette, vec![first_op, second_op, parent_op]);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    let center = pixel(&image, 64, 8, 8);
    assert!(
        center[1] > center[0],
        "后画的兄弟子层必须覆盖先画的（绿在上），实际 {center:?}"
    );
    assert_alpha_between(center, 96, 2, "父层 0.5 × 两层合成 0.75");
}

#[test]
fn a_dead_layer_never_recomposites_at_full_alpha_and_releases_its_target() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let shared = std::sync::Arc::clone(&renderer.shared);
    let empty = FramePayload::full(
        encode_layer_content(&mut InstanceEncoder::new(), &ChunkStore::empty()),
        Vec::new(),
        Vec::new(),
    );
    let warmup = submit_frame(&mut renderer, 1, &empty, full_plan((128, 128)));
    assert_eq!(pixel(&warmup, 128, 24, 24), [0, 0, 0, 0]);
    let baseline = shared.live_resources();

    let (mut scene, chunks) = half_white_overlap_scene();
    let target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        DevicePixelRatio::ONE,
    );
    let (palette, effect, clip) = chain_layer_palette(0.5, target, None);
    for chunk in &chunks {
        assert!(scene.set_chunk_effect(*chunk, effect.index()));
    }
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = production_layer(
        effect,
        clip,
        target,
        LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
        [0.0, 0.0],
        0.5,
        0,
        &chunks,
    );
    let payload = layer_payload(buffer, palette, layer);
    let layered = submit_frame(&mut renderer, 2, &payload, full_plan((128, 128)));
    assert!(renderer.layer_targets.active(), "层帧必须启用离屏 pass");
    assert_eq!(shared.live_resources(), baseline + 1, "层 target 必须驻留");
    let overlap = pixel(&layered, 128, 24, 24);
    assert!(
        (160..=170).contains(&overlap[0]),
        "层内 0.5 over 0.5 = 0.75 × 合成 0.5 = 0.375（sRGB≈165），实际 {overlap:?}"
    );
    let draws = renderer.layer_targets.content_draws();

    let (died, _) = half_white_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &died);
    let mut payload = FramePayload::full(buffer, Vec::new(), Vec::new());
    payload.set_palette(Some(std::sync::Arc::new(Palettes::for_test(&[1.0], &[1]))));
    payload.set_layers(Some(std::sync::Arc::from([])));
    let dead = submit_frame(&mut renderer, 3, &payload, full_plan((128, 128)));
    assert!(
        !renderer.layer_targets.active(),
        "层表清空后必须停用离屏 pass"
    );
    assert_eq!(
        renderer.layer_targets.content_draws(),
        draws,
        "孤儿层不得重画内容（也就不会按 α=1.0 复活）"
    );
    let after = pixel(&dead, 128, 24, 24);
    assert!(
        (222..=228).contains(&after[0]),
        "逐图元 α 烘焙 = 0.75（sRGB≈225）；若孤儿层按 α=1.0 再合成一次会是 255，实际 {after:?}"
    );
    assert_eq!(
        shared.live_resources(),
        baseline,
        "在飞帧完成后层 target 资源必须归零（不得泄漏也不得提前释放）"
    );
}

fn half_white_overlap_scene() -> (ChunkStore, Vec<crate::paint::scene::ChunkId>) {
    let mut scene = ChunkStore::empty();
    let first = scene.new_chunk();
    assert!(scene.push(
        first,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(48.0), px(48.0)),
            Color::srgb(1.0, 1.0, 1.0, 0.5),
        )
    ));
    let second = scene.new_chunk();
    assert!(scene.push(
        second,
        quad(
            LogicalRect::new(px(16.0), px(16.0), px(48.0), px(48.0)),
            Color::srgb(1.0, 1.0, 1.0, 0.5),
        )
    ));
    scene.set_order(&[first, second]);
    (scene, vec![first, second])
}

#[test]
fn root_layers_composite_in_stream_order_around_unlayered_ops() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((128, 128)) else {
        return;
    };
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
    let first_target = LayerTarget::bucket(bounds, DevicePixelRatio::ONE);
    let second_target = LayerTarget::bucket(bounds, DevicePixelRatio::ONE);
    use crate::render::chain::{ChainOwn, ChainStore, Channel, EffectNode};
    let mut chains = ChainStore::new();
    let first_effect = chains.alloc_effect(EffectNode::new(EffectId::NONE, 1.0, 0));
    let second_effect = chains.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, 0));
    for (effect, target) in [(first_effect, first_target), (second_effect, second_target)] {
        chains.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: Some(effect),
                ..ChainOwn::default()
            },
        );
        let _ = chains.set_effect_layer(effect, Channel::Layer, 0, target);
    }
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    let palette = chains.palette_payload();

    let mut scene = ChunkStore::empty();
    let under = scene.new_chunk();
    assert!(scene.push(under, quad(bounds, Color::srgb(1.0, 1.0, 1.0, 1.0)),));
    let middle = scene.new_chunk();
    assert!(scene.push(middle, quad(bounds, Color::srgb(1.0, 0.0, 0.0, 1.0)),));
    let over = scene.new_chunk();
    assert!(scene.push(over, quad(bounds, Color::srgb(0.0, 1.0, 0.0, 1.0)),));
    scene.set_order(&[under, middle, over]);
    assert!(scene.set_chunk_effect(under, first_effect.index()));
    assert!(scene.set_chunk_effect(over, second_effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let mut payload = FramePayload::full(buffer, Vec::new(), Vec::new());
    payload.set_palette(Some(palette));
    payload.set_layers(Some(std::sync::Arc::from(
        vec![
            production_layer(
                first_effect,
                ClipId::NONE,
                first_target,
                bounds,
                [0.0, 0.0],
                1.0,
                0,
                &[under],
            ),
            production_layer(
                second_effect,
                ClipId::NONE,
                second_target,
                bounds,
                [0.0, 0.0],
                0.5,
                0,
                &[over],
            ),
        ]
        .as_slice(),
    )));
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((128, 128)));
    let center = pixel(&image, 128, 32, 32);
    assert!(
        (185..=191).contains(&center[0]) && (185..=191).contains(&center[1]) && center[2] <= 2,
        "第二个根层（α=0.5 绿）必须合成在中间的不透明红之上 ⇒ (188,188,0)；统一帧尾合成会得到 (188,255,188)，实际 {center:?}"
    );
    assert_eq!(center[3], 255);
    let above_first = pixel(&image, 128, 32, 32);
    assert_eq!(
        above_first, center,
        "同一像素重复读取必须稳定（合成 quad 的 PSO/常量不得被相邻 op 覆盖）"
    );
}

#[test]
fn overlapping_top_level_layers_composite_in_layer_order() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let bounds = layer_rect(0.0, 0.0, 32.0, 32.0);
    let first_target = layer_target(bounds);
    let second_target = layer_target(bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let first = nested_effect(&mut chains, None, 0.5, Some(first_target));
    let second = nested_effect(&mut chains, None, 0.5, Some(second_target));
    let first_composite = chains.effect_alpha(first.effect).composite();
    let second_composite = chains.effect_alpha(second.effect).composite();
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let first_chunk = scene.new_chunk();
    assert!(scene.push(first_chunk, quad(bounds, Color::srgb(1.0, 0.0, 0.0, 1.0))));
    let second_chunk = scene.new_chunk();
    assert!(scene.push(second_chunk, quad(bounds, Color::srgb(0.0, 1.0, 0.0, 1.0))));
    scene.set_order(&[first_chunk, second_chunk]);
    assert!(scene.set_chunk_effect(first_chunk, first.effect.index()));
    assert!(scene.set_chunk_effect(second_chunk, second.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let first_op = nested_layer(
        first.effect,
        first_target,
        first_composite,
        0,
        0,
        bounds,
        [0.0, 0.0],
        &[first_chunk],
    );
    let second_op = nested_layer(
        second.effect,
        second_target,
        second_composite,
        0,
        0,
        bounds,
        [0.0, 0.0],
        &[second_chunk],
    );
    let payload = nested_payload(buffer, palette, vec![first_op, second_op]);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    let center = pixel(&image, 64, 8, 8);
    assert!(
        center[1] > center[0],
        "后画的顶层层必须覆盖先画的（绿在上），实际 {center:?}"
    );
    assert_alpha_between(center, 191, 2, "0.5 over 0.5 = 0.75");
}

#[test]
fn nested_layers_fall_back_to_baked_per_primitive_alpha_with_the_same_pixels() {
    let _guard = lock();
    let Some(mut layered) = warp_renderer((64, 64)) else {
        return;
    };
    let outer_bounds = layer_rect(0.0, 0.0, 16.0, 16.0);
    let inner_bounds = layer_rect(32.0, 0.0, 16.0, 16.0);
    let outer_target = layer_target(outer_bounds);
    let inner_target = layer_target(inner_bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let outer = nested_effect(&mut chains, None, 0.5, Some(outer_target));
    let inner = nested_effect(&mut chains, Some(&outer), 0.5, Some(inner_target));
    let outer_composite = chains.effect_alpha(outer.effect).composite();
    let inner_composite = chains.effect_alpha(inner.effect).composite();
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let outer_chunk = scene.new_chunk();
    assert!(scene.push(outer_chunk, quad(outer_bounds, Color::WHITE)));
    let inner_chunk = scene.new_chunk();
    assert!(scene.push(inner_chunk, quad(inner_bounds, Color::WHITE)));
    scene.set_order(&[outer_chunk, inner_chunk]);
    assert!(scene.set_chunk_effect(outer_chunk, outer.effect.index()));
    assert!(scene.set_chunk_effect(inner_chunk, inner.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let inner_op = nested_layer(
        inner.effect,
        inner_target,
        inner_composite,
        1,
        outer.effect.index() + 1,
        layer_rect(0.0, 0.0, 16.0, 16.0),
        [32.0, 0.0],
        &[inner_chunk],
    );
    let mut outer_op = nested_layer(
        outer.effect,
        outer_target,
        outer_composite,
        0,
        0,
        outer_bounds,
        [0.0, 0.0],
        &[outer_chunk],
    );
    outer_op.nested = 1;
    let payload = nested_payload(
        buffer,
        std::sync::Arc::clone(&palette),
        vec![inner_op.clone(), outer_op.clone()],
    );
    let layered_image = submit_frame(&mut layered, 1, &payload, full_plan((64, 64)));
    assert!(
        layered.layer_targets.active(),
        "嵌套层图必须真的走离屏合成（否则回退比较没有意义）"
    );
    assert_eq!(layered.layer_targets.content_draws(), 2);

    let Some(mut baked) = warp_renderer((64, 64)) else {
        return;
    };
    let mut broken_inner = inner_op;
    broken_inner.target = LayerTarget::NONE;
    let payload = nested_payload(buffer, palette, vec![broken_inner, outer_op]);
    let baked_image = submit_frame(&mut baked, 1, &payload, full_plan((64, 64)));
    assert!(
        !baked.layer_targets.active(),
        "任一子层没有 target ⇒ 整张层图必须回退烘焙"
    );
    assert_eq!(baked.layer_targets.content_draws(), 0);
    for (x, y) in [(8, 8), (40, 8), (60, 60)] {
        let layered_pixel = pixel(&layered_image, 64, x, y);
        let baked_pixel = pixel(&baked_image, 64, x, y);
        for channel in 0..4 {
            assert!(
                layered_pixel[channel].abs_diff(baked_pixel[channel]) <= 1,
                "回退路径必须与嵌套合成逐通道一致（{x},{y}）：{layered_pixel:?} vs {baked_pixel:?}"
            );
        }
    }
}

#[test]
fn a_nested_alpha_change_recomposites_only_the_parent_target() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let outer_bounds = layer_rect(0.0, 0.0, 16.0, 16.0);
    let inner_bounds = layer_rect(32.0, 0.0, 16.0, 16.0);
    let outer_target = layer_target(outer_bounds);
    let inner_target = layer_target(inner_bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let outer = nested_effect(&mut chains, None, 0.5, Some(outer_target));
    let inner = nested_effect(&mut chains, Some(&outer), 0.5, Some(inner_target));
    let outer_composite = chains.effect_alpha(outer.effect).composite();
    let inner_composite = chains.effect_alpha(inner.effect).composite();
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let outer_chunk = scene.new_chunk();
    assert!(scene.push(outer_chunk, quad(outer_bounds, Color::WHITE)));
    let inner_chunk = scene.new_chunk();
    assert!(scene.push(inner_chunk, quad(inner_bounds, Color::WHITE)));
    scene.set_order(&[outer_chunk, inner_chunk]);
    assert!(scene.set_chunk_effect(outer_chunk, outer.effect.index()));
    assert!(scene.set_chunk_effect(inner_chunk, inner.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let inner_op = nested_layer(
        inner.effect,
        inner_target,
        inner_composite,
        1,
        outer.effect.index() + 1,
        layer_rect(0.0, 0.0, 16.0, 16.0),
        [32.0, 0.0],
        &[inner_chunk],
    );
    let mut outer_op = nested_layer(
        outer.effect,
        outer_target,
        outer_composite,
        0,
        0,
        outer_bounds,
        [0.0, 0.0],
        &[outer_chunk],
    );
    outer_op.nested = 1;
    let payload = nested_payload(
        buffer,
        std::sync::Arc::clone(&palette),
        vec![inner_op.clone(), outer_op.clone()],
    );
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    assert_alpha_between(pixel(&image, 64, 40, 8), 64, 1, "首帧 0.25");
    assert_eq!(renderer.layer_targets.content_draws(), 2);

    let mut brighter = inner_op;
    brighter.composite = 1.0;
    let payload = nested_payload(
        buffer,
        std::sync::Arc::clone(&palette),
        vec![brighter.clone(), outer_op.clone()],
    );
    let image = submit_frame(&mut renderer, 2, &payload, full_plan((64, 64)));
    assert_alpha_between(
        pixel(&image, 64, 40, 8),
        128,
        1,
        "子层 α 变只改它自己的合成 quad（0.5）",
    );
    assert_eq!(
        renderer.layer_targets.content_draws(),
        3,
        "子层 α 变 ⇒ 只重合成父层 target（3 = 首帧 2 + 父层 1）"
    );
    assert_eq!(
        renderer.layer_targets.content_reuses(),
        1,
        "子层 target 内容不变，必须复用"
    );

    let mut dimmer = outer_op;
    dimmer.composite = 0.25;
    let payload = nested_payload(buffer, palette, vec![brighter, dimmer]);
    let image = submit_frame(&mut renderer, 3, &payload, full_plan((64, 64)));
    assert_alpha_between(
        pixel(&image, 64, 40, 8),
        64,
        1,
        "顶层 α 变只改顶层合成 quad（0.25 × 0.5）",
    );
    assert_eq!(
        renderer.layer_targets.content_draws(),
        3,
        "顶层 α 动画不得重画任何层内容"
    );
    assert_eq!(renderer.layer_targets.content_reuses(), 3);
}

#[test]
fn a_nested_composite_is_shifted_into_the_parent_target_space() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((256, 64)) else {
        return;
    };
    let parent_bounds = layer_rect(64.0, 0.0, 80.0, 32.0);
    let child_content = layer_rect(128.0, 0.0, 32.0, 32.0);
    let parent_target = layer_target(parent_bounds);
    let child_target = layer_target(child_content);
    assert_eq!(parent_target.physical_origin(), [64, 0], "父层桶原点");
    assert_eq!(child_target.physical_origin(), [128, 0], "子层桶原点");
    assert_eq!(parent_target.physical_size(), [128, 64]);
    assert_eq!(child_target.physical_size(), [64, 64]);
    let mut chains = crate::render::chain::ChainStore::new();
    let parent = nested_effect(&mut chains, None, 0.5, Some(parent_target));
    let child = nested_effect(&mut chains, Some(&parent), 0.5, Some(child_target));
    let clip_chain = chains.extend_chain(
        ChainId::NONE,
        crate::render::chain::ChainOwn {
            clip: Some(crate::render::chain::ClipNode {
                parent: ClipId::NONE,
                rect: layer_rect(136.0, 0.0, 8.0, 8.0),
                corner_radius: [0.0; 4],
                flags: 0,
            }),
            ..crate::render::chain::ChainOwn::default()
        },
    );
    let clip = chains.chain_value(clip_chain).expect("clip chain").clip;
    let parent_composite = chains.effect_alpha(parent.effect).composite();
    let child_composite = chains.effect_alpha(child.effect).composite();
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let parent_chunk = scene.new_chunk();
    assert!(scene.push(
        parent_chunk,
        quad(layer_rect(64.0, 0.0, 16.0, 16.0), Color::WHITE)
    ));
    let child_chunk = scene.new_chunk();
    assert!(scene.push(child_chunk, quad(child_content, Color::WHITE)));
    scene.set_order(&[parent_chunk, child_chunk]);
    assert!(scene.set_chunk_effect(parent_chunk, parent.effect.index()));
    assert!(scene.set_chunk_effect(child_chunk, child.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let mut child_op = nested_layer(
        child.effect,
        child_target,
        child_composite,
        1,
        parent.effect.index() + 1,
        layer_rect(0.0, 0.0, 32.0, 32.0),
        [128.0, 0.0],
        &[child_chunk],
    );
    child_op.clip = clip;
    let mut parent_op = nested_layer(
        parent.effect,
        parent_target,
        parent_composite,
        0,
        0,
        layer_rect(0.0, 0.0, 80.0, 32.0),
        [64.0, 0.0],
        &[parent_chunk],
    );
    parent_op.nested = 1;
    let payload = nested_payload(buffer, palette, vec![child_op, parent_op]);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((256, 64)));
    assert!(
        renderer.layer_targets.active(),
        "带 clip 的嵌套层图必须走离屏合成"
    );
    assert_alpha_between(
        pixel(&image, 256, 70, 8),
        128,
        1,
        "父层自己的内容按父层合成 α 落在绝对位置 64..80",
    );
    assert_alpha_between(
        pixel(&image, 256, 140, 4),
        64,
        1,
        "子层 clip 必须随 target 原点一起平移到父层 target 空间",
    );
    assert_eq!(
        pixel(&image, 256, 130, 4)[3],
        0,
        "子层 clip 之外的像素不得出现（clip 只在合成施加一次）"
    );
    assert_eq!(
        pixel(&image, 256, 200, 4)[3],
        0,
        "父层 target 之外不得被合成 quad 触碰"
    );
}

#[test]
fn a_later_parent_content_is_drawn_after_the_child_composite() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let bounds = layer_rect(0.0, 0.0, 32.0, 32.0);
    let parent_target = layer_target(bounds);
    let child_target = layer_target(bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let parent = nested_effect(&mut chains, None, 0.5, Some(parent_target));
    let child = nested_effect(&mut chains, Some(&parent), 1.0, Some(child_target));
    let parent_composite = chains.effect_alpha(parent.effect).composite();
    let child_composite = chains.effect_alpha(child.effect).composite();
    assert_eq!(child_composite, 1.0);
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let child_chunk = scene.new_chunk();
    assert!(scene.push(child_chunk, quad(bounds, Color::srgb(0.0, 1.0, 0.0, 1.0))));
    let parent_chunk = scene.new_chunk();
    assert!(scene.push(parent_chunk, quad(bounds, Color::srgb(1.0, 0.0, 0.0, 1.0))));
    scene.set_order(&[child_chunk, parent_chunk]);
    assert!(scene.set_chunk_effect(child_chunk, child.effect.index()));
    assert!(scene.set_chunk_effect(parent_chunk, parent.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let child_op = nested_layer(
        child.effect,
        child_target,
        child_composite,
        1,
        parent.effect.index() + 1,
        bounds,
        [0.0, 0.0],
        &[child_chunk],
    );
    let mut parent_op = nested_layer(
        parent.effect,
        parent_target,
        parent_composite,
        0,
        0,
        bounds,
        [0.0, 0.0],
        &[parent_chunk],
    );
    parent_op.nested = 1;
    let payload = nested_payload(buffer, palette, vec![child_op, parent_op]);
    let image = submit_frame(&mut renderer, 1, &payload, full_plan((64, 64)));
    let center = pixel(&image, 64, 8, 8);
    assert!(
        center[0] > center[1],
        "父层自己在子层之后的内容必须画在子层合成之上（红在上），实际 {center:?}"
    );
    assert_alpha_between(center, 128, 1, "父层 0.5 × 不透明内容");
}
fn solid_quad_scene() -> ChunkStore {
    one_chunk_scene(quad(
        LogicalRect::new(px(8.0), px(8.0), px(32.0), px(24.0)),
        Color::srgb(1.0, 0.5, 0.25, 1.0),
    ))
}

#[cfg(feature = "perf-probe")]
fn fractional_solid_quad_scene() -> ChunkStore {
    one_chunk_scene(quad(
        LogicalRect::new(px(8.5), px(8.25), px(20.75), px(13.5)),
        Color::srgb(0.2, 0.4, 0.8, 0.75),
    ))
}

fn rounded_quad_scene() -> ChunkStore {
    one_chunk_scene(Primitive::Quad(Quad {
        bounds: LogicalRect::new(px(8.0), px(8.0), px(32.0), px(24.0)),
        corner_radius: [px(6.0); 4],
        paint: QuadPaint::Solid {
            fill: Color::srgb(1.0, 0.5, 0.25, 1.0),
            border: None,
        },
    }))
}

#[test]
fn a_solid_batch_takes_the_solid_fast_path_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let scene = solid_quad_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(stats.draw_calls, 1, "一个全 solid 的实例 op 仍是一条 draw");
    assert_eq!(stats.instances, 1);
    assert_eq!(
        stats.solid_draws, 1,
        "solid/borderless/unrounded/unclipped 的批次必须走 solid 快路径 PSO"
    );
    let image = renderer.readback().expect("readback");
    assert_eq!(pixel(&image, 64, 24, 20), [255, 127, 64, 255]);
    assert_eq!(pixel(&image, 64, 4, 4), [0, 0, 0, 0]);
}

#[test]
fn a_rounded_batch_takes_the_rounded_fast_path_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let scene = rounded_quad_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(stats.draw_calls, 1);
    assert_eq!(stats.solid_draws, 0, "圆角批次不得走 solid 快路径");
    assert_eq!(
        stats.rounded_draws, 1,
        "无 clip、无渐变的圆角批次必须走 rounded 插值器 PSO"
    );
    assert_eq!(stats.shadow_draws, 0);
    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 8, 8),
        [0, 0, 0, 0],
        "圆角外的四角像素必须完全透明"
    );
    assert_eq!(pixel(&image, 64, 24, 20), [255, 127, 64, 255]);
}

#[test]
fn a_shadow_batch_takes_the_shadow_fast_path_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let scene = one_chunk_scene(Primitive::Shadow(Shadow {
        rect: LogicalRect::new(px(16.0), px(16.0), px(24.0), px(24.0)),
        offset: LogicalPoint::new(px(0.0), px(0.0)),
        blur: px(4.0),
        color: Color::srgb(0.0, 0.0, 0.0, 0.5),
        corner_radius: [px(4.0); 4],
    }));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(stats.draw_calls, 1);
    assert_eq!(stats.shadow_draws, 1, "无 clip 的阴影批次必须走 shadow PSO");
    assert_eq!(stats.rounded_draws, 0);
    let image = renderer.readback().expect("readback");
    let center_alpha = pixel(&image, 64, 28, 28)[3];
    assert!(
        (120..=135).contains(&center_alpha),
        "解析阴影在矩形内部接近满覆盖 × 0.5 α（实测 {center_alpha}）"
    );
    assert_eq!(
        pixel(&image, 64, 2, 2),
        [0, 0, 0, 0],
        "阴影几何（3σ+1 pad）之外必须完全透明"
    );
}

#[test]
fn a_mixed_instance_batch_falls_back_to_the_uber_quad_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let mut scene = ChunkStore::empty();
    let solid = scene.new_chunk();
    assert!(scene.push(
        solid,
        quad(
            LogicalRect::new(px(8.0), px(8.0), px(32.0), px(24.0)),
            Color::srgb(1.0, 0.5, 0.25, 1.0),
        ),
    ));
    let rounded = scene.new_chunk();
    assert!(scene.push(
        rounded,
        Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(4.0), px(4.0), px(8.0), px(8.0)),
            corner_radius: [px(4.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::srgb(0.0, 0.5, 0.0, 1.0),
                border: None,
            },
        }),
    ));
    scene.set_order(&[solid, rounded]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    assert!(
        matches!(buffer.ops(), [FrameOp::Instances { len: 2, .. }]),
        "本用例的前提：两个 chunk 合并成一个实例 op（实际 {:?}）",
        buffer.ops()
    );
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(stats.draw_calls, 1, "合并后的单个实例 op 只画一次");
    assert_eq!(
        stats.solid_draws, 0,
        "混批（含圆角实例）必须整体回退，不得拆条改变 draw 数"
    );
    assert_eq!(
        stats.rounded_draws, 1,
        "无 clip/无渐变的方角+圆角混批由 rounded 插值器变体整体接管（同一次 draw）"
    );
    assert_eq!(stats.shadow_draws, 0);
}

#[cfg(feature = "perf-probe")]
const QUAD_FAST_PATHS: [bool; 4] = [true, true, true, true];

#[cfg(feature = "perf-probe")]
const QUAD_UBER_PATHS: [bool; 4] = [false, false, false, false];

#[cfg(feature = "perf-probe")]
fn set_quad_fast_paths([solid, rounded, shadow, single_clip]: [bool; 4]) {
    crate::perf::gate::set_solid_fast_path(solid);
    crate::perf::gate::set_rounded_fast_path(rounded);
    crate::perf::gate::set_shadow_fast_path(shadow);
    crate::perf::gate::set_clip_single_item(single_clip);
}

#[cfg(feature = "perf-probe")]
struct QuadFastPathReset;

#[cfg(feature = "perf-probe")]
impl Drop for QuadFastPathReset {
    fn drop(&mut self) {
        set_quad_fast_paths(QUAD_FAST_PATHS);
    }
}

#[cfg(feature = "perf-probe")]
fn submit_buffer_pixels(
    renderer: &mut GpuRenderer,
    buffer: &crate::paint::instance::InstanceBuffer,
    frame: u32,
) -> (crate::render::RenderStats, Vec<u8>) {
    let mut frame_plan = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(
            FrameIndex::from_raw(frame),
            buffer,
            &mut frame_plan,
            &mut timings,
        )
        .expect("submit");
    let image = renderer.readback().expect("readback");
    (stats, image.rgba8)
}

#[cfg(feature = "perf-probe")]
fn submit_fast_path_pixels(
    renderer: &mut GpuRenderer,
    scene: &ChunkStore,
    frame: u32,
    fast_paths: [bool; 4],
) -> (crate::render::RenderStats, Vec<u8>) {
    set_quad_fast_paths(fast_paths);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    submit_buffer_pixels(renderer, buffer, frame)
}

#[cfg(feature = "perf-probe")]
fn rounded_fractional_quad_scene() -> ChunkStore {
    one_chunk_scene(Primitive::Quad(Quad {
        bounds: LogicalRect::new(px(8.5), px(8.25), px(20.75), px(13.5)),
        corner_radius: [px(5.5), px(2.25), px(7.75), px(0.5)],
        paint: QuadPaint::Solid {
            fill: Color::srgb(0.2, 0.4, 0.8, 0.75),
            border: None,
        },
    }))
}

#[cfg(feature = "perf-probe")]
fn rounded_bordered_quad_scene() -> ChunkStore {
    one_chunk_scene(Primitive::Quad(Quad {
        bounds: LogicalRect::new(px(6.0), px(6.0), px(40.0), px(28.0)),
        corner_radius: [px(10.0), px(4.0), px(10.0), px(4.0)],
        paint: QuadPaint::Solid {
            fill: Color::srgb(0.1, 0.2, 0.3, 0.6),
            border: Some(Border {
                width: px(3.0),
                color: Color::srgb(0.9, 0.1, 0.1, 0.8),
            }),
        },
    }))
}

#[cfg(feature = "perf-probe")]
fn negative_rounded_raw_buffer() -> crate::paint::instance::InstanceBuffer {
    let primitive = crate::paint::instance::GpuPrimitive {
        bounds: [24.0, 24.0, -18.0, -12.0],
        corner_radius: [5.0; 4],
        color0: [0.25, 0.5, 1.0, 0.8],
        color1: [0.0; 4],
        params0: [0.0, 0.0, crate::paint::instance::GRADIENT_NONE, 6.0],
        params1: [0.0, 0.0, crate::paint::instance::KIND_QUAD, 0.0],
        uv: [0.0; 4],
        clip_rect: [0.0, 0.0, 1.0e30, 1.0e30],
    };
    crate::paint::instance::InstanceBuffer::from_raw_instances(
        vec![primitive],
        DeviceRect::new(dp(0), dp(0), dp(64), dp(64)),
    )
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_solid_fast_path_is_pixel_identical_to_the_uber_quad() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = QuadFastPathReset;
    for scene in [solid_quad_scene(), fractional_solid_quad_scene()] {
        let (uber_stats, uber) = submit_fast_path_pixels(&mut renderer, &scene, 1, QUAD_UBER_PATHS);
        assert_eq!(uber_stats.solid_draws, 0);
        let (solid_stats, solid) =
            submit_fast_path_pixels(&mut renderer, &scene, 2, QUAD_FAST_PATHS);
        assert_eq!(solid_stats.solid_draws, 1);
        assert_eq!(
            solid, uber,
            "solid 快路径与 uber-quad 的像素必须逐字节一致（含分数位置的 AA 边缘）"
        );
    }
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_rounded_fast_path_is_pixel_identical_to_the_uber_quad() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = QuadFastPathReset;
    for (index, scene) in [
        rounded_quad_scene(),
        rounded_fractional_quad_scene(),
        rounded_bordered_quad_scene(),
    ]
    .into_iter()
    .enumerate()
    {
        let (uber_stats, uber) = submit_fast_path_pixels(&mut renderer, &scene, 1, QUAD_UBER_PATHS);
        assert_eq!(uber_stats.rounded_draws, 0);
        let (rounded_stats, rounded) =
            submit_fast_path_pixels(&mut renderer, &scene, 2, QUAD_FAST_PATHS);
        assert_eq!(
            rounded_stats.rounded_draws, 1,
            "场景 {index}：rounded 批次必须命中插值器 PSO"
        );
        assert_eq!(
            rounded, uber,
            "场景 {index}：rounded PSO 与 uber-quad 的像素必须逐字节一致（AA 边/分数位置/边框）"
        );
    }
    let buffer = negative_rounded_raw_buffer();
    set_quad_fast_paths(QUAD_UBER_PATHS);
    let (uber_stats, uber) = submit_buffer_pixels(&mut renderer, &buffer, 3);
    assert_eq!(uber_stats.rounded_draws, 0);
    set_quad_fast_paths(QUAD_FAST_PATHS);
    let (rounded_stats, rounded) = submit_buffer_pixels(&mut renderer, &buffer, 4);
    assert_eq!(rounded_stats.rounded_draws, 1);
    assert_eq!(
        rounded, uber,
        "负尺寸实例：rounded PSO 与 uber-quad 的像素必须逐字节一致"
    );
}

#[cfg(feature = "perf-probe")]
fn shadow_quad_scene(offset: (f32, f32), blur: f32, radius: f32, color: Color) -> ChunkStore {
    one_chunk_scene(Primitive::Shadow(Shadow {
        rect: LogicalRect::new(px(10.0), px(10.0), px(30.0), px(24.0)),
        offset: LogicalPoint::new(px(offset.0), px(offset.1)),
        blur: px(blur),
        color,
        corner_radius: [px(radius); 4],
    }))
}

#[cfg(feature = "perf-probe")]
fn shadow_spread_quad_scene() -> ChunkStore {
    one_chunk_scene(Primitive::Shadow(Shadow {
        rect: LogicalRect::new(px(7.0), px(7.0), px(36.0), px(30.0)),
        offset: LogicalPoint::new(px(0.0), px(0.0)),
        blur: px(4.0),
        color: Color::srgb(0.05, 0.05, 0.2, 0.9),
        corner_radius: [px(9.0); 4],
    }))
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_shadow_fast_path_is_pixel_identical_to_the_uber_quad() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = QuadFastPathReset;
    for (index, scene) in [
        shadow_quad_scene((4.5, -2.25), 6.0, 6.0, Color::srgb(0.1, 0.2, 0.3, 0.8)),
        shadow_quad_scene((0.0, 0.0), 30.0, 0.0, Color::srgb(0.0, 0.0, 0.0, 0.5)),
        shadow_quad_scene((-3.5, 2.5), 2.0, 12.0, Color::srgb(0.2, 0.6, 0.3, 1.0)),
        shadow_spread_quad_scene(),
    ]
    .into_iter()
    .enumerate()
    {
        let (uber_stats, uber) = submit_fast_path_pixels(&mut renderer, &scene, 1, QUAD_UBER_PATHS);
        assert_eq!(uber_stats.shadow_draws, 0);
        let (shadow_stats, shadow) =
            submit_fast_path_pixels(&mut renderer, &scene, 2, QUAD_FAST_PATHS);
        assert_eq!(
            shadow_stats.shadow_draws, 1,
            "场景 {index}：shadow 批次必须命中插值器 PSO"
        );
        assert_eq!(
            shadow, uber,
            "场景 {index}：shadow PSO 与 uber-quad 的像素必须逐字节一致（offset/blur/spread/颜色）"
        );
    }
}

#[cfg(feature = "perf-probe")]
use crate::paint::primitive::Border;

#[cfg(feature = "perf-probe")]
struct ClipSingleItemReset;

#[cfg(feature = "perf-probe")]
impl Drop for ClipSingleItemReset {
    fn drop(&mut self) {
        crate::perf::gate::set_clip_single_item(true);
        crate::perf::gate::set_clip_precompose(true);
        crate::perf::gate::set_clip_interp(true);
    }
}

#[cfg(feature = "perf-probe")]
fn submit_clip_interp_pixels(
    renderer: &mut GpuRenderer,
    scene: &ClipScene,
    frame: u32,
    interp: bool,
) -> (crate::render::RenderStats, Vec<u8>) {
    crate::perf::gate::set_clip_precompose(true);
    crate::perf::gate::set_clip_single_item(true);
    crate::perf::gate::set_clip_interp(interp);
    let mut encoder = InstanceEncoder::new();
    let buffer = scene.encode(&mut encoder);
    submit_buffer_pixels(renderer, buffer, frame)
}

#[cfg(feature = "perf-probe")]
struct ClipScene {
    chunks: ChunkStore,
    chains: crate::render::chain::ChainStore,
}

#[cfg(feature = "perf-probe")]
impl ClipScene {
    fn plain(chunks: ChunkStore) -> Self {
        Self {
            chunks,
            chains: crate::render::chain::ChainStore::new(),
        }
    }

    fn clipped(clips: &[(LogicalRect, [crate::math::LogicalPx; 4])], primitive: Primitive) -> Self {
        Self::clipped_with_padding(clips, primitive, 0)
    }

    fn clipped_with_padding(
        clips: &[(LogicalRect, [crate::math::LogicalPx; 4])],
        primitive: Primitive,
        pad_chunks: u32,
    ) -> Self {
        let mut chunks = ChunkStore::empty();
        for _ in 0..pad_chunks {
            let _ = chunks.new_chunk();
        }
        let chunk = chunks.new_chunk();
        assert!(chunks.push(chunk, primitive));
        chunks.set_order(&[chunk]);
        let mut chains = crate::render::chain::ChainStore::new();
        let mut chain = ChainId::NONE;
        for (rect, corner_radius) in clips {
            let parent = chains.chain_clip(chain);
            let node = crate::render::chain::ClipNode {
                parent,
                rect: *rect,
                corner_radius: corner_radius.map(crate::math::LogicalPx::value),
                flags: 0,
            };
            chain = chains.extend_chain(
                chain,
                crate::render::chain::ChainOwn {
                    clip: Some(node),
                    ..crate::render::chain::ChainOwn::default()
                },
            );
        }
        chunks.set_chain(chunk, chain);
        chunks.set_bake(chunk, LogicalPoint::ZERO);
        assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
        Self { chunks, chains }
    }

    fn palette(&self) -> Option<std::sync::Arc<Palettes>> {
        (self.chains.clip_count() > 0).then(|| std::sync::Arc::new(self.chains.palettes().clone()))
    }

    fn encode<'a>(
        &self,
        encoder: &'a mut InstanceEncoder,
    ) -> &'a crate::paint::instance::InstanceBuffer {
        encoder.set_palette(self.palette());
        encoder
            .encode(
                &self.chunks,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode")
    }
}

#[cfg(feature = "perf-probe")]
fn rounded_clip(
    rect: LogicalRect,
    radii: [crate::math::LogicalPx; 4],
) -> (LogicalRect, [crate::math::LogicalPx; 4]) {
    (rect, radii)
}

#[cfg(feature = "perf-probe")]
fn clipped_rounded_scene() -> ClipScene {
    ClipScene::clipped(
        &[rounded_clip(
            LogicalRect::new(px(4.0), px(4.0), px(40.0), px(32.0)),
            [px(0.0); 4],
        )],
        Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(8.0), px(8.0), px(32.0), px(24.0)),
            corner_radius: [px(6.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::srgb(1.0, 0.5, 0.25, 1.0),
                border: None,
            },
        }),
    )
}

#[cfg(feature = "perf-probe")]
fn rounded_clip_scene() -> ClipScene {
    ClipScene::clipped(
        &[rounded_clip(
            LogicalRect::new(px(4.0), px(4.0), px(40.0), px(32.0)),
            [px(8.0); 4],
        )],
        Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(8.0), px(8.0), px(32.0), px(24.0)),
            corner_radius: [px(6.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::srgb(1.0, 0.5, 0.25, 1.0),
                border: None,
            },
        }),
    )
}

#[cfg(feature = "perf-probe")]
fn axis_cut_rounded_clip_scene() -> ClipScene {
    ClipScene::clipped(
        &[
            rounded_clip(
                LogicalRect::new(px(2.0), px(2.0), px(60.0), px(60.0)),
                [px(10.0); 4],
            ),
            rounded_clip(
                LogicalRect::new(px(2.0), px(2.0), px(30.0), px(60.0)),
                [px(0.0); 4],
            ),
        ],
        quad(
            LogicalRect::new(px(2.0), px(2.0), px(60.0), px(60.0)),
            Color::srgb(0.2, 0.7, 0.4, 1.0),
        ),
    )
}

#[cfg(feature = "perf-probe")]
fn nested_rounded_clip_scene() -> ClipScene {
    ClipScene::clipped(
        &[
            rounded_clip(
                LogicalRect::new(px(2.0), px(2.0), px(60.0), px(60.0)),
                [px(8.0); 4],
            ),
            rounded_clip(
                LogicalRect::new(px(6.0), px(6.0), px(52.0), px(52.0)),
                [px(6.0); 4],
            ),
        ],
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
            Color::srgb(0.2, 0.7, 0.4, 1.0),
        ),
    )
}

#[cfg(feature = "perf-probe")]
fn approximate_clip_scene_at(offset: f32, pad_chunks: u32) -> ClipScene {
    ClipScene::clipped_with_padding(
        &[
            rounded_clip(
                LogicalRect::new(px(offset), px(offset), px(200.0), px(200.0)),
                [px(20.0); 4],
            ),
            rounded_clip(
                LogicalRect::new(px(offset + 19.0), px(offset + 19.0), px(162.0), px(162.0)),
                [px(0.0); 4],
            ),
        ],
        quad(
            LogicalRect::new(px(offset), px(offset), px(200.0), px(200.0)),
            Color::srgb(0.2, 0.7, 0.4, 1.0),
        ),
        pad_chunks,
    )
}

#[cfg(feature = "perf-probe")]
fn nested_rect_clip_scene() -> ClipScene {
    ClipScene::clipped(
        &[
            rounded_clip(
                LogicalRect::new(px(2.0), px(2.0), px(56.0), px(56.0)),
                [px(0.0); 4],
            ),
            rounded_clip(
                LogicalRect::new(px(6.5), px(6.25), px(48.0), px(40.0)),
                [px(0.0); 4],
            ),
        ],
        quad(
            LogicalRect::new(px(4.0), px(4.0), px(52.0), px(52.0)),
            Color::srgb(0.2, 0.4, 0.8, 0.75),
        ),
    )
}

#[cfg(feature = "perf-probe")]
fn submit_clip_pixels(
    renderer: &mut GpuRenderer,
    scene: &ClipScene,
    frame: u32,
    precompose: bool,
    single: bool,
) -> (crate::render::RenderStats, Vec<u8>) {
    crate::perf::gate::set_clip_precompose(precompose);
    crate::perf::gate::set_clip_single_item(single);
    let mut encoder = InstanceEncoder::new();
    let buffer = scene.encode(&mut encoder);
    let mut frame_plan = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(
            FrameIndex::from_raw(frame),
            buffer,
            &mut frame_plan,
            &mut timings,
        )
        .expect("submit");
    let image = renderer.readback().expect("readback");
    (stats, image.rgba8)
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_single_clip_pso_is_pixel_identical_to_the_chain_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = ClipSingleItemReset;
    for (index, scene) in [
        clipped_rounded_scene(),
        rounded_clip_scene(),
        axis_cut_rounded_clip_scene(),
        nested_rect_clip_scene(),
    ]
    .into_iter()
    .enumerate()
    {
        let (chained_stats, chained) = submit_clip_pixels(&mut renderer, &scene, 1, false, false);
        let (single_stats, single) = submit_clip_pixels(&mut renderer, &scene, 2, true, true);
        let differing = single
            .iter()
            .zip(&chained)
            .enumerate()
            .filter(|(_, (single, chained))| single != chained)
            .map(|(index, (single, chained))| {
                (index / 4 % 64, index / 4 / 64, index % 4, *single, *chained)
            })
            .collect::<Vec<_>>();
        assert!(
            differing.is_empty(),
            "场景 {index}：单条预合成 clip（新 PSO）与逐条链（旧 PSO）的像素必须逐字节一致，差异 {} 个：{:?}",
            differing.len(),
            differing
        );
        assert_eq!(
            chained_stats.clip_draws + chained_stats.clip_baked_draws,
            1,
            "场景 {index}：旧链必须走 clip 通道（stats={chained_stats:?}）"
        );
        assert_eq!(
            single_stats.clip_draws, 1,
            "场景 {index}：新 PSO 仍是一次 clip 通道读取"
        );
        assert_eq!(
            single_stats.approximate_clips, 0,
            "场景 {index}：没有近似吸附"
        );
    }
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_clip_interp_pso_is_pixel_identical_to_the_quad_clip_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = ClipSingleItemReset;
    for (index, scene) in [
        nested_rect_clip_scene(),
        rounded_clip_scene(),
        axis_cut_rounded_clip_scene(),
        clipped_rounded_scene(),
    ]
    .into_iter()
    .enumerate()
    {
        let (fallback_stats, fallback) = submit_clip_interp_pixels(&mut renderer, &scene, 1, false);
        assert_eq!(
            fallback_stats.clip_interp_draws, 0,
            "场景 {index}：关闭插值器时必须回退 quad_clip PSO"
        );
        let (interp_stats, interp) = submit_clip_interp_pixels(&mut renderer, &scene, 2, true);
        assert_eq!(
            interp_stats.clip_interp_draws, 1,
            "场景 {index}：单条 clip 的 Quad 批次必须命中 clip 插值器 PSO"
        );
        assert_eq!(
            interp, fallback,
            "场景 {index}：clip 插值器（ps_quad_clip_interp）与 quad_clip 的像素必须逐字节一致（矩形/圆角/直边切角/嵌套矩形）"
        );
    }
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_clip_baked_chain_is_pixel_identical_with_and_without_precompose() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = ClipSingleItemReset;
    let scene = nested_rounded_clip_scene();
    let (legacy_stats, legacy) = submit_clip_pixels(&mut renderer, &scene, 1, false, false);
    let (baked_stats, baked) = submit_clip_pixels(&mut renderer, &scene, 2, true, false);
    assert_eq!(baked, legacy, "重构后的 ClipBaked 链必须与旧链逐字节一致");
    assert_eq!(legacy_stats.clip_baked_draws, 1, "旧链是多圆角嵌套");
    assert_eq!(
        baked_stats.clip_baked_draws, 1,
        "重构后仍必须回退 ClipBaked"
    );
    assert_eq!(baked_stats.clip_draws, 0, "ClipBaked 不得被单条 PSO 接管");
    assert_eq!(baked_stats.approximate_clips, 0);
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_approximate_snap_never_moves_a_pixel_by_more_than_one_level() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = ClipSingleItemReset;
    let scene = approximate_clip_scene_at(0.0, 0);
    let (chained_stats, chained) = submit_clip_pixels(&mut renderer, &scene, 1, false, false);
    let (snapped_stats, snapped) = submit_clip_pixels(&mut renderer, &scene, 2, true, true);
    assert_eq!(chained_stats.approximate_clips, 0, "旧逐条链没有近似标记");
    assert_eq!(
        snapped_stats.approximate_clips, 1,
        "近似条目必须被算作当前帧的活条目"
    );
    assert_eq!(snapped_stats.clip_draws, 1, "单条预合成走新 PSO");
    let max_diff = chained
        .iter()
        .zip(&snapped)
        .map(|(chained, snapped)| chained.abs_diff(*snapped))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff <= 1,
        "rounded_approximate 的亮度差必须 ≤1 级（实测 {max_diff}）"
    );
}

#[cfg(feature = "perf-probe")]
#[test]
fn approximate_clip_stats_count_only_live_entries() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = ClipSingleItemReset;
    crate::perf::gate::set_clip_precompose(true);
    crate::perf::gate::set_clip_single_item(true);
    let store = crate::paint::geometry_store::GeometryStore::new();
    let mut encoder = InstanceEncoder::new();
    let first = approximate_clip_scene_at(0.0, 0);
    encoder.set_palette(first.palette());
    let buffer = encoder
        .encode(&first.chunks, DevicePixelRatio::ONE, resolver(), &store)
        .expect("encode");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(1), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(stats.approximate_clips, 1, "首帧有 1 条活近似条目");

    let second = approximate_clip_scene_at(4.0, 1);
    encoder.set_palette(second.palette());
    let buffer = encoder
        .encode(&second.chunks, DevicePixelRatio::ONE, resolver(), &store)
        .expect("re-encode");
    let stale = buffer
        .clips()
        .iter()
        .filter(|entry| entry.is_approximate())
        .count();
    assert_eq!(stale, 2, "编码器不回收旧近似条目：表里应留下 2 条");
    let mut frame = full_plan((64, 64));
    let mut timings = FrameTimings::new();
    let stats = renderer
        .submit_buffer(FrameIndex::from_raw(2), buffer, &mut frame, &mut timings)
        .expect("submit");
    assert_eq!(
        stats.approximate_clips, 1,
        "统计只数当前实例引用的活条目（表里的 2 条中只有 1 条活）"
    );
}

#[cfg(feature = "perf-probe")]
struct TextRunInterpReset;

#[cfg(feature = "perf-probe")]
impl Drop for TextRunInterpReset {
    fn drop(&mut self) {
        crate::perf::gate::set_text_run_interp(true);
        crate::perf::gate::set_clip_precompose(true);
        crate::perf::gate::set_clip_single_item(true);
    }
}

#[cfg(feature = "perf-probe")]
fn text_run_tile(atlas: AtlasKind, origin: (u32, u32), size: u32) -> AtlasTile {
    let page = super::TEST_ATLAS_PAGE as f32;
    AtlasTile {
        atlas,
        page: 0,
        u0: origin.0 as f32 / page,
        v0: origin.1 as f32 / page,
        u1: (origin.0 + size) as f32 / page,
        v1: (origin.1 + size) as f32 / page,
        generation: 0,
        slot: 0,
        slot_epoch: 0,
    }
}

#[cfg(feature = "perf-probe")]
fn text_run_glyph(position: (f32, f32), size: (f32, f32), tile: AtlasTile) -> PositionedGlyph {
    PositionedGlyph {
        tile,
        position: LogicalPoint::new(px(position.0), px(position.1)),
        size: LogicalSize::new(px(size.0), px(size.1)),
    }
}

#[cfg(feature = "perf-probe")]
fn upload_text_run_atlases(renderer: &mut GpuRenderer) {
    let page = super::TEST_ATLAS_PAGE;
    let mut glyph = vec![0u8; (page * page) as usize];
    for y in 1..9u32 {
        for x in 1..9u32 {
            glyph[(y * page + x) as usize] = u8::try_from((x + y) * 12).unwrap_or(u8::MAX);
        }
    }
    for y in 1..7u32 {
        for x in 10..16u32 {
            glyph[(y * page + x) as usize] =
                u8::try_from(200 - i32::try_from(x).unwrap_or(0) * 7).unwrap_or(0);
        }
    }
    let rects = crate::render::atlas::DirtyRects::full();
    renderer.queue_atlas_upload(AtlasKind::Glyph, 0, spec(page, 1), glyph, rects.clone());
    let mut color = vec![0u8; (page * page * 4) as usize];
    for y in 1..9u32 {
        for x in 1..9u32 {
            let index = ((y * page + x) * 4) as usize;
            let alpha = if x > 4 { 220 } else { 120 };
            color[index..index + 4].copy_from_slice(&[0xE0, 0x90, 0x30, alpha]);
        }
    }
    renderer.queue_atlas_upload(AtlasKind::ColorGlyph, 0, spec(page, 1), color, rects);
}

#[cfg(feature = "perf-probe")]
fn submit_text_run_pixels(
    renderer: &mut GpuRenderer,
    scene: &ClipScene,
    frame: u32,
    interp: bool,
) -> (crate::render::RenderStats, Vec<u8>) {
    crate::perf::gate::set_clip_precompose(true);
    crate::perf::gate::set_clip_single_item(true);
    crate::perf::gate::set_text_run_interp(interp);
    let mut encoder = InstanceEncoder::new();
    let buffer = scene.encode(&mut encoder);
    submit_buffer_pixels(renderer, buffer, frame)
}

#[cfg(feature = "perf-probe")]
fn text_run_diff(interp: &[u8], fallback: &[u8]) -> Vec<(usize, u8, u8)> {
    interp
        .iter()
        .zip(fallback)
        .enumerate()
        .filter(|(_, (interp, fallback))| interp != fallback)
        .map(|(index, (interp, fallback))| (index, *interp, *fallback))
        .collect()
}

#[cfg(feature = "perf-probe")]
fn clipped_text_run(glyphs: Vec<PositionedGlyph>, color: Color, radius: f32) -> ClipScene {
    ClipScene::clipped(
        &[rounded_clip(
            LogicalRect::new(px(4.5), px(3.0), px(44.0), px(36.0)),
            [px(radius); 4],
        )],
        Primitive::GlyphRun(GlyphRun { color, glyphs }),
    )
}

#[cfg(feature = "perf-probe")]
fn clip_baked_text_run(glyphs: Vec<PositionedGlyph>, color: Color) -> ClipScene {
    ClipScene::clipped(
        &[
            rounded_clip(
                LogicalRect::new(px(2.0), px(2.0), px(48.0), px(40.0)),
                [px(9.0); 4],
            ),
            rounded_clip(
                LogicalRect::new(px(5.0), px(4.0), px(44.0), px(37.0)),
                [px(11.0); 4],
            ),
        ],
        Primitive::GlyphRun(GlyphRun { color, glyphs }),
    )
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_text_run_interp_pso_is_pixel_identical_to_the_quad_run_pso() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = TextRunInterpReset;
    upload_text_run_atlases(&mut renderer);
    let ascii = vec![
        text_run_glyph(
            (4.0, 4.0),
            (16.0, 16.0),
            text_run_tile(AtlasKind::Glyph, (1, 1), 8),
        ),
        text_run_glyph(
            (22.0, 6.5),
            (12.0, 12.0),
            text_run_tile(AtlasKind::Glyph, (1, 1), 8),
        ),
        text_run_glyph(
            (6.5, 28.0),
            (18.0, 11.0),
            text_run_tile(AtlasKind::Glyph, (10, 1), 6),
        ),
    ];
    let cjk = vec![
        text_run_glyph(
            (10.0, 8.0),
            (24.0, 24.0),
            text_run_tile(AtlasKind::Glyph, (10, 1), 6),
        ),
        text_run_glyph(
            (38.0, 14.5),
            (20.0, 20.0),
            text_run_tile(AtlasKind::Glyph, (1, 1), 8),
        ),
    ];
    let color_glyphs = vec![
        text_run_glyph(
            (8.0, 8.0),
            (20.0, 20.0),
            text_run_tile(AtlasKind::ColorGlyph, (1, 1), 8),
        ),
        text_run_glyph(
            (34.0, 22.0),
            (16.0, 16.0),
            text_run_tile(AtlasKind::ColorGlyph, (1, 1), 8),
        ),
    ];
    let scenes = [
        ClipScene::plain(one_chunk_scene(Primitive::GlyphRun(GlyphRun {
            color: Color::WHITE,
            glyphs: ascii.clone(),
        }))),
        ClipScene::plain(one_chunk_scene(Primitive::GlyphRun(GlyphRun {
            color: Color::srgb(0.3, 0.6, 0.9, 0.85),
            glyphs: cjk,
        }))),
        ClipScene::plain(one_chunk_scene(Primitive::GlyphRun(GlyphRun {
            color: Color::WHITE,
            glyphs: color_glyphs.clone(),
        }))),
        clipped_text_run(ascii.clone(), Color::srgb(0.8, 0.4, 0.2, 0.9), 0.0),
        clipped_text_run(ascii, Color::WHITE, 12.0),
        clipped_text_run(color_glyphs, Color::WHITE, 0.0),
    ];
    let mut frame = 1u32;
    for (index, scene) in scenes.iter().enumerate() {
        let (fallback_stats, fallback) = submit_text_run_pixels(&mut renderer, scene, frame, false);
        frame = frame.saturating_add(1);
        assert_eq!(
            fallback_stats.text_run_draws, 0,
            "场景 {index}：关闭插值器时必须回退旧 quad_run PSO"
        );
        let (interp_stats, interp) = submit_text_run_pixels(&mut renderer, scene, frame, true);
        frame = frame.saturating_add(1);
        assert_eq!(
            interp_stats.text_run_draws, 1,
            "场景 {index}：单 run 文本批次必须命中 run 插值器 PSO"
        );
        assert_eq!(
            interp_stats.instances, 1,
            "场景 {index}：一个 glyph run 只算 1 个实例（run 头不走 128 B 实例槽）"
        );
        let differing = text_run_diff(&interp, &fallback);
        assert!(
            differing.is_empty(),
            "场景 {index}：run 插值器（ps_run_interp）与旧 quad_run 的像素必须逐字节一致，差异 {} 个：{:?}",
            differing.len(),
            &differing[..differing.len().min(8)]
        );
    }
}

#[cfg(feature = "perf-probe")]
#[test]
fn a_clip_baked_text_run_stays_on_the_quad_run_pso_and_matches_the_chain_pixels() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let _reset = TextRunInterpReset;
    upload_text_run_atlases(&mut renderer);
    let glyphs = vec![
        text_run_glyph(
            (6.0, 6.0),
            (22.0, 22.0),
            text_run_tile(AtlasKind::Glyph, (1, 1), 8),
        ),
        text_run_glyph(
            (26.5, 24.0),
            (18.0, 12.0),
            text_run_tile(AtlasKind::Glyph, (10, 1), 6),
        ),
    ];
    let scene = clip_baked_text_run(glyphs, Color::srgb(0.2, 0.7, 0.5, 0.95));
    let (fallback_stats, fallback) = submit_text_run_pixels(&mut renderer, &scene, 1, false);
    let (interp_stats, interp) = submit_text_run_pixels(&mut renderer, &scene, 2, true);
    assert_eq!(
        fallback_stats.text_run_draws, 0,
        "ClipBaked（链长 2）不得被 run 插值器接管"
    );
    assert_eq!(
        interp_stats.text_run_draws, 0,
        "打开插值器后 ClipBaked run 仍必须整 run 回退（不拆条）"
    );
    let differing = text_run_diff(&interp, &fallback);
    assert!(
        differing.is_empty(),
        "ClipBaked run 在开关插值器前后的像素必须逐字节一致，差异 {} 个：{:?}",
        differing.len(),
        &differing[..differing.len().min(8)]
    );
}

fn motion_translate_scene(
    base: LogicalPoint,
    encoder: &mut InstanceEncoder,
) -> (std::sync::Arc<Palettes>, u32) {
    use crate::render::chain::{ChainStore, translate_slot};
    let mut chains = ChainStore::new();
    let transform = chains.alloc_translate(base);
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    let palette = chains.palette_payload();
    let slot = translate_slot(transform.index()).expect("transform slot");
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            Color::WHITE,
        )
    ));
    assert!(scene.set_chunk_translate(chunk, transform.index()));
    scene.set_order(&[chunk]);
    encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    (palette, slot)
}

fn motion_table(
    binding: crate::render::motion::MotionBinding,
    value: crate::render::motion::MotionValue,
    start: std::time::Instant,
    generation: u64,
) -> std::sync::Arc<crate::render::motion::MotionTable> {
    std::sync::Arc::new(crate::render::motion::MotionTable::new(
        vec![crate::render::motion::MotionTrack {
            binding,
            value,
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: std::time::Duration::from_millis(400),
                easing: crate::interaction::Easing::Linear,
            },
        }],
        generation,
    ))
}

#[test]
fn gpu_motion_translate_palette_matches_the_cpu_authoritative_palette() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    let mut encoder = InstanceEncoder::new();
    let (palette, slot) = motion_translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
    let buffer = encoder.buffer();
    let start = std::time::Instant::now();
    let table = motion_table(
        crate::render::motion::MotionBinding::Translate { slot },
        crate::render::motion::MotionValue::DevicePair {
            from: [0.0, 0.0],
            to: [16.0, 0.0],
        },
        start,
        11,
    );
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 11,
        seq: 1,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
        .expect("motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert!(!report.done, "半程不得报告完成");
    assert_eq!(report.generation, 11);
    assert_eq!(report.seq, 1);
    assert_eq!(report.translate_for(slot), Some([8.0, 0.0]));
    assert_eq!(
        renderer.motion_counters(),
        (1, 1),
        "一帧一次 dispatch + 一次回读"
    );
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.translates.push((slot, [8.0, 0.0]));
    let patched = palette
        .with_motion(&evaluation, 77)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(buffer, Some(patched), None)
        .expect("reference snapshot");
    assert_eq!(
        image.rgba8, reference.rgba8,
        "GPU 平移求值调色板与 CPU 权威调色板像素必须 0 diff"
    );
    assert_eq!(pixel(&image, 32, 9, 4), [255, 255, 255, 255]);
    assert_eq!(
        pixel(&image, 32, 2, 2),
        [0, 0, 0, 0],
        "旧位置必须被整帧覆盖"
    );
    assert_eq!(
        pixel(&image, 32, 9, 9),
        [0, 0, 0, 0],
        "切片位移是绝对设备位移"
    );
}

#[test]
fn gpu_motion_translate_reports_done_at_the_end_of_the_curve() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    let mut encoder = InstanceEncoder::new();
    let (palette, slot) = motion_translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
    let buffer = encoder.buffer();
    let start = std::time::Instant::now();
    let table = motion_table(
        crate::render::motion::MotionBinding::Translate { slot },
        crate::render::motion::MotionValue::DevicePair {
            from: [0.0, 0.0],
            to: [16.0, 0.0],
        },
        start,
        12,
    );
    let now = start + std::time::Duration::from_millis(400);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 12,
        seq: 2,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
        .expect("motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert!(report.done, "到达终点必须报告 done");
    assert_eq!(report.translate_for(slot), Some([16.0, 0.0]));
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.translates.push((slot, [16.0, 0.0]));
    let patched = palette
        .with_motion(&evaluation, 78)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(buffer, Some(patched), None)
        .expect("reference snapshot");
    assert_eq!(image.rgba8, reference.rgba8, "终点帧像素必须 0 diff");
    assert_eq!(pixel(&image, 32, 17, 4), [255, 255, 255, 255]);
}

#[test]
fn gpu_motion_scale_palette_matches_the_cpu_authoritative_palette() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((48, 48)) else {
        return;
    };
    let mut encoder = InstanceEncoder::new();
    let (palette, slot) = motion_translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
    let buffer = encoder.buffer();
    let start = std::time::Instant::now();
    let table = motion_table(
        crate::render::motion::MotionBinding::Scale { slot },
        crate::render::motion::MotionValue::ScalePair {
            from: [1.0, 1.0],
            to: [1.5, 2.5],
        },
        start,
        13,
    );
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 13,
        seq: 3,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
        .expect("motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(report.scale_for(slot), Some([1.25, 1.75]));
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.scales.push((slot, [1.25, 1.75]));
    let patched = palette
        .with_motion(&evaluation, 79)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(buffer, Some(patched), None)
        .expect("reference snapshot");
    assert_eq!(
        image.rgba8, reference.rgba8,
        "GPU 缩放求值调色板像素必须 0 diff"
    );
}

#[test]
fn gpu_motion_opacity_palette_matches_the_cpu_authoritative_palette() {
    use crate::render::chain::{ChainStore, EffectNode};
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    let mut chains = ChainStore::new();
    let effect = chains.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, 0));
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    let palette = chains.palette_payload();
    let effect_index = effect.index();
    assert_eq!(palette.alpha(effect_index), 0.5);
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            Color::WHITE,
        )
    ));
    assert!(scene.set_chunk_effect(chunk, effect_index));
    scene.set_order(&[chunk]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let start = std::time::Instant::now();
    let table = motion_table(
        crate::render::motion::MotionBinding::Alpha {
            effect: effect_index,
            local: 0.5,
            divisor: 1.0,
            alpha: std::sync::Arc::from([effect_index]),
            linear_up: std::sync::Arc::from([]),
        },
        crate::render::motion::MotionValue::Scalar { from: 1.0, to: 0.0 },
        start,
        14,
    );
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 14,
        seq: 4,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
        .expect("motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(report.value_for(effect_index), Some(0.5));
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.values.push((effect_index, 0.5));
    evaluation.local.push((effect_index, 0.25));
    evaluation.alpha_factor.push((effect_index, 0.5));
    let patched = palette
        .with_motion(&evaluation, 80)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(buffer, Some(patched), None)
        .expect("reference snapshot");
    assert_eq!(
        image.rgba8, reference.rgba8,
        "GPU 不透明度求值调色板像素必须 0 diff"
    );
    let sample = pixel(&image, 32, 4, 4);
    assert_eq!(sample[3], 64, "0.5 基础 α × 0.5 曲线 = 0.25（8 bit 舍入）");
}

fn nested_opacity_palette() -> (std::sync::Arc<Palettes>, u32, u32) {
    use crate::render::chain::{ChainStore, EffectNode};
    let mut chains = ChainStore::new();
    let outer = chains.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, 0));
    let inner = chains.alloc_effect(EffectNode::new(outer, 0.5, 0));
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    (chains.palette_payload(), outer.index(), inner.index())
}

#[test]
fn gpu_motion_nested_opacity_matches_the_cpu_authoritative_palette() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    let (palette, outer, inner) = nested_opacity_palette();
    assert_eq!(palette.alpha(outer), 0.5);
    assert_eq!(palette.alpha(inner), 0.25, "嵌套组 α 必须先乘父级");
    let mut scene = ChunkStore::empty();
    let first = scene.new_chunk();
    assert!(scene.push(
        first,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            Color::WHITE,
        )
    ));
    assert!(scene.set_chunk_effect(first, outer));
    let second = scene.new_chunk();
    assert!(scene.push(
        second,
        quad(
            LogicalRect::new(px(16.0), px(0.0), px(24.0), px(8.0)),
            Color::WHITE,
        )
    ));
    assert!(scene.set_chunk_effect(second, inner));
    scene.set_order(&[first, second]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let start = std::time::Instant::now();
    let table = std::sync::Arc::new(crate::render::motion::MotionTable::new(
        vec![
            crate::render::motion::MotionTrack {
                binding: crate::render::motion::MotionBinding::Alpha {
                    effect: outer,
                    local: 0.5,
                    divisor: 1.0,
                    alpha: std::sync::Arc::from([outer, inner]),
                    linear_up: std::sync::Arc::from([inner]),
                },
                value: crate::render::motion::MotionValue::Scalar { from: 1.0, to: 0.0 },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: std::time::Duration::from_millis(400),
                    easing: crate::interaction::Easing::Linear,
                },
            },
            crate::render::motion::MotionTrack {
                binding: crate::render::motion::MotionBinding::Alpha {
                    effect: inner,
                    local: 0.5,
                    divisor: 1.0,
                    alpha: std::sync::Arc::from([inner]),
                    linear_up: std::sync::Arc::from([]),
                },
                value: crate::render::motion::MotionValue::Scalar { from: 1.0, to: 0.0 },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: std::time::Duration::from_millis(400),
                    easing: crate::interaction::Easing::Linear,
                },
            },
        ],
        15,
    ));
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 15,
        seq: 5,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
        .expect("motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(report.value_for(outer), Some(0.5));
    assert_eq!(report.value_for(inner), Some(0.5));
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.values.push((outer, 0.5));
    evaluation.values.push((inner, 0.5));
    evaluation.local.push((outer, 0.25));
    evaluation.local.push((inner, 0.25));
    evaluation.alpha_factor.push((outer, 0.5));
    evaluation.alpha_factor.push((inner, 0.5));
    evaluation.alpha_factor.push((inner, 0.5));
    evaluation.linear_up_factor.push((inner, 0.5));
    let patched = palette
        .with_motion(&evaluation, 81)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(buffer, Some(patched), None)
        .expect("reference snapshot");
    assert_eq!(
        image.rgba8, reference.rgba8,
        "嵌套 GPU 求值调色板像素必须 0 diff"
    );
}
#[test]
fn probe_motion_translated_scene_renders() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    let mut encoder = InstanceEncoder::new();
    let (palette, slot) = motion_translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
    let buffer = encoder.buffer();
    let start = std::time::Instant::now();
    let table = motion_table(
        crate::render::motion::MotionBinding::Translate { slot },
        crate::render::motion::MotionValue::DevicePair {
            from: [0.0, 0.0],
            to: [16.0, 0.0],
        },
        start,
        11,
    );
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 11,
        seq: 1,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(buffer, Some(palette), None, motion)
        .expect("snapshot");
    let report = renderer.take_motion_report().expect("report");
    eprintln!(
        "report translate={:?} done={} nonzero={} pixel5={:?}",
        report.translate_for(slot),
        report.done,
        image.rgba8.chunks(4).filter(|p| p[3] != 0).count(),
        pixel(&image, 32, 5, 5)
    );
    let mut cols = std::collections::BTreeMap::new();
    for y in 0..32u32 {
        for x in 0..32u32 {
            let p = pixel(&image, 32, x, y);
            if p[3] != 0 {
                *cols.entry((p[0], p[3])).or_insert(0usize) += 1;
            }
        }
    }
    eprintln!("colors={cols:?}");
    let mut minx = 32u32;
    let mut maxx = 0u32;
    let mut miny = 32u32;
    let mut maxy = 0u32;
    for y in 0..32u32 {
        for x in 0..32u32 {
            let p = pixel(&image, 32, x, y);
            if p[3] != 0 {
                minx = minx.min(x);
                maxx = maxx.max(x);
                miny = miny.min(y);
                maxy = maxy.max(y);
            }
        }
    }
    eprintln!("bbox=({minx},{miny})..({maxx},{maxy})");
}

fn layer_alpha_table(
    entries: &[(u32, f32, f32)],
    start: std::time::Instant,
    generation: u64,
) -> std::sync::Arc<crate::render::motion::MotionTable> {
    let tracks = entries
        .iter()
        .map(|(slot, local, to)| crate::render::motion::MotionTrack {
            binding: crate::render::motion::MotionBinding::LayerAlpha {
                layer_slot: *slot,
                alpha: std::sync::Arc::from([slot.saturating_sub(1)]),
                local: *local,
            },
            value: crate::render::motion::MotionValue::Scalar {
                from: *local,
                to: *to,
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: std::time::Duration::from_millis(400),
                easing: crate::interaction::Easing::Linear,
            },
        })
        .collect();
    std::sync::Arc::new(crate::render::motion::MotionTable::new(tracks, generation))
}

#[test]
fn a_layer_group_opacity_animation_composites_through_the_gpu_layer_alpha_table() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let (scene, chunks) = layered_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let layer = layer_op_for(&chunks);
    assert_eq!(layer.composite, 0.5);
    let slot = layer_slot(&layer);
    let mut animated = layer.clone();
    animated.alpha_animated = true;
    let mut authority = layer;
    authority.composite = 0.375;
    let palette = std::sync::Arc::new(Palettes::for_test(&[0.5, 1.0], &[0, 1]));
    let authority_palette = std::sync::Arc::new(Palettes::for_test(&[0.375, 1.0], &[0, 1]));
    let start = std::time::Instant::now();
    let table = layer_alpha_table(&[(slot, 0.5, 0.25)], start, 21);
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 21,
        seq: 5,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(
            buffer,
            Some(std::sync::Arc::clone(&palette)),
            Some(std::sync::Arc::from(vec![animated].as_slice())),
            motion,
        )
        .expect("layer motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(report.layer_value_for(slot), Some(0.375), "半程曲线值");
    assert!(!report.done, "半程不得报告完成");
    assert_eq!(
        renderer.motion_counters(),
        (1, 1),
        "一帧一次 dispatch + 一次回读"
    );
    let reference = renderer
        .render_snapshot(
            buffer,
            Some(authority_palette),
            Some(std::sync::Arc::from(vec![authority].as_slice())),
        )
        .expect("authority snapshot");
    assert_eq!(
        image.rgba8, reference.rgba8,
        "层组 α 动画的 GPU 合成表与 CPU 权威合成必须 0 diff"
    );
    let overlap = pixel(&image, 64, 24, 24);
    assert!(
        (160..=170).contains(&overlap[0]),
        "0.5 × 0.75 = 0.375 组 α 只合成一次（sRGB ≈164），实际 {overlap:?}"
    );
    assert!(
        (90..=100).contains(&overlap[3]),
        "重叠区 α 必须是 0.375（逐图元回退会得到 1-(1-α)²），实际 {overlap:?}"
    );
    assert_eq!(
        pixel(&image, 64, 4, 4),
        overlap,
        "层内非重叠区与重叠区同为组 α（组 α 只施加一次）"
    );
}

#[test]
fn nested_parent_child_layer_opacity_animations_composite_through_the_gpu_layer_alpha_table() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let outer_bounds = layer_rect(0.0, 0.0, 16.0, 16.0);
    let inner_bounds = layer_rect(32.0, 0.0, 16.0, 16.0);
    let outer_target = layer_target(outer_bounds);
    let inner_target = layer_target(inner_bounds);
    let mut chains = crate::render::chain::ChainStore::new();
    let outer = nested_effect(&mut chains, None, 0.5, Some(outer_target));
    let inner = nested_effect(&mut chains, Some(&outer), 0.5, Some(inner_target));
    let outer_composite = chains.effect_alpha(outer.effect).composite();
    let inner_composite = chains.effect_alpha(inner.effect).composite();
    assert!(chains.rebuild_palettes(DevicePixelRatio::ONE));
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let outer_chunk = scene.new_chunk();
    assert!(scene.push(outer_chunk, quad(outer_bounds, Color::WHITE)));
    let inner_chunk = scene.new_chunk();
    assert!(scene.push(inner_chunk, quad(inner_bounds, Color::WHITE)));
    scene.set_order(&[outer_chunk, inner_chunk]);
    assert!(scene.set_chunk_effect(outer_chunk, outer.effect.index()));
    assert!(scene.set_chunk_effect(inner_chunk, inner.effect.index()));
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let outer_slot = outer.effect.index() + 1;
    let inner_slot = inner.effect.index() + 1;
    let mut inner_op = nested_layer(
        inner.effect,
        inner_target,
        inner_composite,
        1,
        outer_slot,
        layer_rect(0.0, 0.0, 16.0, 16.0),
        [32.0, 0.0],
        &[inner_chunk],
    );
    inner_op.alpha_animated = true;
    let mut outer_op = nested_layer(
        outer.effect,
        outer_target,
        outer_composite,
        0,
        0,
        outer_bounds,
        [0.0, 0.0],
        &[outer_chunk],
    );
    outer_op.nested = 1;
    outer_op.alpha_animated = true;
    let start = std::time::Instant::now();
    let table = layer_alpha_table(
        &[(outer_slot, 0.5, 0.25), (inner_slot, 0.5, 1.0)],
        start,
        22,
    );
    let now = start + std::time::Duration::from_millis(200);
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 22,
        seq: 6,
        now,
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(
            buffer,
            Some(std::sync::Arc::clone(&palette)),
            Some(std::sync::Arc::from(vec![inner_op, outer_op].as_slice())),
            motion,
        )
        .expect("nested layer motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(report.layer_value_for(outer_slot), Some(0.375));
    assert_eq!(report.layer_value_for(inner_slot), Some(0.75));
    let mut authority_inner = nested_layer(
        inner.effect,
        inner_target,
        inner_composite * 1.5,
        1,
        outer_slot,
        layer_rect(0.0, 0.0, 16.0, 16.0),
        [32.0, 0.0],
        &[inner_chunk],
    );
    authority_inner.alpha_animated = false;
    let mut authority_outer = nested_layer(
        outer.effect,
        outer_target,
        outer_composite * 0.75,
        0,
        0,
        outer_bounds,
        [0.0, 0.0],
        &[outer_chunk],
    );
    authority_outer.nested = 1;
    authority_outer.alpha_animated = false;
    let reference = renderer
        .render_snapshot(
            buffer,
            Some(std::sync::Arc::clone(&palette)),
            Some(std::sync::Arc::from(
                vec![authority_inner, authority_outer].as_slice(),
            )),
        )
        .expect("authority snapshot");
    assert_eq!(
        image.rgba8, reference.rgba8,
        "父子两层 opacity 同时动画的 GPU 层 α 表必须与 CPU 权威合成 0 diff"
    );
    assert_alpha_between(pixel(&image, 64, 8, 8), 96, 1, "父层 0.5 × 0.75");
    assert_alpha_between(
        pixel(&image, 64, 40, 8),
        71,
        1,
        "子层 = 父 0.375 × 子 0.75（组 α 每层只合成一次）",
    );
}

fn pixel_diff(
    left: &[u8],
    right: &[u8],
    width: u32,
) -> (usize, Option<(u32, u32, [u8; 4], [u8; 4])>) {
    let mut differing = 0usize;
    let mut first = None;
    let (left_px, _) = left.as_chunks::<4>();
    let (right_px, _) = right.as_chunks::<4>();
    for (index, (a, b)) in left_px.iter().zip(right_px.iter()).enumerate() {
        if a == b {
            continue;
        }
        differing += 1;
        if first.is_none() {
            first = Some(((index as u32) % width, (index as u32) / width, *a, *b));
        }
    }
    (differing, first)
}

fn layer_transform_palette(
    base: LogicalPoint,
    scale: f32,
) -> (std::sync::Arc<Palettes>, EffectId, TransformId, u32) {
    use crate::render::chain::{
        ChainOwn, ChainStore, Channel, ClipNode, EFFECT_FLAG_LAYER_PASS, EffectNode, TransformNode,
        translate_slot,
    };
    let bounds = layer_rect(0.0, 0.0, 64.0, 64.0);
    let mut chains = ChainStore::new();
    let parent = chains.alloc_effect(EffectNode::new(EffectId::NONE, 1.0, 0));
    let effect = chains.alloc_effect(EffectNode::new(parent, 1.0, EFFECT_FLAG_LAYER_PASS));
    let chain = chains.extend_chain(
        ChainId::NONE,
        ChainOwn {
            effect: Some(effect),
            transform: Some(TransformNode {
                parent: TransformId::NONE,
                translate: base,
                scale: crate::math::Vec2::splat(scale),
                base: LogicalPoint::ZERO,
            }),
            clip: Some(ClipNode {
                parent: ClipId::NONE,
                rect: crate::math::LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
                corner_radius: [0.0; 4],
                flags: 0,
            }),
            ..ChainOwn::default()
        },
    );
    let value = *chains.chain_value(chain).expect("chain");
    chains.set_effect_layer(
        effect,
        Channel::Layer,
        EFFECT_FLAG_LAYER_PASS,
        LayerTarget::bucket(bounds, DevicePixelRatio::ONE),
    );
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    let palette = chains.palette_payload();
    let slot = translate_slot(value.transform.index()).expect("layer transform slot");
    (palette, chains.chain_effect(chain), value.transform, slot)
}

fn layer_transform_op(chunks: &[crate::paint::scene::ChunkId], transform: TransformId) -> LayerOp {
    let mut op = layer_op_for(chunks);
    op.transform = transform;
    op.pivot = [32.0, 32.0];
    op.alpha_animated = false;
    op
}

#[test]
fn a_layer_group_translate_animation_composites_through_the_gpu_layer_transform_table() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let (scene, chunks) = layered_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let (palette, effect, transform, slot) =
        layer_transform_palette(LogicalPoint::new(px(0.0), px(0.0)), 1.0);
    let mut animated = layer_transform_op(&chunks, transform);
    animated.effect = effect;
    animated.transform_animated = true;
    let mut authority = animated.clone();
    authority.transform_animated = false;
    let start = std::time::Instant::now();
    let table = std::sync::Arc::new(crate::render::motion::MotionTable::new(
        vec![crate::render::motion::MotionTrack {
            binding: crate::render::motion::MotionBinding::LayerTranslate { slot },
            value: crate::render::motion::MotionValue::DevicePair {
                from: [0.0, 0.0],
                to: [16.0, 0.0],
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: std::time::Duration::from_millis(400),
                easing: crate::interaction::Easing::Linear,
            },
        }],
        31,
    ));
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 31,
        seq: 7,
        now: start + std::time::Duration::from_millis(200),
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(
            buffer,
            Some(std::sync::Arc::clone(&palette)),
            Some(std::sync::Arc::from(vec![animated].as_slice())),
            motion,
        )
        .expect("layer transform motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(report.translate_for(slot), Some([8.0, 0.0]), "半程曲线值");
    assert!(!report.done, "半程不得报告完成");
    assert_eq!(
        renderer.motion_counters(),
        (1, 1),
        "一帧一次 dispatch + 一次回读"
    );
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.translates.push((slot, [8.0, 0.0]));
    let patched = palette
        .with_motion(&evaluation, 77)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(
            buffer,
            Some(patched),
            Some(std::sync::Arc::from(vec![authority].as_slice())),
        )
        .expect("authority snapshot");
    let (differing, first) = pixel_diff(&image.rgba8, &reference.rgba8, 64);
    assert_eq!(
        differing, 0,
        "层组 translate 动画的 GPU 层变换表与 CPU 权威合成必须 0 diff：首差 {first:?}"
    );
    let moved = pixel(&image, 64, 12, 4);
    assert!(
        (185..=190).contains(&moved[0]) && (127..=128).contains(&moved[3]),
        "内容必须随组平移移到视觉位置（层合成 α = 0.5），实际 {moved:?}"
    );
    assert_eq!(
        pixel(&image, 64, 4, 4),
        [0, 0, 0, 0],
        "旧位置必须是背景（内容真的移开了）"
    );
}

#[test]
fn a_layer_group_scale_animation_composites_through_the_gpu_layer_transform_table() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let (scene, chunks) = layered_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let (palette, effect, transform, slot) =
        layer_transform_palette(LogicalPoint::new(px(0.0), px(0.0)), 1.0);
    let mut animated = layer_transform_op(&chunks, transform);
    animated.effect = effect;
    animated.transform_animated = true;
    let mut authority = animated.clone();
    authority.transform_animated = false;
    let start = std::time::Instant::now();
    let table = std::sync::Arc::new(crate::render::motion::MotionTable::new(
        vec![crate::render::motion::MotionTrack {
            binding: crate::render::motion::MotionBinding::LayerScale { slot },
            value: crate::render::motion::MotionValue::ScalePair {
                from: [1.0, 1.0],
                to: [1.5, 2.5],
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: std::time::Duration::from_millis(400),
                easing: crate::interaction::Easing::Linear,
            },
        }],
        32,
    ));
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 32,
        seq: 8,
        now: start + std::time::Duration::from_millis(200),
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(
            buffer,
            Some(std::sync::Arc::clone(&palette)),
            Some(std::sync::Arc::from(vec![animated].as_slice())),
            motion,
        )
        .expect("layer scale motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(
        report.scale_for(slot),
        Some([1.25, 1.75]),
        "半程曲线值必须逐轴"
    );
    assert!(!report.done, "半程不得报告完成");
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.scales.push((slot, [1.25, 1.75]));
    let patched = palette
        .with_motion(&evaluation, 78)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(
            buffer,
            Some(patched),
            Some(std::sync::Arc::from(vec![authority].as_slice())),
        )
        .expect("authority snapshot");
    let (differing, first) = pixel_diff(&image.rgba8, &reference.rgba8, 64);
    assert_eq!(
        differing, 0,
        "层组 scale 动画的 GPU 层变换表与 CPU 权威合成必须 0 diff：首差 {first:?}"
    );
    let moved = pixel(&image, 64, 14, 14);
    assert!(
        (185..=190).contains(&moved[0]) && (127..=128).contains(&moved[3]),
        "内容必须围绕枢轴 [32,32] 放大到视觉位置（层合成 α = 0.5），实际 {moved:?}"
    );
    let dilated = pixel(&image, 64, 55, 55);
    assert!(
        (185..=190).contains(&dilated[0]) && (127..=128).contains(&dilated[3]),
        "枢轴外的内容必须被放大覆盖到（原尺寸下 (55,55) 是背景），实际 {dilated:?}"
    );
}

#[test]
fn a_layer_alpha_and_transform_animation_combine_through_the_gpu_tables() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let (scene, chunks) = layered_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    let (palette, effect, transform, slot) =
        layer_transform_palette(LogicalPoint::new(px(0.0), px(0.0)), 1.0);
    let mut animated = layer_transform_op(&chunks, transform);
    animated.effect = effect;
    animated.alpha_animated = true;
    animated.transform_animated = true;
    let alpha_slot = layer_slot(&animated);
    let mut authority = animated.clone();
    authority.alpha_animated = false;
    authority.transform_animated = false;
    authority.composite = 0.375;
    let start = std::time::Instant::now();
    let table = std::sync::Arc::new(crate::render::motion::MotionTable::new(
        vec![
            crate::render::motion::MotionTrack {
                binding: crate::render::motion::MotionBinding::LayerAlpha {
                    layer_slot: alpha_slot,
                    alpha: std::sync::Arc::from([authority.effect.index()]),
                    local: 0.5,
                },
                value: crate::render::motion::MotionValue::Scalar {
                    from: 0.5,
                    to: 0.25,
                },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: std::time::Duration::from_millis(400),
                    easing: crate::interaction::Easing::Linear,
                },
            },
            crate::render::motion::MotionTrack {
                binding: crate::render::motion::MotionBinding::LayerScale { slot },
                value: crate::render::motion::MotionValue::ScalePair {
                    from: [1.0, 1.0],
                    to: [1.5, 2.5],
                },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: std::time::Duration::from_millis(400),
                    easing: crate::interaction::Easing::Linear,
                },
            },
        ],
        33,
    ));
    let motion = std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation: 33,
        seq: 9,
        now: start + std::time::Duration::from_millis(200),
        time_base: start,
    });
    let image = renderer
        .render_motion_snapshot(
            buffer,
            Some(std::sync::Arc::clone(&palette)),
            Some(std::sync::Arc::from(vec![animated].as_slice())),
            motion,
        )
        .expect("layer alpha+transform motion snapshot");
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(
        report.layer_value_for(alpha_slot),
        Some(0.375),
        "半程 α 曲线值"
    );
    assert_eq!(
        report.scale_for(slot),
        Some([1.25, 1.75]),
        "半程 scale 曲线值"
    );
    let mut evaluation = crate::render::motion::MotionEvaluation::default();
    evaluation.scales.push((slot, [1.25, 1.75]));
    let patched = palette
        .with_motion(&evaluation, 79)
        .expect("patched palette");
    let reference = renderer
        .render_snapshot(
            buffer,
            Some(patched),
            Some(std::sync::Arc::from(vec![authority].as_slice())),
        )
        .expect("authority snapshot");
    let (differing, first) = pixel_diff(&image.rgba8, &reference.rgba8, 64);
    assert_eq!(
        differing, 0,
        "LayerTransform + LayerAlpha 组合的 GPU 双表与 CPU 权威必须 0 diff：首差 {first:?}"
    );
    let overlap = pixel(&image, 64, 24, 24);
    assert!(
        (90..=100).contains(&overlap[3]),
        "组 α 只合成一次：0.5 × 0.75 = 0.375，实际 {overlap:?}"
    );
}

fn spring_spec(stiffness: f32, damping: f32, mass: f32) -> crate::interaction::AnimationSpec {
    crate::interaction::AnimationSpec::spring(
        crate::interaction::Spring::new(stiffness, damping, mass).expect("合法 spring 参数"),
    )
}

fn spring_regimes() -> [crate::interaction::AnimationSpec; 3] {
    [
        spring_spec(220.0, 26.0, 1.0),
        spring_spec(100.0, 20.0, 1.0),
        spring_spec(100.0, 40.0, 1.0),
    ]
}

fn spring_motion_table(
    binding: crate::render::motion::MotionBinding,
    value: crate::render::motion::MotionValue,
    spec: crate::interaction::AnimationSpec,
    start: std::time::Instant,
    generation: u64,
) -> std::sync::Arc<crate::render::motion::MotionTable> {
    std::sync::Arc::new(crate::render::motion::MotionTable::new(
        vec![crate::render::motion::MotionTrack {
            binding,
            value,
            start,
            curve: spec.curve(),
        }],
        generation,
    ))
}

fn motion_frame_at(
    table: std::sync::Arc<crate::render::motion::MotionTable>,
    generation: u64,
    seq: u64,
    now: std::time::Instant,
    base: std::time::Instant,
) -> std::sync::Arc<crate::render::motion_gpu::MotionFrameData> {
    std::sync::Arc::new(crate::render::motion_gpu::MotionFrameData {
        window: crate::window::WindowId::from_raw(1),
        table,
        generation,
        seq,
        now,
        time_base: base,
    })
}

fn assert_report_matches(expected: f32, actual: Option<f32>, tolerance: f32, label: &str) {
    let actual = actual.unwrap_or_else(|| panic!("{label}: 报告缺少该槽位"));
    assert!(
        (expected - actual).abs() <= tolerance,
        "{label}: CPU 权威 {expected:?} 与 GPU 报告 {actual:?} 必须在 {tolerance} 内（硬件超越函数库与 libm 可差数个 ULP）"
    );
}

const SPRING_PHASES: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

#[test]
fn gpu_spring_translate_and_scale_match_the_cpu_authority() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((48, 48)) else {
        return;
    };
    let mut encoder = InstanceEncoder::new();
    let (palette, slot) = motion_translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
    let buffer = encoder.buffer();
    for (regime, spec) in spring_regimes().into_iter().enumerate() {
        let settle = spec.duration();
        for phase in SPRING_PHASES {
            let start = std::time::Instant::now();
            let table = spring_motion_table(
                crate::render::motion::MotionBinding::Translate { slot },
                crate::render::motion::MotionValue::DevicePair {
                    from: [0.0, 0.0],
                    to: [16.0, 12.0],
                },
                spec,
                start,
                40 + regime as u64,
            );
            let elapsed = settle.mul_f64(f64::from(phase));
            let now = start + elapsed;
            let motion = motion_frame_at(
                std::sync::Arc::clone(&table),
                40 + regime as u64,
                (regime * 8 + 1) as u64,
                now,
                start,
            );
            let image = renderer
                .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
                .expect("spring translate motion snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            let evaluation = table.evaluate(now);
            let cpu = evaluation.translate_for(slot);
            assert_report_matches(
                cpu.expect("cpu translate")[0],
                report.translate_for(slot).map(|value| value[0]),
                1.0,
                "spring translate x",
            );
            assert_report_matches(
                cpu.expect("cpu translate")[1],
                report.translate_for(slot).map(|value| value[1]),
                1.0,
                "spring translate y",
            );
            let patched = palette
                .with_motion(&evaluation, 90 + regime as u32)
                .expect("patched");
            let reference = renderer
                .render_snapshot(buffer, Some(patched), None)
                .expect("authority snapshot");
            assert_eq!(
                image.rgba8, reference.rgba8,
                "spring translate 的 GPU 求值帧与 CPU 权威调色板帧必须 0 diff（regime={regime} phase={phase}）"
            );

            let table = spring_motion_table(
                crate::render::motion::MotionBinding::Scale { slot },
                crate::render::motion::MotionValue::ScalePair {
                    from: [1.0, 1.0],
                    to: [1.5, 2.5],
                },
                spec,
                start,
                50 + regime as u64,
            );
            let motion = motion_frame_at(
                std::sync::Arc::clone(&table),
                50 + regime as u64,
                (regime * 8 + 2) as u64,
                now,
                start,
            );
            let image = renderer
                .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
                .expect("spring scale motion snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            let evaluation = table.evaluate(now);
            let cpu = evaluation.scale_for(slot).expect("cpu scale");
            let gpu = report.scale_for(slot).expect("gpu scale");
            assert_report_matches(cpu[0], Some(gpu[0]), 1e-4, "spring scale sx");
            assert_report_matches(cpu[1], Some(gpu[1]), 1e-4, "spring scale sy");
            let patched = palette
                .with_motion(&evaluation, 90 + regime as u32)
                .expect("patched");
            let reference = renderer
                .render_snapshot(buffer, Some(patched), None)
                .expect("authority snapshot");
            assert_eq!(
                image.rgba8, reference.rgba8,
                "spring scale 的 GPU 求值帧与 CPU 权威调色板帧必须 0 diff（regime={regime} phase={phase}）"
            );
        }
    }
}

#[test]
fn gpu_spring_scale_overshoot_reports_and_draws_zero_instead_of_a_negative_scale() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((48, 48)) else {
        return;
    };
    let mut encoder = InstanceEncoder::new();
    let (palette, slot) = motion_translate_scene(LogicalPoint::new(px(4.0), px(4.0)), &mut encoder);
    let buffer = encoder.buffer();
    let start = std::time::Instant::now();
    let spec = crate::interaction::AnimationSpec::spring(
        crate::interaction::Spring::new(220.0, 10.0, 1.0).expect("合法 spring"),
    );
    let settle = spec.duration();
    let table = spring_motion_table(
        crate::render::motion::MotionBinding::Scale { slot },
        crate::render::motion::MotionValue::ScalePair {
            from: [1.0, 1.0],
            to: [0.0, 0.0],
        },
        spec,
        start,
        60,
    );
    let mut overshoot_frames = 0usize;
    for step in 0..=64u32 {
        let elapsed = settle.mul_f64(f64::from(step) / 64.0);
        let now = start + elapsed;
        let motion = motion_frame_at(
            std::sync::Arc::clone(&table),
            60,
            u64::from(step) + 1,
            now,
            start,
        );
        let image = renderer
            .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
            .expect("spring scale overshoot snapshot");
        let report = renderer.take_motion_report().expect("motion report");
        let evaluation = table.evaluate(now);
        let cpu = evaluation.scale_for(slot).expect("cpu scale");
        let gpu = report.scale_for(slot).expect("gpu scale");
        assert!(
            cpu[0] >= 0.0 && cpu[1] >= 0.0,
            "CPU 权威不得求值出负 scale：step={step} {cpu:?}"
        );
        assert!(
            gpu[0] >= 0.0 && gpu[1] >= 0.0,
            "GPU 报告不得出现负 scale（过冲必须收口到 0）：step={step} {gpu:?}"
        );
        assert_report_matches(cpu[0], Some(gpu[0]), 1e-4, "spring overshoot scale sx");
        assert_report_matches(cpu[1], Some(gpu[1]), 1e-4, "spring overshoot scale sy");
        let patched = palette
            .with_motion(&evaluation, 300 + step)
            .expect("patched");
        let reference = renderer
            .render_snapshot(buffer, Some(patched), None)
            .expect("authority snapshot");
        assert_eq!(
            image.rgba8, reference.rgba8,
            "缩放过冲收口帧的 GPU 调色板与 CPU 权威调色板必须 0 diff（step={step}）"
        );
        if table.tracks()[0].curve.sample(elapsed) > 1.0 {
            overshoot_frames += 1;
            assert_eq!(gpu, [0.0, 0.0], "越过目标的帧必须精确报告 0（step={step}）");
        }
    }
    assert!(
        overshoot_frames > 0,
        "前置条件：采样必须覆盖欠阻尼 spring 的过冲段"
    );
}

#[test]
fn gpu_spring_opacity_matches_the_cpu_authority() {
    use crate::{
        paint::scene::ChunkStore,
        render::chain::{ChainStore, EffectNode},
    };
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((32, 32)) else {
        return;
    };
    let mut chains = ChainStore::new();
    let effect = chains.alloc_effect(EffectNode::new(
        crate::render::chain::EffectId::NONE,
        0.5,
        0,
    ));
    chains.rebuild_palettes(DevicePixelRatio::ONE);
    let palette = chains.palette_payload();
    let effect_index = effect.index();
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            Color::WHITE,
        )
    ));
    assert!(scene.set_chunk_effect(chunk, effect_index));
    scene.set_order(&[chunk]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    for (regime, spec) in spring_regimes().into_iter().enumerate() {
        let settle = spec.duration();
        for phase in SPRING_PHASES {
            let start = std::time::Instant::now();
            let table = spring_motion_table(
                crate::render::motion::MotionBinding::Alpha {
                    effect: effect_index,
                    local: 0.5,
                    divisor: 0.5,
                    alpha: std::sync::Arc::from([effect_index]),
                    linear_up: std::sync::Arc::from([]),
                },
                crate::render::motion::MotionValue::Scalar { from: 0.5, to: 1.0 },
                spec,
                start,
                60 + regime as u64,
            );
            let elapsed = settle.mul_f64(f64::from(phase));
            let now = start + elapsed;
            let motion = motion_frame_at(
                std::sync::Arc::clone(&table),
                60 + regime as u64,
                (regime * 8 + 3) as u64,
                now,
                start,
            );
            let image = renderer
                .render_motion_snapshot(buffer, Some(std::sync::Arc::clone(&palette)), None, motion)
                .expect("spring opacity motion snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            let evaluation = table.evaluate(now);
            assert_report_matches(
                evaluation.value_for(effect_index).expect("cpu alpha"),
                report.value_for(effect_index),
                1e-4,
                "spring opacity",
            );
            let patched = palette
                .with_motion(&evaluation, 95 + regime as u32)
                .expect("patched");
            let reference = renderer
                .render_snapshot(buffer, Some(patched), None)
                .expect("authority snapshot");
            assert_eq!(
                image.rgba8, reference.rgba8,
                "spring opacity 的 GPU 求值帧与 CPU 权威调色板帧必须 0 diff（regime={regime} phase={phase}）"
            );
        }
    }
}

#[test]
fn gpu_spring_layer_transform_matches_the_cpu_authority() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let (scene, chunks) = layered_overlap_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_content(&mut encoder, &scene);
    for (regime, spec) in spring_regimes().into_iter().enumerate() {
        let settle = spec.duration();
        for phase in SPRING_PHASES {
            let start = std::time::Instant::now();
            let (palette, effect, transform, slot) =
                layer_transform_palette(LogicalPoint::new(px(0.0), px(0.0)), 1.0);
            let mut animated = layer_transform_op(&chunks, transform);
            animated.effect = effect;
            animated.transform_animated = true;
            let mut authority = animated.clone();
            authority.transform_animated = false;
            let table = spring_motion_table(
                crate::render::motion::MotionBinding::LayerTranslate { slot },
                crate::render::motion::MotionValue::DevicePair {
                    from: [0.0, 0.0],
                    to: [16.0, 8.0],
                },
                spec,
                start,
                70 + regime as u64,
            );
            let elapsed = settle.mul_f64(f64::from(phase));
            let now = start + elapsed;
            let motion = motion_frame_at(
                std::sync::Arc::clone(&table),
                70 + regime as u64,
                (regime * 8 + 4) as u64,
                now,
                start,
            );
            let image = renderer
                .render_motion_snapshot(
                    buffer,
                    Some(std::sync::Arc::clone(&palette)),
                    Some(std::sync::Arc::from(vec![animated].as_slice())),
                    motion,
                )
                .expect("spring layer translate motion snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            let evaluation = table.evaluate(now);
            let cpu = evaluation.translate_for(slot).expect("cpu layer translate");
            assert_report_matches(
                cpu[0],
                report.translate_for(slot).map(|value| value[0]),
                1.0,
                "spring layer translate x",
            );
            assert_report_matches(
                cpu[1],
                report.translate_for(slot).map(|value| value[1]),
                1.0,
                "spring layer translate y",
            );
            let patched = palette
                .with_motion(&evaluation, 100 + regime as u32)
                .expect("patched");
            let reference = renderer
                .render_snapshot(
                    buffer,
                    Some(patched),
                    Some(std::sync::Arc::from(vec![authority.clone()].as_slice())),
                )
                .expect("authority snapshot");
            let (differing, first) = pixel_diff(&image.rgba8, &reference.rgba8, 64);
            assert_eq!(
                differing, 0,
                "spring 层 translate 的 GPU 层变换表与 CPU 权威必须 0 diff（regime={regime} phase={phase}）：首差 {first:?}"
            );

            let (palette, effect, transform, slot) =
                layer_transform_palette(LogicalPoint::new(px(0.0), px(0.0)), 1.0);
            let mut animated = layer_transform_op(&chunks, transform);
            animated.effect = effect;
            animated.transform_animated = true;
            let mut authority = animated.clone();
            authority.transform_animated = false;
            let table = spring_motion_table(
                crate::render::motion::MotionBinding::LayerScale { slot },
                crate::render::motion::MotionValue::ScalePair {
                    from: [1.0, 1.0],
                    to: [1.5, 2.5],
                },
                spec,
                start,
                75 + regime as u64,
            );
            let motion = motion_frame_at(
                std::sync::Arc::clone(&table),
                75 + regime as u64,
                (regime * 8 + 5) as u64,
                now,
                start,
            );
            let image = renderer
                .render_motion_snapshot(
                    buffer,
                    Some(std::sync::Arc::clone(&palette)),
                    Some(std::sync::Arc::from(vec![animated].as_slice())),
                    motion,
                )
                .expect("spring layer scale motion snapshot");
            let report = renderer.take_motion_report().expect("motion report");
            let evaluation = table.evaluate(now);
            let cpu = evaluation.scale_for(slot).expect("cpu layer scale");
            let gpu = report.scale_for(slot).expect("gpu layer scale");
            assert_report_matches(cpu[0], Some(gpu[0]), 1e-4, "spring layer scale sx");
            assert_report_matches(cpu[1], Some(gpu[1]), 1e-4, "spring layer scale sy");
            let patched = palette
                .with_motion(&evaluation, 110 + regime as u32)
                .expect("patched");
            let reference = renderer
                .render_snapshot(
                    buffer,
                    Some(patched),
                    Some(std::sync::Arc::from(vec![authority].as_slice())),
                )
                .expect("authority snapshot");
            let (differing, first) = pixel_diff(&image.rgba8, &reference.rgba8, 64);
            assert_eq!(
                differing, 0,
                "spring 层 scale 的 GPU 层变换表与 CPU 权威必须 0 diff（regime={regime} phase={phase}）：首差 {first:?}"
            );
        }
    }
}

fn submit_plan(
    renderer: &mut GpuRenderer,
    buffer: &crate::paint::instance::InstanceBuffer,
    frame: u32,
    plan: &mut FramePlan,
) {
    let mut timings = FrameTimings::new();
    renderer
        .submit_buffer(FrameIndex::from_raw(frame), buffer, plan, &mut timings)
        .expect("submit");
}

#[test]
fn incremental_frames_clear_the_damage_to_the_background() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let size = (64, 64);
    renderer.set_background_color([0.0, 0.0, 1.0, 1.0]);
    let mut scene = ChunkStore::empty();
    let chunk = scene.new_chunk();
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(8.0), px(8.0), px(32.0), px(32.0)),
            Color::srgb(1.0, 0.0, 0.0, 1.0),
        )
    ));
    assert!(scene.push(
        chunk,
        quad(
            LogicalRect::new(px(44.0), px(44.0), px(8.0), px(8.0)),
            Color::srgb(0.0, 1.0, 0.0, 1.0),
        )
    ));
    scene.set_order(&[chunk]);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut first = full_plan(size);
    submit_plan(&mut renderer, buffer, 1, &mut first);

    let empty = ChunkStore::empty();
    let mut empty_encoder = InstanceEncoder::new();
    let empty_buffer = empty_encoder
        .encode(
            &empty,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let damage = [DeviceRect::new(dp(8), dp(8), dp(40), dp(40))];
    let mut second = partial_plan(&damage, size);
    submit_plan(&mut renderer, empty_buffer, 2, &mut second);

    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 24, 24),
        [0, 0, 255, 255],
        "damage 内本帧不再绘制的内容必须回到背景色，不能残留上一帧"
    );
    assert_eq!(
        pixel(&image, 64, 48, 48),
        [0, 255, 0, 255],
        "damage 外的旧内容必须原样保留"
    );
}

#[test]
fn incremental_frames_clear_transparent_damage_to_zero_alpha() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let size = (64, 64);
    renderer.set_background_color([0.0, 0.0, 0.0, 0.0]);
    let scene = one_chunk_scene(quad(
        LogicalRect::new(px(8.0), px(8.0), px(32.0), px(32.0)),
        Color::srgb(1.0, 0.0, 0.0, 1.0),
    ));
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut first = full_plan(size);
    submit_plan(&mut renderer, buffer, 1, &mut first);

    let empty = ChunkStore::empty();
    let mut empty_encoder = InstanceEncoder::new();
    let empty_buffer = empty_encoder
        .encode(
            &empty,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let damage = [DeviceRect::new(dp(8), dp(8), dp(40), dp(40))];
    let mut second = partial_plan(&damage, size);
    submit_plan(&mut renderer, empty_buffer, 2, &mut second);

    let image = renderer.readback().expect("readback");
    assert_eq!(
        pixel(&image, 64, 24, 24),
        [0, 0, 0, 0],
        "透明背景下 damage 内必须清回 alpha=0，不能残留上一帧的不透明像素"
    );
}

fn moving_rounded_quad_scene(offset: i32) -> ChunkStore {
    one_chunk_scene(Primitive::Quad(Quad {
        bounds: LogicalRect::new(px(8.0 + offset as f32), px(24.0), px(20.0), px(20.0)),
        corner_radius: [px(8.0); 4],
        paint: QuadPaint::Solid {
            fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
            border: None,
        },
    }))
}

#[test]
fn thirty_incremental_frames_of_a_moving_aa_quad_match_a_full_reference() {
    let _guard = lock();
    let Some(mut renderer) = warp_renderer((64, 64)) else {
        return;
    };
    let Some(mut reference) = warp_renderer((64, 64)) else {
        return;
    };
    let background = [0.0, 0.0, 1.0, 1.0];
    renderer.set_background_color(background);
    reference.set_background_color(background);
    let size = (64, 64);
    for step in 0..=30i32 {
        let scene = moving_rounded_quad_scene(step);
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                &scene,
                DevicePixelRatio::ONE,
                resolver(),
                &crate::paint::geometry_store::GeometryStore::new(),
            )
            .expect("encode");
        if step == 0 {
            let mut plan = full_plan(size);
            submit_plan(&mut renderer, buffer, 1, &mut plan);
        } else {
            let old = DeviceRect::new(dp(8 + step - 1), dp(24), dp(28 + step - 1), dp(44));
            let new = DeviceRect::new(dp(8 + step), dp(24), dp(28 + step), dp(44));
            let union = old.union(new);
            let damage = [DeviceRect::new(
                union.x0 - dp(2),
                union.y0 - dp(2),
                union.x1 + dp(2),
                union.y1 + dp(2),
            )];
            let mut plan = partial_plan(&damage, size);
            submit_plan(&mut renderer, buffer, step as u32 + 1, &mut plan);
        }
    }
    let final_scene = moving_rounded_quad_scene(30);
    let mut encoder = InstanceEncoder::new();
    let buffer = encoder
        .encode(
            &final_scene,
            DevicePixelRatio::ONE,
            resolver(),
            &crate::paint::geometry_store::GeometryStore::new(),
        )
        .expect("encode");
    let mut plan = full_plan(size);
    submit_plan(&mut reference, buffer, 1, &mut plan);
    let incremental = renderer.readback().expect("incremental readback");
    let full = reference.readback().expect("reference readback");
    assert_eq!(
        incremental.rgba8, full.rgba8,
        "连续 30 帧增量绘制后的像素必须与同场景一次全量绘制逐字节一致（AA 边缘不得累积、旧位置不得拖影）"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_transparent_window_heals_removed_pixels_with_an_incremental_clear() {
    use crate::{
        node::builder::NodeBuilder,
        paint::style::PaintSpec,
        test_support::{
            app::TestApp,
            pixels::{PersistentPixels, PixelFrame, compare_pixels, pixel as harness_pixel},
            snapshot::gpu_guard,
        },
    };

    let _guard = gpu_guard();
    let mut app = TestApp::new();
    let window = app.window_id();
    let root = app.app().window(window).expect("窗口").tree().root();
    let bounds = LogicalRect::new(px(40.0), px(40.0), px(40.0), px(40.0));
    let node = {
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        NodeBuilder::boxed()
            .layout_override(bounds)
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("节点")
    };
    let first = app.drain().expect("帧").clone();
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久目标");
    let full = pixels
        .present_record(app.app(), window, &first)
        .expect("首帧");
    let PixelFrame::Full(image) = full else {
        panic!("首次持久帧必须整帧")
    };
    let device = app
        .app()
        .window(window)
        .expect("窗口")
        .device_pixel_ratio()
        .to_covering_device_rect(bounds);
    let center = (
        ((device.x0.value() + device.x1.value()) / 2) as u32,
        ((device.y0.value() + device.y1.value()) / 2) as u32,
    );
    assert_eq!(
        harness_pixel(&image, center.0, center.1),
        [0, 0, 255, 255],
        "蓝块必须画进持久目标"
    );

    app.app_mut()
        .window_mut(window)
        .expect("窗口")
        .tree_mut()
        .remove(node)
        .expect("移除节点");
    let removed = app.drain().expect("帧").clone();
    assert!(!removed.damage_full, "移除单节点不得整帧");
    let healed = pixels
        .present_record(app.app(), window, &removed)
        .expect("增量帧");
    assert!(
        matches!(healed, PixelFrame::Incremental { .. }),
        "移除后的重放必须走增量通路"
    );
    let PixelFrame::Incremental {
        pixels: healed_pixels,
        ..
    } = healed
    else {
        unreachable!("已断言增量帧")
    };
    let diff = compare_pixels(&app.read_pixels().expect("整帧基线"), &healed_pixels, &[]);
    assert!(
        diff.span <= 1,
        "增量结果必须与整帧基线一致：span={} at {:?}",
        diff.span,
        diff.at
    );
    assert_eq!(
        harness_pixel(&healed_pixels, center.0, center.1),
        [0, 0, 0, 0],
        "旧位置必须清成透明背景，不能残留蓝块"
    );
}
