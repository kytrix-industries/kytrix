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
    window::{WindowId, WindowOptions},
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
        dirty(&app, window, panel).contains(DirtyFlags::REUSABLE),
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
            !flags.contains(DirtyFlags::REUSABLE),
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
            flags.contains(DirtyFlags::REUSABLE),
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
        app.request_repaint(window),
        Err(EngineError::UnknownWindow { window: closed }) if closed == window
    ));
    assert!(matches!(
        app.request_node_repaint(window, foreign),
        Err(EngineError::UnknownWindow { window: closed }) if closed == window
    ));
}

#[cfg(feature = "test-support")]
#[test]
fn window_repaint_requests_the_whole_window() {
    let (_rt, mut app, window) = setup();
    let _ = warm(&mut app, window);

    app.request_repaint(window).expect("window repaint");
    assert!(app.take_wake_request(), "窗口级入口同样请求一帧");
    frame(&mut app, window);

    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("commit 帧必须有记录");
    assert!(record.damage_full, "窗口级入口 = 整窗 damage");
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
) -> Option<(crate::paint::scene::ChunkId, u32)> {
    let target = app.window(window).expect("window");
    let chunk = target.tree().chunk_of(node)?;
    let version = target.scene().chunk_state(chunk)?.0;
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
    assert_eq!(first.encoded_chunks, 64, "首帧必须编码 64 条 chunk");
    let before: Vec<Option<(crate::paint::scene::ChunkId, u32)>> = nodes
        .iter()
        .map(|node| chunk_state(&app, window, *node))
        .collect();
    let translates_before: Vec<Option<crate::math::LogicalPoint>> = before
        .iter()
        .map(|state| {
            let (chunk, _) = state.expect("chunk");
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
    assert_eq!(
        record.stats.encoded_chunks, 0,
        "仅位置变化不得重编码任何 chunk"
    );
    assert!(!record.damage.is_empty(), "移动必须产生旧∪新 damage");
    for (position, node) in nodes.iter().copied().enumerate() {
        let after = chunk_state(&app, window, node).expect("chunk");
        assert_eq!(
            before[position].expect("chunk").1,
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
    assert_eq!(
        record.stats.encoded_chunks, 64,
        "带 Shadow 的 chunk 必须重编码（= 外提前的行为）"
    );
}
