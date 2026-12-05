use super::App;
use crate::{
    error::EngineError,
    math::{LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, dirty::DirtyFlags, id::NodeId},
    paint::{
        color::Color,
        style::{PaintSpec, Style, StylePatch},
        style_builder::StyleBuilder,
    },
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn setup() -> (tokio::runtime::Runtime, App, WindowId) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    let mut app = App::new(rt.handle().clone());
    let window = app.create_window(WindowOptions {
        title: "r01-16".into(),
        size: LogicalSize::new(px(400.0), px(300.0)),
        ..WindowOptions::default()
    });
    (rt, app, window)
}

fn frame(app: &mut App, window: WindowId) {
    app.frame(window)
        .expect("window exists")
        .expect("frame succeeds");
}

fn paint() -> PaintSpec {
    PaintSpec {
        background: Color::from_rgba8([40, 120, 200, 255]),
        ..PaintSpec::default()
    }
}

fn positioned(rect: LogicalRect) -> Style {
    let mut style = StyleBuilder::new()
        .absolute()
        .size(rect.size.width, rect.size.height)
        .build();
    style.inset(
        taffy::style::LengthPercentageAuto::length(rect.origin.y.value()),
        taffy::style::LengthPercentageAuto::length(0.0),
        taffy::style::LengthPercentageAuto::length(0.0),
        taffy::style::LengthPercentageAuto::length(rect.origin.x.value()),
    );
    style
}

fn mount(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    NodeBuilder::boxed()
        .style(positioned(rect))
        .paint(paint())
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount")
}

fn dirty(app: &App, window: WindowId, node: NodeId) -> DirtyFlags {
    app.window(window)
        .expect("window")
        .tree()
        .get(node)
        .expect("node alive")
        .dirty()
}

struct Fixture {
    root: NodeId,
    panel: NodeId,
    node: NodeId,
    child_a: NodeId,
    child_b: NodeId,
    sibling: NodeId,
}

fn fixture(app: &mut App, window: WindowId) -> Fixture {
    let root = app.window(window).expect("window").tree().root();
    let panel = mount(
        app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(200.0)),
    );
    let node = mount(
        app,
        window,
        panel,
        LogicalRect::new(px(10.0), px(10.0), px(80.0), px(80.0)),
    );
    let child_a = mount(
        app,
        window,
        node,
        LogicalRect::new(px(12.0), px(12.0), px(20.0), px(20.0)),
    );
    let child_b = mount(
        app,
        window,
        node,
        LogicalRect::new(px(40.0), px(40.0), px(20.0), px(20.0)),
    );
    let sibling = mount(
        app,
        window,
        panel,
        LogicalRect::new(px(120.0), px(10.0), px(40.0), px(40.0)),
    );
    Fixture {
        root,
        panel,
        node,
        child_a,
        child_b,
        sibling,
    }
}

fn warm(app: &mut App, window: WindowId) -> Fixture {
    let fixture = fixture(app, window);
    frame(app, window);
    let _ = app.take_wake_request();
    fixture
}

#[test]
fn node_repaint_marks_only_the_subtree_and_requests_one_frame() {
    let (_rt, mut app, window) = setup();
    let Fixture {
        root,
        panel,
        node,
        child_a,
        child_b,
        sibling,
    } = warm(&mut app, window);
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .paint_cache(panel),
        "前置条件：暖帧后祖先可复用"
    );

    let requests = app.frame_requests();
    assert!(
        app.request_node_repaint(window, node).expect("repaint"),
        "可见子树的请求必须产生帧"
    );
    assert_eq!(app.frame_requests(), requests + 1, "只唤醒一次");
    assert!(app.take_wake_request(), "必须置帧请求位");

    for subtree in [node, child_a, child_b] {
        let flags = dirty(&app, window, subtree);
        assert!(flags.contains(DirtyFlags::PAINT), "子树节点必须标 PAINT");
        assert!(
            !app.window(window)
                .expect("window")
                .tree()
                .paint_cache(subtree),
            "子树节点的 chunk 必须失效"
        );
    }
    for outside in [root, panel, sibling] {
        let flags = dirty(&app, window, outside);
        assert!(
            !flags.contains(DirtyFlags::PAINT),
            "子树外的节点不得被标 PAINT（祖先链只做可见性校验）"
        );
        assert!(
            app.window(window)
                .expect("window")
                .tree()
                .paint_cache(outside),
            "子树外的节点 chunk 必须仍可复用"
        );
    }
}

#[cfg(feature = "test-support")]
#[test]
fn node_repaint_rebuilds_only_subtree_chunks_and_stays_within_the_node() {
    let (_rt, mut app, window) = setup();
    let Fixture {
        node,
        child_a,
        child_b,
        ..
    } = warm(&mut app, window);

    assert!(app.request_node_repaint(window, node).expect("repaint"));
    frame(&mut app, window);

    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("commit 帧必须有记录");
    assert_eq!(
        record.dirty_nodes,
        vec![node, child_a, child_b],
        "只重建子树的 chunk（DFS 序）"
    );
    assert_eq!(record.stats.painted_chunks, 3, "重建 3 条 chunk");
    assert!(!record.damage_full, "节点级重绘不得退化成整窗");
    assert_eq!(
        record.damage,
        vec![crate::math::DeviceRect::new(
            crate::math::dp(9),
            crate::math::dp(9),
            crate::math::dp(91),
            crate::math::dp(91),
        )],
        "damage = node 盒 (10,10,80,80) + 1 px AA 外扩"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn shrinking_text_damage_covers_the_old_glyphs_outside_the_node_box() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let node = {
        let w = app.window_mut(window).expect("window");
        NodeBuilder::text(
            "WWWWWWWWWWWWWW",
            crate::text::TextStylePatch::new(px(16.0)).with_wrap(crate::text::TextWrap::NoWrap),
        )
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(60.0),
            px(20.0),
        )))
        .build(w.tree_mut(), root)
        .expect("文本挂载成功")
    };
    frame(&mut app, window);
    let old_bounds = {
        let tree = app.window(window).expect("window").tree();
        let target = tree.get(node).expect("node");
        let origin = target.layout().bounds.origin;
        let content = tree.content_offset(node);
        let line = tree.text_line(node).expect("首帧必须已经 shape");
        let scale = line.scale;
        let mut bounds = LogicalRect::default();
        for run in line.glyph_runs() {
            for glyph in run.positioned_glyphs(scale) {
                bounds = bounds.union(LogicalRect::from_origin_size(
                    crate::math::LogicalPoint::new(
                        origin.x + content.x + glyph.position.x,
                        origin.y + content.y + glyph.position.y,
                    ),
                    glyph.size,
                ));
            }
        }
        bounds
    };
    let node_bounds = app
        .window(window)
        .expect("window")
        .tree()
        .get(node)
        .expect("node")
        .layout()
        .bounds;
    assert!(
        old_bounds.origin.x + old_bounds.size.width > node_bounds.origin.x + 100.0,
        "前置条件：14 个 W 必须显著溢出 60 px 节点盒（旧字形 {old_bounds:?}）"
    );

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_text_content(
            node,
            crate::text::TextContent::new(
                "i",
                crate::text::TextStylePatch::new(px(16.0)).with_wrap(crate::text::TextWrap::NoWrap),
            ),
        );
    assert!(
        app.request_node_repaint(window, node).expect("repaint"),
        "内容变更必须请求一帧"
    );
    frame(&mut app, window);

    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("commit 帧必须有记录");
    assert!(!record.damage_full, "内容收缩不得退化成整窗 damage");
    let last_pixel_x = (old_bounds.origin.x + old_bounds.size.width - 1.0)
        .value()
        .floor() as i32;
    let sample_y = (old_bounds.origin.y + old_bounds.size.height / 2.0)
        .value()
        .floor() as i32;
    assert!(
        record.damage.iter().any(|rect| {
            rect.x0 <= last_pixel_x
                && rect.x1 > last_pixel_x
                && rect.y0 <= sample_y
                && rect.y1 > sample_y
        }),
        "damage 必须覆盖旧字形的溢出部分（旧字形右端 x≈{last_pixel_x}, y={sample_y}）；\
         旧实现只覆盖节点盒 ⇒ 残影。damage={:?}",
        record.damage
    );
}

#[test]
fn node_repaint_under_a_hidden_ancestor_is_a_noop() {
    let (_rt, mut app, window) = setup();
    let Fixture { panel, node, .. } = warm(&mut app, window);
    let _ = app.take_wake_request();

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch(
            panel,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
    let _ = app.take_wake_request();

    assert!(
        !app.request_node_repaint(window, node).expect("repaint"),
        "祖先不可见 ⇒ 子树不绘制，不产生帧"
    );
    assert!(
        !app.take_wake_request(),
        "不可见子树的请求不得唤醒平台（点不亮的像素不该出帧）"
    );
    assert!(
        !dirty(&app, window, node).contains(DirtyFlags::PAINT),
        "不可见子树不得被标脏"
    );
}

#[test]
fn node_repaint_reports_stale_node_and_unknown_window() {
    let (_rt, mut app, window) = setup();
    let other = app.create_window(WindowOptions {
        title: "other".into(),
        size: LogicalSize::new(px(100.0), px(100.0)),
        ..WindowOptions::default()
    });
    let other_root = app.window(other).expect("window").tree().root();
    let foreign = mount(
        &mut app,
        other,
        other_root,
        LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
    );

    assert!(matches!(
        app.request_node_repaint(window, foreign),
        Err(EngineError::StaleNode { node }) if node == foreign
    ));

    assert!(app.close_window(window));
    assert!(matches!(
        app.request_frame(window),
        Err(EngineError::UnknownWindow { window: closed }) if closed == window
    ));
    assert!(matches!(
        app.request_repaint(window, LogicalRect::new(px(0.0), px(0.0), px(1.0), px(1.0))),
        Err(EngineError::UnknownWindow { window: closed }) if closed == window
    ));
    assert!(matches!(
        app.request_node_repaint(window, foreign),
        Err(EngineError::UnknownWindow { window: closed }) if closed == window
    ));
}

#[cfg(feature = "test-support")]
#[test]
fn request_frame_without_dirty_work_is_an_idle_frame() {
    let (_rt, mut app, window) = setup();
    let _ = warm(&mut app, window);
    let before = app.window(window).expect("window").frame_index().get();

    app.request_frame(window).expect("frame request");
    assert!(app.take_wake_request(), "request_frame 必须唤醒调度");
    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Idle),
        "无脏位时 request_frame 必须收敛为空闲帧（实际 {outcome:?}）"
    );
    assert_eq!(
        app.window(window).expect("window").frame_index().get(),
        before,
        "空闲帧不得推进 FrameIndex"
    );
    assert!(!app.take_wake_request(), "空闲帧后不得残留唤醒（否则空转）");
}

#[cfg(feature = "test-support")]
#[test]
fn request_repaint_paints_only_the_requested_damage() {
    let (_rt, mut app, window) = setup();
    let _ = warm(&mut app, window);
    let before = app.window(window).expect("window").frame_index().get();
    let requested = LogicalRect::new(px(12.0), px(16.0), px(40.0), px(24.0));

    app.request_repaint(window, requested).expect("repaint");
    assert!(app.take_wake_request(), "显式脏区必须唤醒调度");
    frame(&mut app, window);

    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("记录帧");
    assert!(!record.damage_full, "显式脏区不得退化成整窗");
    assert!(
        record.dirty_nodes.is_empty(),
        "无节点脏位时只按显式区域发布 damage（实际 {:?}）",
        record.dirty_nodes
    );
    let requested_device = window_device_rect(&app, window, requested);
    assert_eq!(
        record.damage,
        vec![damage_with_aa_bleed(requested_device)],
        "damage 必须精确等于 request_repaint 的请求区域 + 1px AA 外扩"
    );
    assert!(
        app.window(window).expect("window").frame_index().get() > before,
        "显式区域重绘必须提交（推进 FrameIndex）"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn request_repaint_ignores_empty_and_non_finite_damage_and_clips_out_of_bounds() {
    let (_rt, mut app, window) = setup();
    let _ = warm(&mut app, window);
    let requests = app.frame_requests();

    app.request_repaint(
        window,
        LogicalRect::new(px(10.0), px(10.0), px(0.0), px(20.0)),
    )
    .expect("empty damage");
    app.request_repaint(
        window,
        LogicalRect::new(px(f32::NAN), px(0.0), px(10.0), px(10.0)),
    )
    .expect("nan damage");
    assert_eq!(
        app.frame_requests(),
        requests,
        "空区域与 NaN 区域必须被忽略（不产生唤醒）"
    );
    assert!(!app.take_wake_request(), "被忽略的 damage 不得唤醒调度");

    let clipped = LogicalRect::new(px(-20.0), px(-20.0), px(100.0), px(100.0));
    app.request_repaint(window, clipped)
        .expect("clipped damage");
    assert!(app.take_wake_request(), "越界区域仍须唤醒一帧");
    frame(&mut app, window);
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("记录帧");
    assert!(!record.damage_full, "越界区域不得退化成整窗");
    let expected = LogicalRect::new(px(0.0), px(0.0), px(80.0), px(80.0));
    assert_eq!(
        record.damage,
        vec![damage_with_aa_bleed(window_device_rect(
            &app, window, expected
        ))],
        "越界区域必须裁剪到窗口边界（damage 仅多 1px AA 外扩）"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn request_frame_is_per_window_and_consumed_by_its_own_window() {
    let (_rt, mut app, window) = setup();
    let _ = warm(&mut app, window);
    let second = app.create_window(WindowOptions {
        title: "second".into(),
        size: LogicalSize::new(px(320.0), px(240.0)),
        ..WindowOptions::default()
    });
    frame(&mut app, second);

    app.request_frame(window).expect("frame request");
    assert!(
        app.window(window).expect("window").frame_requested(),
        "请求窗口必须置 want-frame"
    );
    assert!(
        !app.window(second).expect("second").frame_requested(),
        "其他窗口不得被连带置帧请求（防空转）"
    );
    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(matches!(outcome, FrameOutcome::Idle));
    assert!(
        !app.window(window).expect("window").frame_requested(),
        "帧处理后必须消费 want-frame 位"
    );
    assert!(
        !app.window(second).expect("second").frame_requested(),
        "第二窗口仍未请求帧"
    );
    let outcome = app.frame(second).expect("second").expect("frame");
    assert!(matches!(outcome, FrameOutcome::Idle), "第二窗口空闲");
}

#[cfg(feature = "test-support")]
fn damage_with_aa_bleed(rect: crate::math::DeviceRect) -> crate::math::DeviceRect {
    crate::math::DeviceRect::from_edges(
        crate::math::dp(rect.x0.value() - 1),
        crate::math::dp(rect.y0.value() - 1),
        crate::math::dp(rect.x1.value() + 1),
        crate::math::dp(rect.y1.value() + 1),
    )
}

#[cfg(feature = "test-support")]
fn window_device_rect(app: &App, window: WindowId, rect: LogicalRect) -> crate::math::DeviceRect {
    app.window(window)
        .expect("window")
        .scale()
        .to_covering_device_rect(rect)
}

#[cfg(feature = "test-support")]
#[test]
fn batched_node_repaints_merge_into_one_wakeup() {
    let (_rt, mut app, window) = setup();
    let Fixture {
        node,
        sibling,
        child_a,
        child_b,
        ..
    } = warm(&mut app, window);
    let requests = app.frame_requests();

    app.batch(|app| {
        assert!(app.request_node_repaint(window, node).expect("repaint"));
        assert!(app.request_node_repaint(window, sibling).expect("repaint"));
        assert!(app.request_node_repaint(window, child_a).expect("repaint"));
    });

    assert_eq!(
        app.frame_requests(),
        requests + 1,
        "批处理内的多次节点重绘只唤醒一次"
    );
    frame(&mut app, window);
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("commit 帧必须有记录");
    assert_eq!(
        record.dirty_nodes,
        vec![node, child_a, child_b, sibling],
        "两棵被请求子树的 chunk 在同一帧按 DFS 序重建"
    );
}

#[test]
fn hiding_an_ancestor_repaints_and_damages_the_previous_subtree() {
    let (_rt, mut app, window) = setup();
    let Fixture { panel, node, .. } = warm(&mut app, window);
    let _ = app.take_wake_request();
    {
        let tree = app.window_mut(window).expect("window").tree_mut();
        assert!(tree.set_style_patch(
            panel,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        ));
        assert!(tree.has_paint_work(), "visible 变化必须进入 paint 结构处理");
    }
    assert!(
        dirty(&app, window, panel).contains(DirtyFlags::PAINT),
        "隐藏节点自身必须标 PAINT"
    );
    frame(&mut app, window);
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("可见性变化必须提交一帧");
    assert!(record.rendered);
    assert!(
        record.damage_full || !record.damage.is_empty(),
        "隐藏前的旧像素必须进入 damage（否则残影）：{:?}",
        record.damage
    );
    assert!(
        record
            .frame
            .as_ref()
            .is_none_or(|frame| frame.quads.iter().all(|quad| quad.node != node)),
        "隐藏子树不得再产出图元"
    );
}

#[test]
fn pointer_events_change_produces_no_paint_work_and_no_damage() {
    let (_rt, mut app, window) = setup();
    let Fixture { panel, node, .. } = warm(&mut app, window);
    let _ = app.take_wake_request();
    {
        let tree = app.window_mut(window).expect("window").tree_mut();
        assert!(tree.set_style_patch(
            panel,
            StylePatch {
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        ));
        assert!(
            !tree.has_paint_work(),
            "pointer_events 不影响像素，damage 必须为 0"
        );
        assert!(!tree.effective_pointer_events(node));
    }
    assert!(!app.take_wake_request(), "damage 为 0 时不得请求平台帧");
    let point = crate::math::LogicalPoint::new(px(20.0), px(20.0));
    assert!(
        crate::layout::hit_test::hit_test(app.window(window).expect("window").tree(), point)
            .is_none_or(|hit| hit.node != node),
        "pointer_events=false 的子树不再参与命中路由"
    );
}

fn shadowed_paint() -> PaintSpec {
    PaintSpec {
        background: Color::from_rgba8([40, 120, 200, 255]),
        shadows: crate::paint::style::Shadows::from(crate::paint::style::ShadowSpec {
            offset: crate::math::LogicalPoint::new(px(0.0), px(4.0)),
            blur: px(6.0),
            spread: px(0.0),
            color: Color::BLACK,
        }),
        ..PaintSpec::default()
    }
}

fn mount_overlaid(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
    paint: PaintSpec,
) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(rect)
        .paint(paint)
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount")
}

fn chunk_state(
    app: &App,
    window: WindowId,
    node: NodeId,
) -> Option<(
    crate::paint::scene::ChunkId,
    std::sync::Arc<[crate::paint::primitive::Primitive]>,
)> {
    let target = app.window(window).expect("window");
    let chunk = target.tree().chunk_of(node)?;
    let version = target.scene().chunk_payload(chunk)?;
    Some((chunk, version))
}

fn moved_layout_rect(index: usize, row_offset: f32) -> LogicalRect {
    let column = (index % 8) as f32;
    let row = (index / 8) as f32;
    LogicalRect::new(
        px(column * 20.0),
        px(row * 20.0 + row_offset),
        px(16.0),
        px(16.0),
    )
}

fn damage_covers(record: &crate::test_support::record::FrameRecord, rect: LogicalRect) -> bool {
    let x = rect.origin.x.value() as i32 + 1;
    let y = rect.origin.y.value() as i32 + 1;
    record.damage.iter().any(|damage| {
        damage.x0.value() <= x
            && x < damage.x1.value()
            && damage.y0.value() <= y
            && y < damage.y1.value()
    })
}

#[cfg(feature = "test-support")]
#[test]
fn a_position_only_move_updates_the_transform_palette_instead_of_re_emitting() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let nodes: Vec<NodeId> = (0..64)
        .map(|index| {
            mount_overlaid(
                &mut app,
                window,
                root,
                moved_layout_rect(index, 0.0),
                paint(),
            )
        })
        .collect();
    frame(&mut app, window);
    let first = app
        .window(window)
        .expect("window")
        .record()
        .expect("record")
        .stats;
    assert_eq!(first.painted_chunks, 64, "首帧必须发射 64 条 chunk");
    let before: Vec<
        Option<(
            crate::paint::scene::ChunkId,
            std::sync::Arc<[crate::paint::primitive::Primitive]>,
        )>,
    > = nodes
        .iter()
        .map(|node| chunk_state(&app, window, *node))
        .collect();
    let translates_before: Vec<Option<crate::math::LogicalPoint>> = before
        .iter()
        .map(|state| {
            let (chunk, _) = state.as_ref().expect("chunk");
            let chunk = *chunk;
            let target = app.window(window).expect("window");
            let index = target.scene().chunk_translate(chunk);
            target.tree().chains().translate_at(index)
        })
        .collect();
    assert!(
        translates_before.iter().all(Option::is_some),
        "Quad-only chunk 必须把位置外提到 TransformPalette"
    );

    for node in nodes.iter().copied() {
        let index = nodes
            .iter()
            .position(|candidate| *candidate == node)
            .unwrap_or(0);
        let moved = moved_layout_rect(index, 120.0);
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_layout_override(node, Some(crate::layout::LayoutOverride::new(moved)))
            .expect("move");
    }
    frame(&mut app, window);
    let target = app.window(window).expect("window");
    let record = target.record().expect("record");
    assert_eq!(
        record.stats.painted_chunks, 0,
        "仅位置变化不得重发射任何 chunk"
    );
    assert!(!record.damage.is_empty(), "移动必须产生旧∪新 damage");
    for (position, node) in nodes.iter().copied().enumerate() {
        let after = chunk_state(&app, window, node).expect("chunk");
        assert_eq!(
            before[position].as_ref().expect("chunk").1,
            after.1,
            "chunk 内容版本不得前进"
        );
        let translate = target
            .tree()
            .chains()
            .translate_at(target.scene().chunk_translate(after.0))
            .expect("translate");
        assert_ne!(
            Some(translate),
            translates_before[position],
            "TransformPalette 的平移必须更新"
        );
        assert_eq!(
            translate,
            crate::math::LogicalPoint::new(
                moved_layout_rect(position, 120.0).origin.x,
                moved_layout_rect(position, 120.0).origin.y
            ),
            "translate = 节点绝对原点 − 滚动槽烘焙原点"
        );
        assert!(
            damage_covers(record, moved_layout_rect(position, 0.0)),
            "damage 必须覆盖旧位置"
        );
        assert!(
            damage_covers(record, moved_layout_rect(position, 120.0)),
            "damage 必须覆盖新位置"
        );
    }
}

#[cfg(feature = "test-support")]
#[test]
fn a_position_only_move_of_a_baked_chunk_still_re_emits() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let nodes: Vec<NodeId> = (0..64)
        .map(|index| {
            mount_overlaid(
                &mut app,
                window,
                root,
                moved_layout_rect(index, 0.0),
                shadowed_paint(),
            )
        })
        .collect();
    frame(&mut app, window);
    for (index, node) in nodes.iter().copied().enumerate() {
        let moved = moved_layout_rect(index, 120.0);
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_layout_override(node, Some(crate::layout::LayoutOverride::new(moved)))
            .expect("move");
    }
    frame(&mut app, window);
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert_eq!(
        record.stats.painted_chunks, 64,
        "带 Shadow 的 chunk 不在外提范围，仍必须逐 chunk 重发射（= 外提前的行为）"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_same_value_update_yields_an_idle_frame_without_damage() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let color = app.signal(Color::from_rgba8([10, 20, 30, 255]));
    let node = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(80.0),
            px(40.0),
        )))
        .paint(paint())
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&color)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    let _ = app.take_wake_request();

    assert!(
        app.update(&color, |value| *value =
            Color::from_rgba8([10, 20, 30, 255])),
        "update 没有等值短路（必须进一次结果比较）"
    );
    let written = dirty(&app, window, node);
    assert!(written.intersects(DirtyFlags::BIND), "写只登记 BIND");
    assert!(
        !written.contains(DirtyFlags::PAINT),
        "写阶段不得直接标 PAINT"
    );

    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Idle),
        "同值重算结果必须得到空闲帧（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(!record.rendered, "空闲帧不得提交像素");
    assert!(record.damage.is_empty(), "同值 update 不得产生 damage");
    assert_eq!(record.stats.painted_chunks, 0, "不得重建任何 chunk");
    assert!(record.dirty_nodes.is_empty(), "不得有节点进入重绘列表");
    assert!(
        !dirty(&app, window, node).intersects(DirtyFlags::BIND),
        "求值后 BIND 必须清空"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_color_change_damages_only_the_bound_node() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let left_rect = LogicalRect::new(px(10.0), px(10.0), px(80.0), px(60.0));
    let right_rect = LogicalRect::new(px(220.0), px(10.0), px(80.0), px(60.0));
    let left_color = app.signal(Color::from_rgba8([10, 20, 30, 255]));
    let right_color = app.signal(Color::from_rgba8([10, 20, 30, 255]));
    let left = NodeBuilder::boxed()
        .style(positioned(left_rect))
        .paint(paint())
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&left_color)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("left");
    let right = NodeBuilder::boxed()
        .style(positioned(right_rect))
        .paint(paint())
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&right_color)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("right");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    let _ = app.take_wake_request();

    assert!(app.write(&left_color, Color::from_rgba8([200, 40, 40, 255])));
    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "颜色变化必须提交像素（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(!record.damage_full, "单节点颜色变化不得退化为整窗 damage");
    assert_eq!(
        record.dirty_nodes,
        vec![left],
        "只有变化节点的 chunk 被重建"
    );
    assert_eq!(record.stats.painted_chunks, 1, "只重建一个 chunk");
    assert!(!record.damage.is_empty(), "颜色变化必须产生 damage");
    for damage in &record.damage {
        let (x0, y0, x1, y1) = (
            damage.x0.value() as f32,
            damage.y0.value() as f32,
            damage.x1.value() as f32,
            damage.y1.value() as f32,
        );
        assert!(
            x0 >= left_rect.origin.x.value() - 1.0
                && y0 >= left_rect.origin.y.value() - 1.0
                && x1 <= left_rect.origin.x.value() + left_rect.size.width.value() + 1.0
                && y1 <= left_rect.origin.y.value() + left_rect.size.height.value() + 1.0,
            "damage 必须只覆盖变化节点（含 1px AA 外扩）：{damage:?}"
        );
        assert!(
            x1 <= right_rect.origin.x.value() - 1.0
                || x0 >= right_rect.origin.x.value() + right_rect.size.width.value() + 1.0,
            "未变化兄弟节点不得进入 damage：{damage:?}"
        );
    }
    let _ = right;
}

#[cfg(feature = "test-support")]
#[test]
fn a_bound_text_change_relayouts_and_a_same_value_text_stays_idle() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let label = app.signal(smol_str::SmolStr::new_static("i"));
    let node = NodeBuilder::text("i", crate::text::TextStylePatch::new(px(16.0)))
        .bind_text(move |cx| cx.read(&label).clone())
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("text");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    let _ = app.take_wake_request();

    assert!(
        app.update(&label, |value| *value = smol_str::SmolStr::new_static("i")),
        "update 没有等值短路（必须进一次结果比较）"
    );
    let written = dirty(&app, window, node);
    assert!(written.intersects(DirtyFlags::BIND), "写只登记 BIND");
    assert!(
        !written.contains(DirtyFlags::PAINT),
        "写阶段不得直接标 PAINT"
    );
    let idle = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "同值文本重算结果必须得到空闲帧（实际 {idle:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(record.damage.is_empty(), "同值文本 update 不得产生 damage");
    assert_eq!(record.stats.painted_chunks, 0, "不得重建任何 chunk");

    assert!(app.write(&label, smol_str::SmolStr::new_static("WWWWWWWWWW")));
    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "文本内容变化必须提交像素（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(!record.damage_full, "文本变化不得退化为整窗 damage");
    let layout = record.stats.layout.expect("文本测量变宽必须重排");
    assert!(layout.laid_out > 0, "重排节点数必须 > 0：{layout:?}");
    assert!(
        record.dirty_nodes.contains(&node),
        "文本节点 chunk 必须重建：{:?}",
        record.dirty_nodes
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_same_value_opacity_update_produces_no_palette_damage() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let opacity = app.signal(0.5f32);
    let node = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(80.0),
            px(60.0),
        )))
        .paint(paint())
        .bind_style(move |cx| StylePatch {
            opacity: Some(*cx.read(&opacity)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    let _ = app.take_wake_request();
    assert!(
        !app.window(window).expect("window").tree().has_effect_work(),
        "前置：首帧的 α=0.5 组已稳定"
    );

    assert!(
        app.update(&opacity, |value| *value = 0.5f32),
        "update 没有等值短路（必须进一次结果比较）"
    );
    let written = dirty(&app, window, node);
    assert!(written.intersects(DirtyFlags::BIND), "写只登记 BIND");
    assert!(
        !written.contains(DirtyFlags::PAINT),
        "写阶段不得直接标 PAINT"
    );
    assert!(
        !app.window(window).expect("window").tree().has_effect_work(),
        "写阶段不得直接登记效果工作"
    );

    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Idle),
        "同值 opacity 必须得到空闲帧（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(
        record.damage.is_empty(),
        "同值 opacity 不得产生调色板 damage"
    );
    assert_eq!(record.stats.painted_chunks, 0, "不得重建任何 chunk");
    let tree = app.window(window).expect("window").tree();
    assert!(!tree.has_effect_work(), "同值结果不得登记 EFFECT 工作");
    assert!(!tree.has_paint_work(), "同值结果不得残留 PAINT 工作");
}

#[cfg(feature = "test-support")]
#[test]
fn a_same_value_a11y_update_stays_idle_without_a11y_dirty() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let label = app.signal(smol_str::SmolStr::new_static("旧"));
    let node = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(80.0),
            px(30.0),
        )))
        .paint(paint())
        .bind_a11y(move |cx| crate::a11y::A11yPatch {
            label: Some(cx.read(&label).clone()),
            ..crate::a11y::A11yPatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    let _ = app.take_wake_request();
    assert_eq!(
        app.window(window).expect("window").tree().a11y_dirty(),
        0,
        "前置：首帧 a11y 已交付并清零脏位"
    );

    assert!(
        app.update(&label, |value| *value = smol_str::SmolStr::new_static("旧")),
        "update 没有等值短路（必须进一次结果比较）"
    );
    let written = dirty(&app, window, node);
    assert!(written.intersects(DirtyFlags::BIND), "写只登记 BIND");
    assert!(!written.contains(DirtyFlags::A11Y), "写阶段不得直接标 A11Y");

    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Idle),
        "同值 a11y 结果必须得到空闲帧（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(record.damage.is_empty(), "同值 a11y 不得产生 damage");
    assert_eq!(record.stats.painted_chunks, 0, "不得重建任何 chunk");
    assert_eq!(
        app.window(window).expect("window").tree().a11y_dirty(),
        0,
        "同值 a11y 结果不得标 A11Y 脏位"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_style_channel_result_change_marks_only_paint() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let color = app.signal(Color::from_rgba8([10, 20, 30, 255]));
    let node = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(80.0),
            px(40.0),
        )))
        .paint(paint())
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&color)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.write(&color, Color::from_rgba8([200, 40, 40, 255])));
    let written = dirty(&app, window, node);
    assert_eq!(
        written.intersection(DirtyFlags::BIND),
        DirtyFlags::BIND_STYLE,
        "颜色 bind 只登记 style 通道：{written:?}"
    );
    assert!(!written.contains(DirtyFlags::PAINT));

    let report = app.refresh_styles(window).expect("window");
    assert!(!report.layout_dirty, "仅颜色变化不得产生 LAYOUT 通道工作");
    assert!(report.paint_dirty, "颜色变化必须进入 PAINT 通道");
    let compared = dirty(&app, window, node);
    assert!(
        compared.contains(DirtyFlags::PAINT),
        "结果比较后只标 PAINT：{compared:?}"
    );
    assert!(
        !compared.intersects(DirtyFlags::LAYOUT | DirtyFlags::A11Y),
        "颜色变化不得污染 LAYOUT/A11Y 通道：{compared:?}"
    );
    assert!(!app.window(window).expect("window").tree().has_layout_work());
    assert_eq!(
        app.window(window).expect("window").tree().a11y_dirty(),
        0,
        "颜色变化不得标 A11Y"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_text_metric_channel_change_marks_text_pipeline_without_eager_layout() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let size = app.signal(14u32);
    let container = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(300.0),
            px(120.0),
        )))
        .bind_style(move |cx| StylePatch {
            text: crate::text::TextStylePatch::new(px(*cx.read(&size) as f32)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("container");
    NodeBuilder::text("WWWWWWWW", crate::text::TextStylePatch::default())
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("text");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.write(&size, 24u32));
    let written = dirty(&app, window, container);
    assert_eq!(
        written.intersection(DirtyFlags::BIND),
        DirtyFlags::BIND_STYLE,
        "text 度量声明来自 style bind，只登记 style 通道：{written:?}"
    );

    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "字号变化必须重新测量并提交（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(
        !record.stats.styles.layout_dirty,
        "style pass 不得为文本度量保守预标 LAYOUT（等重测量后精确触发）"
    );
    let layout = record.stats.layout.expect("文本测量变宽必须触发 LAYOUT");
    assert!(layout.laid_out > 0, "LAYOUT 通道必须真正重排：{layout:?}");
    assert!(
        record.stats.text.is_some_and(|text| text.shaped > 0),
        "TEXT 通道必须重新整形"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn an_a11y_channel_result_change_marks_only_a11y() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let label = app.signal(smol_str::SmolStr::new_static("旧"));
    let node = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(80.0),
            px(30.0),
        )))
        .paint(paint())
        .bind_a11y(move |cx| crate::a11y::A11yPatch {
            label: Some(cx.read(&label).clone()),
            ..crate::a11y::A11yPatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.write(&label, smol_str::SmolStr::new_static("新")));
    let written = dirty(&app, window, node);
    assert_eq!(
        written.intersection(DirtyFlags::BIND),
        DirtyFlags::BIND_A11Y,
        "a11y bind 只登记 a11y 通道：{written:?}"
    );

    let report = app.refresh_styles(window).expect("window");
    assert!(!report.layout_dirty, "a11y 变化不得产生 LAYOUT");
    assert!(!report.paint_dirty, "a11y 变化不得产生 PAINT");
    let compared = dirty(&app, window, node);
    assert!(compared.contains(DirtyFlags::A11Y));
    assert!(
        !compared.intersects(DirtyFlags::LAYOUT | DirtyFlags::PAINT),
        "a11y 结果不得污染像素通道：{compared:?}"
    );
    let outcome = app.frame(window).expect("window").expect("frame");
    assert!(
        matches!(outcome, FrameOutcome::Idle),
        "仅 a11y 变化必须走 a11y-only 空闲帧（实际 {outcome:?}）"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn hiding_and_showing_a_subtree_converges_layout_work() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let visible = app.signal(true);
    let container = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(10.0),
            px(10.0),
            px(200.0),
            px(100.0),
        )))
        .bind_style(move |cx| StylePatch {
            visible: Some(*cx.read(&visible)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("container");
    let child = NodeBuilder::boxed()
        .style(StyleBuilder::new().size(px(40.0), px(20.0)).build())
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("child");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
    let _ = child;

    assert!(app.write(&visible, false));
    frame(&mut app, window);
    assert!(
        !app.window(window).expect("window").tree().has_layout_work(),
        "隐藏后不得残留 LAYOUT 工作"
    );
    assert!(app.write(&visible, true));
    frame(&mut app, window);
    assert!(
        !app.window(window).expect("window").tree().has_layout_work(),
        "恢复显示后 LAYOUT 工作必须排空"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn display_none_hide_show_converges_layout_and_scene() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let container = NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(20.0),
            px(20.0),
            px(60.0),
            px(60.0),
        )))
        .paint(paint())
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("container");
    NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(5.0),
            px(5.0),
            px(20.0),
            px(20.0),
        )))
        .paint(paint())
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("child");
    frame(&mut app, window);
    assert_eq!(
        primitives(&app, window),
        2,
        "前置：容器与子节点各有一条图元"
    );

    let mut style = app
        .window(window)
        .expect("window")
        .tree()
        .get(container)
        .expect("container")
        .style()
        .clone();
    for round in 0..10 {
        let mut hidden = style.clone();
        hidden.display(taffy::style::Display::None);
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style(container, hidden)
            .expect("container");
        frame(&mut app, window);
        assert!(
            !app.window(window).expect("window").tree().has_layout_work(),
            "第 {round} 次隐藏后不得残留 LAYOUT"
        );
        assert_eq!(primitives(&app, window), 0, "隐藏子树零图元");

        let mut shown = style.clone();
        shown.display(taffy::style::Display::Flex);
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style(container, shown)
            .expect("container");
        frame(&mut app, window);
        assert!(
            !app.window(window).expect("window").tree().has_layout_work(),
            "第 {round} 次显示后不得残留 LAYOUT"
        );
        assert_eq!(primitives(&app, window), 2, "恢复后图元必须回来");
        style = app
            .window(window)
            .expect("window")
            .tree()
            .get(container)
            .expect("container")
            .style()
            .clone();
    }
}

#[cfg(feature = "test-support")]
#[test]
fn clip_resize_culls_and_restores_descendant_pixels() {
    let (_rt, mut app, window) = setup();
    let root = app.window(window).expect("window").tree().root();
    let container_rect = LogicalRect::new(px(20.0), px(20.0), px(80.0), px(80.0));
    let mut style = positioned(container_rect);
    style.clip = crate::paint::style::Clip::Bounds;
    let container = NodeBuilder::boxed()
        .style(style)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("clip 容器");
    NodeBuilder::boxed()
        .style(positioned(LogicalRect::new(
            px(40.0),
            px(10.0),
            px(20.0),
            px(20.0),
        )))
        .paint(paint())
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("child");
    frame(&mut app, window);
    assert_eq!(primitives(&app, window), 1, "前置：子节点在图元里");

    let mut shrunk = positioned(LogicalRect::new(px(20.0), px(20.0), px(0.0), px(0.0)));
    shrunk.clip = crate::paint::style::Clip::Bounds;
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style(container, shrunk)
        .expect("container");
    frame(&mut app, window);
    assert_eq!(
        primitives(&app, window),
        0,
        "clip 缩小到零面积后子树必须被完全裁剪（不得残留图元）"
    );

    let mut restored = positioned(container_rect);
    restored.clip = crate::paint::style::Clip::Bounds;
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style(container, restored)
        .expect("container");
    frame(&mut app, window);
    assert_eq!(primitives(&app, window), 1, "clip 恢复后子树必须重新绘制");
    assert!(!app.window(window).expect("window").tree().has_layout_work());
}

#[cfg(feature = "test-support")]
fn primitives(app: &App, window: WindowId) -> usize {
    app.window(window).expect("window").scene().iter().count()
}
