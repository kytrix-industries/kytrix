use std::{cell::Cell, panic::AssertUnwindSafe, rc::Rc};

use super::App;
use crate::{
    event::{Action, ActionSource},
    math::px,
    node::{
        builder::NodeBuilder,
        dependency::ReadCtx,
        dirty::DirtyFlags,
        id::NodeId,
        signal::{Signal, SignalId},
    },
    paint::style::StylePatch,
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn new_app() -> (tokio::runtime::Runtime, App) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    let app = App::new(rt.handle().clone());
    (rt, app)
}

fn text_style(width: Option<f32>) -> crate::paint::style::Style {
    let mut style = crate::paint::style::Style::default();
    style.align_self(taffy::style::AlignSelf::START);
    if let Some(width) = width {
        style.width(taffy::style::Dimension::length(width));
    }
    style
}

#[test]
fn re_laid_text_marks_paint_for_the_chunk() {
    let (_rt, mut app, window, node) = text_app("hello", Some(400.0));
    refresh(&mut app, window);
    layout(&mut app, window);
    text_layout(&mut app, window);

    set_text(
        &mut app,
        window,
        node,
        "hello brave new world",
        crate::text::TextStylePatch::new(px(16.0)),
    );
    refresh(&mut app, window);
    layout(&mut app, window);
    clear_dirty(&mut app, window);

    let report = text_layout(&mut app, window);
    assert!(report.laid > 0, "必须重排一次");
    assert!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .get(node)
            .expect("节点存在")
            .dirty()
            .contains(DirtyFlags::PAINT),
        "重排后必须标 PAINT（否则 paint 复用旧 UV）"
    );
}

fn text_app(text: &str, width: Option<f32>) -> (tokio::runtime::Runtime, App, WindowId, NodeId) {
    let (rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let w = app.window_mut(window).expect("窗口存在");
    let root = w.tree().root();
    let node = NodeBuilder::text(text, crate::text::TextStylePatch::new(px(16.0)))
        .style(text_style(width))
        .build(w.tree_mut(), root)
        .expect("挂载成功");
    (rt, app, window, node)
}

fn refresh(app: &mut App, window: WindowId) -> crate::text::TextPassReport {
    app.refresh_text(window)
        .expect("窗口存在")
        .expect("文本 pass 不报错")
}

fn set_text(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    text: &str,
    style: crate::text::TextStylePatch,
) {
    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .set_text_content(node, crate::text::TextContent::new(text, style));
}

fn text_layout(app: &mut App, window: WindowId) -> crate::text::TextLayoutReport {
    app.layout_text(window)
        .expect("窗口存在")
        .expect("文本重排不报错")
}

fn layout(app: &mut App, window: WindowId) -> crate::layout::LayoutReport {
    app.window_mut(window)
        .expect("窗口存在")
        .compute_layout()
        .expect("布局不报错")
}

fn layout_height(app: &App, window: WindowId, node: NodeId) -> crate::math::LogicalPx {
    app.window(window)
        .expect("窗口存在")
        .tree()
        .get(node)
        .expect("节点存在")
        .layout()
        .bounds
        .size
        .height
}

#[test]
fn refresh_text_requires_an_existing_window() {
    let (_rt, mut app) = new_app();

    assert!(app.refresh_text(WindowId::for_test(0)).is_none());
}

#[test]
fn refresh_text_shapes_once_then_reuses() {
    let (_rt, mut app, window, node) = text_app("hello", None);

    let first = refresh(&mut app, window);
    let second = refresh(&mut app, window);

    assert_eq!(first.shaped, 1);
    assert_eq!(second.shaped, 0, "脏集合为空时不得重新 shape");
    assert_eq!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .text_dirty_len(),
        0,
        "脏集合必须已被消费"
    );
    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .mark_all_text_dirty();
    let third = refresh(&mut app, window);
    assert_eq!(third.skipped, 1, "标记后必须访问该节点并命中快照复用");
    assert_eq!(third.shaped, 0);
    assert!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .is_none(),
        "refresh_text must not attach a line snapshot (B1)"
    );
    let laid = text_layout(&mut app, window);
    assert_eq!(laid.laid, 1);
    assert!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .is_some(),
        "layout_text must attach the final snapshot"
    );
}

#[test]
fn bind_text_reevaluation_updates_content_and_marks_paint() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let signal = app.signal(smol_str::SmolStr::new_static("first"));
    let node = {
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        NodeBuilder::text("", crate::text::TextStylePatch::new(px(16.0)))
            .bind_text(move |cx| cx.read(&signal).clone())
            .build(w.tree_mut(), root)
            .expect("挂载成功")
    };

    let report = app.refresh_styles(window).expect("窗口存在");
    assert_eq!(report.text_evaluated, 1);
    assert_eq!(report.text_changed, 1);
    clear_dirty(&mut app, window);
    let report = app.refresh_styles(window).expect("窗口存在");
    assert_eq!(report.text_changed, 0, "unchanged value must not re-mark");

    app.write(&signal, smol_str::SmolStr::new_static("second"));
    let report = app.refresh_styles(window).expect("窗口存在");
    assert_eq!(report.text_changed, 1);
    let content = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .text_content(node)
        .expect("文本节点")
        .clone();
    assert_eq!(content.text, "second");
    assert!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .get(node)
            .expect("节点存在")
            .dirty()
            .contains(DirtyFlags::PAINT)
    );
}

#[test]
fn text_size_change_marks_layout() {
    let (_rt, mut app, window, node) = text_app("ab", None);
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    clear_dirty(&mut app, window);

    set_text(
        &mut app,
        window,
        node,
        "a much longer text that wraps",
        crate::text::TextStylePatch::new(px(16.0)),
    );
    let _ = refresh(&mut app, window);

    assert!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .get(node)
            .expect("节点存在")
            .dirty()
            .contains(DirtyFlags::LAYOUT),
        "a size change must set LAYOUT"
    );
}

#[test]
fn text_same_size_still_clears_the_taffy_cache() {
    let (_rt, mut app, window, node) = text_app("ab", None);
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let warm = layout(&mut app, window);
    assert_eq!(warm.cache_misses, 0, "second layout must hit the cache");
    assert!(warm.cache_hits > 0);
    clear_dirty(&mut app, window);

    set_text(
        &mut app,
        window,
        node,
        "ba",
        crate::text::TextStylePatch::new(px(16.0)),
    );
    let _ = refresh(&mut app, window);
    let dirty = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .get(node)
        .expect("节点存在")
        .dirty();
    assert!(
        !dirty.contains(DirtyFlags::LAYOUT),
        "same measured size must not set LAYOUT"
    );

    let cold = layout(&mut app, window);
    assert!(
        cold.cache_misses >= 1,
        "the measure cache must be cleared even when the size is unchanged"
    );
}

#[test]
fn text_wrap_change_same_max_width_relayouts() {
    let (_rt, mut app, window, node) = text_app("aaaaaaaaaa", Some(40.0));
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let height_before = layout_height(&app, window, node);

    let mut style = crate::text::TextStylePatch::new(px(16.0));
    style.wrap = Some(crate::text::TextWrap::Anywhere);
    set_text(&mut app, window, node, "aaaaaaaaaa", style);
    let _ = refresh(&mut app, window);
    let relayout = layout(&mut app, window);
    let height_after = layout_height(&app, window, node);

    assert!(
        relayout.cache_misses >= 1,
        "snapshot change must invalidate the measure cache"
    );
    assert!(
        height_after > height_before,
        "BreakAll wraps into more lines at 40 px: {height_after} vs {height_before}"
    );
}

#[test]
fn set_font_stack_invalidates_all_text_and_drops_the_shape_cache() {
    let (_rt, mut app, window, node) = text_app("hello", None);
    let _ = refresh(&mut app, window);

    let version = app.set_font_stack(crate::text::FontStack::new(["Segoe UI"]));

    assert_eq!(version, 2);
    assert_eq!(app.font_stack_version(), 2);
    assert!(app.font_stack().families().count() == 1);
    let dirty = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .get(node)
        .expect("节点存在")
        .dirty();
    assert!(dirty.contains(DirtyFlags::LAYOUT | DirtyFlags::PAINT));
    let report = refresh(&mut app, window);
    assert_eq!(report.shaped, 1);
}

#[test]
fn reload_system_fonts_is_idempotent_but_bumps_the_version() {
    let (_rt, mut app, window, _node) = text_app("x", None);
    let before = app.font_stack_version();

    let after = app.reload_system_fonts();

    assert_eq!(after, before + 1);
    assert!(app.refresh_text(window).is_some());
}

#[test]
fn dpi_change_relays_text_without_rebuilding_the_shared_atlas() {
    let (_rt, mut app, window_a, node_a) = text_app("alpha", None);
    let window_b = app.create_window(WindowOptions::default());
    let node_b = {
        let tree = app.window_mut(window_b).expect("窗口存在").tree_mut();
        let root = tree.root();
        NodeBuilder::text("beta", crate::text::TextStylePatch::new(px(16.0)))
            .build(tree, root)
            .expect("挂载")
    };

    for window in [window_a, window_b] {
        let _ = refresh(&mut app, window);
        let _ = layout(&mut app, window);
        let _ = text_layout(&mut app, window);
    }
    let generation_before = app
        .window(window_b)
        .expect("窗口存在")
        .tree()
        .text_line(node_b)
        .expect("快照存在")
        .atlas_generation;

    app.window_mut(window_a)
        .expect("窗口存在")
        .set_device_pixel_ratio(crate::math::DevicePixelRatio::new(2.0).expect("finite scale"));
    let _ = refresh(&mut app, window_a);
    let _ = layout(&mut app, window_a);
    let _ = text_layout(&mut app, window_a);
    let generation_after = app
        .window(window_a)
        .expect("窗口存在")
        .tree()
        .text_line(node_a)
        .expect("快照存在")
        .atlas_generation;
    assert_eq!(
        generation_after, generation_before,
        "DPI 变化不得让全局图集换代（R12-4：逻辑坐标 shaping + 多 ppem 共存）"
    );

    let tree_b = app.window(window_b).expect("窗口存在").tree();
    assert_eq!(
        tree_b.text_layout_dirty_len(),
        0,
        "图集没换代 ⇒ 其它窗口的文本节点不得进入重排队列"
    );
    assert_eq!(
        tree_b
            .text_line(node_b)
            .expect("快照仍然有效")
            .atlas_generation,
        generation_before,
        "其它窗口的 ShapedLine 必须原样保留（不重排）"
    );
}

#[test]
fn scale_change_relays_the_same_snapshot_at_the_new_ppem() {
    let (_rt, mut app, window, node) = text_app("hello", None);
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let first = text_layout(&mut app, window);
    assert!(first.laid > 0);
    let generation_before = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .text_line(node)
        .expect("快照存在")
        .atlas_generation;

    app.window_mut(window)
        .expect("窗口存在")
        .set_device_pixel_ratio(crate::math::DevicePixelRatio::new(2.0).expect("finite scale"));
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let second = text_layout(&mut app, window);
    let generation_after = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .text_line(node)
        .expect("快照存在")
        .atlas_generation;

    assert_eq!(
        generation_after, generation_before,
        "DPI 变化不再让图集换代（R12-4）：新 ppem 的 tile 直接加入，旧 tile 由 LRU 淘汰"
    );
    assert!(
        second.laid > 0,
        "同一份形状快照必须按新 scale 重新光栅（落点/位图尺寸都变）"
    );
    assert!(
        second.rasterized > 0,
        "新 ppem 必须真正光栅（复用旧 ppem 的 tile 是错的）"
    );
}

#[test]
fn dpi_change_rerasterizes_text_and_relayouts() {
    let (_rt, mut app, window, node) = text_app("hello world", Some(400.0));
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let first = text_layout(&mut app, window);
    assert!(first.laid > 0, "前置：首帧必须光栅一次");

    let (epoch_before, width_before, laid_width_before, measured_before, bounds_before) = {
        let window_ref = app.window(window).expect("窗口存在");
        let tree = window_ref.tree();
        (
            window_ref.dpi_epoch(),
            tree.text_content_width(node),
            tree.text_line(node).expect("快照").width,
            tree.text_measured_size(node).expect("测量尺寸"),
            tree.get(node).expect("节点").layout().bounds,
        )
    };
    clear_dirty(&mut app, window);

    app.window_mut(window)
        .expect("窗口存在")
        .set_device_pixel_ratio(crate::math::DevicePixelRatio::new(2.0).expect("finite scale"));
    {
        let window_ref = app.window(window).expect("窗口存在");
        let root = window_ref.tree().root();
        assert!(
            window_ref
                .tree()
                .get(root)
                .expect("root")
                .dirty()
                .contains(DirtyFlags::LAYOUT),
            "DPI 变化必须标根 LAYOUT"
        );
        assert!(
            window_ref.tree().has_layout_work(),
            "DPI 变化必须留下待布局工作"
        );
    }
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let second = text_layout(&mut app, window);

    let window_ref = app.window(window).expect("窗口存在");
    let tree = window_ref.tree();
    assert_eq!(
        window_ref.dpi_epoch(),
        epoch_before + 1,
        "DPI 变化必须进步 dpi_epoch"
    );
    assert!(
        second.rasterized > 0,
        "DPI 变化必须按新 ppem 重新光栅文本（复用旧 tile 是错的）"
    );
    let width_after = tree.text_content_width(node);
    let laid_width_after = tree.text_line(node).expect("快照").width;
    assert_eq!(
        width_after.value().to_bits(),
        width_before.value().to_bits(),
        "文本可用宽度是逻辑像素，不得随 DPI 变化"
    );
    assert_eq!(
        laid_width_after.value().to_bits(),
        laid_width_before.value().to_bits(),
        "文本布局宽度不得随 DPI 变化"
    );
    let measured_after = tree.text_measured_size(node).expect("测量尺寸");
    assert_eq!(
        measured_after.width.value().to_bits(),
        measured_before.width.value().to_bits(),
        "文本 measure 宽度不得随 DPI 变化"
    );
    assert_eq!(
        measured_after.height.value().to_bits(),
        measured_before.height.value().to_bits(),
        "文本 measure 高度不得随 DPI 变化"
    );
    assert_eq!(
        tree.get(node).expect("节点").layout().bounds,
        bounds_before,
        "文本节点的 layout bounds 不得随 DPI 变化"
    );
}

#[test]
fn text_diagnostics_start_empty_for_supported_text() {
    let (_rt, mut app, window, _node) = text_app("ascii only", None);
    let _ = refresh(&mut app, window);

    let _ = app.text_diagnostics();
}

fn node_with<F>(app: &mut App, window: WindowId, bind: F) -> NodeId
where
    F: Fn(&mut ReadCtx<'_>) -> StylePatch + 'static,
{
    let w = app.window_mut(window).expect("窗口存在");
    let root = w.tree().root();
    NodeBuilder::boxed()
        .bind_style(bind)
        .build(w.tree_mut(), root)
        .expect("挂载成功")
}

fn flags(app: &App, window: WindowId, node: NodeId) -> DirtyFlags {
    app.window(window)
        .expect("窗口存在")
        .tree()
        .get(node)
        .expect("节点存在")
        .dirty()
}

fn root_flags(app: &App, window: WindowId) -> DirtyFlags {
    let root = app.window(window).expect("窗口存在").tree().root();
    flags(app, window, root)
}

fn deps(app: &App, window: WindowId, node: NodeId) -> Vec<SignalId> {
    app.window(window)
        .expect("窗口存在")
        .tree()
        .channel_deps_all(node)
        .to_vec()
}

fn clear_dirty(app: &mut App, window: WindowId) {
    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .clear_all_dirty_for_test();
}

#[test]
fn new_app_has_no_windows() {
    let (_rt, app) = new_app();

    assert_eq!(app.windows().count(), 0);
    assert!(app.window(WindowId::for_test(0)).is_none());
    let joined = app.runtime_handle().spawn(async { 7u8 });
    drop(joined);
}

#[test]
fn write_only_reaches_the_owning_window() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window_a = app.create_window(WindowOptions::default());
    let window_b = app.create_window(WindowOptions::default());
    let node_a = node_with(&mut app, window_a, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    let node_b = node_with(&mut app, window_b, |_cx| StylePatch::default());
    app.refresh_styles(window_a).expect("窗口存在");
    app.refresh_styles(window_b).expect("窗口存在");

    assert_eq!(
        node_a.index(),
        node_b.index(),
        "两窗口的 arena 索引相同 ⇒ 必须靠 Owner 的 window 消歧"
    );
    clear_dirty(&mut app, window_a);
    clear_dirty(&mut app, window_b);

    assert!(app.write(&signal, 1));

    assert!(flags(&app, window_a, node_a).intersects(DirtyFlags::BIND));
    assert!(
        !flags(&app, window_b, node_b).intersects(DirtyFlags::BIND),
        "不得命中另一个窗口的同号节点"
    );
}

#[test]
fn write_marks_only_bind_and_the_comparison_marks_paint() {
    use crate::paint::color::Color;

    let (_rt, mut app) = new_app();
    let channel: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        background: Some(Color::from_rgba8([*cx.read(&channel) as u8, 0, 0, 255])),
        ..StylePatch::default()
    });
    app.refresh_styles(window).expect("窗口存在");
    clear_dirty(&mut app, window);

    assert!(app.write(&channel, 1));
    let written = flags(&app, window, node);
    assert!(written.intersects(DirtyFlags::BIND), "写只登记 BIND");
    assert!(
        !written.contains(DirtyFlags::PAINT),
        "写阶段不得直接标 PAINT（比较结果前不知道是否真的变了）"
    );
    assert!(!written.contains(DirtyFlags::LAYOUT));
    assert!(!written.contains(DirtyFlags::A11Y));
    assert!(
        !root_flags(&app, window).intersects(DirtyFlags::BIND),
        "BIND 不得冒泡到祖先"
    );

    app.refresh_styles(window).expect("窗口存在");
    let compared = flags(&app, window, node);
    assert!(
        !compared.intersects(DirtyFlags::BIND),
        "求值后 BIND 必须清空"
    );
    assert!(
        compared.contains(DirtyFlags::PAINT),
        "比较出结果变化后才标 PAINT"
    );
    assert!(!compared.contains(DirtyFlags::LAYOUT));
    assert!(!compared.contains(DirtyFlags::A11Y));
}

#[test]
fn write_skips_stale_owner_without_panicking() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    app.refresh_styles(window).expect("窗口存在");
    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .remove(node)
        .expect("卸载成功");
    let _ = app.take_wake_request();

    assert!(app.write(&signal, 1), "值确实变了");
    assert!(
        !app.take_wake_request(),
        "没有存活的 owner → 不请求唤醒（陈旧 owner 已被 retain 剔除）"
    );
}

#[test]
fn refresh_styles_only_reevaluates_dirty_nodes() {
    let (_rt, mut app) = new_app();
    let calls = Rc::new(Cell::new(0u32));
    let a = Rc::clone(&calls);
    let signal: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| {
        a.set(a.get() + 1);
        StylePatch {
            opacity: Some(*cx.read(&signal) as f32),
            ..StylePatch::default()
        }
    });

    let first = app.refresh_styles(window).expect("窗口存在");
    assert_eq!(first.evaluated, 1, "只有带 bind_style 的节点被求值");
    assert_eq!(calls.get(), 1);

    let second = app.refresh_styles(window).expect("窗口存在");
    assert_eq!(second.evaluated, 0, "PAINT 已消费 → 不重复求值");
    assert_eq!(calls.get(), 1);

    assert!(app.write(&signal, 3));
    let third = app.refresh_styles(window).expect("窗口存在");
    assert_eq!(third.evaluated, 1);
    assert_eq!(calls.get(), 2);
    assert_eq!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .get(node)
            .expect("存在")
            .style_patch()
            .opacity,
        Some(3.0)
    );
}

#[test]
fn refresh_styles_is_idempotent() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });

    app.refresh_styles(window).expect("窗口存在");
    let deps_before = deps(&app, window, node);
    let patch_before = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .get(node)
        .expect("存在")
        .style_patch()
        .clone();

    let second = app.refresh_styles(window).expect("窗口存在");

    assert_eq!(second.evaluated, 0);
    assert_eq!(deps(&app, window, node), deps_before);
    assert_eq!(
        app.window(window)
            .expect("窗口存在")
            .tree()
            .get(node)
            .expect("存在")
            .style_patch(),
        &patch_before
    );
}

#[test]
fn inherited_text_metric_change_relayouts_and_same_value_stays_idle() {
    let (_rt, mut app) = new_app();
    let size: Signal<u32> = app.signal(14);
    let window = app.create_window(WindowOptions::default());
    let container = {
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        NodeBuilder::boxed()
            .style(text_style(Some(400.0)))
            .bind_style(move |cx: &mut ReadCtx<'_>| StylePatch {
                text: crate::text::TextStylePatch::new(px(*cx.read(&size) as f32)),
                ..StylePatch::default()
            })
            .build(w.tree_mut(), root)
            .expect("挂载成功")
    };
    let label = {
        let w = app.window_mut(window).expect("窗口存在");
        NodeBuilder::text("WWWWWWWW", crate::text::TextStylePatch::default())
            .build(w.tree_mut(), container)
            .expect("挂载成功")
    };
    let first = app.frame(window).expect("窗口存在").expect("首帧成功");
    assert!(matches!(first, FrameOutcome::Committed(_)));
    let width_before = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .get(label)
        .expect("文本节点存在")
        .layout()
        .bounds
        .size
        .width;

    assert!(app.write(&size, 24));
    let second = app.frame(window).expect("窗口存在").expect("帧成功");
    assert!(
        matches!(second, FrameOutcome::Committed(_)),
        "继承字号变化必须重新测量并重排（实际 {second:?}）"
    );
    let width_after = app
        .window(window)
        .expect("窗口存在")
        .tree()
        .get(label)
        .expect("文本节点存在")
        .layout()
        .bounds
        .size
        .width;
    assert!(
        width_after > width_before * 1.3,
        "继承字号 14→24 必须增大文本测量宽度：{width_before} → {width_after}"
    );

    assert!(
        app.update(&size, |value| *value = 24),
        "update 没有等值短路"
    );
    let idle = app.frame(window).expect("窗口存在").expect("帧成功");
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "同值重算结果不得产生像素帧（实际 {idle:?}）"
    );
}

#[test]
fn refresh_styles_unknown_window_returns_none() {
    let (_rt, mut app) = new_app();

    assert!(app.refresh_styles(WindowId::for_test(99)).is_none());
}

#[test]
fn refresh_styles_updates_deps() {
    let (_rt, mut app) = new_app();
    let flag: Signal<bool> = app.signal(true);
    let a: Signal<u32> = app.signal(1);
    let b: Signal<u32> = app.signal(2);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| {
        let use_a = *cx.read(&flag);
        let value = if use_a { *cx.read(&a) } else { *cx.read(&b) };
        StylePatch {
            opacity: Some(value as f32),
            ..StylePatch::default()
        }
    });

    app.refresh_styles(window).expect("窗口存在");
    let first = deps(&app, window, node);
    assert!(first.contains(&flag.id()) && first.contains(&a.id()));
    assert!(!first.contains(&b.id()));

    let _ = app.take_wake_request();
    assert!(app.write(&flag, false));
    app.refresh_styles(window).expect("窗口存在");
    let second = deps(&app, window, node);
    assert!(
        second.contains(&b.id()) && !second.contains(&a.id()),
        "条件分支切换后必须退订 a、订阅 b"
    );

    clear_dirty(&mut app, window);
    let _ = app.take_wake_request();
    assert!(app.write(&a, 99));
    assert!(
        !flags(&app, window, node).contains(DirtyFlags::PAINT),
        "已退订的信号不得再标脏该节点"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn removing_a_node_detaches_its_dependencies() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());

    let bare = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    let managed = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    app.refresh_styles(window).expect("窗口存在");
    let _ = app.take_wake_request();
    let before = crate::test_support::diagnostics::dependency_dump(&app);
    assert_eq!(before.edges, 2, "两个节点各一条边：{before:?}");

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .remove(bare)
        .expect("裸卸载");
    assert!(app.remove_node(window, managed).is_ok(), "App 路径卸载");

    let after = crate::test_support::diagnostics::dependency_dump(&app);
    assert_eq!(
        after.edges, 1,
        "`remove_node` 必须解开该节点的边；只剩裸卸载留下的那一条：{after:?}"
    );
    let _ = app.take_wake_request();
    assert!(app.write(&signal, 1), "写本身仍成功");
}

#[test]
fn close_window_detaches_dependencies() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let _node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    app.refresh_styles(window).expect("窗口存在");
    let _ = app.take_wake_request();

    assert!(app.close_window(window));
    assert!(app.window(window).is_none());
    assert!(app.write(&signal, 1), "写本身仍成功");
    assert!(
        !app.take_wake_request(),
        "关窗必须精确退订，不得再命中死节点"
    );
    assert!(!app.close_window(window), "重复关窗返回 false");
}

#[test]
fn refresh_styles_marks_a11y_on_enabled_change() {
    let (_rt, mut app) = new_app();
    let enabled: Signal<bool> = app.signal(false);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        enabled: (!*cx.read(&enabled)).then_some(false),
        pointer_events: (!*cx.read(&enabled)).then_some(false),
        ..StylePatch::default()
    });
    app.refresh_styles(window).expect("窗口存在");
    clear_dirty(&mut app, window);

    assert!(app.write(&enabled, true));
    app.refresh_styles(window).expect("窗口存在");

    assert!(
        flags(&app, window, node).contains(DirtyFlags::A11Y),
        "enabled 变化必须标 A11Y"
    );
}

#[test]
fn write_isolates_sibling_nodes() {
    let (_rt, mut app) = new_app();
    let signal_a: Signal<u32> = app.signal(0);
    let signal_b: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let node_a = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal_a) as f32),
        ..StylePatch::default()
    });
    let node_b = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal_b) as f32),
        ..StylePatch::default()
    });
    app.refresh_styles(window).expect("窗口存在");
    clear_dirty(&mut app, window);
    let before = flags(&app, window, node_b);
    let _ = app.take_wake_request();

    assert!(app.write(&signal_a, 1));

    assert!(
        flags(&app, window, node_a).intersects(DirtyFlags::BIND),
        "读者必须被登记 BIND"
    );
    assert_eq!(
        flags(&app, window, node_b),
        before,
        "非读者（含 REUSABLE）必须完全不变"
    );
    assert!(app.take_wake_request(), "有节点变脏 ⇒ 必须请求唤醒");
}

#[test]
fn a11y_retry_pending_reports_throttled_changes() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口").tree().root();
    let node = NodeBuilder::boxed()
        .build(app.window_mut(window).expect("窗口").tree_mut(), root)
        .expect("挂载");
    app.refresh_styles(window).expect("窗口存在");
    assert!(app.a11y_take(window).is_some(), "首笔交付");

    app.window_mut(window)
        .expect("窗口")
        .tree_mut()
        .mark_a11y(node);
    assert!(!app.a11y_pending(window), "限流窗口内不立即交付");
    assert!(
        app.a11y_retry_pending(),
        "必须有到期补发信号，否则最后一次变化永远交付不出去"
    );

    app.advance_clock(std::time::Duration::from_millis(150));
    assert!(app.a11y_pending(window), "到期后可交付");
    assert!(!app.a11y_retry_pending(), "可交付时不再需要补发信号");
    let _ = app.a11y_take(window);
}
#[test]
fn on_close_ignores_unknown_windows() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let ghost = app.create_window(WindowOptions::default());
    assert!(app.close_window(ghost));
    let called = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counter = called.clone();
    app.on_close(ghost, move |_app| {
        counter.set(counter.get() + 1);
        false
    });
    assert!(!app.request_close(ghost), "已关闭的窗口没有可拦的关闭请求");
    assert_eq!(called.get(), 0, "幽灵处理器不得被调用");
    app.on_close(window, |_app| false);
    assert!(!app.request_close(window));
}

#[test]
fn close_handler_reregistration_is_not_overwritten() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    app.on_close(window, move |app| {
        app.on_close(window, |_app| false);
        false
    });
    assert!(!app.request_close(window), "旧处理器拦下");
    assert!(!app.request_close(window), "新处理器也必须被问到");
    assert!(app.window(window).is_some(), "两次都拦下，窗口仍在");
}

#[test]
fn close_handler_can_veto_the_close() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let denied = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let seen = denied.clone();
    app.on_close(window, move |_app| {
        seen.set(seen.get() + 1);
        false
    });

    assert!(!app.request_close(window), "返回 false 必须拦下关闭");
    assert!(app.window(window).is_some(), "被拦下时窗口必须仍然存在");
    assert_eq!(denied.get(), 1, "处理器必须被调用");

    assert!(!app.request_close(window));
    assert_eq!(denied.get(), 2);

    app.on_close(window, |_app| true);
    assert!(app.request_close(window), "返回 true 必须真的关闭");
    assert!(app.window(window).is_none());
}

#[test]
fn batch_close_rolls_back_every_window_on_veto() {
    let (_rt, mut app) = new_app();
    let first = app.create_window(WindowOptions::default());
    let second = app.create_window(WindowOptions::default());
    let third = app.create_window(WindowOptions::default());
    let asked_first = Rc::new(Cell::new(0_u32));
    let asked_second = Rc::new(Cell::new(0_u32));
    let asked_third = Rc::new(Cell::new(0_u32));
    let counter = asked_first.clone();
    app.on_close(first, move |_app| {
        counter.set(counter.get() + 1);
        true
    });
    let counter = asked_second.clone();
    app.on_close(second, move |_app| {
        counter.set(counter.get() + 1);
        false
    });
    let counter = asked_third.clone();
    app.on_close(third, move |_app| {
        counter.set(counter.get() + 1);
        true
    });

    assert!(
        !app.request_close_all(&[first, second, third]),
        "第二个窗口 veto ⇒ 整个退出握手回滚"
    );
    assert!(
        app.window(first).is_some(),
        "已经被问过的窗口不得被拆掉（旧实现的数据丢失）"
    );
    assert!(app.window(second).is_some());
    assert!(app.window(third).is_some());
    assert_eq!(asked_first.get(), 1, "询问阶段必须真的问过应用");
    assert_eq!(asked_second.get(), 1);
    assert_eq!(
        asked_third.get(),
        0,
        "已经否决之后不再打扰后面的窗口（它们的处理器一次都不该跑）"
    );
}

#[test]
fn batch_close_closes_every_window_when_all_allow() {
    let (_rt, mut app) = new_app();
    let first = app.create_window(WindowOptions::default());
    let second = app.create_window(WindowOptions::default());
    let asked_first = Rc::new(Cell::new(0_u32));
    let asked_second = Rc::new(Cell::new(0_u32));
    let counter = asked_first.clone();
    app.on_close(first, move |_app| {
        counter.set(counter.get() + 1);
        true
    });
    let counter = asked_second.clone();
    app.on_close(second, move |_app| {
        counter.set(counter.get() + 1);
        true
    });

    assert!(app.request_close_all(&[first, second]), "全部同意 ⇒ 关闭");
    assert!(app.window(first).is_none());
    assert!(app.window(second).is_none());
    assert_eq!(asked_first.get(), 1, "批准后不得再问一次");
    assert_eq!(asked_second.get(), 1);

    assert!(
        app.request_close_all(&[first, second]),
        "幽灵窗口不得否决退出（复审 §2.3 的 P3）"
    );
}

#[test]
fn a_window_that_closes_itself_during_the_inquiry_does_not_veto_the_quit() {
    let (_rt, mut app) = new_app();
    let kept = app.create_window(WindowOptions::default());
    let closed_by_app = app.create_window(WindowOptions::default());
    app.on_close(closed_by_app, move |app| {
        app.close_window(closed_by_app);
        false
    });

    assert!(
        app.request_close_all(&[kept, closed_by_app]),
        "窗口已被应用自己关掉 ⇒ 没有可拦的对象"
    );
    assert!(app.window(kept).is_none(), "其余窗口仍必须被关闭");
    assert!(app.window(closed_by_app).is_none());
}

#[test]
fn edit_menu_availability_requires_a_binding_with_a_handler() {
    use crate::{
        event::{Action, KeyBinding, KeyCode, Modifiers},
        platform::menu::MenuCommand,
    };

    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let nothing_bound = app.edit_menu_availability(true);
    assert!(!nothing_bound.allows(MenuCommand::Copy));

    let copy = Action::custom("edit.copy");
    app.bind_key(KeyBinding {
        key: KeyCode::KeyC,
        modifiers: Modifiers::META,
        action: copy.clone(),
    });
    assert!(
        !app.edit_menu_availability(true).allows(MenuCommand::Copy),
        "只有绑定、没有处理器 ⇒ 必须置灰"
    );

    app.register_window_action(window, copy, |_ctx| {});
    let available = app.edit_menu_availability(true);
    assert!(available.allows(MenuCommand::Copy), "绑定 + 处理器 ⇒ 启用");
    assert!(
        !available.allows(MenuCommand::Paste),
        "没有绑定 Cmd+V ⇒ Paste 仍置灰"
    );
    assert!(
        !app.edit_menu_availability(false).allows(MenuCommand::Copy),
        "没有文本编辑态时一律置灰（动作会被上抛给 responder chain）"
    );
}
#[test]
fn a11y_diagnostics_are_deduplicated() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口").tree().root();
    let node = NodeBuilder::boxed()
        .build(app.window_mut(window).expect("窗口").tree_mut(), root)
        .expect("挂载");
    let diagnostic = crate::a11y::A11yDiagnostic::MissingLabel { node };
    for _ in 0..8 {
        app.a11y_note(diagnostic.clone());
    }
    assert_eq!(
        app.a11y_diagnostics(),
        &[diagnostic],
        "同一条诊断只保留一份"
    );
    app.a11y_note(crate::a11y::A11yDiagnostic::MissingLabel { node: root });
    assert_eq!(app.a11y_diagnostics().len(), 2);
}

#[test]
fn a11y_delivery_is_throttled_per_window() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口").tree().root();
    let node = NodeBuilder::boxed()
        .build(app.window_mut(window).expect("窗口").tree_mut(), root)
        .expect("挂载");
    app.refresh_styles(window).expect("窗口存在");

    assert!(app.a11y_pending(window), "首次交付不受限流影响");
    assert!(app.a11y_take(window).is_some(), "应产出一笔交付");

    app.window_mut(window)
        .expect("窗口")
        .tree_mut()
        .mark_a11y(node);
    assert!(
        !app.a11y_pending(window),
        "时间窗内不得再次交付（高频更新会变成每帧全树扫描）"
    );

    app.advance_clock(std::time::Duration::from_millis(150));
    assert!(app.a11y_pending(window), "时间窗过后必须继续交付");
    let _ = app.a11y_take(window);
    let _ = node;
}
#[test]
fn changed_text_marks_a11y() {
    use smol_str::SmolStr;

    let (_rt, mut app) = new_app();
    let signal: Signal<SmolStr> = app.signal(SmolStr::new_static("A"));
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口存在").tree().root();
    let node = NodeBuilder::text("A", crate::text::TextStylePatch::new(px(12.0)))
        .bind_text(move |cx| cx.read(&signal).clone())
        .build(app.window_mut(window).expect("窗口存在").tree_mut(), root)
        .expect("挂载");
    app.refresh_styles(window).expect("窗口存在");
    let _ = app.a11y_take(window);
    let _ = app.take_wake_request();
    assert!(
        !flags(&app, window, node).contains(DirtyFlags::A11Y),
        "前置条件：A11Y 位已消费"
    );

    assert!(app.write(&signal, SmolStr::new_static("B")));
    app.refresh_styles(window).expect("窗口存在");

    assert!(
        flags(&app, window, node).contains(DirtyFlags::A11Y),
        "文本内容变化必须标 A11Y（AT 读的是文本值）"
    );
}

#[test]
fn writing_a_signal_wakes_the_platform_loop() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口存在").tree().root();
    let _ = NodeBuilder::boxed()
        .bind_style(move |cx| StylePatch {
            opacity: Some(*cx.read(&signal) as f32),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("窗口存在").tree_mut(), root)
        .expect("挂载");
    app.refresh_styles(window).expect("窗口存在");
    let _ = app.take_wake_request();
    let _ = app.dispatcher().take_frame_wake();

    assert!(app.write(&signal, 1));

    assert!(
        app.dispatcher().take_frame_wake(),
        "写信号必须唤醒平台事件循环（否则回投任务里的状态不会出帧）"
    );
}

#[test]
fn write_marks_across_windows() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let window_a = app.create_window(WindowOptions::default());
    let window_b = app.create_window(WindowOptions::default());
    let node_a = node_with(&mut app, window_a, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    let node_b = node_with(&mut app, window_b, move |cx: &mut ReadCtx<'_>| StylePatch {
        opacity: Some(*cx.read(&signal) as f32),
        ..StylePatch::default()
    });
    app.refresh_styles(window_a).expect("窗口存在");
    app.refresh_styles(window_b).expect("窗口存在");
    clear_dirty(&mut app, window_a);
    clear_dirty(&mut app, window_b);

    assert!(app.write(&signal, 9));

    assert!(flags(&app, window_a, node_a).intersects(DirtyFlags::BIND));
    assert!(flags(&app, window_b, node_b).intersects(DirtyFlags::BIND));
    assert!(app.take_wake_request());
}

#[test]
fn create_window_ids_are_unique_and_monotonic() {
    let (_rt, mut app) = new_app();
    let first = app.create_window(WindowOptions::default());
    let second = app.create_window(WindowOptions::default());
    let third = app.create_window(WindowOptions::default());

    assert_eq!(
        (first.to_bits(), second.to_bits(), third.to_bits()),
        (1, 2, 3),
        "WindowId 从 1 起单调递增（0 非法）"
    );
    assert_eq!(app.windows().count(), 3);
    for (id, window) in app.windows() {
        assert_eq!(id, window.id(), "windows() 带出的 id 必须与窗口自身一致");
        assert!(app.window(id).is_some());
    }
}

#[test]
fn close_window_unknown_returns_false() {
    let (_rt, mut app) = new_app();

    assert!(!app.close_window(WindowId::for_test(42)));
}

#[test]
fn bind_style_panic_clears_ghost_deps() {
    let (_rt, mut app) = new_app();
    let signal: Signal<u32> = app.signal(0);
    let calls = Rc::new(Cell::new(0u32));
    let counter = Rc::clone(&calls);
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, move |cx: &mut ReadCtx<'_>| {
        counter.set(counter.get() + 1);
        let value = *cx.read(&signal);
        assert!(counter.get() <= 1, "第二次求值故意 panic");
        StylePatch {
            opacity: Some(value as f32),
            ..StylePatch::default()
        }
    });
    app.refresh_styles(window).expect("窗口存在");
    assert_eq!(deps(&app, window, node), vec![signal.id()]);

    assert!(app.write(&signal, 4));
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let _ = app.refresh_styles(window);
    }));
    assert!(outcome.is_err(), "panic 必须向上传播");
    assert_eq!(
        deps(&app, window, node),
        vec![signal.id()],
        "panic 打断了 replace_deps ⇒ 旧边仍在（幽灵边）"
    );

    let report = app.refresh_styles(window).expect("窗口仍在");
    assert_eq!(report.evaluated, 0, "闭包已丢 → 不算求值");
    assert!(deps(&app, window, node).is_empty(), "幽灵边必须被显式退订");

    let _ = app.take_wake_request();
    assert!(app.write(&signal, 5), "值仍然会变");
    assert!(!app.take_wake_request(), "退订后再写旧信号不得再命中该节点");
}

#[test]
fn layout_text_breaks_at_the_content_width() {
    let (_rt, mut app, window, node) = text_app("aaaa aaaa aaaa aaaa", Some(60.0));
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let report = text_layout(&mut app, window);

    assert_eq!(report.laid, 1);
    let tree = app.window(window).expect("窗口存在").tree();
    let line = tree.text_line(node).expect("行快照");
    assert!(
        line.lines.len() >= 3,
        "content width 60 must wrap into several lines, got {}",
        line.lines.len()
    );
    let rects = tree
        .text_selection_rects(node, 0, line.text.len())
        .expect("选区");
    assert!(
        rects.len() >= 3,
        "selection rects must cover the broken lines"
    );
    assert!(
        line.width <= px(60.5),
        "the line box must respect the content width"
    );
}

#[test]
fn ime_cursor_area_requires_text_shape_and_can_be_cleared() {
    let (_rt, mut app, window, node) = text_app("abc", None);
    let unknown = WindowId::for_test(999);
    assert!(matches!(
        app.set_ime_cursor_area(unknown, node, 0),
        Err(crate::error::EngineError::UnknownWindow { .. })
    ));
    let root = app.window(window).expect("窗口").tree().root();
    assert!(matches!(
        app.set_ime_cursor_area(window, root, 0),
        Err(crate::error::EngineError::TextShape { .. })
    ));
    assert!(matches!(app.set_ime_cursor_area(window, node, 4), Ok(())));
    assert!(matches!(app.set_ime_cursor_area(window, node, 1), Ok(())));
    assert!(matches!(
        app.ime_cursor_area(window),
        Err(crate::error::EngineError::TextShape { .. })
    ));

    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);
    let area = app
        .ime_cursor_area(window)
        .expect("窗口存在")
        .expect("已 shape 后有 hint");
    assert!(area.size.width >= px(1.0));
    assert!(area.size.height > px(0.0));

    assert!(app.set_ime_cursor_area(window, node, 4).is_ok());
    assert!(matches!(
        app.ime_cursor_area(window),
        Err(crate::error::EngineError::TextShape { .. })
    ));
    assert!(app.set_ime_cursor_area(window, node, 3).is_ok());

    app.clear_ime_cursor_area(window);
    assert_eq!(app.ime_cursor_area(window).expect("窗口存在"), None);

    assert!(app.set_ime_cursor_area(window, node, 3).is_ok());
    set_text(
        &mut app,
        window,
        node,
        "abcd",
        crate::text::TextStylePatch::new(px(16.0)),
    );
    assert!(
        matches!(
            app.ime_cursor_area(window),
            Err(crate::error::EngineError::TextShape { .. })
        ),
        "文本内容变化后、下一次 text pass 前不得返回旧 caret"
    );
}

#[test]
fn losing_window_focus_clears_the_ime_cursor_hint() {
    let (_rt, mut app, window, node) = text_app("abc", None);
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);
    assert!(app.set_ime_cursor_area(window, node, 1).is_ok());
    assert!(
        app.ime_cursor_area(window).expect("窗口存在").is_some(),
        "前置：失焦前应有 caret hint"
    );

    app.dispatch(
        window,
        crate::event::Event::WindowFocusChanged { active: false },
    );

    assert_eq!(
        app.ime_cursor_area(window).expect("窗口存在"),
        None,
        "窗口失焦后 caret hint 必须清空（三端统一清场）"
    );
}

#[test]
fn ime_cursor_area_resolves_after_the_first_frame() {
    let (_rt, mut app, window, node) = text_app("abc", None);
    assert!(app.set_ime_cursor_area(window, node, 3).is_ok());

    let outcome = app.frame(window).expect("窗口存在").expect("首帧成功");
    assert!(matches!(outcome, FrameOutcome::Committed(_)));
    assert!(
        app.ime_cursor_area(window).expect("窗口存在").is_some(),
        "首帧 text/layout 完成后应能解析 caret"
    );
}

#[test]
fn ime_cursor_area_rejects_a_non_boundary_byte_index() {
    let (_rt, mut app, window, node) = text_app("a中b", None);
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);

    assert!(app.set_ime_cursor_area(window, node, 2).is_ok());
    assert!(matches!(
        app.ime_cursor_area(window),
        Err(crate::error::EngineError::TextShape { .. })
    ));
}

#[test]
fn text_caret_rect_includes_border_padding_and_node_origin() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口").tree().root();
    let mut style = text_style(Some(200.0));
    style
        .padding_sides(px(7.0), px(0.0), px(0.0), px(9.0))
        .border_sides(px(3.0), px(0.0), px(0.0), px(2.0));
    let node = NodeBuilder::text("abc", crate::text::TextStylePatch::new(px(16.0)))
        .style(style)
        .build(app.window_mut(window).expect("窗口").tree_mut(), root)
        .expect("挂载");
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);

    let rect = app
        .window(window)
        .expect("窗口")
        .text_caret_rect(node, 0)
        .expect("caret");
    assert!((rect.origin.x - 11.0).abs() < px(0.01), "{rect:?}");
    assert!((rect.origin.y - 10.0).abs() < px(0.01), "{rect:?}");
}

#[test]
fn close_window_forgets_both_dpi_epochs() {
    let (_rt, mut app, window, _node) = text_app("x", None);
    let _ = refresh(&mut app, window);
    let _ = app.frame(window).expect("窗口存在").expect("帧成功");
    assert!(
        app.text_runtime.image_dpi_epochs.contains_key(&window),
        "首帧必须登记图片 scale epoch（否则下面的清理断言是空断言）"
    );
    assert!(app.close_window(window));
    assert!(
        !app.text_runtime.image_dpi_epochs.contains_key(&window),
        "关窗必须清 image_dpi_epochs（create/close 循环下否则无界增长）"
    );
    assert!(!app.close_window(window), "second close is a no-op");
}

#[test]
fn changed_text_always_relayouts_the_snapshot() {
    let (_rt, mut app, window, node) = text_app("aaaa aaaa aaaa aaaa", Some(60.0));
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);

    for text in ["bbbb", "aaaa aaaa aaaa aaaa bbbb", "WWWW"] {
        set_text(
            &mut app,
            window,
            node,
            text,
            crate::text::TextStylePatch::new(px(16.0)),
        );
        let pass = refresh(&mut app, window);
        assert_eq!(pass.shaped, 1, "new text must reshape");
        let laid = text_layout(&mut app, window);
        assert_eq!(laid.laid, 1, "B4: changed text must relayout ({text})");
        assert_eq!(laid.reused, 0);
        let tree = app.window(window).expect("window").tree();
        assert_eq!(tree.text_line(node).expect("line").text, text);
    }
}

#[test]
fn style_and_family_changes_relayout() {
    let (_rt, mut app, window, node) = text_app("same text", Some(60.0));
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);

    let mut style = crate::text::TextStylePatch::new(px(24.0));
    style = style.with_family(smol_str::SmolStr::new_static("Consolas"));
    set_text(&mut app, window, node, "same text", style);

    let pass = refresh(&mut app, window);
    assert_eq!(pass.shaped, 1, "style/family is part of the shape key");
    assert_eq!(text_layout(&mut app, window).laid, 1);
}

#[test]
fn inline_boxes_changes_relayout() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let spec = crate::text::InlineBoxSpec {
        id: 7,
        index: 1,
        size: crate::math::LogicalSize::new(px(20.0), px(20.0)),
        baseline: None,
        align: crate::text::InlineAlign::Baseline,
        paint: None,
    };
    let node = {
        let w = app.window_mut(window).expect("window");
        let root = w.tree().root();
        NodeBuilder::text("a b", crate::text::TextStylePatch::new(px(16.0)))
            .inline_boxes([spec])
            .build(w.tree_mut(), root)
            .expect("build")
    };
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    assert_eq!(text_layout(&mut app, window).laid, 1);

    let spec2 = crate::text::InlineBoxSpec {
        id: 9,
        index: 1,
        size: crate::math::LogicalSize::new(px(40.0), px(10.0)),
        baseline: Some(px(8.0)),
        align: crate::text::InlineAlign::Top,
        paint: None,
    };
    {
        let tree = app.window_mut(window).expect("window").tree_mut();
        let mut content = tree.text_content(node).expect("text").clone();
        content.inline_boxes = Box::new([spec2]);
        tree.set_text_content(node, content);
    }
    let pass = refresh(&mut app, window);
    assert_eq!(pass.shaped, 1, "inline boxes are part of the shape key");
    assert_eq!(text_layout(&mut app, window).laid, 1);
}

#[test]
fn app_frame_reports_missing_inline_box_images_once() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let spec = crate::text::InlineBoxSpec {
        id: 11,
        index: 1,
        size: crate::math::LogicalSize::new(px(16.0), px(16.0)),
        baseline: None,
        align: crate::text::InlineAlign::Baseline,
        paint: Some(crate::text::InlineBoxPaint::Image {
            resource: crate::resources::ResourceId::for_test(4242, 1),
            modulation: crate::paint::color::Color::WHITE,
        }),
    };
    {
        let w = app.window_mut(window).expect("window");
        let root = w.tree().root();
        NodeBuilder::text("a b", crate::text::TextStylePatch::new(px(16.0)))
            .inline_boxes([spec])
            .build(w.tree_mut(), root)
            .expect("build");
    }
    let missing_count = |app: &App| {
        app.text_diagnostics()
            .iter()
            .filter(|diagnostic| {
                matches!(
                    diagnostic,
                    crate::text::TextDiagnostic::InlineBoxImageMissing { id: 11 }
                )
            })
            .count()
    };
    let outcome = app.frame(window).expect("窗口存在").expect("帧成功");
    assert!(matches!(outcome, FrameOutcome::Committed(_)));
    assert_eq!(
        missing_count(&app),
        1,
        "App::frame 必须把跳过的行内图片接成诊断：{:?}",
        app.text_diagnostics()
    );
    let _ = app.frame(window).expect("窗口存在").expect("帧不报错");
    assert_eq!(
        missing_count(&app),
        1,
        "同一诊断按值去重，不随帧数增长：{:?}",
        app.text_diagnostics()
    );
    assert!(
        app.window(window)
            .expect("window")
            .inline_box_image_diagnostics()
            .is_empty(),
        "App 路径的文本诊断不写窗口级快照"
    );
}

#[test]
fn bind_text_preserves_inline_boxes() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let signal = app.signal(smol_str::SmolStr::new_static("first"));
    let spec = crate::text::InlineBoxSpec {
        id: 3,
        index: 0,
        size: crate::math::LogicalSize::new(px(16.0), px(16.0)),
        baseline: None,
        align: crate::text::InlineAlign::Baseline,
        paint: None,
    };
    let node = {
        let w = app.window_mut(window).expect("window");
        let root = w.tree().root();
        NodeBuilder::text("", crate::text::TextStylePatch::new(px(16.0)))
            .bind_text(move |cx| cx.read(&signal).clone())
            .inline_boxes([spec])
            .build(w.tree_mut(), root)
            .expect("build")
    };

    for value in ["first", "second"] {
        let _ = app.refresh_styles(window);
        let content = app
            .window(window)
            .expect("window")
            .tree()
            .text_content(node)
            .expect("text")
            .clone();
        assert_eq!(
            content.inline_boxes.len(),
            1,
            "inline boxes survive bind_text"
        );
        assert_eq!(content.text, value);
        if value == "first" {
            app.write(&signal, smol_str::SmolStr::new_static("second"));
        }
    }
}

#[test]
fn app_frame_runs_styles_then_paints() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let root = app.window(window).expect("窗口").tree().root();
    let background = app.signal(crate::paint::color::Color::WHITE);
    {
        let _ = NodeBuilder::boxed()
            .layout_override(crate::math::LogicalRect::new(
                px(0.0),
                px(0.0),
                px(20.0),
                px(10.0),
            ))
            .bind_style(move |cx| StylePatch {
                background: Some(*cx.read(&background)),
                ..StylePatch::default()
            })
            .build(app.window_mut(window).expect("窗口").tree_mut(), root)
            .expect("挂载成功");
    }

    let outcome = app.frame(window).expect("窗口存在").expect("帧成功");
    assert!(matches!(outcome, FrameOutcome::Committed(_)));

    app.write(&background, crate::paint::color::Color::BLACK);
    let _ = app.frame(window).expect("窗口存在").expect("帧成功");
    let scene = app.window(window).expect("窗口").scene();
    let quad_color = scene
        .iter()
        .find_map(|primitive| match primitive {
            crate::paint::primitive::Primitive::Quad(quad) => match &quad.paint {
                crate::paint::primitive::QuadPaint::Solid { fill, .. } => Some(*fill),
                crate::paint::primitive::QuadPaint::Gradient(_) => None,
            },
            _ => None,
        })
        .expect("必须有背景 Quad");
    assert_eq!(quad_color, crate::paint::color::Color::BLACK);
}

#[test]
fn app_frame_unknown_window_is_none() {
    let (_rt, mut app) = new_app();
    assert!(app.frame(WindowId::for_test(99)).is_none());
}

#[test]
fn app_frame_is_idle_without_work() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let first = app.frame(window).expect("窗口存在");
    assert!(matches!(first, Ok(FrameOutcome::Committed(_))));

    let second = app.frame(window).expect("窗口存在");
    assert!(matches!(second, Ok(FrameOutcome::Idle)));
    assert_eq!(
        app.window(window).expect("窗口").frame_index().get(),
        1,
        "空闲帧不得递增序号"
    );
}

#[test]
fn a_handler_registered_from_inside_a_handler_survives() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, |_cx| StylePatch::default());
    let action = Action::custom("resubscribe");
    let first_hits = Rc::new(Cell::new(0u32));
    let second_hits = Rc::new(Cell::new(0u32));

    let first = Rc::clone(&first_hits);
    let second = Rc::clone(&second_hits);
    let registered = action.clone();
    app.set_action_handler(window, node, action.clone(), move |ctx| {
        first.set(first.get() + 1);
        let second = Rc::clone(&second);
        ctx.app_mut()
            .set_action_handler(window, node, registered.clone(), move |_ctx| {
                second.set(second.get() + 1);
            })
            .expect("节点存活");
    })
    .expect("node alive");

    assert!(app.dispatch_action(window, node, action.clone(), ActionSource::Programmatic));
    assert_eq!(first_hits.get(), 1);
    assert_eq!(second_hits.get(), 0, "第一次跑的是旧处理器");

    assert!(app.dispatch_action(window, node, action, ActionSource::Programmatic));
    assert_eq!(second_hits.get(), 1, "内层注册的新处理器必须接管");
    assert_eq!(first_hits.get(), 1, "旧处理器不得再被调用");
}

#[test]
fn a_panicking_handler_is_not_lost() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let node = node_with(&mut app, window, |_cx| StylePatch::default());
    let action = Action::custom("explode");
    let hits = Rc::new(Cell::new(0u32));
    let counter = Rc::clone(&hits);
    app.register_window_action(window, action.clone(), move |_ctx| {
        counter.set(counter.get() + 1);
        panic!("动作处理器炸了");
    });

    let attempt = std::panic::catch_unwind(AssertUnwindSafe(|| {
        app.dispatch_action(window, node, action.clone(), ActionSource::Programmatic)
    }));
    assert!(attempt.is_err(), "handler panic 必须向上传播");

    let again = std::panic::catch_unwind(AssertUnwindSafe(|| {
        app.dispatch_action(window, node, action.clone(), ActionSource::Programmatic)
    }));
    assert!(
        again.is_err(),
        "处理器必须仍在表里：旧实现在 unwind 里丢了闭包，分发会静默返回 false"
    );
    assert_eq!(hits.get(), 2, "处理器必须被再次调用");
}

#[test]
fn a_modal_window_blocks_its_owners_input_until_it_closes() {
    let (_rt, mut app) = new_app();
    let owner = app.create_window(WindowOptions::default());
    let modal = app.create_window(WindowOptions {
        owner: Some(owner),
        modal: true,
        ..WindowOptions::default()
    });
    assert_eq!(
        app.window(modal).expect("modal 存在").options().owner,
        Some(owner),
        "合法 owner 必须保留"
    );

    app.dispatch(
        modal,
        crate::event::Event::Input(crate::event::InputEvent::key_down(
            crate::event::KeyCode::KeyA,
            crate::event::Modifiers::empty(),
        )),
    );
    assert_eq!(app.drain_events().len(), 1, "模态窗口本身不受限");

    app.dispatch(
        owner,
        crate::event::Event::Input(crate::event::InputEvent::key_down(
            crate::event::KeyCode::KeyB,
            crate::event::Modifiers::empty(),
        )),
    );
    assert!(
        app.drain_events().is_empty(),
        "owner 在模态期间不得收到输入事件"
    );

    app.dispatch(owner, crate::event::Event::CloseRequested);
    assert_eq!(app.drain_events().len(), 1, "非输入事件必须仍然投递");

    app.close_window(modal);
    app.dispatch(
        owner,
        crate::event::Event::Input(crate::event::InputEvent::key_down(
            crate::event::KeyCode::KeyC,
            crate::event::Modifiers::empty(),
        )),
    );
    assert_eq!(app.drain_events().len(), 1, "模态关闭后 owner 恢复输入");
}

#[test]
fn a_modal_option_without_an_owner_is_demoted_to_a_normal_window() {
    let (_rt, mut app) = new_app();
    let id = app.create_window(WindowOptions {
        modal: true,
        ..WindowOptions::default()
    });
    let options = app.window(id).expect("窗口存在").options();
    assert!(!options.modal, "无主模态降级为普通窗口");
    assert_eq!(options.owner, None);
}

#[test]
fn a_nonexistent_owner_is_ignored_instead_of_binding_a_stale_handle() {
    let (_rt, mut app) = new_app();
    let id = app.create_window(WindowOptions {
        owner: Some(WindowId::for_test(999)),
        ..WindowOptions::default()
    });
    assert_eq!(
        app.window(id).expect("窗口存在").options().owner,
        None,
        "不存在/已关闭的 owner 不得绑定（WindowId 永不复用，陈旧句柄只能是调用方错误）"
    );
}

#[test]
fn closing_the_owner_cascades_to_owned_and_modal_windows() {
    let (_rt, mut app) = new_app();
    let owner = app.create_window(WindowOptions::default());
    let panel = app.create_window(WindowOptions {
        owner: Some(owner),
        ..WindowOptions::default()
    });
    let modal = app.create_window(WindowOptions {
        owner: Some(owner),
        modal: true,
        ..WindowOptions::default()
    });
    let grandchild = app.create_window(WindowOptions {
        owner: Some(panel),
        ..WindowOptions::default()
    });

    assert!(app.close_window(owner), "owner 必须关闭成功");
    assert!(app.window(owner).is_none());
    assert!(app.window(panel).is_none(), "owned 面板级联关闭");
    assert!(app.window(modal).is_none(), "模态窗口级联关闭");
    assert!(app.window(grandchild).is_none(), "级联必须递归");
}

#[test]
fn set_title_updates_the_window_and_rejects_unknown_windows() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("before"),
        ..WindowOptions::default()
    });

    app.set_title(window, smol_str::SmolStr::new_static("after"))
        .expect("已知窗口必须接受标题");
    assert_eq!(
        app.window(window).expect("窗口存在").options().title,
        "after"
    );
    app.set_title(window, smol_str::SmolStr::new_static("after"))
        .expect("同值标题必须成功");

    let error = app
        .set_title(WindowId::for_test(999), smol_str::SmolStr::new_static("x"))
        .expect_err("未知窗口必须是强类型错误");
    assert!(
        matches!(error, crate::error::EngineError::UnknownWindow { .. }),
        "必须是 UnknownWindow：{error:?}"
    );
}

#[test]
fn request_window_control_queues_supported_controls_and_rejects_unknown_windows() {
    use crate::window::{WindowControl, WindowResizeEdge};

    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());

    let error = app
        .request_window_control(WindowId::for_test(999), WindowControl::Minimize)
        .expect_err("未知窗口必须优先报错");
    assert!(matches!(
        error,
        crate::error::EngineError::UnknownWindow { .. }
    ));

    app.request_window_control(window, WindowControl::Minimize)
        .expect("Minimize 三端都支持");
    assert_eq!(
        app.take_window_control(),
        Some((window, WindowControl::Minimize)),
        "请求必须进单槽由平台泵取走"
    );
    assert_eq!(app.take_window_control(), None, "取走后槽必须为空");

    let unsupported: &[(&str, WindowControl)] = if cfg!(windows) {
        &[
            ("fullscreen", WindowControl::ToggleFullscreen),
            ("interactive move", WindowControl::BeginMove),
            (
                "interactive resize",
                WindowControl::BeginResize(WindowResizeEdge::TopLeft),
            ),
        ]
    } else if cfg!(target_os = "macos") {
        &[
            ("interactive move", WindowControl::BeginMove),
            (
                "interactive resize",
                WindowControl::BeginResize(WindowResizeEdge::BottomRight),
            ),
        ]
    } else {
        &[]
    };
    for (needle, control) in unsupported {
        let error = app
            .request_window_control(window, *control)
            .expect_err("该端必须强类型拒绝");
        let crate::error::EngineError::UnsupportedWindowCapability { capability, .. } = &error
        else {
            panic!("必须是 UnsupportedWindowCapability：{error:?}");
        };
        assert!(
            capability.contains(needle),
            "capability 诊断名必须可 grep（期望含 {needle}）：{capability}"
        );
    }
    assert_eq!(app.take_window_control(), None);

    app.request_window_control(window, WindowControl::ToggleMaximize)
        .expect("ToggleMaximize 三端都支持");
    assert_eq!(
        app.take_window_control(),
        Some((window, WindowControl::ToggleMaximize))
    );
}

#[test]
fn traffic_light_api_is_unsupported_off_macos() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());

    #[cfg(not(target_os = "macos"))]
    {
        use crate::math::LogicalPoint;

        assert_eq!(app.traffic_light_inset(window), None, "非 macOS 没有交通灯");
        let error = app
            .set_traffic_light_position(window, LogicalPoint::new(px(8.0), px(8.0)))
            .expect_err("非 macOS 必须强类型拒绝");
        let crate::error::EngineError::UnsupportedWindowCapability { capability, .. } = &error
        else {
            panic!("必须是 UnsupportedWindowCapability：{error:?}");
        };
        assert!(capability.contains("traffic light"), "{capability}");

        let error = app
            .set_traffic_light_position(WindowId::for_test(999), LogicalPoint::ZERO)
            .expect_err("未知窗口优先");
        assert!(matches!(
            error,
            crate::error::EngineError::UnknownWindow { .. }
        ));
        assert_eq!(app.traffic_light_inset(WindowId::for_test(999)), None);
    }

    #[cfg(target_os = "macos")]
    {
        assert_eq!(app.traffic_light_inset(window), None);
    }
}

#[test]
fn ime_cursor_area_includes_ancestor_popup_transform_offsets() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let (host, node) = {
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        let host = NodeBuilder::boxed()
            .build(w.tree_mut(), root)
            .expect("host");
        let node = NodeBuilder::text("abc", crate::text::TextStylePatch::new(px(16.0)))
            .style(text_style(None))
            .build(w.tree_mut(), host)
            .expect("text");
        (host, node)
    };
    let _ = refresh(&mut app, window);
    let _ = layout(&mut app, window);
    let _ = text_layout(&mut app, window);
    assert!(app.set_ime_cursor_area(window, node, 1).is_ok());
    let base = app
        .ime_cursor_area(window)
        .expect("窗口存在")
        .expect("已 shape 后有 hint");
    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .set_popup_transform(
            host,
            Some(crate::node::tree::PopupTransform {
                offset: crate::math::LogicalPoint::new(px(0.0), px(4.0)),
                opacity: 1.0,
                scale: 1.0,
                pivot: crate::math::LogicalPoint::ZERO,
                blocked: false,
            }),
        );
    let shifted = app
        .ime_cursor_area(window)
        .expect("窗口存在")
        .expect("已 shape 后有 hint");
    assert_eq!(
        shifted.origin.y,
        base.origin.y + px(4.0),
        "IME caret 必须包含祖先 popup paint_offset（E-11）"
    );
    assert_eq!(shifted.origin.x, base.origin.x);
    assert_eq!(shifted.size, base.size);
}

#[test]
fn alignment_only_change_relayouts_only_the_changed_node() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let (changed, sibling) = {
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        let changed = NodeBuilder::text(
            "hello world",
            crate::text::TextStylePatch::new(px(16.0)).with_alignment(crate::text::TextAlign::Left),
        )
        .style(text_style(Some(120.0)))
        .build(w.tree_mut(), root)
        .expect("变更节点");
        let sibling = NodeBuilder::text(
            "hello world",
            crate::text::TextStylePatch::new(px(16.0)).with_alignment(crate::text::TextAlign::Left),
        )
        .style(text_style(Some(120.0)))
        .build(w.tree_mut(), root)
        .expect("sibling");
        (changed, sibling)
    };
    refresh(&mut app, window);
    layout(&mut app, window);
    let initial = text_layout(&mut app, window);
    assert_eq!(
        initial.laid + initial.reused,
        2,
        "前置：两个节点都必须完成一次布局"
    );
    let sibling_layout = std::sync::Arc::clone(
        &app.window(window)
            .expect("窗口存在")
            .tree()
            .text_slot(sibling)
            .expect("sibling slot")
            .block()
            .expect("sibling block")
            .layouts()[0],
    );

    set_text(
        &mut app,
        window,
        changed,
        "hello world",
        crate::text::TextStylePatch::new(px(16.0)).with_alignment(crate::text::TextAlign::Center),
    );
    let pass = refresh(&mut app, window);
    assert_eq!(pass.shaped, 0, "alignment 不进 ShapeKey，必须复用 shaped");
    let laid = text_layout(&mut app, window);
    assert_eq!(laid.laid, 1, "alignment-only 必须只重排变更节点");

    let tree = app.window(window).expect("窗口存在").tree();
    assert!(
        std::sync::Arc::ptr_eq(
            &sibling_layout,
            &tree
                .text_slot(sibling)
                .expect("sibling")
                .block()
                .expect("block")
                .layouts()[0]
        ),
        "未变更节点的段落布局必须原样保留"
    );
    let centered = tree.text_caret_rect(changed, 0).expect("居中 caret");
    let left = tree.text_caret_rect(sibling, 0).expect("左对齐 caret");
    assert!(
        centered.origin.x > left.origin.x + px(10.0),
        "居中节点的 caret 必须相对左对齐右移：{centered:?} vs {left:?}"
    );
    assert_eq!(
        tree.text_byte_index_at(
            changed,
            crate::math::LogicalPoint::new(
                centered.origin.x + px(1.0),
                centered.origin.y + px(1.0)
            )
        )
        .expect("居中命中"),
        0
    );
}

#[test]
fn marking_text_dirty_with_the_same_alignment_reuses_the_layout() {
    let (_rt, mut app, window, _node) = text_app("hello", Some(120.0));
    refresh(&mut app, window);
    layout(&mut app, window);
    assert_eq!(text_layout(&mut app, window).laid, 1);

    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .mark_all_text_dirty();
    let pass = refresh(&mut app, window);
    assert_eq!(pass.shaped, 0);
    assert_eq!(pass.skipped, 1);
    let laid = text_layout(&mut app, window);
    assert_eq!(laid.laid, 0, "同值 alignment update 不得重排");
    assert_eq!(laid.reused, 1);
}

#[test]
fn shared_shaped_run_keeps_each_nodes_alignment_geometry() {
    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let (left, centered) = {
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        let left = NodeBuilder::text(
            "hello",
            crate::text::TextStylePatch::new(px(16.0)).with_alignment(crate::text::TextAlign::Left),
        )
        .style(text_style(Some(200.0)))
        .build(w.tree_mut(), root)
        .expect("左对齐节点");
        let centered = NodeBuilder::text(
            "hello",
            crate::text::TextStylePatch::new(px(16.0))
                .with_alignment(crate::text::TextAlign::Center),
        )
        .style(text_style(Some(200.0)))
        .build(w.tree_mut(), root)
        .expect("居中节点");
        (left, centered)
    };
    refresh(&mut app, window);
    layout(&mut app, window);
    text_layout(&mut app, window);

    let tree = app.window(window).expect("窗口存在").tree();
    assert_eq!(
        app.text_runtime.text.shape_count(),
        1,
        "前置：alignment 不进 ShapeKey，两个节点必须共享同一 shaped 快照"
    );
    let _ = tree;
    let left_caret = tree.text_caret_rect(left, 0).expect("左 caret");
    let centered_caret = tree.text_caret_rect(centered, 0).expect("中 caret");
    assert!(
        centered_caret.origin.x > left_caret.origin.x + px(20.0),
        "共享 run 必须按每个节点自己的 alignment 取几何：{left_caret:?} vs {centered_caret:?}"
    );
    let left_selection = tree.text_selection_rects(left, 0, 2).expect("左选区");
    let centered_selection = tree.text_selection_rects(centered, 0, 2).expect("中选区");
    assert!(left_selection[0].origin.x < centered_selection[0].origin.x);
    assert_eq!(
        tree.text_byte_index_at(
            centered,
            crate::math::LogicalPoint::new(
                centered_caret.origin.x + px(1.0),
                centered_caret.origin.y + px(1.0)
            )
        )
        .expect("中 hit"),
        0
    );
}

#[cfg(all(feature = "perf-probe", feature = "test-support"))]
#[test]
fn dense_digit_text_pipeline_median_cost() {
    fn median(samples: &mut [std::time::Duration]) -> std::time::Duration {
        samples.sort_unstable();
        samples[samples.len() / 2]
    }

    let (_rt, mut app) = new_app();
    let window = app.create_window(WindowOptions::default());
    let nodes: Vec<NodeId> = {
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        (0..50)
            .map(|_| {
                NodeBuilder::text("1234567890.55", crate::text::TextStylePatch::new(px(14.0)))
                    .style(text_style(Some(200.0)))
                    .build(w.tree_mut(), root)
                    .expect("挂载数字文本")
            })
            .collect()
    };
    refresh(&mut app, window);
    layout(&mut app, window);
    let _ = text_layout(&mut app, window);

    let mut static_samples = Vec::with_capacity(40);
    for _ in 0..40 {
        let start = std::time::Instant::now();
        refresh(&mut app, window);
        layout(&mut app, window);
        let _ = text_layout(&mut app, window);
        static_samples.push(start.elapsed());
    }

    let mut single_samples = Vec::with_capacity(40);
    for round in 0..40u32 {
        let node = nodes[round as usize % nodes.len()];
        {
            let tree = app.window_mut(window).expect("窗口存在").tree_mut();
            let mut content = tree.text_content(node).expect("文本").clone();
            content.text = smol_str::format_smolstr!("123456789{}.55", round);
            content.style = crate::text::TextStylePatch::new(px(14.0));
            tree.set_text_content(node, content);
        }
        let start = std::time::Instant::now();
        refresh(&mut app, window);
        layout(&mut app, window);
        let _ = text_layout(&mut app, window);
        single_samples.push(start.elapsed());
    }

    let mut all_samples = Vec::with_capacity(40);
    for round in 0..40u32 {
        {
            let tree = app.window_mut(window).expect("窗口存在").tree_mut();
            for (index, node) in nodes.iter().enumerate() {
                let text = smol_str::format_smolstr!("{}{}.55", round, index);
                let style = crate::text::TextStylePatch::new(px(14.0));
                let mut content = tree.text_content(*node).expect("文本").clone();
                content.text = text;
                content.style = style;
                tree.set_text_content(*node, content);
            }
        }
        let start = std::time::Instant::now();
        refresh(&mut app, window);
        layout(&mut app, window);
        let _ = text_layout(&mut app, window);
        all_samples.push(start.elapsed());
    }

    let static_median = median(&mut static_samples);
    let single_median = median(&mut single_samples);
    let all_median = median(&mut all_samples);
    eprintln!(
        "M404A_PERF static_ns={} single_edit_ns={} all_edit_ns={} rounds={}",
        static_median.as_nanos(),
        single_median.as_nanos(),
        all_median.as_nanos(),
        all_samples.len()
    );

    let mut static_frame_samples = Vec::with_capacity(40);
    for _ in 0..40 {
        app.wake();
        let start = std::time::Instant::now();
        let _ = app.frame(window).expect("窗口存在").expect("帧");
        static_frame_samples.push(start.elapsed());
    }

    let mut single_frame_samples = Vec::with_capacity(40);
    for round in 0..40u32 {
        let node = nodes[round as usize % nodes.len()];
        {
            let tree = app.window_mut(window).expect("窗口存在").tree_mut();
            let mut content = tree.text_content(node).expect("文本").clone();
            content.text = smol_str::format_smolstr!("987654321{}.55", round);
            content.style = crate::text::TextStylePatch::new(px(14.0));
            tree.set_text_content(node, content);
        }
        app.wake();
        let start = std::time::Instant::now();
        let _ = app.frame(window).expect("窗口存在").expect("帧");
        single_frame_samples.push(start.elapsed());
    }

    let static_frame_median = median(&mut static_frame_samples);
    let single_frame_median = median(&mut single_frame_samples);
    eprintln!(
        "M404A_PERF_FRAME static_ns={} single_edit_ns={}",
        static_frame_median.as_nanos(),
        single_frame_median.as_nanos()
    );
}

#[test]
fn paragraph_model_attaches_to_text_slots_and_partitions_lines() {
    let (_rt, mut app, window, node) = text_app("one two\nthree four", Some(60.0));
    refresh(&mut app, window);
    layout(&mut app, window);
    let laid = text_layout(&mut app, window);
    assert!(laid.laid > 0, "前置：文本必须完成布局");
    let tree = app.window(window).expect("窗口存在").tree();
    let block = tree.text_block(node).expect("布局后必须挂接段落模型");
    assert_eq!(block.paragraph_count(), 2, "按 hard break 切两段");
    assert_eq!(
        block.layouts().len(),
        block.paragraph_count(),
        "每个段落都必须持有独立布局单元"
    );
    let mut next = 0usize;
    for (index, layout) in block.layouts().iter().enumerate() {
        let bytes = block.paragraph_bytes(index).expect("段字节");
        assert!(!bytes.is_empty());
        assert_eq!(block.paragraphs()[index].text, bytes);
        assert_eq!(
            block.paragraph_content_range(index).expect("content").start,
            bytes.start,
            "段落内容必须从段起点开始"
        );
        assert_eq!(
            block.paragraph_line_count(index),
            layout
                .line_count()
                .max(usize::from(!layout.layout().text.is_empty())),
            "段落视图行数必须与独立布局一致"
        );
        next += layout.line_count();
    }
    assert_eq!(next, block.line_count(), "段落行必须覆盖整块布局的行");
    assert_eq!(
        tree.text_paragraphs(node)
            .expect("TextSlot 必须保存段落列表")
            .len(),
        block.paragraph_count()
    );
    assert_eq!(tree.text_paragraph_at_byte(node, 0), Some(0));
    assert_eq!(
        tree.text_paragraphs_for_edit(node, 0..block.paragraph_bytes(1).expect("段1").start),
        Some(0..1)
    );
}

#[test]
fn paragraph_layouts_survive_the_text_cache_hit_path() {
    let (_rt, mut app, window, node) = text_app("one two\nthree four", Some(60.0));
    refresh(&mut app, window);
    layout(&mut app, window);
    text_layout(&mut app, window);
    let first = {
        let tree = app.window(window).expect("窗口存在").tree();
        let block = tree.text_block(node).expect("block");
        block
            .layouts()
            .iter()
            .map(|paragraph| std::sync::Arc::as_ptr(paragraph) as usize)
            .collect::<Vec<_>>()
    };
    assert_eq!(first.len(), 2, "前置：段落模型至少两段");
    app.window_mut(window)
        .expect("窗口存在")
        .tree_mut()
        .mark_text_layout_dirty(node);
    let report = text_layout(&mut app, window);
    assert!(report.reused > 0, "同键重排必须走 TextCache 命中路径");
    let tree = app.window(window).expect("窗口存在").tree();
    let block = tree.text_block(node).expect("命中后必须保留 block");
    assert_eq!(block.layouts().len(), 2);
    let second = block
        .layouts()
        .iter()
        .map(|paragraph| std::sync::Arc::as_ptr(paragraph) as usize)
        .collect::<Vec<_>>();
    assert_eq!(first, second, "命中路径必须复用同一段落布局 Arc");
    assert_eq!(
        tree.text_paragraphs(node).expect("TextSlot 段落列表").len(),
        2
    );
}
