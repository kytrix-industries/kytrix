use crate::{
    error::EngineError,
    interaction::{AnimationSpec, AnimationTarget, ScrollConfig},
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, Vec2, px},
    node::{builder::NodeBuilder, cache::CacheMode, id::NodeId},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Quad, QuadPaint},
        style::{PaintSpec, StylePatch},
    },
    test_support::{
        app::TestApp,
        pixels::PersistentPixels,
        record::FrameRecord,
        snapshot::{SnapshotImage, gpu_guard},
    },
    window::{WindowId, WindowOptions},
};

fn window(app: &TestApp) -> WindowId {
    app.window_id()
}

fn root(app: &TestApp) -> NodeId {
    app.app().window(window(app)).expect("窗口").tree().root()
}

fn white() -> PaintSpec {
    PaintSpec {
        background: Color::WHITE,
        ..PaintSpec::default()
    }
}

fn fill(color: Color) -> PaintSpec {
    PaintSpec {
        background: color,
        ..PaintSpec::default()
    }
}

fn red() -> Color {
    Color::srgb(1.0, 0.0, 0.0, 1.0)
}

fn green() -> Color {
    Color::srgb(0.0, 1.0, 0.0, 1.0)
}

fn blue() -> Color {
    Color::srgb(0.0, 0.0, 1.0, 1.0)
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> LogicalRect {
    LogicalRect::new(px(x), px(y), px(width), px(height))
}

fn backdrop(app: &mut TestApp) {
    let size = app.app().window(window(app)).expect("窗口").size();
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let root = root(app);
    mount(app, root, bounds, white());
}

fn mount(app: &mut TestApp, parent: NodeId, bounds: LogicalRect, paint: PaintSpec) -> NodeId {
    let window = window(app);
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    NodeBuilder::boxed()
        .layout_override(bounds)
        .paint(paint)
        .build(tree, parent)
        .expect("节点")
}

fn absolute_at(bounds: LogicalRect) -> crate::paint::style::Style {
    crate::paint::style_builder::StyleBuilder::new()
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .size(bounds.size.width, bounds.size.height)
        .build()
}

fn mount_wrapper(app: &mut TestApp, parent: NodeId, bounds: LogicalRect) -> NodeId {
    let window = window(app);
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    NodeBuilder::boxed()
        .style(absolute_at(bounds))
        .paint(PaintSpec::default())
        .build(tree, parent)
        .expect("容器")
}

fn mount_group(app: &mut TestApp, parent: NodeId, bounds: LogicalRect) -> (NodeId, NodeId) {
    let group = mount_wrapper(app, parent, bounds);
    let first = mount(app, group, rect(0.0, 0.0, 80.0, 80.0), fill(red()));
    let _second = mount(app, group, rect(20.0, 20.0, 80.0, 80.0), fill(green()));
    (group, first)
}

fn drain(app: &mut TestApp) -> FrameRecord {
    app.drain().expect("帧").clone()
}

fn pixels_of(app: &TestApp) -> SnapshotImage {
    app.read_pixels().expect("GPU 读回")
}

fn compare(reference: &SnapshotImage, actual: &SnapshotImage) -> u8 {
    crate::test_support::pixels::compare_pixels(reference, actual, &[]).span
}

fn present(app: &TestApp, pixels: &mut PersistentPixels) -> crate::render::RenderStats {
    let _ = pixels
        .present_record(app.app(), window(app), app.frame_record())
        .expect("持久帧");
    pixels.render_stats()
}

fn effect_of(app: &TestApp, node: NodeId) -> crate::render::chain::EffectId {
    let tree = app.app().window(window(app)).expect("窗口").tree();
    let chain = tree.render_slots[node.index() as usize].chain;
    tree.chains().chain_effect(chain)
}

fn cache_group_layers(app: &TestApp) -> Vec<crate::render::layer::LayerOp> {
    app.app()
        .window(window(app))
        .expect("窗口")
        .tree()
        .layers()
        .published()
        .iter()
        .filter(|layer| layer.cache)
        .cloned()
        .collect()
}

#[test]
fn set_cache_mode_marks_the_node_and_requests_a_repaint() {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let (group, _) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let _ = drain(&mut app);
    let window = app.window_id();
    assert_eq!(app.app().cache_mode(window, group), Some(CacheMode::None));
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("静态子树可以缓存");
    assert_eq!(app.app().cache_mode(window, group), Some(CacheMode::Bitmap));
    let frame = drain(&mut app);
    assert!(frame.rendered, "设置缓存模式必须触发一次重绘");
    assert_eq!(cache_group_layers(&app).len(), 1, "缓存组必须产出离屏层");
}

#[test]
fn a_bitmap_cache_group_rejects_animation_targets() {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let (group, first) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let _ = drain(&mut app);
    let window = app.window_id();
    let animation = app
        .app_mut()
        .animate(
            window,
            first,
            AnimationTarget::Opacity(0.5),
            AnimationSpec::short(),
        )
        .expect("动画");
    let error = app
        .app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect_err("子树含动画属性锚点必须拒绝");
    assert!(matches!(
        error,
        EngineError::CacheModeConflict { node, .. } if node == group
    ));
    assert!(app.app_mut().cancel_animation(&animation));
    assert_eq!(
        app.app().cache_mode(window, group),
        Some(CacheMode::None),
        "冲突错误不得留下半设置状态"
    );
}

#[test]
fn a_bitmap_cache_group_rejects_scrolling_chunks() {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let root = root(&app);
    let container = {
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .left(px(50.0))
                    .top(px(50.0))
                    .size(px(200.0), px(150.0))
                    .overflow_hidden()
                    .build(),
            )
            .build(tree, root)
            .expect("滚动容器")
    };
    let _ = mount(
        &mut app,
        container,
        rect(0.0, 0.0, 200.0, 600.0),
        fill(red()),
    );
    let handle = app
        .app_mut()
        .make_scroll(window, container, ScrollConfig::default())
        .expect("滚动容器");
    app.app_mut()
        .set_scroll_content(&handle, LogicalSize::new(px(200.0), px(1200.0)))
        .expect("内容尺寸");
    let _ = drain(&mut app);
    assert_eq!(handle.window(), window);
    let error = app
        .app_mut()
        .set_cache_mode(window, container, CacheMode::Bitmap)
        .expect_err("子树含滚动 chunk 必须拒绝");
    assert!(matches!(
        error,
        EngineError::CacheModeConflict { node, .. } if node == container
    ));
}

fn local_quad_canvas(bounds: LogicalRect, quad: LogicalRect, color: Color) -> Canvas {
    let mut canvas = Canvas::new(bounds);
    canvas.push_quad(Quad {
        bounds: quad,
        corner_radius: [px(0.0); 4],
        paint: QuadPaint::Solid {
            fill: color,
            border: None,
        },
    });
    canvas
}

#[test]
fn a_bitmap_cache_group_caches_screen_baked_canvas_content() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let root = root(&app);
    let group = mount_wrapper(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let canvas = local_quad_canvas(
        rect(0.0, 0.0, 60.0, 60.0),
        rect(0.0, 0.0, 60.0, 60.0),
        red(),
    );
    let state = app.app_mut().window_mut(window).expect("窗口");
    NodeBuilder::canvas(canvas)
        .style(absolute_at(rect(0.0, 0.0, 60.0, 60.0)))
        .build(state.tree_mut(), group)
        .expect("canvas");
    let _ = drain(&mut app);
    let uncached = pixels_of(&app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("屏幕烘焙的 Canvas 内容必须可以离屏缓存");
    let _ = drain(&mut app);
    assert_eq!(
        cache_group_layers(&app).len(),
        1,
        "含 Canvas 的缓存组必须产出离屏层"
    );
    assert!(
        compare(&uncached, &pixels_of(&app)) <= 1,
        "含 Canvas 的缓存组与未缓存树必须 ≤1 LSB（离屏 8-bit target 二次混合）"
    );
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let miss = present(&app, &mut pixels);
    assert!(
        miss.cache_misses >= 1,
        "冷目标必须画一次缓存组内容（misses={}）",
        miss.cache_misses
    );
    let hit = present(&app, &mut pixels);
    assert!(
        hit.cache_hits >= 1 && hit.cache_misses == 0,
        "重复帧只允许合成缓存 quad（hits={} misses={}）",
        hit.cache_hits,
        hit.cache_misses
    );
    assert!(
        compare(&uncached, &pixels_of(&app)) <= 1,
        "命中帧不得改变像素（≤1 LSB 为离屏 8-bit target 二次混合）"
    );
}

fn register_triangle(app: &mut TestApp) -> crate::paint::geometry::GeometryId {
    let points = [[0.0f32, 0.0, -1.0], [20.0, 0.0, -1.0], [0.0, 10.0, -1.0]];
    let vertex_bytes: Vec<u8> = points
        .iter()
        .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
        .collect();
    let desc = crate::paint::geometry::GeometryDesc {
        vertex_bytes: bytes::Bytes::from(vertex_bytes),
        index_bytes: bytes::Bytes::from_static(&[0, 0, 1, 0, 2, 0]),
        vertex_stride: 12,
        index_type: crate::paint::geometry::IndexType::U16,
        topology: crate::paint::geometry::Topology::TriangleList,
        bounds: rect(0.0, 0.0, 20.0, 10.0),
        pipeline: crate::paint::geometry::GeometryPipeline::Ui,
    };
    app.app_mut().geometry_mut().insert(desc).expect("注册几何")
}

#[test]
fn a_bitmap_cache_group_caches_screen_baked_geometry_content() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let root = root(&app);
    let geometry = register_triangle(&mut app);
    let group = mount_wrapper(&mut app, root, rect(40.0, 40.0, 100.0, 100.0));
    let state = app.app_mut().window_mut(window).expect("窗口");
    NodeBuilder::geometry(geometry)
        .style(absolute_at(rect(40.0, 40.0, 100.0, 100.0)))
        .build(state.tree_mut(), group)
        .expect("geometry");
    let _ = drain(&mut app);
    let uncached = pixels_of(&app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("屏幕烘焙的 Geometry 内容必须可以离屏缓存");
    let _ = drain(&mut app);
    assert_eq!(
        cache_group_layers(&app).len(),
        1,
        "含 Geometry 的缓存组必须产出离屏层"
    );
    assert!(
        compare(&uncached, &pixels_of(&app)) <= 1,
        "含 Geometry 的缓存组与未缓存树必须 ≤1 LSB（离屏 8-bit target 二次混合）"
    );
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let miss = present(&app, &mut pixels);
    assert!(
        miss.cache_misses >= 1,
        "冷目标必须画一次缓存组内容（misses={}）",
        miss.cache_misses
    );
    let hit = present(&app, &mut pixels);
    assert!(
        hit.cache_hits >= 1 && hit.cache_misses == 0,
        "重复帧只允许合成缓存 quad（hits={} misses={}）",
        hit.cache_hits,
        hit.cache_misses
    );
    let mut bytes = Vec::with_capacity(12);
    for value in [10.0f32, 10.0, -1.0] {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    let update = app
        .app_mut()
        .update_geometry_vertices(geometry, 0..12, &bytes)
        .expect("移动被引用顶点");
    assert!(!update.damaged.is_empty(), "被引用顶点更新必须有 damage");
    let _ = drain(&mut app);
    let changed = present(&app, &mut pixels);
    assert!(
        changed.cache_misses >= 1 && changed.cache_content_draws >= 1,
        "几何内容变化必须让缓存位图重画（misses={} draws={}）",
        changed.cache_misses,
        changed.cache_content_draws
    );
}

#[test]
fn setting_a_cache_mode_on_a_released_node_is_a_typed_error() {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let child = mount(&mut app, root, rect(10.0, 10.0, 20.0, 20.0), fill(red()));
    let window = app.window_id();
    app.app_mut()
        .window_mut(window)
        .expect("窗口")
        .tree_mut()
        .remove(child)
        .expect("移除");
    assert!(
        app.app_mut()
            .set_cache_mode(window, child, CacheMode::Bitmap)
            .is_err()
    );
    assert!(
        app.app_mut()
            .set_cache_mode(WindowId::from_raw(99), child, CacheMode::None)
            .is_err()
    );
}

#[test]
fn a_child_repaint_invalidates_the_cache_group_content_epoch() {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let (group, first) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let window = app.window_id();
    let _ = drain(&mut app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let effect = effect_of(&app, group);
    assert!(
        app.app()
            .window(window)
            .expect("窗口")
            .tree()
            .chains()
            .effect_node(effect)
            .is_some_and(|node| node.cache_group())
    );
    let before = app
        .app()
        .window(window)
        .expect("窗口")
        .tree()
        .chains()
        .effect_node(effect)
        .expect("effect")
        .content_epoch;
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    assert!(tree.set_style_patch_for_test(
        first,
        StylePatch {
            background: Some(blue()),
            ..StylePatch::default()
        }
    ));
    assert!(tree.mark_paint(first));
    app.app_mut().request_repaint(window).expect("重绘");
    let _ = drain(&mut app);
    let after = app
        .app()
        .window(window)
        .expect("窗口")
        .tree()
        .chains()
        .effect_node(effect)
        .expect("effect")
        .content_epoch;
    assert!(
        after > before,
        "子树内容脏必须沿 effect.parent 上溯递增缓存组内容版本（{before} -> {after}）"
    );
}

#[cfg(feature = "perf-probe")]
#[test]
fn the_frame_profile_counts_cache_invalidations() {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let (group, first) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let window = app.window_id();
    let _ = drain(&mut app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    assert!(tree.set_style_patch_for_test(
        first,
        StylePatch {
            background: Some(blue()),
            ..StylePatch::default()
        }
    ));
    assert!(tree.mark_paint(first));
    app.app_mut().request_repaint(window).expect("重绘");
    let _ = drain(&mut app);
    let profile = app
        .app()
        .window(window)
        .expect("窗口")
        .frame_profile()
        .expect("帧档案");
    assert!(
        profile.cache_invalidations.unwrap_or(0) >= 1,
        "内容脏帧必须计入 FrameProfile.cache_invalidations"
    );
}

#[test]
fn a_bitmap_cache_group_is_pixel_identical_to_the_uncached_tree() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    let window = app.window_id();
    let size = app.app().window(window).expect("窗口").size();
    let full = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let root = root(&app);
    let group = mount_wrapper(&mut app, root, full);
    let _child = mount(&mut app, group, full, fill(green()));
    let _ = drain(&mut app);
    let uncached = pixels_of(&app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let cached = pixels_of(&app);
    assert_eq!(
        compare(&uncached, &cached),
        0,
        "缓存组与未缓存树的像素必须逐字节一致"
    );
    let _ = drain(&mut app);
    assert_eq!(
        compare(&cached, &pixels_of(&app)),
        0,
        "缓存组重复帧的像素必须稳定"
    );
}

#[test]
fn a_cached_group_only_composites_the_bitmap_until_its_content_changes() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let wrapper = mount_wrapper(&mut app, root, rect(80.0, 80.0, 160.0, 160.0));
    let window = app.window_id();
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    assert!(tree.set_style_patch_for_test(
        wrapper,
        StylePatch {
            opacity: Some(0.5),
            ..StylePatch::default()
        }
    ));
    let (group, first) = mount_group(&mut app, wrapper, rect(20.0, 20.0, 120.0, 120.0));
    let _ = drain(&mut app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let initial = pixels_of(&app);
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let first_stats = present(&app, &mut pixels);
    assert!(
        first_stats.cache_misses >= 1,
        "首帧冷目标必须画一次缓存组内容（misses={}）",
        first_stats.cache_misses
    );
    let hit_stats = present(&app, &mut pixels);
    assert!(
        hit_stats.cache_hits >= 1 && hit_stats.cache_misses == 0,
        "内容未变的重复帧只允许合成缓存 quad（hits={} misses={}）",
        hit_stats.cache_hits,
        hit_stats.cache_misses
    );
    assert_eq!(compare(&initial, &pixels_of(&app)), 0, "命中帧不得改变像素");

    let animation = app
        .app_mut()
        .animate(
            window,
            wrapper,
            AnimationTarget::Opacity(0.2),
            AnimationSpec::Tween {
                duration: std::time::Duration::from_millis(40),
                easing: crate::interaction::Easing::Linear,
            },
        )
        .expect("父级 α 动画");
    app.advance(std::time::Duration::from_millis(20));
    let _ = drain(&mut app);
    let parent_alpha = present(&app, &mut pixels);
    assert!(
        parent_alpha.cache_hits >= 1 && parent_alpha.cache_misses == 0,
        "父级 α 变化只允许改合成系数，不得重画缓存位图（hits={} misses={}）",
        parent_alpha.cache_hits,
        parent_alpha.cache_misses
    );
    assert_ne!(
        compare(&initial, &pixels_of(&app)),
        0,
        "父级 α 变化必须改变合成后的像素"
    );
    assert!(app.app_mut().cancel_animation(&animation));

    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    assert!(tree.set_style_patch_for_test(
        first,
        StylePatch {
            background: Some(blue()),
            ..StylePatch::default()
        }
    ));
    assert!(tree.mark_paint(first));
    app.app_mut().request_repaint(window).expect("重绘");
    let _ = drain(&mut app);
    let changed = present(&app, &mut pixels);
    assert!(
        changed.cache_misses >= 1,
        "子节点内容变化必须让缓存位图重画（misses={}）",
        changed.cache_misses
    );
    assert!(
        changed.cache_content_draws >= 1,
        "缓存组重画必须计入内容绘制计数"
    );
}

#[test]
fn the_cache_group_target_buckets_to_whole_64px_tiles_and_is_released_with_the_mode() {
    let mut app = TestApp::with_options(WindowOptions {
        size: LogicalSize::new(px(640.0), px(480.0)),
        ..WindowOptions::default()
    });
    backdrop(&mut app);
    let root = root(&app);
    let (group, _) = mount_group(&mut app, root, rect(33.0, 41.0, 100.0, 90.0));
    let window = app.window_id();
    let _ = drain(&mut app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let layers = cache_group_layers(&app);
    assert_eq!(layers.len(), 1);
    let layer = &layers[0];
    assert_eq!(layer.target.origin(), [0.0, 0.0], "桶原点向下取整到 64 px");
    assert_eq!(
        layer.target.size(),
        [192.0, 192.0],
        "桶尺寸向上取整到 64 px"
    );
    let _ = app.app_mut().set_cache_mode(window, group, CacheMode::None);
    let _ = drain(&mut app);
    assert!(
        cache_group_layers(&app).is_empty(),
        "关闭缓存模式后不得残留缓存组"
    );
}

#[test]
fn a_window_layer_pool_report_splits_layer_and_cache_bytes() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let (group, _) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let window = app.window_id();
    let _ = drain(&mut app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let _ = present(&app, &mut pixels);
    let report = pixels.layer_pool_report();
    assert!(report.within_budget(), "层/缓存/合计必须都在预算内");
    assert!(report.cache_peak_bytes > 0, "缓存组峰值必须可观测");
    assert!(report.total_peak_bytes >= report.cache_peak_bytes);
    assert!(report.layer_bytes <= crate::window::resources::LAYER_POOL_LAYER_BUDGET_BYTES);
    assert!(report.cache_bytes <= crate::window::resources::LAYER_POOL_CACHE_BUDGET_BYTES);
}

#[test]
fn a_dpr_change_rebuilds_the_cache_target_with_the_new_physical_size() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let root = root(&app);
    let (group, _) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    let window = app.window_id();
    let _ = drain(&mut app);
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let one = cache_group_layers(&app)
        .first()
        .expect("缓存组层")
        .target
        .physical_size();
    app.set_dpr(DevicePixelRatio::new(2.0).expect("dpr"));
    let _ = drain(&mut app);
    let two = cache_group_layers(&app)
        .first()
        .expect("缓存组层")
        .target
        .physical_size();
    assert_eq!(two, [one[0] * 2, one[1] * 2], "DPR 是 target 有效键");
}

#[test]
fn a_cache_group_keeps_its_target_across_composite_scale_changes() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let root = root(&app);
    let (group, _) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let layers = cache_group_layers(&app);
    assert_eq!(layers.len(), 1, "缓存组必须产层");
    let target = layers[0].target;
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let cold = present(&app, &mut pixels);
    assert!(
        cold.cache_content_draws >= 1,
        "冷目标必须画一次缓存位图（draws={}）",
        cold.cache_content_draws
    );
    for scale in [1.2f32, 1.21, 1.3] {
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::scale(scale),
                AnimationSpec::Tween {
                    duration: std::time::Duration::ZERO,
                    easing: crate::interaction::Easing::Linear,
                },
            )
            .expect("scale 动画");
        let _ = drain(&mut app);
        let layers = cache_group_layers(&app);
        assert!(
            !layers[0].transform.is_none(),
            "缓存组的 scale 也必须接 TransformPalette 槽位"
        );
        assert_eq!(
            layers[0].target, target,
            "scale 不换 target（位图分辨率与 scale 无关）"
        );
        assert!(
            (app.app()
                .window(window)
                .expect("窗口")
                .tree()
                .chains()
                .palettes()
                .transform_scale(layers[0].transform)
                .x
                - scale)
                .abs()
                < 1e-6,
            "调色板 sx/sy 必须等于缓存组的合成缩放"
        );
        let _ = present(&app, &mut pixels);
    }
}

#[test]
fn a_cache_group_translate_keeps_its_target_and_hits_the_bitmap() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let root = root(&app);
    let (group, _) = mount_group(&mut app, root, rect(100.0, 100.0, 100.0, 100.0));
    app.app_mut()
        .set_cache_mode(window, group, CacheMode::Bitmap)
        .expect("缓存组");
    let _ = drain(&mut app);
    let layers = cache_group_layers(&app);
    assert_eq!(layers.len(), 1, "缓存组必须产层");
    let target = layers[0].target;
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let cold = present(&app, &mut pixels);
    assert!(
        cold.cache_content_draws >= 1,
        "冷目标必须画一次缓存位图（draws={}）",
        cold.cache_content_draws
    );
    app.app_mut()
        .animate(
            window,
            group,
            AnimationTarget::Translate(LogicalPoint::new(px(16.0), px(0.0))),
            AnimationSpec::Tween {
                duration: std::time::Duration::ZERO,
                easing: crate::interaction::Easing::Linear,
            },
        )
        .expect("translate 动画");
    let _ = drain(&mut app);
    let _ = present(&app, &mut pixels);
    for offset in [
        LogicalPoint::new(px(-8.0), px(24.0)),
        LogicalPoint::new(px(40.0), px(-16.0)),
    ] {
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Translate(offset),
                AnimationSpec::Tween {
                    duration: std::time::Duration::ZERO,
                    easing: crate::interaction::Easing::Linear,
                },
            )
            .expect("translate 动画");
        let record = drain(&mut app);
        assert!(!record.damage_full, "调色板平移帧不得整帧重绘");
        assert_eq!(record.stats.painted_chunks, 0, "缓存组的平移必须零重发射");
        let layers = cache_group_layers(&app);
        assert!(
            !layers[0].transform.is_none(),
            "缓存组的 translate 也必须接 TransformPalette 槽位"
        );
        assert_eq!(
            layers[0].target, target,
            "translate 不换 target（位图分辨率与位移无关）"
        );
        let palettes = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .chains()
            .palettes();
        assert_eq!(
            palettes.composite_translate(layers[0].transform),
            [offset.x.value(), offset.y.value()],
            "调色板 tx/ty 必须等于缓存组的合成平移"
        );
        assert_eq!(
            palettes.transform_scale(layers[0].transform),
            Vec2::splat(1.0),
            "translate 不得改合成缩放"
        );
        let warm = present(&app, &mut pixels);
        assert_eq!(warm.cache_hits, 1, "同一缓存组必须命中");
        assert_eq!(
            warm.cache_content_draws, 0,
            "平移不得让缓存位图失效（平移不进位图内容键）"
        );
    }
}

#[test]
fn a_cached_popup_layer_hits_within_one_scale_bucket_and_keeps_its_target() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let mut spec = crate::popup::PopupSpec::new(
        crate::popup::Anchor::WindowRect(rect(100.0, 100.0, 60.0, 20.0)),
        crate::popup::PlacementSpec::default(),
    );
    spec.animation = crate::popup::PopupAnimation::FadeScale;
    spec.focus = crate::popup::FocusPolicy::None;
    let id = app
        .app_mut()
        .open_popup(
            window,
            spec,
            |app, window, node| {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                let panel = NodeBuilder::boxed()
                    .style(
                        crate::paint::style_builder::StyleBuilder::new()
                            .size(px(120.0), px(80.0))
                            .build(),
                    )
                    .paint(white())
                    .build(tree, node)?;
                NodeBuilder::boxed()
                    .style(absolute_at(rect(0.0, 0.0, 40.0, 40.0)))
                    .paint(fill(red()))
                    .build(tree, panel)?;
                NodeBuilder::boxed()
                    .style(absolute_at(rect(20.0, 20.0, 40.0, 40.0)))
                    .paint(fill(green()))
                    .build(tree, panel)?;
                Ok(())
            },
            None,
        )
        .expect("popup");
    let node = app
        .app()
        .popup_stack(window)
        .expect("stack")
        .entries
        .into_iter()
        .find(|entry| entry.id == id)
        .expect("entry")
        .node;
    app.app_mut()
        .set_cache_mode(window, node, CacheMode::Bitmap)
        .expect("popup 内容可以缓存");
    let _ = drain(&mut app);
    app.advance(std::time::Duration::from_millis(30));
    let _ = drain(&mut app);
    let layers = cache_group_layers(&app);
    assert_eq!(layers.len(), 1, "popup 缓存组必须产出离屏层");
    assert!(
        !layers[0].transform.is_none(),
        "popup 缓存组的 scale 必须接 TransformPalette 槽位"
    );
    let popup_scale = |app: &TestApp| {
        app.app()
            .popup_stack(window)
            .expect("stack")
            .entries
            .into_iter()
            .find(|entry| entry.id == id)
            .expect("entry")
            .paint_scale
    };
    let palette_scale = |app: &TestApp| {
        app.app()
            .window(window)
            .expect("窗口")
            .tree()
            .chains()
            .palettes()
            .transform_scale(layers[0].transform)
            .x
    };
    assert!(
        (palette_scale(&app) - popup_scale(&app)).abs() < 1e-6,
        "缓存组的合成缩放必须等于 popup scale"
    );
    let target = layers[0].target;
    let mut pixels = PersistentPixels::new(app.app(), window).expect("持久像素");
    let cold = present(&app, &mut pixels);
    assert!(
        cold.cache_content_draws >= 1,
        "冷目标必须画一次缓存位图（draws={}）",
        cold.cache_content_draws
    );

    app.advance(std::time::Duration::from_millis(16));
    let record = drain(&mut app);
    assert!(!record.damage_full, "调色板 scale 帧不得整帧重绘");
    let warm = present(&app, &mut pixels);
    assert_eq!(warm.cache_hits, 1, "同一 scale 桶内缓存位图必须命中");
    assert_eq!(
        warm.cache_content_draws, 0,
        "命中不得重画缓存内容（popup scale 不进位图内容键）"
    );
    assert_eq!(
        cache_group_layers(&app)[0].target,
        target,
        "popup scale 变化不得更换缓存 target（分辨率与 scale 无关）"
    );
    assert!(popup_scale(&app) < 1.0);
    assert!(
        (palette_scale(&app) - popup_scale(&app)).abs() < 1e-6,
        "后续 popup scale 必须只改合成槽位"
    );
}

fn orange() -> Color {
    Color::srgb(1.0, 0.55, 0.1, 1.0)
}

fn zero_tween() -> AnimationSpec {
    AnimationSpec::Tween {
        duration: std::time::Duration::ZERO,
        easing: crate::interaction::Easing::Linear,
    }
}

const CONTENT_PARENT_SIZE: [f32; 2] = [256.0, 192.0];
const CONTENT_GROUP: [f32; 4] = [24.0, 24.0, 160.0, 144.0];
const CONTENT_CANVAS: [f32; 4] = [8.0, 8.0, 64.0, 64.0];
const CONTENT_GEOMETRY: [f32; 4] = [88.0, 8.0, 48.0, 48.0];
const CONTENT_TARGET_ORIGIN: [f32; 2] = [64.0, 64.0];
const CONTENT_TARGET_SIZE: [f32; 2] = [192.0, 128.0];

struct ContentCacheScene {
    app: TestApp,
    parent: NodeId,
    group: NodeId,
    canvas: NodeId,
    geometry: NodeId,
    geometry_id: crate::paint::geometry::GeometryId,
}

fn content_triangle(app: &mut TestApp) -> crate::paint::geometry::GeometryId {
    let points = [[0.0f32, 0.0, -1.0], [40.0, 0.0, -1.0], [0.0, 40.0, -1.0]];
    let vertex_bytes: Vec<u8> = points
        .iter()
        .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
        .collect();
    app.app_mut()
        .geometry_mut()
        .insert(crate::paint::geometry::GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
            vertex_stride: 12,
            index_type: crate::paint::geometry::IndexType::U16,
            topology: crate::paint::geometry::Topology::TriangleList,
            bounds: rect(0.0, 0.0, 40.0, 40.0),
            pipeline: crate::paint::geometry::GeometryPipeline::Ui,
        })
        .expect("注册几何")
}

fn content_cache_scene(
    cache: bool,
    parent_origin: [f32; 2],
    parent_opacity: Option<f32>,
) -> ContentCacheScene {
    let mut app = TestApp::new();
    backdrop(&mut app);
    let window = app.window_id();
    let geometry_id = content_triangle(&mut app);
    let root = root(&app);
    let parent = mount_wrapper(
        &mut app,
        root,
        rect(
            parent_origin[0],
            parent_origin[1],
            CONTENT_PARENT_SIZE[0],
            CONTENT_PARENT_SIZE[1],
        ),
    );
    if let Some(opacity) = parent_opacity {
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        assert!(tree.set_style_patch_for_test(
            parent,
            StylePatch {
                opacity: Some(opacity),
                ..StylePatch::default()
            }
        ));
    }
    let group = mount_wrapper(
        &mut app,
        parent,
        rect(
            CONTENT_GROUP[0],
            CONTENT_GROUP[1],
            CONTENT_GROUP[2],
            CONTENT_GROUP[3],
        ),
    );
    let canvas = local_quad_canvas(
        rect(0.0, 0.0, CONTENT_CANVAS[2], CONTENT_CANVAS[3]),
        rect(0.0, 0.0, CONTENT_CANVAS[2], CONTENT_CANVAS[3]),
        orange(),
    );
    let (canvas_node, geometry_node) = {
        let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
        let canvas_node = NodeBuilder::canvas(canvas)
            .style(absolute_at(rect(
                CONTENT_CANVAS[0],
                CONTENT_CANVAS[1],
                CONTENT_CANVAS[2],
                CONTENT_CANVAS[3],
            )))
            .build(tree, group)
            .expect("canvas");
        let geometry_node = NodeBuilder::geometry(geometry_id)
            .style(absolute_at(rect(
                CONTENT_GEOMETRY[0],
                CONTENT_GEOMETRY[1],
                CONTENT_GEOMETRY[2],
                CONTENT_GEOMETRY[3],
            )))
            .build(tree, group)
            .expect("geometry");
        assert!(tree.set_style_patch_for_test(
            geometry_node,
            StylePatch {
                foreground: Some(blue().with_opacity(0.8)),
                ..StylePatch::default()
            }
        ));
        (canvas_node, geometry_node)
    };
    let geometry_origin = LogicalPoint::new(
        px(parent_origin[0] + CONTENT_GROUP[0] + CONTENT_GEOMETRY[0]),
        px(parent_origin[1] + CONTENT_GROUP[1] + CONTENT_GEOMETRY[1]),
    );
    app.app_mut()
        .set_geometry_transform(
            window,
            geometry_node,
            crate::math::Transform::translate(geometry_origin.x, geometry_origin.y),
        )
        .expect("几何变换");
    if cache {
        app.app_mut()
            .set_cache_mode(window, group, CacheMode::Bitmap)
            .expect("缓存组");
    }
    let _ = drain(&mut app);
    ContentCacheScene {
        app,
        parent,
        group,
        canvas: canvas_node,
        geometry: geometry_node,
        geometry_id,
    }
}

fn cache_target(app: &TestApp) -> crate::render::layer::LayerTarget {
    cache_group_layers(app)
        .first()
        .expect("缓存组必须产出离屏层")
        .target
}

fn composite_parent_layer(app: &TestApp) -> crate::render::layer::LayerOp {
    app.app()
        .window(window(app))
        .expect("窗口")
        .tree()
        .layers()
        .published()
        .iter()
        .find(|layer| !layer.cache && !layer.transform.is_none())
        .cloned()
        .expect("父组必须产出合成层")
}

fn palettes_of(app: &TestApp) -> &crate::render::chain::Palettes {
    app.app()
        .window(window(app))
        .expect("窗口")
        .tree()
        .chains()
        .palettes()
}

fn content_epoch(app: &TestApp, node: NodeId) -> u32 {
    let effect = effect_of(app, node);
    app.app()
        .window(window(app))
        .expect("窗口")
        .tree()
        .chains()
        .effect_node(effect)
        .expect("effect")
        .content_epoch
}

fn full_repaint(app: &mut TestApp) {
    let window = app.window_id();
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    tree.force_full_paint();
    let root = tree.root();
    tree.mark_paint(root);
}

fn diff_of(
    reference: &SnapshotImage,
    actual: &SnapshotImage,
) -> crate::test_support::pixels::PixelDiff {
    crate::test_support::pixels::compare_pixels(reference, actual, &[])
}

fn mismatch_count(reference: &SnapshotImage, actual: &SnapshotImage) -> (u32, u8) {
    let mut count = 0u32;
    let mut max = 0u8;
    for y in 0..reference.height {
        for x in 0..reference.width {
            let left = crate::test_support::pixels::pixel(reference, x, y);
            let right = crate::test_support::pixels::pixel(actual, x, y);
            let span = left
                .iter()
                .zip(right.iter())
                .map(|(left, right)| left.abs_diff(*right))
                .max()
                .unwrap_or(0);
            if span > 0 {
                count = count.saturating_add(1);
            }
            max = max.max(span);
        }
    }
    (count, max)
}

fn at(image: &SnapshotImage, x: u32, y: u32) -> [u8; 4] {
    crate::test_support::pixels::pixel(image, x, y)
}

#[test]
fn a_cached_canvas_geometry_group_translate_across_buckets_keeps_the_target() {
    let _guard = gpu_guard();
    let mut scene = content_cache_scene(true, [64.0, 64.0], None);
    let window = scene.app.window_id();
    let target = cache_target(&scene.app);
    assert_eq!(target.origin(), CONTENT_TARGET_ORIGIN);
    assert_eq!(target.size(), CONTENT_TARGET_SIZE);
    let mut pixels = PersistentPixels::new(scene.app.app(), window).expect("持久像素");
    let cold = present(&scene.app, &mut pixels);
    assert!(
        cold.cache_misses >= 1 && cold.cache_content_draws >= 1,
        "冷目标必须画一次缓存组内容（misses={} draws={}）",
        cold.cache_misses,
        cold.cache_content_draws
    );

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::Translate(LogicalPoint::new(px(8.0), px(8.0))),
            zero_tween(),
        )
        .expect("父级平移");
    let record = drain(&mut scene.app);
    assert!(record.rendered, "父级升级为合成层必须出帧");
    let warm = present(&scene.app, &mut pixels);
    assert!(
        warm.cache_content_draws == 0,
        "父级升级为合成层不得重画缓存位图（draws={}）",
        warm.cache_content_draws
    );
    assert_eq!(
        cache_target(&scene.app),
        target,
        "升级帧不得更换缓存 target"
    );

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::Translate(LogicalPoint::new(px(96.0), px(40.0))),
            zero_tween(),
        )
        .expect("父级跨桶平移");
    let record = drain(&mut scene.app);
    assert!(!record.damage_full, "父级平移调色板帧不得整帧重绘");
    assert_eq!(record.stats.painted_chunks, 0, "父级平移必须零重发射");
    assert_eq!(
        cache_target(&scene.app),
        target,
        "父级平移跨 64px 桶不得更换缓存 target（位移只进合成 quad）"
    );
    let parent_layer = composite_parent_layer(&scene.app);
    assert_eq!(
        palettes_of(&scene.app).composite_translate(parent_layer.transform),
        [96.0, 40.0],
        "父级位移必须只改合成 tx/ty"
    );
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (1, 0, 0),
        "跨桶平移帧必须命中且零重画（hits={} misses={} draws={}）",
        stats.cache_hits,
        stats.cache_misses,
        stats.cache_content_draws
    );
    let animated = pixels.readback().expect("持久像素读回");
    let authority = pixels_of(&scene.app);
    assert_eq!(
        diff_of(&authority, &animated).span,
        0,
        "缓存命中帧必须与权威重发射逐字节一致"
    );

    let laid_out = content_cache_scene(false, [160.0, 104.0], None);
    let layout_pixels = pixels_of(&laid_out.app);
    let (mismatched, max_span) = mismatch_count(&layout_pixels, &animated);
    assert!(
        max_span <= 1,
        "缓存平移帧与按平移布局的权威帧只允许 AA 边缘 1 LSB：mismatched={mismatched} max={max_span}"
    );
    assert!(
        mismatched <= 8,
        "缓存平移帧与布局权威帧的差异像素必须只落在 AA 边缘：{mismatched}"
    );
    for point in [(200u32, 150u32), (280, 150)] {
        assert_eq!(
            at(&layout_pixels, point.0, point.1),
            at(&animated, point.0, point.1),
            "全覆盖内容像素必须逐字节一致：{point:?}"
        );
    }
    assert_eq!(
        at(&animated, 100, 100),
        at(&layout_pixels, 100, 100),
        "组原位置必须回到背景"
    );
}

#[test]
fn a_cached_canvas_geometry_group_rerenders_when_the_parent_scale_crosses_a_bucket() {
    let _guard = gpu_guard();
    let mut scene = content_cache_scene(true, [64.0, 64.0], None);
    let window = scene.app.window_id();
    let target = cache_target(&scene.app);
    let mut pixels = PersistentPixels::new(scene.app.app(), window).expect("持久像素");
    let cold = present(&scene.app, &mut pixels);
    assert!(cold.cache_content_draws >= 1, "冷目标必须画一次缓存组内容");

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::scale(1.2),
            zero_tween(),
        )
        .expect("父级 scale");
    let record = drain(&mut scene.app);
    assert!(record.rendered);
    let warm = present(&scene.app, &mut pixels);
    assert_eq!(
        (warm.cache_hits, warm.cache_misses, warm.cache_content_draws),
        (1, 0, 0),
        "同一 1.25 桶内父级 scale 必须命中且零重画"
    );
    assert_eq!(
        cache_target(&scene.app),
        target,
        "同一桶不得更换缓存 target"
    );
    let parent_layer = composite_parent_layer(&scene.app);
    assert_eq!(
        palettes_of(&scene.app).transform_scale(parent_layer.transform),
        Vec2::splat(1.2)
    );

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::scale(1.3),
            zero_tween(),
        )
        .expect("父级 scale 跨桶");
    let record = drain(&mut scene.app);
    assert!(!record.damage_full, "父级 scale 调色板帧不得整帧重绘");
    assert_eq!(record.stats.painted_chunks, 0, "父级 scale 必须零重发射");
    assert_eq!(
        cache_target(&scene.app),
        target,
        "父级 scale 跨桶不得更换缓存 target（分辨率与 scale 无关）"
    );
    let parent_layer = composite_parent_layer(&scene.app);
    assert_eq!(
        palettes_of(&scene.app).transform_scale(parent_layer.transform),
        Vec2::splat(1.3)
    );
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (0, 1, 1),
        "父级 scale 跨 1.25 桶必须按新桶重画一次缓存位图（hits={} misses={} draws={}）",
        stats.cache_hits,
        stats.cache_misses,
        stats.cache_content_draws
    );
    let scaled = pixels.readback().expect("持久像素读回");
    let authority = pixels_of(&scene.app);
    assert_eq!(
        diff_of(&authority, &scaled).span,
        0,
        "跨桶重画帧必须与权威重发射逐字节一致"
    );

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::scale(1.31),
            zero_tween(),
        )
        .expect("父级 scale 同桶");
    let _ = drain(&mut scene.app);
    let warm = present(&scene.app, &mut pixels);
    assert_eq!(
        (warm.cache_hits, warm.cache_misses, warm.cache_content_draws),
        (1, 0, 0),
        "回到同一 scale 桶必须重新命中"
    );
}

#[test]
fn a_cached_canvas_geometry_group_parent_alpha_only_composites() {
    let _guard = gpu_guard();
    let mut scene = content_cache_scene(true, [64.0, 64.0], Some(0.5));
    let window = scene.app.window_id();
    let target = cache_target(&scene.app);
    let mut pixels = PersistentPixels::new(scene.app.app(), window).expect("持久像素");
    let cold = present(&scene.app, &mut pixels);
    assert!(cold.cache_content_draws >= 1, "冷目标必须画一次缓存组内容");
    let before = pixels.readback().expect("持久像素读回");

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::Opacity(0.2),
            zero_tween(),
        )
        .expect("父级 α");
    let record = drain(&mut scene.app);
    assert!(!record.damage_full, "父级 α 帧不得整帧重绘");
    assert_eq!(record.stats.painted_chunks, 0, "父级 α 必须零重发射");
    assert_eq!(
        cache_target(&scene.app),
        target,
        "父级 α 不得更换缓存 target"
    );
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (1, 0, 0),
        "父级 α 变化只允许改合成系数（hits={} misses={} draws={}）",
        stats.cache_hits,
        stats.cache_misses,
        stats.cache_content_draws
    );
    let alpha = pixels.readback().expect("持久像素读回");
    assert_ne!(
        diff_of(&before, &alpha).span,
        0,
        "父级 α 变化必须改变合成后的像素"
    );
    let authority = pixels_of(&scene.app);
    assert_eq!(
        diff_of(&authority, &alpha).span,
        0,
        "父级 α 合成帧必须与权威重发射逐字节一致"
    );

    scene
        .app
        .app_mut()
        .animate(
            window,
            scene.parent,
            AnimationTarget::Opacity(0.4),
            zero_tween(),
        )
        .expect("父级 α 第二段");
    let _ = drain(&mut scene.app);
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (1, 0, 0),
        "连续父级 α 动画必须保持缓存命中"
    );
}

#[test]
fn replacing_a_canvas_in_a_cached_group_invalidates_the_content_once() {
    let _guard = gpu_guard();
    let mut scene = content_cache_scene(true, [64.0, 64.0], None);
    let window = scene.app.window_id();
    let target = cache_target(&scene.app);
    let mut pixels = PersistentPixels::new(scene.app.app(), window).expect("持久像素");
    let _ = present(&scene.app, &mut pixels);
    let warm = present(&scene.app, &mut pixels);
    assert_eq!(warm.cache_hits, 1, "重复帧必须命中缓存");
    let before = content_epoch(&scene.app, scene.group);

    let replacement = local_quad_canvas(
        rect(0.0, 0.0, CONTENT_CANVAS[2], CONTENT_CANVAS[3]),
        rect(0.0, 0.0, CONTENT_CANVAS[2], CONTENT_CANVAS[3]),
        green(),
    );
    {
        let tree = scene
            .app
            .app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut();
        assert!(tree.set_canvas(scene.canvas, replacement), "替换画布");
    }
    scene.app.app_mut().request_repaint(window).expect("重绘");
    let record = drain(&mut scene.app);
    assert!(record.rendered, "画布代际变化必须出帧");
    let after = content_epoch(&scene.app, scene.group);
    assert!(
        after > before,
        "画布代际变化必须递增缓存组 content_epoch（{before} -> {after}）"
    );
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (0, 1, 1),
        "画布内容失效必须只重画一次缓存位图（hits={} misses={} draws={}）",
        stats.cache_hits,
        stats.cache_misses,
        stats.cache_content_draws
    );
    assert_eq!(
        cache_target(&scene.app),
        target,
        "画布内容更新不得更换缓存 target"
    );
    let changed = pixels.readback().expect("持久像素读回");
    assert_eq!(
        at(&changed, 108, 108),
        [0, 255, 0, 255],
        "缓存位图必须画出新的绿色画布"
    );

    full_repaint(&mut scene.app);
    let _ = drain(&mut scene.app);
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (1, 0, 0),
        "内容失效只允许重画一次；后续整帧重发射必须命中"
    );
}

#[test]
fn updating_geometry_vertices_in_a_cached_group_invalidates_the_content_once() {
    let _guard = gpu_guard();
    let mut scene = content_cache_scene(true, [64.0, 64.0], None);
    let window = scene.app.window_id();
    let target = cache_target(&scene.app);
    let mut pixels = PersistentPixels::new(scene.app.app(), window).expect("持久像素");
    let _ = present(&scene.app, &mut pixels);
    let warm = present(&scene.app, &mut pixels);
    assert_eq!(warm.cache_hits, 1, "重复帧必须命中缓存");
    let geometry_chunk = scene
        .app
        .app()
        .window(window)
        .expect("窗口")
        .tree()
        .chunk_of(scene.geometry)
        .expect("几何 chunk");
    assert!(
        cache_group_layers(&scene.app)
            .first()
            .expect("缓存层")
            .content
            .iter()
            .any(|entry| entry.chunk == geometry_chunk),
        "缓存组内容必须包含 Geometry chunk"
    );
    let before = content_epoch(&scene.app, scene.group);
    let cold = pixels.readback().expect("持久像素读回");

    let mut bytes = Vec::with_capacity(12);
    for value in [8.0f32, 8.0, -1.0] {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    let update = scene
        .app
        .app_mut()
        .update_geometry_vertices(scene.geometry_id, 0..12, &bytes)
        .expect("移动顶点");
    assert!(!update.damaged.is_empty(), "被引用顶点更新必须有 damage");
    let record = drain(&mut scene.app);
    assert!(record.rendered, "几何内容变化必须出帧");
    let after = content_epoch(&scene.app, scene.group);
    assert!(
        after > before,
        "几何顶点更新必须递增缓存组 content_epoch（{before} -> {after}）"
    );
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (0, 1, 1),
        "几何内容失效必须只重画一次缓存位图（hits={} misses={} draws={}）",
        stats.cache_hits,
        stats.cache_misses,
        stats.cache_content_draws
    );
    assert_eq!(
        cache_target(&scene.app),
        target,
        "几何内容更新不得更换缓存 target"
    );
    let changed = pixels.readback().expect("持久像素读回");
    assert_ne!(
        diff_of(&cold, &changed).span,
        0,
        "几何顶点更新必须改变缓存位图像素"
    );

    full_repaint(&mut scene.app);
    let _ = drain(&mut scene.app);
    let stats = present(&scene.app, &mut pixels);
    assert_eq!(
        (
            stats.cache_hits,
            stats.cache_misses,
            stats.cache_content_draws
        ),
        (1, 0, 0),
        "内容失效只允许重画一次；后续整帧重发射必须命中"
    );
}

#[test]
fn a_cached_canvas_geometry_group_stays_within_the_layer_pool_budget() {
    let _guard = gpu_guard();
    let scene = content_cache_scene(true, [64.0, 64.0], None);
    let window = scene.app.window_id();
    let mut pixels = PersistentPixels::new(scene.app.app(), window).expect("持久像素");
    let _ = present(&scene.app, &mut pixels);
    let report = pixels.layer_pool_report();
    assert!(report.within_budget(), "层/缓存/合计必须都在预算内");
    assert!(
        report.cache_bytes <= crate::window::resources::LAYER_POOL_CACHE_BUDGET_BYTES,
        "缓存子预算不得退化：{} > 32MB",
        report.cache_bytes
    );
    assert_eq!(
        cache_target(&scene.app).physical_bytes(),
        192 * 128 * 4,
        "缓存 target 必须按 64px 桶 × DPR 分配"
    );
}
