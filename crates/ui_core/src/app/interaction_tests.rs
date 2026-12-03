use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use super::App;
use crate::{
    error::EngineError,
    event::{
        Action, ActionSource, Event, InputEvent, KeyBinding, KeyCode, KeyState, Modifiers,
        PointerButton, ScrollPhase, ScrollUnit,
    },
    focus::behavior::FocusBehavior,
    interaction::{
        AnimatedValue, AnimationSpec, DragPhase, Easing, InputThresholds, ScrollAxes, ScrollConfig,
        ScrollHandle, VirtualListConfig,
        scroll::{ScrollSession, SessionKind},
    },
    math::{DeviceRect, LogicalPoint, LogicalRect, LogicalSize, dp, px},
    node::{builder::NodeBuilder, dirty::DirtyFlags, id::NodeId, signal::Derived},
    paint::{
        color::{Color, ColorResolver},
        primitive::Primitive,
        style::{Clip, FocusRing, PaintSpec, Style, StylePatch},
        style_builder::StyleBuilder,
    },
    popup::{
        Alignment, Anchor, DismissPolicy, FocusPolicy, InitialFocus, PlacementSpec, PopupAnimation,
        PopupId, PopupSpec, PopupTier, RestoreFocus, ScrimSpec, Side,
    },
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn setup() -> (tokio::runtime::Runtime, App, WindowId) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    let mut app = App::new(rt.handle().clone());
    let window = app.create_window(WindowOptions {
        title: "p10".into(),
        size: LogicalSize::new(px(400.0), px(300.0)),
        ..WindowOptions::default()
    });
    (rt, app, window)
}

fn frame(app: &mut App, window: WindowId) -> FrameOutcome {
    app.frame(window)
        .expect("window exists")
        .expect("frame succeeds")
}

#[test]
fn a_deep_layout_change_does_not_damage_the_whole_window() {
    let (_rt, mut app, window) = setup();
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    let outer = NodeBuilder::boxed().build(tree, root).expect("mount");
    let inner = NodeBuilder::boxed().build(tree, outer).expect("mount");
    let label = NodeBuilder::text("100.00", crate::text::TextStylePatch::new(px(12.0)))
        .build(tree, inner)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.take_wake_request();

    let tree = app.window_mut(window).expect("window").tree_mut();
    tree.set_text_content(
        label,
        crate::text::TextContent::new("1000000.00", crate::text::TextStylePatch::new(px(12.0))),
    );
    frame(&mut app, window);

    let tree = app.window(window).expect("window").tree();
    assert!(
        tree.get(root).expect("root").damage().is_empty(),
        "根不应因深层布局变化产生 damage（否则整帧重绘）：{:?}",
        tree.get(root).expect("root").damage()
    );
    assert!(
        tree.get(outer).expect("outer").damage().is_empty(),
        "中间容器不应有 damage：{:?}",
        tree.get(outer).expect("outer").damage()
    );
    let _ = inner;
}
fn root_of(app: &App, window: WindowId) -> NodeId {
    app.window(window).expect("window").tree().root()
}

fn background() -> PaintSpec {
    PaintSpec {
        background: Color::from_rgba8([200, 40, 40, 255]),
        ..PaintSpec::default()
    }
}

fn mount_override(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(rect)
        .paint(background())
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount")
}

fn mount_scroll_container(app: &mut App, window: WindowId, height: f32) -> NodeId {
    let mut style = StyleBuilder::new().size(px(200.0), px(height)).build();
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    NodeBuilder::boxed()
        .style(style)
        .build(tree, root)
        .expect("mount")
}

fn point_anchor(x: f32, y: f32) -> Anchor {
    Anchor::WindowRect(LogicalRect::new(px(x), px(y), px(0.0), px(0.0)))
}

fn at_point(x: f32, y: f32) -> PopupSpec {
    let mut spec = PopupSpec::new(
        point_anchor(x, y),
        PlacementSpec {
            gap: px(0.0),
            fallbacks: Default::default(),
            viewport_margin: px(0.0),
            ..PlacementSpec::default()
        },
    );
    spec.animation = PopupAnimation::None;
    spec.focus = FocusPolicy::None;
    spec
}

fn open_box(app: &mut App, window: WindowId, spec: PopupSpec, size: (f32, f32)) -> PopupId {
    app.open_popup(
        window,
        spec,
        move |app, window, content| {
            NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(size.0), px(size.1)).build())
                .build(app.window_mut(window).expect("window").tree_mut(), content)?;
            Ok(())
        },
        None,
    )
    .expect("popup")
}

fn popup_len(app: &App, window: WindowId) -> usize {
    app.popup_stack(window)
        .map_or(0, |stack| stack.entries.len())
}

fn popup_content(app: &App, window: WindowId, id: PopupId) -> NodeId {
    app.popup_stack(window)
        .expect("popup stack")
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .expect("popup entry")
        .node
}

#[test]
fn wheel_events_in_one_frame_accumulate() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("content");

    for _ in 0..2 {
        app.dispatch_input(
            window,
            InputEvent::scroll_lines(
                LogicalPoint::new(px(50.0), px(50.0)),
                LogicalPoint::new(px(0.0), px(-1.0)),
                Modifiers::empty(),
            ),
        );
    }
    app.advance_clock(std::time::Duration::from_millis(400));
    frame(&mut app, window);
    let offset = app
        .window(window)
        .expect("window")
        .tree()
        .scroll_slot(outer)
        .map(|slot| slot.offset.y);
    assert_eq!(offset, Some(px(96.0)), "两次滚轮必须累加（各 48 px）");
}

#[test]
fn non_finite_scroll_inputs_are_rejected() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    assert!(
        app.scroll_to(&handle, LogicalPoint::new(px(f32::NAN), px(0.0)))
            .is_err()
    );
    assert!(
        app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(f32::INFINITY)))
            .is_err()
    );
    assert!(
        app.set_scroll_content(
            &handle,
            crate::math::LogicalSize::new(px(f32::NAN), px(100.0))
        )
        .is_err()
    );
    assert!(
        app.set_scroll_content(
            &handle,
            crate::math::LogicalSize::new(px(100.0), px(f32::INFINITY))
        )
        .is_err()
    );
}

#[test]
fn non_positive_line_height_is_rejected() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    for line_height in [px(0.0), px(-48.0), px(f32::NAN)] {
        let result = app.make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height,
            },
        );
        assert!(result.is_err(), "line_height={line_height} 必须被拒绝");
    }
}
#[test]
fn app_registered_geometry_reaches_the_encoder() {
    let (_rt, mut app, window) = setup();
    let stride = crate::paint::geometry::GeometryPipeline::Ui.vertex_stride() as usize;
    let desc = crate::paint::geometry::GeometryDesc {
        vertex_bytes: bytes::Bytes::from(vec![0u8; stride * 3]),
        index_bytes: bytes::Bytes::from(vec![0u8, 0, 1, 0, 2, 0]),
        vertex_stride: stride as u32,
        index_type: crate::paint::geometry::IndexType::U16,
        topology: crate::paint::geometry::Topology::TriangleList,
        bounds: LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
        pipeline: crate::paint::geometry::GeometryPipeline::Ui,
    };
    let id = app.geometry_mut().insert(desc).expect("valid geometry");
    let root = app.window(window).expect("window").tree().root();
    NodeBuilder::geometry(id)
        .style(StyleBuilder::new().size(px(100.0), px(100.0)).build())
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount geometry");
    frame(&mut app, window);

    let draws = app.window(window).expect("window").encoded_geometry();
    let draw = draws.first().expect("必须编码出一条几何绘制");
    assert_eq!(
        draw.snapshot.vertex_len() as usize,
        stride * 3,
        "App 注册的顶点必须真的到达编码器（旧缺陷：编码器持空表 ⇒ 空 desc）"
    );
}

fn chunk_quad_bounds(app: &App, window: WindowId, node: NodeId) -> Vec<LogicalRect> {
    let window = app.window(window).expect("window");
    let Some(head) = window.tree().chunk_of(node) else {
        return Vec::new();
    };
    let mut bounds = Vec::new();
    for chunk in window.scene().chain(head) {
        let translate = window
            .tree()
            .chains()
            .translate_at(window.scene().chunk_translate(chunk))
            .unwrap_or(LogicalPoint::ZERO);
        for primitive in window.scene().chunk_primitives(chunk).unwrap_or(&[]) {
            if let Primitive::Quad(quad) = primitive {
                bounds.push(quad.bounds.translate(translate));
            }
        }
    }
    bounds
}

#[test]
fn click_dispatches_the_action_and_marks_only_the_target() {
    let (_rt, mut app, window) = setup();
    let calls = Rc::new(Cell::new(0_u32));
    let seen = calls.clone();
    app.on_action(Action::custom("hit"), move |_ctx| seen.set(seen.get() + 1));
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(10.0), px(10.0), px(80.0), px(40.0)))
        .paint(background())
        .on_click(Action::custom("hit"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let tree = app.window_mut(window).expect("window").tree_mut();
    let _ = tree.set_style_patch_for_test(
        node,
        StylePatch {
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    let down = app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(20.0), px(20.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    let up = app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(20.0), px(20.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );

    assert_eq!(calls.get(), 1, "点击必须分发一次");
    assert_eq!(up.action, Some(Action::custom("hit")));
    assert_eq!(up.target, Some(node));
    assert_eq!(up.click_count, 1);
    assert_eq!(down.hit.map(|hit| hit.node), Some(node));
    let tree = app.window(window).expect("window").tree();
    assert!(
        tree.get(node)
            .expect("node")
            .dirty()
            .contains(DirtyFlags::A11Y)
    );
    assert!(
        !tree
            .get(node)
            .expect("node")
            .dirty()
            .contains(DirtyFlags::PAINT)
    );
}

#[test]
fn enter_activates_the_focused_node() {
    let (_rt, mut app, window) = setup();
    let calls = Rc::new(Cell::new(0_u32));
    let seen = calls.clone();
    let source = Rc::new(Cell::new(None::<ActionSource>));
    let seen_source = source.clone();
    app.on_action(Action::custom("activate"), move |ctx| {
        seen.set(seen.get() + 1);
        seen_source.set(Some(ctx.source()));
    });
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)))
        .on_action(Action::custom("activate"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(node)));

    let outcome = app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Enter, Modifiers::empty()),
    );

    assert_eq!(calls.get(), 1);
    assert_eq!(outcome.action, Some(Action::custom("activate")));
    assert_eq!(outcome.target, Some(node));
    assert_eq!(
        source.get(),
        Some(ActionSource::Activate),
        "§5.9 键盘激活：Enter 上报 ActionSource::Activate，不再是 Click"
    );

    let outcome = app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Space, Modifiers::empty()),
    );

    assert_eq!(calls.get(), 2);
    assert_eq!(outcome.action, Some(Action::custom("activate")));
    assert_eq!(
        source.get(),
        Some(ActionSource::Activate),
        "§5.9 Space 同样上报 Activate"
    );
}

#[test]
fn key_binding_reports_the_key_source() {
    let (_rt, mut app, window) = setup();
    let source = Rc::new(Cell::new(false));
    let seen = source.clone();
    app.on_action(Action::custom("save"), move |ctx| {
        seen.set(matches!(ctx.source(), ActionSource::Key));
    });
    app.bind_key(KeyBinding {
        key: KeyCode::KeyS,
        modifiers: Modifiers::CONTROL,
        action: Action::custom("save"),
    });

    let outcome = app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::KeyS, Modifiers::CONTROL),
    );

    assert!(source.get(), "handler 必须看到 ActionSource::Key");
    assert_eq!(outcome.action, Some(Action::custom("save")));
}

#[test]
fn unhandled_action_is_false_and_engine_actions_need_no_handler() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);

    assert!(!app.dispatch_action(
        window,
        root,
        Action::custom("nobody"),
        ActionSource::Programmatic
    ));
    assert!(app.dispatch_action(window, root, Action::FocusNext, ActionSource::Programmatic));
    assert!(!app.dispatch_action(window, root, Action::Dismiss, ActionSource::Programmatic));
}

#[test]
fn tab_moves_focus_and_marks_a11y_only() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("a"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let second = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(60.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("b"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Tab, Modifiers::empty()),
    );
    assert_eq!(app.focus(window).node, Some(first));
    {
        let tree = app.window(window).expect("window").tree();
        assert!(
            tree.get(first)
                .expect("node")
                .dirty()
                .contains(DirtyFlags::A11Y)
        );
        assert!(
            !tree
                .get(first)
                .expect("node")
                .dirty()
                .contains(DirtyFlags::PAINT),
            "无 ring ⇒ 零像素脏位"
        );
    }

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Tab, Modifiers::empty()),
    );
    assert_eq!(app.focus(window).node, Some(second));
    app.dispatch_input(window, InputEvent::key_down(KeyCode::Tab, Modifiers::SHIFT));
    assert_eq!(app.focus(window).node, Some(first), "Shift+Tab 回绕");
}

#[test]
fn focus_ring_marks_paint() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("a"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            node,
            StylePatch {
                focus_ring: Some(FocusRing::new(
                    px(2.0),
                    px(2.0),
                    Color::from_rgba8([0, 120, 255, 255]),
                )),
                ..StylePatch::default()
            },
        );
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(node)));

    let tree = app.window(window).expect("window").tree();
    let dirty = tree.get(node).expect("node").dirty();
    assert!(dirty.contains(DirtyFlags::PAINT), "有 ring ⇒ PAINT");
    assert!(!dirty.contains(DirtyFlags::REUSABLE));
}

#[test]
fn focus_ring_only_change_repaints_without_relayout() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let ringed = app.signal(false);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("a"))
        .focus(FocusBehavior::Tab)
        .bind_style(move |cx| StylePatch {
            focus_ring: cx
                .read(&ringed)
                .then(|| FocusRing::new(px(2.0), px(2.0), Color::BLACK)),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(node)));
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.write(&ringed, true), "只改环必须失效");
    {
        let tree = app.window(window).expect("window").tree();
        let dirty = tree.get(node).expect("node").dirty();
        assert!(dirty.contains(DirtyFlags::BIND), "环来自 bind ⇒ BIND");
        assert!(dirty.contains(DirtyFlags::PAINT), "环变化必须重画");
        assert!(
            !dirty.contains(DirtyFlags::LAYOUT),
            "环不参与布局 ⇒ 不得标 LAYOUT"
        );
    }

    let outcome = frame(&mut app, window);
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "环变化必须提交像素（实际 {outcome:?}）"
    );
    {
        let rendered = app
            .window(window)
            .expect("window")
            .record()
            .expect("环重画帧必须留下记录")
            .frame
            .as_ref()
            .expect("环重画帧必须提交像素");
        let rings: Vec<_> = rendered
            .quads
            .iter()
            .filter(|quad| quad.node == node)
            .collect();
        assert_eq!(rings.len(), 1, "只改环必须产出唯一一个环图元：{rings:?}");
        let ring = rings[0];
        assert_eq!(
            ring.bounds,
            LogicalRect::new(px(-2.0), px(-2.0), px(44.0), px(44.0)),
            "环图元必须按 offset 外扩节点边界"
        );
        assert_eq!(ring.corner_radius, [px(2.0); 4], "环圆角必须随 offset 外扩");
        assert!(ring.fill.is_transparent(), "环图元填充必须透明");
        assert_eq!(
            ring.border,
            Some((px(2.0), ColorResolver.resolve(Color::BLACK))),
            "环图元边框必须按 ring 的宽度与颜色绘制"
        );
    }
    {
        let stats = app
            .window(window)
            .expect("window")
            .frame_stats()
            .expect("frame stats");
        assert!(stats.layout.is_none(), "环变化不得触发布局 pass");
        assert!(!stats.styles.layout_dirty, "布局脏位必须保持为空");
        assert_eq!(stats.styles.evaluated, 1, "只重算该节点的 bind");
    }

    assert!(
        matches!(frame(&mut app, window), FrameOutcome::Idle),
        "稳态重复求值不得产生新帧（I3）"
    );
}

#[test]
fn layout_change_reclamps_the_scroll_offset() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(50.0)))
        .expect("scroll to the bottom");
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .scroll_slot(container)
            .expect("scroll slot")
            .offset
            .y,
        px(50.0),
        "滚到内容末尾"
    );

    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(80.0)))
        .expect("content shrink");
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .scroll_slot(container)
            .expect("scroll slot")
            .offset
            .y,
        px(0.0),
        "内容变短后偏移必须被重新夹紧（旧实现会停在 50）"
    );
}
fn scrollable_app() -> (tokio::runtime::Runtime, App, WindowId, NodeId, NodeId) {
    let (rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    let child = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0)),
    );
    let _second = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(100.0), px(200.0), px(100.0)),
    );
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(200.0)))
        .expect("content");
    (rt, app, window, container, child)
}

#[test]
fn text_caret_rect_follows_ancestor_scroll() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let text = NodeBuilder::text("abc", crate::text::TextStylePatch::new(px(16.0)))
        .layout_override(LogicalRect::new(px(10.0), px(20.0), px(100.0), px(20.0)))
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("text");
    frame(&mut app, window);
    let before = app
        .window(window)
        .expect("window")
        .text_caret_rect(text, 3)
        .expect("caret");
    let handle = app.scroll_handle(window, container).expect("scroll");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(50.0)))
        .expect("scroll");
    frame(&mut app, window);
    let after = app
        .window(window)
        .expect("window")
        .text_caret_rect(text, 3)
        .expect("caret");
    assert!((after.origin.y - before.origin.y + 50.0).abs() < px(0.01));
    assert!((after.origin.x - before.origin.x).abs() < px(0.01));
}

#[test]
fn scroll_offset_is_clamped_in_the_same_frame_as_a_resize() {
    let (_rt, mut app, window) = setup();
    let mut style = StyleBuilder::new().size_full().build();
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    let container = NodeBuilder::boxed()
        .style(style)
        .build(tree, root)
        .expect("mount");
    app.window_mut(window)
        .expect("window")
        .set_size(crate::math::LogicalSize::new(px(200.0), px(150.0)));
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, crate::math::LogicalSize::new(px(200.0), px(200.0)))
        .expect("content");
    frame(&mut app, window);
    let offset = |app: &App| {
        app.window(window)
            .expect("window")
            .tree()
            .scroll_slot(container)
            .expect("slot")
            .offset
            .y
    };
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(50.0)))
        .expect("scroll");
    frame(&mut app, window);
    assert_eq!(
        offset(&app),
        px(50.0),
        "前置条件：视口 150 / 内容 200 ⇒ max 50"
    );

    app.window_mut(window)
        .expect("window")
        .set_size(crate::math::LogicalSize::new(px(200.0), px(400.0)));
    frame(&mut app, window);
    assert_eq!(offset(&app), px(0.0), "resize 那一帧就必须夹紧");
}

#[cfg(feature = "test-support")]
#[test]
fn a_one_pixel_scroll_frame_rebuilds_nothing_and_damages_only_the_viewport() {
    let (_rt, mut app, window, container, child) = scrollable_app();
    let root = app.window(window).expect("window").tree().root();
    let fixed = mount_override(
        &mut app,
        window,
        root,
        LogicalRect::new(px(300.0), px(0.0), px(40.0), px(40.0)),
    );
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .mark_paint(container);
    frame(&mut app, window);
    let slots = app.window(window).expect("window").scroll_slots().to_vec();
    assert_eq!(slots.len(), 2, "哨兵 + 一个滚动容器");
    let viewport = slots[1].viewport;
    let fixed_before = chunk_quad_bounds(&app, window, fixed);
    let child_before = chunk_quad_bounds(&app, window, child);
    assert!(!child_before.is_empty() && !fixed_before.is_empty());

    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(1.0)))
        .expect("scroll 1px");
    frame(&mut app, window);

    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("滚动帧必须提交并留下记录");
    assert_eq!(
        record.stats.encoded_chunks, 0,
        "滚动帧不得重编码任何 chunk（偏移在绘制期由 GPU 加上）"
    );
    assert!(
        record.dirty_nodes.is_empty(),
        "滚动帧不得重建任何 chunk（实际重建 {})",
        record.dirty_nodes.len()
    );
    assert!(
        record.paint_log.chunks.is_empty(),
        "纯滚动帧必须走快路径（不遍历树）：paint 日志应为空，实际 {} 条",
        record.paint_log.chunks.len()
    );
    assert!(!record.damage_full, "滚动只脏视口，不该退化成整帧");
    let padded = crate::math::DeviceRect::new(
        viewport.x0 - 1,
        viewport.y0 - 1,
        viewport.x1 + 1,
        viewport.y1 + 1,
    );
    assert_eq!(
        record.damage,
        vec![padded],
        "damage 必须恰好是滚动容器的视口（物理像素 + 1 px AA 外扩）"
    );
    assert_eq!(
        chunk_quad_bounds(&app, window, child),
        child_before,
        "滚动不得改容器内容的图元（偏移在槽位表里）"
    );
    assert_eq!(
        chunk_quad_bounds(&app, window, fixed),
        fixed_before,
        "滚动容器之外的固定元素不受偏移影响"
    );
    assert_eq!(
        app.window(window).expect("window").scroll_slots()[1].offset,
        LogicalPoint::new(px(0.0), px(1.0)),
        "偏移进槽位表"
    );
    let view = app.window(window).expect("window");
    let chunk = view.tree().chunk_of(child).expect("child chunk");
    assert_eq!(
        view.scene().chunk_scroll(chunk),
        1,
        "滚动容器内的 chunk 必须登记槽位 1"
    );
}

fn mount_nested_scroll_container(app: &mut App, window: WindowId, outer: NodeId) -> NodeId {
    let mut style = StyleBuilder::new()
        .size(px(200.0), px(100.0))
        .margin_sides(px(300.0), px(0.0), px(0.0), px(0.0))
        .build();
    style.clip = Clip::Bounds;
    NodeBuilder::boxed()
        .style(style)
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount inner")
}

fn scroll_slot_of(
    app: &App,
    window: WindowId,
    node: NodeId,
) -> Option<crate::render::delta::ScrollSlotPaint> {
    let view = app.window(window).expect("window");
    let slot = view.tree().scroll_slot_cached(node) as usize;
    view.scroll_slots().get(slot).copied()
}

fn register_slots(app: &mut App, window: WindowId, nodes: [NodeId; 2]) {
    for node in nodes {
        let _ = app
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(node);
    }
    frame(app, window);
}

#[test]
fn a_nested_scroll_container_follows_the_outer_container_scroll() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    let inner = mount_nested_scroll_container(&mut app, window, outer);
    let row = mount_override(
        &mut app,
        window,
        inner,
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(40.0)),
    );
    frame(&mut app, window);
    let outer_handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("outer scroll");
    app.set_scroll_content(&outer_handle, LogicalSize::new(px(200.0), px(800.0)))
        .expect("outer content");
    let inner_handle = app
        .make_scroll(
            window,
            inner,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("inner scroll");
    app.set_scroll_content(&inner_handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("inner content");
    register_slots(&mut app, window, [outer, inner]);
    assert!(
        scroll_slot_of(&app, window, inner).is_some(),
        "前置条件：内层滚动容器必须已登记槽位"
    );

    app.scroll_to(&outer_handle, LogicalPoint::new(px(0.0), px(320.0)))
        .expect("outer scroll");
    frame(&mut app, window);

    let inner_paint = scroll_slot_of(&app, window, inner).expect("inner slot");
    assert_eq!(
        inner_paint.offset,
        LogicalPoint::new(px(0.0), px(0.0)),
        "内层自身未滚动"
    );
    assert_eq!(
        inner_paint.viewport,
        DeviceRect::new(dp(0), dp(0), dp(200), dp(80)),
        "内层槽位的屏幕裁剪区必须随外层滚动重算（旧裁剪区 = 首帧的空交集）"
    );
    assert_eq!(
        chunk_quad_bounds(&app, window, row),
        vec![LogicalRect::new(px(0.0), px(-20.0), px(200.0), px(40.0))],
        "内层行的烘焙偏移必须含外层位移（否则它停在旧坐标、被旧裁剪区剪掉）"
    );
}

#[test]
fn a_virtual_list_inside_a_page_scroll_stays_visible_after_scrolling_the_page() {
    let (_rt, mut app, window) = setup();
    let page = mount_scroll_container(&mut app, window, 150.0);
    let inner = mount_nested_scroll_container(&mut app, window, page);
    frame(&mut app, window);
    {
        let mut style = app
            .window(window)
            .expect("window")
            .tree()
            .get(inner)
            .expect("inner")
            .style()
            .clone();
        style.position(taffy::style::Position::Relative);
        let _ = app
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_for_test(inner, style);
    }
    let list = app
        .make_virtual_list(
            window,
            inner,
            VirtualListConfig {
                extent: px(25.0),
                extents: None,
                overscan: 0,
                content_width: None,
            },
        )
        .expect("virtual list");
    app.set_virtual_items(&list, 100, |index| {
        NodeBuilder::boxed()
            .paint(background())
            .id(format!("row{index}"))
    })
    .expect("items");
    let page_handle = app
        .make_scroll(
            window,
            page,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("page scroll");
    app.set_scroll_content(&page_handle, LogicalSize::new(px(200.0), px(800.0)))
        .expect("page content");
    register_slots(&mut app, window, [page, inner]);
    let rows = app
        .window(window)
        .expect("window")
        .tree()
        .virtual_slot(inner)
        .expect("virtual slot")
        .mounted
        .clone();
    assert!(!rows.is_empty(), "前置条件：虚拟列表已挂载可见行");

    app.scroll_to(&page_handle, LogicalPoint::new(px(0.0), px(320.0)))
        .expect("page scroll");
    frame(&mut app, window);

    let still_mounted = app
        .window(window)
        .expect("window")
        .tree()
        .virtual_slot(inner)
        .expect("virtual slot")
        .mounted
        .len();
    assert_eq!(still_mounted, rows.len(), "外层滚动不得丢行");
    let inner_paint = scroll_slot_of(&app, window, inner).expect("inner slot");
    assert_eq!(
        inner_paint.viewport,
        DeviceRect::new(dp(0), dp(0), dp(200), dp(80)),
        "虚拟列表槽位的屏幕裁剪区必须随页面滚动重算"
    );
    let first_row = rows
        .iter()
        .find(|(index, _)| *index == 0)
        .map(|(_, row)| *row)
        .expect("第 0 行已挂载");
    assert_eq!(
        chunk_quad_bounds(&app, window, first_row)[0],
        LogicalRect::new(px(0.0), px(-20.0), px(200.0), px(25.0)),
        "行图元的烘焙偏移必须含页面位移"
    );
}

#[cfg(all(windows, feature = "test-support"))]
#[test]
fn an_idle_frame_does_not_advance_the_inline_composer() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    app.window_mut(window)
        .expect("window")
        .enable_offscreen_renderer()
        .expect("offscreen renderer");
    let third = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(900.0), px(200.0), px(100.0)),
    );
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(1100.0)))
        .expect("content");
    frame(&mut app, window);

    let patch = StylePatch {
        background: Some(Color::BLACK),
        ..StylePatch::default()
    };
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(third, patch)
    );
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(third)
    );
    let idle = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("idle paint");
    assert_eq!(
        (idle.damage.rects, idle.damage.full),
        (0, false),
        "前置条件：视口外改色必须没有像素 damage（chunk 可以重建，但不会提交）"
    );
    assert!(
        !app.window(window).expect("window").has_pending_payload(),
        "Idle 帧不能提前合成出已被丢弃的 inline payload"
    );
    assert!(
        app.window(window)
            .expect("window")
            .pending_delta()
            .is_some(),
        "Idle 帧仍必须保留 SceneDelta"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(900.0)))
        .expect("scroll");
    let scroll = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("scroll paint");
    assert!(
        scroll.uploaded_bytes > 0,
        "滚动提交帧必须重新编码出 chunk 实例字节，不能沿用 Idle 帧提前推进的编码器状态"
    );
    assert!(
        app.window(window).expect("window").has_pending_payload(),
        "滚动帧必须产出可发布的 inline payload"
    );
}

#[cfg(all(windows, feature = "test-support"))]
#[test]
fn consecutive_idle_frames_accumulate_their_scene_deltas() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    app.window_mut(window)
        .expect("window")
        .enable_offscreen_renderer()
        .expect("offscreen renderer");
    let third = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(900.0), px(200.0), px(100.0)),
    );
    let fourth = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(1000.0), px(200.0), px(100.0)),
    );
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(1100.0)))
        .expect("content");
    frame(&mut app, window);
    app.window_mut(window).expect("window").detach_composer();

    let mut chunks = Vec::new();
    for node in [third, fourth] {
        let patch = StylePatch {
            background: Some(Color::BLACK),
            ..StylePatch::default()
        };
        assert!(
            app.window_mut(window)
                .expect("window")
                .tree_mut()
                .set_style_patch(node, patch)
        );
        assert!(
            app.window_mut(window)
                .expect("window")
                .tree_mut()
                .mark_paint(node)
        );
        let report = app
            .window_mut(window)
            .expect("window")
            .paint_frame(
                &crate::paint::geometry_store::GeometryStore::new(),
                None,
                None,
            )
            .expect("idle paint");
        assert_eq!(
            (report.damage.rects, report.damage.full),
            (0, false),
            "视口外改色必须没有像素 damage"
        );
        chunks.push(
            app.window(window)
                .expect("window")
                .tree()
                .chunk_of(node)
                .expect("chunk"),
        );
    }

    let pending = app
        .window(window)
        .expect("window")
        .pending_delta()
        .expect("连续 Idle 帧必须保留 delta");
    for chunk in &chunks {
        assert!(
            pending.chunks.iter().any(|delta| delta.chunk == *chunk),
            "连续 Idle 帧的 delta 必须累积，不能只保留最后一帧"
        );
    }
    assert_eq!(
        pending
            .chunks
            .iter()
            .filter(|delta| delta.chunk == chunks[0])
            .count(),
        1,
        "同一 chunk 只能出现一次"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(900.0)))
        .expect("scroll");
    let report = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("scroll paint");
    assert!(report.damage.rects > 0, "滚动帧必须产出 damage");
    let pending = app
        .window(window)
        .expect("window")
        .pending_delta()
        .expect("滚动帧 delta");
    for chunk in &chunks {
        assert!(
            pending.chunks.iter().any(|delta| delta.chunk == *chunk),
            "提交帧必须带上前几帧保留的全部 chunk"
        );
    }
}

#[cfg(all(windows, feature = "test-support"))]
#[test]
fn a_removed_chunk_survives_an_idle_frame_and_reaches_the_next_commit() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    app.window_mut(window)
        .expect("window")
        .enable_offscreen_renderer()
        .expect("offscreen renderer");
    let third = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(900.0), px(200.0), px(100.0)),
    );
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(1100.0)))
        .expect("content");
    frame(&mut app, window);
    app.window_mut(window).expect("window").detach_composer();

    let patch = StylePatch {
        background: Some(Color::BLACK),
        ..StylePatch::default()
    };
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(third, patch)
    );
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(third)
    );
    let idle = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("idle paint");
    assert_eq!((idle.damage.rects, idle.damage.full), (0, false));
    let chunk = app
        .window(window)
        .expect("window")
        .tree()
        .chunk_of(third)
        .expect("third chunk");
    assert!(
        app.window(window)
            .expect("window")
            .pending_delta()
            .expect("idle delta")
            .chunks
            .iter()
            .any(|delta| delta.chunk == chunk),
        "前置条件：Idle 帧保留了这个 chunk 的新图元"
    );

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .remove(third)
        .expect("remove");
    let _ = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("removal paint");
    let pending = app
        .window(window)
        .expect("window")
        .pending_delta()
        .expect("removal delta");
    assert!(
        pending.removed.contains(&chunk),
        "被移除的 chunk 必须留在 delta 的 removed 里，等下一次提交"
    );
    assert!(
        !pending
            .chunks
            .iter()
            .any(|delta| delta.chunk.slot() == chunk.slot()),
        "同槽的旧代际 chunk 不得与 removed 同时存在（否则会复活）"
    );
}

#[cfg(all(windows, feature = "test-support"))]
#[test]
fn an_a11y_only_frame_still_runs_after_a_retained_delta() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    app.window_mut(window)
        .expect("window")
        .enable_offscreen_renderer()
        .expect("offscreen renderer");
    let third = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(900.0), px(200.0), px(100.0)),
    );
    let label_signal = app.signal(smol_str::SmolStr::new_static("旧的"));
    let source = label_signal;
    let label = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(20.0)))
        .paint(background())
        .bind_a11y(move |cx| crate::a11y::A11yPatch {
            label: Some(cx.read(&source).clone()),
            ..crate::a11y::A11yPatch::default()
        })
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("a11y label");
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(1100.0)))
        .expect("content");
    frame(&mut app, window);
    let _ = app.a11y_take(window);
    app.window_mut(window).expect("window").detach_composer();

    let patch = StylePatch {
        background: Some(Color::BLACK),
        ..StylePatch::default()
    };
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(third, patch)
    );
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(third)
    );
    let idle = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("idle paint");
    assert_eq!((idle.damage.rects, idle.damage.full), (0, false));
    assert!(
        app.window(window)
            .expect("window")
            .pending_delta()
            .is_some(),
        "前置条件：Idle 帧必须保留 delta"
    );

    assert!(
        app.write(&label_signal, smol_str::SmolStr::new_static("新的")),
        "写 a11y 绑定必须失效"
    );
    let outcome = frame(&mut app, window);
    assert!(
        matches!(outcome, FrameOutcome::Idle),
        "a11y-only 帧不得提交像素（实际 {outcome:?}）"
    );
    let record = app
        .window(window)
        .expect("window")
        .record()
        .expect("record");
    assert!(
        record.a11y_only,
        "保留的 delta 不得让 a11y-only 快路径失效（否则每次 a11y 更新都跑完整像素调度）"
    );
    assert_eq!(record.stats.a11y_only_frames, 1);
    let snapshot = app.a11y_take(window).expect("a11y 交付必须发生");
    assert_eq!(
        snapshot.node_for(label).expect("label 节点").label_text(),
        Some("新的")
    );
}

#[cfg(all(windows, feature = "test-support"))]
#[test]
fn an_idle_frame_keeps_its_scene_delta_for_the_next_scroll_frame() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    app.window_mut(window)
        .expect("window")
        .enable_offscreen_renderer()
        .expect("offscreen renderer");
    let third = mount_override(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(900.0), px(200.0), px(100.0)),
    );
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(1100.0)))
        .expect("content");
    frame(&mut app, window);
    app.window_mut(window).expect("window").detach_composer();

    let patch = StylePatch {
        background: Some(Color::BLACK),
        ..StylePatch::default()
    };
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(third, patch)
    );
    assert!(
        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(third)
    );
    let outcome = frame(&mut app, window);
    assert_eq!(
        outcome,
        FrameOutcome::Idle,
        "视口外节点的 damage 被裁空必须退回 Idle"
    );
    let chunk = app
        .window(window)
        .expect("window")
        .tree()
        .chunk_of(third)
        .expect("third row chunk");
    let pending = app
        .window(window)
        .expect("window")
        .pending_delta()
        .expect("Idle 帧必须保留已构建的 SceneDelta");
    assert!(
        pending.chunks.iter().any(|delta| delta.chunk == chunk),
        "保留的 delta 必须包含第三行的新图元"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(900.0)))
        .expect("scroll");
    let report = app
        .window_mut(window)
        .expect("window")
        .paint_frame(
            &crate::paint::geometry_store::GeometryStore::new(),
            None,
            None,
        )
        .expect("scroll paint");
    assert!(report.damage.rects > 0, "滚动帧必须产出视口 damage");
    let pending = app
        .window(window)
        .expect("window")
        .pending_delta()
        .expect("滚动帧必须产出待发布 delta");
    assert!(
        pending.chunks.iter().any(|delta| delta.chunk == chunk),
        "滚动帧的 delta 必须合并 Idle 帧保留的第三行 chunk"
    );
    assert!(
        !pending.scroll.is_empty(),
        "滚动帧的 delta 必须带上滚动偏移"
    );
}

#[test]
fn scrolling_moves_the_offset_into_the_slot_table_without_touching_chunks() {
    let (_rt, mut app, window, container, child) = scrollable_app();
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .mark_paint(container);
    frame(&mut app, window);
    let layout_before = app
        .window(window)
        .expect("window")
        .tree()
        .get(child)
        .expect("child")
        .layout()
        .bounds;
    let before = chunk_quad_bounds(&app, window, child);
    assert!(!before.is_empty(), "子节点必须有背景图元");
    let slots_before = app.window(window).expect("window").scroll_slots().to_vec();
    assert_eq!(slots_before.len(), 2, "哨兵 + 一个滚动容器");
    assert_eq!(slots_before[1].offset, LogicalPoint::ZERO, "初始偏移为 0");

    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(50.0)))
        .expect("scroll");
    frame(&mut app, window);

    let after = chunk_quad_bounds(&app, window, child);
    assert_eq!(
        after, before,
        "滚动不得改图元字节（偏移在槽位表里，绘制期由 GPU 平移）"
    );
    let slots_after = app.window(window).expect("window").scroll_slots().to_vec();
    assert_eq!(slots_after.len(), 2, "槽位编号逐帧稳定");
    assert_eq!(
        slots_after[1].offset,
        LogicalPoint::new(px(0.0), px(50.0)),
        "滚动位移进槽位表（正数 = 内容向负方向移动）"
    );
    assert!(
        slots_after[1].viewport.x1 > slots_after[1].viewport.x0
            && slots_after[1].viewport.y1 > slots_after[1].viewport.y0,
        "视口必须是非空物理矩形（滚动 damage 的来源）：{:?}",
        slots_after[1].viewport
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .get(child)
            .expect("child")
            .layout()
            .bounds,
        layout_before,
        "layout.bounds 是内容坐标：滚动不得改它"
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(0.0), px(50.0))
    );
}

#[test]
fn wheel_falls_through_to_the_outer_container_when_the_inner_cannot_scroll() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    let mut inner_style = StyleBuilder::new().size(px(200.0), px(100.0)).build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount inner");
    frame(&mut app, window);

    let outer_handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("outer scrollable");
    app.set_scroll_content(&outer_handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("outer content");
    let inner_handle = app
        .make_scroll(
            window,
            inner,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("inner scrollable");
    app.set_scroll_content(&inner_handle, LogicalSize::new(px(200.0), px(100.0)))
        .expect("inner content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::scroll_lines(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            Modifiers::empty(),
        ),
    );

    app.advance_clock(std::time::Duration::from_millis(400));
    frame(&mut app, window);
    let offset_of = |app: &App, node: NodeId| {
        app.window(window)
            .expect("window")
            .tree()
            .scroll_slot(node)
            .map(|slot| slot.offset)
    };
    let inner_offset = offset_of(&app, inner);
    let outer_offset = offset_of(&app, outer);
    assert_eq!(
        inner_offset.map(|offset| offset.y),
        Some(px(0.0)),
        "内层装得下内容，不得产生偏移"
    );
    assert_eq!(
        outer_offset.map(|offset| offset.y),
        Some(px(48.0)),
        "滚轮必须穿透到能滚的外层容器"
    );
}

#[test]
fn scroll_commits_a_frame() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    let before = app.window(window).expect("window").frame_index();
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(30.0)))
        .expect("scroll");
    let outcome = frame(&mut app, window);

    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "滚动必须提交一帧"
    );
    assert!(app.window(window).expect("window").frame_index() > before);
    assert!(!app.take_wake_request(), "帧已消费唤醒位");
}

#[test]
fn same_offset_is_a_total_noop() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(10.0)))
        .expect("scroll");
    frame(&mut app, window);
    let _ = app.take_wake_request();

    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(10.0)))
        .expect("same");

    assert!(!app.take_wake_request(), "同值滚动不得唤醒");
}

#[test]
fn hit_test_follows_the_scroll_offset() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    let before = app
        .window(window)
        .expect("window")
        .tree()
        .hit_test(LogicalPoint::new(px(50.0), px(120.0)))
        .map(|hit| hit.local_point);
    assert!(before.is_some(), "滚动前 (50,120) 命中第二个子节点");

    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(50.0)))
        .expect("scroll");
    let after = app
        .window(window)
        .expect("window")
        .tree()
        .hit_test(LogicalPoint::new(px(50.0), px(120.0)))
        .map(|hit| hit.local_point);

    assert!(after.is_some(), "滚动后同一点仍命中内容");
    assert_eq!(
        after.expect("hit").y,
        before.expect("hit").y + 50.0,
        "local_point 反应内容位移"
    );
}

#[test]
fn scroll_never_reevaluates_bind_style() {
    let (_rt, mut app, window) = setup();
    let calls = Rc::new(Cell::new(0_u32));
    let counter = calls.clone();
    let container = mount_scroll_container(&mut app, window, 100.0);
    let _child = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(200.0), px(80.0)))
        .bind_style(move |_cx| {
            counter.set(counter.get() + 1);
            StylePatch::default()
        })
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("mount");
    frame(&mut app, window);
    let evaluated_once = calls.get();
    assert!(evaluated_once > 0, "首帧必须求值一次");

    let handle = app
        .make_scroll(window, container, ScrollConfig::default())
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("content");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(20.0)))
        .expect("scroll");
    frame(&mut app, window);

    assert_eq!(calls.get(), evaluated_once, "滚动不得触发 refresh_styles");
}

fn virtual_app() -> (tokio::runtime::Runtime, App, WindowId, NodeId) {
    let (rt, mut app, window) = setup();
    let mut style = StyleBuilder::new()
        .size(px(200.0), px(100.0))
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    let container = NodeBuilder::boxed()
        .style(style)
        .build(tree, root)
        .expect("mount");
    frame(&mut app, window);
    (rt, app, window, container)
}

#[test]
fn virtual_rows_carry_their_position_in_the_set() {
    let (_rt, mut app, window, container) = virtual_app();
    let list = app
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: None,
                overscan: 0,
                content_width: None,
            },
        )
        .expect("virtual list");
    app.set_virtual_items(&list, 100, |index| {
        NodeBuilder::boxed().id(format!("row{index}"))
    })
    .expect("items");
    frame(&mut app, window);
    let rows: Vec<(usize, NodeId)> = app
        .window(window)
        .expect("window")
        .tree()
        .virtual_slot(container)
        .expect("virtual slot")
        .mounted
        .clone();
    assert!(!rows.is_empty(), "至少挂载一行");

    let snapshot = app.a11y_take(window).expect("a11y snapshot");
    for (index, row) in rows {
        let node = snapshot
            .nodes
            .iter()
            .find(|node| node.engine == row)
            .expect("row 必须在快照里");
        assert_eq!(node.pos_in_set, Some(index), "0-based 位置");
        assert_eq!(node.size_of_set, None, "size 在容器上，不在行上");
        let ak = crate::a11y::adapter::to_accesskit(node);
        assert_eq!(ak.position_in_set(), Some(index));
    }
    let container_node = snapshot
        .nodes
        .iter()
        .find(|node| node.engine == container)
        .expect("容器必须在快照里");
    assert_eq!(container_node.size_of_set, Some(100), "集合总数在容器上");
}
#[test]
fn virtual_list_mounts_the_visible_window_and_recycles() {
    let (_rt, mut app, window, container) = virtual_app();
    let list = app
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: None,
                overscan: 0,
                content_width: None,
            },
        )
        .expect("virtual list");
    let built = Rc::new(Cell::new(0_u32));
    let counter = built.clone();
    app.set_virtual_items(&list, 100, move |index| {
        counter.set(counter.get() + 1);
        NodeBuilder::boxed()
            .paint(background())
            .id(format!("row{index}"))
    })
    .expect("items");
    frame(&mut app, window);

    let state = app.virtual_list_state(&list).expect("state");
    assert_eq!(state.count, 100);
    assert_eq!(
        (state.first, state.last),
        (0, 4),
        "视口 100 / 行高 25 ⇒ 4 行"
    );
    assert_eq!(state.mounted, 4);
    assert_eq!(built.get(), 4, "只挂载可见行");

    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(250.0)))
        .expect("scroll");
    frame(&mut app, window);
    let state = app.virtual_list_state(&list).expect("state");
    assert_eq!((state.first, state.last), (10, 14));
    assert_eq!(state.mounted, 4);
    assert_eq!(built.get(), 8, "只有新进入的 4 行被构建");
}

#[test]
fn anchor_placement_converges_with_a_root_border() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let mut root_style = Style::default();
    root_style.border(px(1.0));
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style(root, root_style)
        .expect("root style");
    let anchor = mount_override(
        &mut app,
        window,
        root,
        LogicalRect::new(px(100.0), px(100.0), px(40.0), px(20.0)),
    );
    frame(&mut app, window);

    let mut spec = PopupSpec::new(
        Anchor::Node { node: anchor },
        PlacementSpec {
            side: Side::Bottom,
            align: Alignment::Start,
            gap: px(4.0),
            fallbacks: Default::default(),
            ..PlacementSpec::default()
        },
    );
    spec.animation = PopupAnimation::None;
    spec.focus = FocusPolicy::None;
    let id = open_box(&mut app, window, spec, (60.0, 30.0));
    frame(&mut app, window);

    let bounds = app.popup_rect(id).expect("popup rect").hit;
    assert!(
        (bounds.origin.x - 100.0).abs() < px(0.5) && (bounds.origin.y - 124.0).abs() < px(0.5),
        "浮层落点必须是窗口绝对坐标（Bottom: y = 100+20+4）：{bounds:?}"
    );

    frame(&mut app, window);
    let _ = app.take_wake_request();
    frame(&mut app, window);
    assert!(!app.take_wake_request(), "纠位必须收敛，不得每帧都重写定位");
}

#[test]
fn anchored_above_overlay_sits_above_the_anchor() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let anchor = mount_override(
        &mut app,
        window,
        root,
        LogicalRect::new(px(100.0), px(100.0), px(40.0), px(20.0)),
    );
    frame(&mut app, window);

    let mut spec = PopupSpec::new(
        Anchor::Node { node: anchor },
        PlacementSpec {
            side: Side::Top,
            align: Alignment::Start,
            gap: px(4.0),
            fallbacks: Default::default(),
            ..PlacementSpec::default()
        },
    );
    spec.animation = PopupAnimation::None;
    spec.focus = FocusPolicy::None;
    let id = open_box(&mut app, window, spec, (60.0, 30.0));
    frame(&mut app, window);
    frame(&mut app, window);
    frame(&mut app, window);

    let bounds = app.popup_rect(id).expect("popup rect").hit;
    assert_eq!(
        (bounds.origin.x, bounds.origin.y, bounds.size.height),
        (px(100.0), px(66.0), px(30.0)),
        "Top：y = 锚点顶 - gap - 自身高度（下边缘贴锚点），实际 {bounds:?}"
    );
}

#[test]
fn dismiss_action_closes_the_topmost_popup_including_explicit() {
    let (_rt, mut app, window) = setup();
    frame(&mut app, window);
    let mut spec = at_point(0.0, 0.0);
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    let id = open_box(&mut app, window, spec, (20.0, 20.0));
    let root = root_of(&app, window);

    assert!(app.dispatch_action(window, root, Action::Dismiss, ActionSource::Programmatic));
    assert_eq!(popup_len(&app, window), 0, "Dismiss 关 Explicit 弹层");
    assert!(app.popup_rect(id).is_none(), "关闭后弹层不再有几何");
    assert!(
        !app.dispatch_action(window, root, Action::Dismiss, ActionSource::Programmatic),
        "没有弹层时 Dismiss 返回 false"
    );
}

#[test]
fn drag_streams_deltas_and_suppresses_the_click() {
    let (_rt, mut app, window) = setup();
    let phases = Rc::new(Cell::new(Vec::<DragPhase>::new()));
    let seen = phases.clone();
    app.on_action(Action::custom("split"), move |ctx| {
        if let ActionSource::Drag { phase, .. } = ctx.source() {
            let mut list = seen.take();
            list.push(phase);
            seen.set(list);
        }
    });
    let root = root_of(&app, window);
    let grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(6.0), px(100.0)))
        .on_drag(Action::custom("split"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(102.0), px(50.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(app.drag_state(window), None, "未越阈值前不得成立拖拽会话");
    assert!(app.take_capture_requests().is_empty(), "按下不请求指针捕获");

    let moved = app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(122.0), px(50.0)), Modifiers::empty()),
    );
    let state = app.drag_state(window).expect("drag session");
    assert_eq!(state.node(), grip);
    assert_eq!(
        app.take_capture_requests(),
        vec![(window, true)],
        "拖拽成立时请求指针捕获"
    );
    assert_eq!(moved.action, Some(Action::custom("split")));
    assert!(
        app.drag(&state)
            .is_some_and(|info| info.delta.x == px(20.0))
    );

    let up = app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(122.0), px(50.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(app.drag_state(window), None);
    assert_eq!(app.take_capture_requests(), vec![(window, false)]);
    assert_eq!(up.action, Some(Action::custom("split")), "抬起派发 End");
    assert_eq!(up.click_count, 0, "拖拽后不产生点击");
    assert_eq!(phases.take(), vec![DragPhase::Start, DragPhase::End]);
}

#[test]
fn animation_ticks_write_the_transient_and_end_in_idle() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let node = mount_override(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
    );
    frame(&mut app, window);
    let progress = app.transient(0.0_f32);
    let id = app
        .animate_values(
            window,
            AnimatedValue::Scalar {
                target: progress,
                to: 1.0,
            },
            &[node],
            AnimationSpec::Tween {
                duration: std::time::Duration::from_millis(100),
                easing: Easing::Linear,
            },
        )
        .expect("animate");
    let _ = app.take_wake_request();
    app.advance_clock(std::time::Duration::from_millis(50));
    let outcome = frame(&mut app, window);

    assert!(
        (*app.read_transient(&progress) - 0.5).abs() < 1e-3,
        "中点 = 0.5"
    );
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "注册节点每帧重绘 ⇒ 动画期间必然提交"
    );
    let _ = node;

    app.advance_clock(std::time::Duration::from_millis(60));
    frame(&mut app, window);
    assert_eq!(*app.read_transient(&progress), 1.0);
    assert!(!app.animations_running(window), "结束即删槽");
    assert!(!app.cancel_animation(&id), "槽已删");

    app.advance_clock(std::time::Duration::from_millis(100));
    assert!(
        matches!(frame(&mut app, window), FrameOutcome::Idle),
        "动画结束后帧回到 Idle（I3）"
    );
}

#[test]
fn closed_window_returns_unknown_window() {
    let (_rt, mut app, window) = setup();
    let _id = open_box(&mut app, window, at_point(0.0, 0.0), (20.0, 20.0));
    let transient = app.transient(0.0_f32);
    assert!(app.close_window(window));
    assert!(app.popup_stack(window).is_none());

    let error = app
        .open_popup(
            window,
            at_point(0.0, 0.0),
            |_app, _window, _content| Ok(()),
            None,
        )
        .expect_err("窗口已关闭");
    assert!(matches!(
        error,
        crate::popup::PopupError::UnknownWindow { window: closed } if closed == window
    ));

    let error = app
        .animate_values(
            window,
            AnimatedValue::Scalar {
                target: transient,
                to: 1.0,
            },
            &[],
            AnimationSpec::short(),
        )
        .expect_err("窗口已关闭");
    assert!(matches!(error, EngineError::UnknownWindow { .. }));
}

#[test]
fn hit_after_scrolling_50_lands_on_the_second_row() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(50.0)))
        .expect("scroll");

    let hit = app
        .window(window)
        .expect("window")
        .tree()
        .hit_test(LogicalPoint::new(px(50.0), px(60.0)))
        .expect("hit");
    assert_eq!(hit.local_point, LogicalPoint::new(px(50.0), px(10.0)));
}

#[test]
fn stale_focus_is_cleared_and_tab_recovers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("a"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let second = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(60.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("b"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(first)));

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .remove(first)
        .expect("remove");

    assert_eq!(app.focus(window).node, None, "陈旧焦点必须视为无焦点");
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Tab, Modifiers::empty()),
    );
    assert_eq!(app.focus(window).node, Some(second));
}

#[test]
fn virtual_list_mounts_rows_on_the_first_frame_and_grows_on_resize() {
    let (_rt, mut app, window) = setup();
    let mut style = StyleBuilder::new()
        .size(px(200.0), px(100.0))
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    let container = NodeBuilder::boxed()
        .style(style)
        .build(tree, root)
        .expect("mount");
    let list = app
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: None,
                overscan: 0,
                content_width: None,
            },
        )
        .expect("virtual list");
    app.set_virtual_items(&list, 100, |index| {
        NodeBuilder::boxed()
            .paint(background())
            .id(format!("row{index}"))
    })
    .expect("items");
    frame(&mut app, window);

    let state = app.virtual_list_state(&list).expect("state");
    assert!(state.mounted > 0, "首帧后必须挂载可见行：{state:?}");
    assert_eq!((state.first, state.last), (0, 4));

    app.window_mut(window)
        .expect("window")
        .set_size(LogicalSize::new(px(400.0), px(300.0)));
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style(container, {
            let mut style = StyleBuilder::new()
                .size(px(200.0), px(200.0))
                .relative()
                .build();
            style.clip = Clip::Bounds;
            style
        })
        .expect("style");
    frame(&mut app, window);
    let state = app.virtual_list_state(&list).expect("state");
    assert_eq!(
        (state.first, state.last),
        (0, 8),
        "视口 200 / 行高 25 ⇒ 8 行"
    );
    assert_eq!(state.mounted, 8);
}

#[test]
fn virtual_rows_are_laid_out_with_the_configured_extent() {
    let (_rt, mut app, window) = setup();
    let mut style = StyleBuilder::new()
        .size(px(200.0), px(100.0))
        .relative()
        .build();
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    let container = NodeBuilder::boxed()
        .style(style)
        .build(tree, root)
        .expect("mount");
    let list = app
        .make_virtual_list(
            window,
            container,
            VirtualListConfig {
                extent: px(25.0),
                extents: None,
                overscan: 0,
                content_width: None,
            },
        )
        .expect("virtual list");
    app.set_virtual_items(&list, 100, |index| {
        NodeBuilder::boxed()
            .paint(background())
            .id(format!("row{index}"))
    })
    .expect("items");
    frame(&mut app, window);
    frame(&mut app, window);

    let rows: Vec<(usize, crate::node::id::NodeId)> = app
        .window(window)
        .expect("window")
        .tree()
        .virtual_slot(list.node())
        .expect("slot")
        .mounted
        .clone();
    assert!(!rows.is_empty(), "必须挂载了可见行");
    for (index, row) in rows {
        let bounds = app
            .window(window)
            .expect("window")
            .tree()
            .get(row)
            .expect("row exists")
            .layout()
            .bounds;
        assert_eq!(
            bounds.size.height,
            px(25.0),
            "行 {index} 的高度必须等于 extent（实际 {bounds:?}）"
        );
        assert!(
            bounds.size.width > px(0.0),
            "行 {index} 的宽度必须 > 0（实际 {bounds:?}）"
        );
    }
}

#[test]
fn key_modifiers_reach_the_handler() {
    let (_rt, mut app, window) = setup();
    let seen = Rc::new(Cell::new(Modifiers::empty()));
    let slot = seen.clone();
    app.on_action(Action::custom("activate"), move |ctx| {
        slot.set(ctx.modifiers());
    });
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_action(Action::custom("activate"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(node)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Enter, Modifiers::SHIFT | Modifiers::CONTROL),
    );

    assert_eq!(
        seen.get(),
        Modifiers::SHIFT | Modifiers::CONTROL,
        "handler 必须拿到本次按键的修饰键"
    );
}

#[test]
fn animation_retarget_replaces_the_previous_slot() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let node = mount_override(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
    );
    frame(&mut app, window);
    let value = app.transient(0.0_f32);
    let spec = AnimationSpec::Tween {
        duration: std::time::Duration::from_millis(100),
        easing: Easing::Linear,
    };
    app.animate_values(
        window,
        AnimatedValue::Scalar {
            target: value,
            to: 1.0,
        },
        &[node],
        spec,
    )
    .expect("first");
    app.advance_clock(std::time::Duration::from_millis(50));
    frame(&mut app, window);
    assert!((*app.read_transient(&value) - 0.5).abs() < 1e-3);

    app.animate_values(
        window,
        AnimatedValue::Scalar {
            target: value,
            to: 0.0,
        },
        &[node],
        spec,
    )
    .expect("retarget");
    app.advance_clock(std::time::Duration::from_millis(50));
    frame(&mut app, window);
    assert!(
        (*app.read_transient(&value) - 0.25).abs() < 1e-3,
        "重定向必须从当前值起步：{}",
        app.read_transient(&value)
    );

    app.advance_clock(std::time::Duration::from_millis(60));
    frame(&mut app, window);
    assert_eq!(*app.read_transient(&value), 0.0, "终点是 0，不得回弹到 1");
    assert!(!app.animations_running(window));
}

#[test]
fn zero_duration_animation_cancels_the_previous_slot_on_the_same_target() {
    let (_rt, mut app, window) = setup();
    let value = app.transient(0.0_f32);
    app.animate_values(
        window,
        AnimatedValue::Scalar {
            target: value,
            to: 1.0,
        },
        &[],
        AnimationSpec::Tween {
            duration: std::time::Duration::from_millis(100),
            easing: Easing::Linear,
        },
    )
    .expect("slow animation");
    app.advance_clock(std::time::Duration::from_millis(50));
    frame(&mut app, window);
    assert!(
        (*app.read_transient(&value) - 0.5).abs() < 1e-3,
        "先走到中点"
    );

    app.animate_values(
        window,
        AnimatedValue::Scalar {
            target: value,
            to: 0.25,
        },
        &[],
        AnimationSpec::Tween {
            duration: std::time::Duration::ZERO,
            easing: Easing::Linear,
        },
    )
    .expect("immediate");
    assert_eq!(*app.read_transient(&value), 0.25, "零时长必须立即写值");
    assert!(
        !app.animations_running(window),
        "零时长不得留下驱动源：旧槽必须一起取消"
    );

    app.advance_clock(std::time::Duration::from_millis(200));
    frame(&mut app, window);
    assert_eq!(
        *app.read_transient(&value),
        0.25,
        "旧动画不得在后续帧回写同一个瞬态值"
    );
}

#[test]
fn pointer_cancel_ends_the_drag_without_committing_a_click() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let phases = Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = phases.clone();
    let grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(6.0), px(100.0)))
        .on_drag(Action::custom("split"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    app.on_action(Action::custom("split"), move |ctx| {
        if let ActionSource::Drag { phase, .. } = ctx.source() {
            seen.borrow_mut().push(phase);
        }
    });
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(102.0), px(50.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(160.0), px(50.0)), Modifiers::empty()),
    );
    assert!(app.drag_state(window).is_some(), "拖拽应已开始");

    app.dispatch_input(
        window,
        InputEvent::PointerCancel {
            timestamp: std::time::Instant::now(),
        },
    );

    assert!(app.drag_state(window).is_none(), "取消后不得残留拖拽会话");
    assert_eq!(
        phases.borrow().last().copied(),
        Some(DragPhase::Cancel),
        "必须派发 Cancel 阶段：{:?}",
        phases.borrow()
    );
    let _ = grip;
}

#[test]
fn second_pointer_down_during_drag_is_ignored() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(6.0), px(100.0)))
        .on_drag(Action::custom("split"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    app.on_action(Action::custom("split"), |_ctx| {});
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(102.0), px(50.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(130.0), px(50.0)), Modifiers::empty()),
    );
    let before = app.drag_state(window).expect("drag");
    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(300.0), px(200.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    let after = app.drag_state(window).expect("drag");
    assert_eq!(before, after, "拖拽中的二次按下不得重开会话");
    assert_eq!(after.node(), grip);
}

#[test]
fn moving_past_the_drag_threshold_suppresses_the_click() {
    let (_rt, mut app, window) = setup();
    let clicks = Rc::new(Cell::new(0_u32));
    let seen = clicks.clone();
    app.on_action(Action::custom("hit"), move |_ctx| seen.set(seen.get() + 1));
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(10.0), px(10.0), px(100.0), px(100.0)))
        .paint(background())
        .on_click(Action::custom("hit"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    app.set_input_thresholds(InputThresholds {
        double_click_time: std::time::Duration::from_millis(500),
        double_click_distance: 4.0,
        drag_distance: 4.0,
    });

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(20.0), px(20.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    let up = app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(40.0), px(20.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );

    assert_eq!(clicks.get(), 0, "超过阈值 ⇒ 不是点击");
    assert_eq!(up.click_count, 0);
    let _ = node;
}

#[test]
fn stale_scroll_handle_reports_stale_node() {
    let (_rt, mut app, window, container, _child) = scrollable_app();
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .remove(container)
        .expect("remove");

    let error = app
        .scroll_to(&handle, LogicalPoint::new(px(0.0), px(10.0)))
        .expect_err("节点已卸载");
    assert!(matches!(error, EngineError::StaleNode { node } if node == container));
}

#[cfg(target_os = "windows")]
#[test]
fn ime_enabled_is_per_window_and_cleared_with_the_window() {
    let (_rt, mut app, window) = setup();
    let other = app.create_window(WindowOptions::default());
    assert!(app.ime_enabled(window), "默认启用");
    assert!(app.ime_enabled(other), "默认启用");

    app.set_ime_enabled(window, false);
    assert!(!app.ime_enabled(window), "只禁用目标窗口");
    assert!(app.ime_enabled(other), "其它窗口不受影响");

    app.set_ime_enabled(window, true);
    assert!(app.ime_enabled(window), "可以重新启用");

    app.set_ime_enabled(other, false);
    assert!(app.close_window(other));
    assert!(
        !app.ime_disabled.contains(&other),
        "关窗必须清掉 IME 旁表，否则 create/close 循环无界增长"
    );
    let third = app.create_window(WindowOptions::default());
    assert!(app.ime_enabled(third), "新窗口默认启用");
}

#[test]
fn auto_repeat_neither_fires_bindings_nor_activation() {
    let (_rt, mut app, window) = setup();
    let calls = Rc::new(Cell::new(0_u32));
    let seen = calls.clone();
    app.on_action(Action::custom("save"), move |_ctx| seen.set(seen.get() + 1));
    app.bind_key(KeyBinding {
        key: KeyCode::KeyS,
        modifiers: Modifiers::CONTROL,
        action: Action::custom("save"),
    });
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::KeyS, Modifiers::CONTROL),
    );
    assert_eq!(calls.get(), 1, "首次按下必须触发绑定");
    app.dispatch_input(
        window,
        InputEvent::Key {
            code: KeyCode::KeyS,
            state: KeyState::Down,
            repeat: true,
            modifiers: Modifiers::CONTROL,
            timestamp: std::time::Instant::now(),
        },
    );
    assert_eq!(calls.get(), 1, "自动重复不得重复触发绑定动作");

    let activations = Rc::new(Cell::new(0_u32));
    let seen = activations.clone();
    app.on_action(Action::custom("activate"), move |_ctx| {
        seen.set(seen.get() + 1)
    });
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_action(Action::custom("activate"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(node)));
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Enter, Modifiers::empty()),
    );
    assert_eq!(activations.get(), 1);
    app.dispatch_input(
        window,
        InputEvent::Key {
            code: KeyCode::Enter,
            state: KeyState::Down,
            repeat: true,
            modifiers: Modifiers::empty(),
            timestamp: std::time::Instant::now(),
        },
    );
    assert_eq!(activations.get(), 1, "长按回车不得重复下单式激活");
}

#[test]
fn secondary_button_neither_clicks_nor_takes_focus() {
    let (_rt, mut app, window) = setup();
    let clicks = Rc::new(Cell::new(0_u32));
    let seen = clicks.clone();
    let button_source = Rc::new(Cell::new(None::<PointerButton>));
    let source_slot = button_source.clone();
    app.on_action(Action::custom("hit"), move |ctx| {
        seen.set(seen.get() + 1);
        if let ActionSource::Click { button, .. } = ctx.source() {
            source_slot.set(Some(button));
        }
    });
    let root = root_of(&app, window);
    let other = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("other"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let target = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(60.0), px(60.0)))
        .paint(background())
        .on_click(Action::custom("hit"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(other)));

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(120.0), px(20.0)),
            PointerButton::Secondary,
            Modifiers::empty(),
        ),
    );
    let up = app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(120.0), px(20.0)),
            PointerButton::Secondary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(clicks.get(), 0, "右键不得触发 on_click");
    assert_eq!(up.click_count, 0);
    assert_eq!(app.focus(window).node, Some(other), "次键不得抢焦点");
    let _ = target;

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(120.0), px(20.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    let up = app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(120.0), px(20.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(clicks.get(), 1);
    assert_eq!(up.click_count, 1);
    assert_eq!(button_source.get(), Some(PointerButton::Primary));
}

#[test]
fn hover_transitions_are_observable_and_mark_paint() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let outer_style = StyleBuilder::new().size(px(100.0), px(100.0)).build();
    let outer = NodeBuilder::boxed()
        .style(outer_style)
        .bind_style(|cx| StylePatch {
            background: cx.hover().within.then_some(Color::WHITE),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let inner = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(10.0), px(10.0), px(40.0), px(40.0)))
        .bind_style(|cx| StylePatch {
            background: cx.hover().within.then_some(Color::WHITE),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.drain_events();
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(20.0), px(20.0)), Modifiers::empty()),
    );
    assert_eq!(app.hovered(window), Some(inner), "悬停读点必须可用");
    let (hovered, entered, left) = app
        .drain_events()
        .into_iter()
        .find_map(|(_, event)| match event {
            Event::HoverChanged {
                hovered,
                entered,
                left,
            } => Some((hovered, entered, left)),
            _ => None,
        })
        .expect("悬停变化必须派生事件");
    assert_eq!(hovered, Some(inner));
    assert_eq!(entered.last().copied(), Some(inner));
    assert!(
        entered.contains(&outer) && entered.contains(&root),
        "祖先与根也必须收到 enter：{entered:?}"
    );
    assert!(left.is_empty());
    {
        let tree = app.window(window).expect("window").tree();
        for node in [outer, inner] {
            assert!(
                tree.get(node)
                    .expect("node")
                    .dirty()
                    .contains(DirtyFlags::PAINT),
                "悬停变化节点必须标 PAINT，否则 bind_style 不会重算"
            );
        }
    }

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(500.0), px(500.0)), Modifiers::empty()),
    );
    assert_eq!(app.hovered(window), None);
    let (_, entered, left) = app
        .drain_events()
        .into_iter()
        .find_map(|(_, event)| match event {
            Event::HoverChanged {
                hovered,
                entered,
                left,
            } => Some((hovered, entered, left)),
            _ => None,
        })
        .expect("离开也要派生事件");
    assert!(entered.is_empty());
    assert_eq!(left.first().copied(), Some(inner));
    assert_eq!(left.last().copied(), Some(root));
    assert!(left.contains(&outer));
}

#[test]
fn a_press_below_the_drag_threshold_is_a_click() {
    let (_rt, mut app, window) = setup();
    let phases = Rc::new(Cell::new(Vec::<DragPhase>::new()));
    let seen = phases.clone();
    app.on_action(Action::custom("split"), move |ctx| {
        if let ActionSource::Drag { phase, .. } = ctx.source() {
            let mut list = seen.take();
            list.push(phase);
            seen.set(list);
        }
    });
    let hits = Rc::new(Cell::new(0_u32));
    let seen = hits.clone();
    app.on_action(Action::custom("click"), move |_ctx| {
        seen.set(seen.get() + 1)
    });
    let root = root_of(&app, window);
    let grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(60.0), px(100.0)))
        .on_click(Action::custom("click"))
        .focus(FocusBehavior::Tab)
        .on_drag(Action::custom("split"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    app.set_input_thresholds(InputThresholds {
        double_click_time: std::time::Duration::from_millis(500),
        double_click_distance: 4.0,
        drag_distance: 4.0,
    });

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(120.0), px(50.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(121.0), px(51.0)), Modifiers::empty()),
    );
    assert!(phases.take().is_empty(), "未越阈值不得派发 Drag");
    assert_eq!(app.drag_state(window), None);
    app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(121.0), px(51.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(hits.get(), 1, "未开始拖拽 ⇒ 仍然是点击");
    let _ = grip;
}

#[test]
fn the_drag_start_waits_for_the_threshold_and_carries_the_real_delta() {
    let (_rt, mut app, window) = setup();
    let starts = Rc::new(Cell::new(Vec::<f32>::new()));
    let seen = starts.clone();
    app.on_action(Action::custom("split"), move |ctx| {
        if let ActionSource::Drag { phase, delta } = ctx.source()
            && phase == DragPhase::Start
        {
            let mut list = seen.take();
            list.push(delta.x.value());
            seen.set(list);
        }
    });
    let root = root_of(&app, window);
    let grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(60.0), px(100.0)))
        .on_drag(Action::custom("split"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.take_capture_requests();

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(120.0), px(50.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert!(
        app.take_capture_requests().is_empty(),
        "按下不请求捕获（还没确认拖拽意图）"
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(124.0), px(50.0)), Modifiers::empty()),
    );
    assert!(starts.take().is_empty(), "4 px 恰好不越阈值");
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(140.0), px(50.0)), Modifiers::empty()),
    );
    assert_eq!(starts.take(), vec![20.0], "Start 必须带真实位移");
    assert_eq!(app.take_capture_requests(), vec![(window, true)]);
    let _ = grip;
}

#[test]
fn pointer_capture_api_has_an_explicit_lifecycle() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    let stale = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .remove(stale)
        .expect("remove");
    assert!(
        !app.capture_pointer(window, stale),
        "已卸载的节点不得成为捕获目标"
    );
    assert!(app.capture_pointer(window, node));
    assert_eq!(app.pointer_captured(window), Some(node));
    assert_eq!(app.take_capture_requests(), vec![(window, true)]);
    assert!(
        !app.capture_pointer(window, node),
        "同一节点重复捕获是幂等的"
    );
    assert!(app.release_pointer(window));
    assert_eq!(app.pointer_captured(window), None);
    assert_eq!(app.take_capture_requests(), vec![(window, false)]);
    assert!(!app.release_pointer(window), "没有捕获时释放返回 false");
}

#[test]
fn key_up_lands_and_arrow_keys_scroll_the_focused_container() {
    let (_rt, mut app, window) = setup();
    let container = scrollable_container(&mut app, window);
    let button = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("mount");
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("content");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(button)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert!(
        app.key_down(window, KeyCode::ArrowDown),
        "按下期间必须可查询"
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset.y,
        px(48.0),
        "方向键默认滚动一行"
    );
    app.dispatch_input(
        window,
        InputEvent::key_up(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert!(
        !app.key_down(window, KeyCode::ArrowDown),
        "抬起后不再是按住"
    );

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::PageDown, Modifiers::empty()),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset.y,
        px(148.0)
    );

    let intercepted = Rc::new(Cell::new(0_u32));
    let seen = intercepted.clone();
    app.on_action(Action::custom("intercept"), move |_ctx| {
        seen.set(seen.get() + 1)
    });
    app.bind_key(KeyBinding {
        key: KeyCode::Home,
        modifiers: Modifiers::empty(),
        action: Action::custom("intercept"),
    });
    let before = app.scroll_state(&handle).expect("state").offset.y;
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Home, Modifiers::empty()),
    );
    assert_eq!(intercepted.get(), 1, "绑定优先于默认滚动");
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset.y,
        before,
        "被拦截后不得再走默认滚动"
    );
}

#[test]
fn keyboard_scrolls_focused_container_through_proxy() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(400.0)),
    );
    let track = NodeBuilder::boxed()
        .style(StyleBuilder::new().size(px(20.0), px(80.0)).build())
        .on_click(Action::custom("track"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), page)
        .expect("track");
    let thumb = NodeBuilder::boxed()
        .style(StyleBuilder::new().size(px(20.0), px(20.0)).build())
        .on_click(Action::custom("thumb"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), track)
        .expect("thumb");
    app.set_scroll_proxy(window, track, Some(pane))
        .expect("proxy");
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(track)));
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, pane).y,
        px(48.0),
        "焦点在 bar track 上时经代理滚所属容器"
    );
    assert_eq!(slot_offset(&app, window, page).y, px(0.0), "外层页面不动");

    assert!(app.set_focus(window, Some(thumb)));
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::PageDown, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, pane).y,
        px(148.0),
        "焦点在 thumb 上同样解析到 track 的代理目标（一页 = 视口高 100）"
    );
    assert_eq!(slot_offset(&app, window, page).y, px(0.0));
}

#[test]
fn keyboard_both_axis_mapping_and_bar_focus_proxy() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Both,
        48.0,
        LogicalSize::new(px(400.0), px(400.0)),
    );
    let row = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), pane)
        .expect("row");
    let track = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(180.0), px(0.0), px(20.0), px(80.0)))
        .on_click(Action::custom("bar"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("track");
    app.set_scroll_proxy(window, track, Some(pane))
        .expect("proxy");
    frame(&mut app, window);

    let press = |app: &mut App, code: KeyCode| {
        app.dispatch_input(window, InputEvent::key_down(code, Modifiers::empty()));
        app.window(window)
            .expect("window")
            .tree()
            .scroll_slot(pane)
            .expect("slot")
            .offset
    };

    assert!(app.set_focus(window, Some(row)));
    assert_eq!(
        press(&mut app, KeyCode::PageDown),
        LogicalPoint::new(px(0.0), px(150.0)),
        "Both 容器上 Page/Home/End 映射到纵轴"
    );
    assert_eq!(press(&mut app, KeyCode::Home), LogicalPoint::ZERO);
    assert_eq!(
        press(&mut app, KeyCode::End),
        LogicalPoint::new(px(0.0), px(250.0))
    );
    assert_eq!(
        press(&mut app, KeyCode::ArrowRight),
        LogicalPoint::new(px(48.0), px(250.0)),
        "方向键按轴映射到横轴，纵轴保持"
    );
    assert_eq!(
        press(&mut app, KeyCode::PageUp),
        LogicalPoint::new(px(48.0), px(100.0)),
        "Page 仍走纵轴，横轴保持"
    );

    assert!(app.set_focus(window, Some(track)));
    assert_eq!(
        press(&mut app, KeyCode::ArrowRight),
        LogicalPoint::new(px(96.0), px(100.0)),
        "焦点在 bar 上经代理滚容器的横轴"
    );
    assert_eq!(
        press(&mut app, KeyCode::ArrowDown),
        LogicalPoint::new(px(96.0), px(148.0))
    );
    assert_eq!(
        press(&mut app, KeyCode::End),
        LogicalPoint::new(px(96.0), px(250.0))
    );
    assert_eq!(
        press(&mut app, KeyCode::Home),
        LogicalPoint::new(px(96.0), px(0.0))
    );
}

#[test]
fn keyboard_page_falls_through_horizontal_inner_to_vertical_page() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(80.0)),
        ScrollAxes::Horizontal,
        48.0,
        LogicalSize::new(px(400.0), px(80.0)),
    );
    let row = NodeBuilder::boxed()
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), inner)
        .expect("row");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(row)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::PageDown, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, inner).x,
        px(0.0),
        "横向内层没有纵轴，PageDown 不得滚它"
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(150.0),
        "PageDown 沿候选链落到纵向页面（步长 = 页面视口高）"
    );

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowRight, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, inner).x,
        px(48.0),
        "横向动作仍由最近的横向容器消费"
    );
    assert_eq!(slot_offset(&app, window, page).y, px(150.0));
}

#[test]
fn keyboard_arrow_down_falls_through_horizontal_inner_to_vertical_page() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(80.0)),
        ScrollAxes::Horizontal,
        48.0,
        LogicalSize::new(px(400.0), px(80.0)),
    );
    let row = NodeBuilder::boxed()
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), inner)
        .expect("row");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(row)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, inner).x,
        px(0.0),
        "横向内层没有纵轴，ArrowDown 不得滚它"
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(48.0),
        "ArrowDown 沿候选链落到纵向页面（一行）"
    );

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowRight, Modifiers::empty()),
    );
    assert_eq!(slot_offset(&app, window, inner).x, px(48.0));
    assert_eq!(slot_offset(&app, window, page).y, px(48.0));
}

#[test]
fn hiding_the_focused_scroll_candidate_repairs_focus_before_keyboard_scrolling() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(80.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(200.0)),
    );
    let row = NodeBuilder::boxed()
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), inner)
        .expect("row");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(row)));

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            inner,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert_eq!(
        app.focus(window).node,
        None,
        "§5.3/§5.9：祖先隐藏使焦点失效，repair 必须清掉不可见的焦点"
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(0.0),
        "隐藏候选不得滚"
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "修复帧不得把不可见的焦点子树当成滚动目标"
    );

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(inner, StylePatch::default());
    assert!(app.set_focus(window, Some(row)));
    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "恢复可见并重新聚焦后，键盘滚动仍落到最近的滚动容器"
    );
    assert_eq!(slot_offset(&app, window, page).y, px(0.0));
}

#[test]
fn keyboard_page_down_falls_back_to_horizontal_when_chain_has_no_vertical() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(300.0), px(100.0)),
        ScrollAxes::Horizontal,
        48.0,
        LogicalSize::new(px(800.0), px(100.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(80.0)),
        ScrollAxes::Horizontal,
        48.0,
        LogicalSize::new(px(400.0), px(80.0)),
    );
    let row = NodeBuilder::boxed()
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), inner)
        .expect("row");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(row)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::PageDown, Modifiers::empty()),
    );
    assert_eq!(
        slot_offset(&app, window, inner).x,
        px(100.0),
        "纯横向链上 PageDown 回退到横轴（步长 = 内层视口宽）"
    );
    assert_eq!(slot_offset(&app, window, page).x, px(0.0));
}

#[test]
fn keyboard_boundary_does_not_chain_to_the_outer_container() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(80.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(120.0)),
    );
    let row = NodeBuilder::boxed()
        .on_click(Action::custom("row"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), inner)
        .expect("row");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(row)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::End, Modifiers::empty()),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(40.0), "内层到 max");
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "End 不得链式滚外层"
    );

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::PageDown, Modifiers::empty()),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(40.0), "内层保持夹紧");
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "PageDown 在边界不得链式滚外层"
    );

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::ArrowDown, Modifiers::empty()),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(40.0));
    assert_eq!(slot_offset(&app, window, page).y, px(0.0));
}

#[test]
fn the_event_buffer_is_bounded() {
    let (_rt, mut app, window) = setup();
    let capacity = super::event_queue::EVENT_QUEUE_CAPACITY;
    for _ in 0..capacity + 3 {
        app.dispatch(window, Event::CloseRequested);
    }
    assert_eq!(app.drain_events().len(), capacity, "容量是硬上限");
    assert_eq!(app.events_dropped(), 3, "溢出条数必须可观测");
}

#[test]
fn click_count_uses_the_event_time_stamp() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)))
        .paint(background())
        .on_click(Action::custom("hit"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    app.set_input_thresholds(InputThresholds {
        double_click_time: std::time::Duration::from_millis(500),
        double_click_distance: 4.0,
        drag_distance: 4.0,
    });
    let base = std::time::Instant::now();
    let click = |app: &mut App, at: std::time::Instant| {
        app.dispatch_input(
            window,
            InputEvent::pointer_down(
                LogicalPoint::new(px(20.0), px(20.0)),
                PointerButton::Primary,
                Modifiers::empty(),
            )
            .with_timestamp(at),
        );
        app.dispatch_input(
            window,
            InputEvent::pointer_up(
                LogicalPoint::new(px(20.0), px(20.0)),
                PointerButton::Primary,
                Modifiers::empty(),
            )
            .with_timestamp(at),
        )
    };
    assert_eq!(click(&mut app, base).click_count, 1);
    assert_eq!(
        click(&mut app, base + std::time::Duration::from_millis(100)).click_count,
        2
    );
    assert_eq!(
        click(&mut app, base + std::time::Duration::from_millis(1_100)).click_count,
        1,
        "阈值必须按事件时刻判定，不是分发时刻"
    );
    let _ = node;
}

fn scrollable_container(app: &mut App, window: WindowId) -> NodeId {
    let mut style = StyleBuilder::new().size(px(100.0), px(100.0)).build();
    style.clip = Clip::Bounds;
    let tree = app.window_mut(window).expect("window").tree_mut();
    let root = tree.root();
    NodeBuilder::boxed()
        .style(style)
        .build(tree, root)
        .expect("mount")
}

#[test]
fn a_modal_opened_without_any_focus_fills_the_first_focusable_node() {
    let (_rt, mut app, window) = setup();
    let activations = Rc::new(Cell::new(0_u32));
    let seen = activations.clone();
    app.on_action(Action::custom("modal.ok"), move |_ctx| {
        seen.set(seen.get() + 1);
    });
    let root = root_of(&app, window);
    let chart = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(10.0), px(10.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(10.0), px(10.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(app.focus(window).node, None, "前置：图表区不抢焦点");
    let _ = chart;

    let slot = Rc::new(Cell::new(None));
    let created = slot.clone();
    let mut spec = at_point(40.0, 40.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Opener,
        initial: InitialFocus::FirstFocusable,
    };
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    let _modal = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let ok = NodeBuilder::boxed()
                    .style(StyleBuilder::new().size(px(60.0), px(24.0)).build())
                    .on_click(Action::custom("modal.ok"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                created.set(Some(ok));
                Ok(())
            },
            None,
        )
        .expect("modal");
    let ok = slot.get().expect("ok button");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(ok),
        "打开瞬间就必须把焦点交给模态内第一个可聚焦节点"
    );

    let outcome = app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Enter, Modifiers::empty()),
    );
    assert_eq!(
        app.focus(window).node,
        Some(ok),
        "Enter 前焦点必须已移入模态"
    );
    assert_eq!(outcome.target, Some(ok), "Enter 必须有落点");
    assert_eq!(activations.get(), 1);
}

#[test]
fn enter_cannot_activate_a_background_button_behind_a_modal() {
    let (_rt, mut app, window) = setup();
    let background_hits = Rc::new(Cell::new(0_u32));
    let modal_hits = Rc::new(Cell::new(0_u32));
    let seen_background = background_hits.clone();
    app.on_action(Action::custom("background"), move |_ctx| {
        seen_background.set(seen_background.get() + 1);
    });
    let seen_modal = modal_hits.clone();
    app.on_action(Action::custom("modal.ok"), move |_ctx| {
        seen_modal.set(seen_modal.get() + 1);
    });

    let root = root_of(&app, window);
    let background = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(40.0)))
        .on_click(Action::custom("background"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(background)));

    let slot = Rc::new(Cell::new(None));
    let created = slot.clone();
    let mut spec = at_point(200.0, 100.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Opener,
        initial: InitialFocus::FirstFocusable,
    };
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    spec.opener = Some(background);
    let modal = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let ok = NodeBuilder::boxed()
                    .style(StyleBuilder::new().size(px(60.0), px(24.0)).build())
                    .on_click(Action::custom("modal.ok"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                created.set(Some(ok));
                Ok(())
            },
            None,
        )
        .expect("modal");
    let ok = slot.get().expect("ok button");
    frame(&mut app, window);
    assert_eq!(
        app.modal_scope(window),
        Some(popup_content(&app, window, modal)),
        "模态作用域根必须可查询"
    );

    let outcome = app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Enter, Modifiers::empty()),
    );
    assert_eq!(background_hits.get(), 0, "背景按钮不得被 Enter 激活");
    assert_eq!(
        outcome.target,
        Some(ok),
        "Enter 必须激活模态内第一个可聚焦节点"
    );
    assert_eq!(modal_hits.get(), 1);

    assert!(
        !app.dispatch_action(
            window,
            background,
            Action::custom("background"),
            ActionSource::Programmatic,
        ),
        "作用域外的程序化动作必须被拒绝"
    );
    assert_eq!(background_hits.get(), 0);
    assert!(app.dispatch_action(
        window,
        ok,
        Action::custom("modal.ok"),
        ActionSource::Programmatic
    ));
    assert_eq!(modal_hits.get(), 2);

    let root = root_of(&app, window);
    assert!(app.dispatch_action(window, root, Action::Dismiss, ActionSource::Programmatic));
    assert_eq!(popup_len(&app, window), 0, "Dismiss 必须关掉模态");
    assert_eq!(app.modal_scope(window), None, "关闭后模态作用域必须清空");
}

#[test]
fn removing_the_captured_node_releases_the_capture() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let panel = NodeBuilder::boxed()
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    let handle = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), panel)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.capture_pointer(window, handle));
    assert_eq!(app.pointer_captured(window), Some(handle));
    let _ = app.take_capture_requests();
    let _ = app.drain_events();

    assert!(app.remove_node(window, panel).is_ok());
    assert_eq!(
        app.pointer_captured(window),
        None,
        "不得返回已卸载的捕获目标"
    );
    assert_eq!(
        app.take_capture_requests(),
        vec![(window, false)],
        "必须请求平台释放捕获"
    );
    let events = app.drain_events();
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event, Event::Input(InputEvent::PointerCancel { .. }))),
        "必须派发 PointerCancel 观测事件：{events:?}"
    );
}

#[test]
fn held_keys_are_per_window_and_cleared_on_close() {
    let (_rt, mut app, window) = setup();
    let other = app.create_window(WindowOptions {
        title: "other".into(),
        size: LogicalSize::new(px(200.0), px(200.0)),
        ..WindowOptions::default()
    });
    frame(&mut app, window);
    frame(&mut app, other);

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::KeyA, Modifiers::empty()),
    );
    assert!(app.key_down(window, KeyCode::KeyA));
    assert!(
        !app.key_down(other, KeyCode::KeyA),
        "A 窗按住的键不得让 B 窗的查询为真"
    );

    assert!(app.close_window(window));
    assert!(
        !app.key_down(window, KeyCode::KeyA),
        "关窗必须清理该窗口的按住集合"
    );
}

#[test]
fn only_the_primary_button_drives_drag_sessions() {
    let (_rt, mut app, window) = setup();
    let phases = Rc::new(Cell::new(Vec::<DragPhase>::new()));
    let seen = phases.clone();
    app.on_action(Action::custom("grip"), move |ctx| {
        if let ActionSource::Drag { phase, .. } = ctx.source() {
            let mut list = seen.take();
            list.push(phase);
            seen.set(list);
        }
    });
    let root = root_of(&app, window);
    let grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)))
        .on_drag(Action::custom("grip"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(10.0), px(10.0)),
            PointerButton::Secondary,
            Modifiers::empty(),
        ),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(40.0), px(10.0)), Modifiers::empty()),
    );
    assert_eq!(app.drag_state(window), None, "次键不得启动拖拽");
    app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(40.0), px(10.0)),
            PointerButton::Secondary,
            Modifiers::empty(),
        ),
    );

    app.dispatch_input(
        window,
        InputEvent::pointer_down(
            LogicalPoint::new(px(10.0), px(10.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(40.0), px(10.0)), Modifiers::empty()),
    );
    assert_eq!(
        app.drag_state(window).map(|state| state.node()),
        Some(grip),
        "主键必须启动拖拽"
    );

    app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(40.0), px(10.0)),
            PointerButton::Secondary,
            Modifiers::empty(),
        ),
    );
    assert!(
        app.drag_state(window).is_some(),
        "次键抬起不得结束主键的拖拽"
    );
    assert_eq!(phases.take(), vec![DragPhase::Start]);

    app.dispatch_input(
        window,
        InputEvent::pointer_up(
            LogicalPoint::new(px(40.0), px(10.0)),
            PointerButton::Primary,
            Modifiers::empty(),
        ),
    );
    assert_eq!(app.drag_state(window), None);
    assert_eq!(phases.take(), vec![DragPhase::End]);
}

#[test]
fn diagonal_wheel_picks_one_winner_and_does_not_split_the_delta() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 100.0);
    let mut inner_style = StyleBuilder::new().size(px(100.0), px(50.0)).build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount");
    frame(&mut app, window);

    let outer_handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("outer scrollable");
    app.set_scroll_content(&outer_handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("outer content");
    let inner_handle = app
        .make_scroll(
            window,
            inner,
            ScrollConfig {
                axes: ScrollAxes::Horizontal,
                line_height: px(48.0),
            },
        )
        .expect("inner scrollable");
    app.set_scroll_content(&inner_handle, LogicalSize::new(px(400.0), px(50.0)))
        .expect("inner content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::Scroll {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            delta: LogicalPoint::new(px(-12.0), px(-3.0)),
            unit: ScrollUnit::Pixel,
            phase: ScrollPhase::Discrete,
            modifiers: Modifiers::empty(),
            timestamp: std::time::Instant::now(),
        },
    );
    let inner_state = app.scroll_state(&inner_handle).expect("inner state");
    assert_eq!(
        inner_state.offset.x,
        px(12.0),
        "单赢家必须吃整段 dx（不按轴拆给不同容器）"
    );
    assert_eq!(inner_state.offset.y, px(0.0), "内层没有纵向能力");
    assert_eq!(
        app.scroll_state(&outer_handle)
            .expect("outer state")
            .offset
            .y,
        px(0.0),
        "余量不得结转给外层容器"
    );
}

fn mount_wheel_pane(app: &mut App, window: WindowId, outer: NodeId, height: f32) -> NodeId {
    let mut style = Style::default();
    style.clip = Clip::Bounds;
    NodeBuilder::boxed()
        .style(style)
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(200.0), px(height)))
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount inner pane")
}

fn nested_wheel_app(
    inner_content: f32,
    outer_content: f32,
) -> (tokio::runtime::Runtime, App, WindowId, NodeId, NodeId) {
    let (rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    let inner = mount_wheel_pane(&mut app, window, outer, 100.0);
    frame(&mut app, window);
    let outer_handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("outer scrollable");
    app.set_scroll_content(
        &outer_handle,
        LogicalSize::new(px(200.0), px(outer_content)),
    )
    .expect("outer content");
    let inner_handle = app
        .make_scroll(
            window,
            inner,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("inner scrollable");
    app.set_scroll_content(
        &inner_handle,
        LogicalSize::new(px(200.0), px(inner_content)),
    )
    .expect("inner content");
    frame(&mut app, window);
    (rt, app, window, outer, inner)
}

fn dispatch_wheel(
    app: &mut App,
    window: WindowId,
    position: LogicalPoint,
    lines: f32,
    timestamp: std::time::Instant,
) {
    app.dispatch_input(
        window,
        InputEvent::Scroll {
            position,
            delta: LogicalPoint::new(px(0.0), px(lines)),
            unit: ScrollUnit::Line,
            phase: ScrollPhase::Discrete,
            modifiers: Modifiers::empty(),
            timestamp,
        },
    );
}

fn settle_frames(app: &mut App, window: WindowId) {
    app.advance_clock(std::time::Duration::from_millis(400));
    frame(app, window);
}

fn wheel_offset(app: &App, window: WindowId, node: NodeId) -> Option<LogicalPoint> {
    app.window(window)
        .expect("window")
        .tree()
        .scroll_slot(node)
        .map(|slot| slot.offset)
}

#[test]
fn wheel_over_inner_content_scrolls_only_inner() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = std::time::Instant::now();
    for step in 0..3 {
        dispatch_wheel(
            &mut app,
            window,
            LogicalPoint::new(px(50.0), px(50.0)),
            -1.0,
            base + std::time::Duration::from_millis(50 * step),
        );
    }
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(144.0))),
        "内层内容上的 3 行滚轮只滚内层"
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::ZERO),
        "同一序列外层必须保持不动"
    );
}

#[test]
fn line_wheel_applies_immediately_and_accumulates_in_one_frame() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("content");
    frame(&mut app, window);

    let base = std::time::Instant::now();
    for step in 0..2 {
        dispatch_wheel(
            &mut app,
            window,
            LogicalPoint::new(px(50.0), px(50.0)),
            -1.0,
            base + std::time::Duration::from_millis(50 * step),
        );
    }
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::new(px(0.0), px(96.0))),
        "行滚轮必须立即到位，同一帧内两次刻度累加为 96 px，不得有待等待动画"
    );
    assert!(
        !app.has_animations(),
        "行滚轮必须立即到位，不得创建滚动动画"
    );
}

#[test]
fn pixel_wheel_applies_immediately() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::Scroll {
            position: LogicalPoint::new(px(50.0), px(50.0)),
            delta: LogicalPoint::new(px(0.0), px(-30.0)),
            unit: ScrollUnit::Pixel,
            phase: ScrollPhase::Discrete,
            modifiers: Modifiers::empty(),
            timestamp: std::time::Instant::now(),
        },
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::new(px(0.0), px(30.0))),
        "单轴 Pixel 滚轮必须同帧立即到位"
    );
    assert!(!app.has_animations(), "Pixel 滚轮不得创建滚动动画");
}

#[test]
fn inner_at_end_does_not_move_outer_in_same_sequence() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(148.0, 400.0);
    let base = std::time::Instant::now();
    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base,
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "前置条件：内层已到边界"
    );

    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base + std::time::Duration::from_millis(50),
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "内层停在边界"
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::ZERO),
        "同一序列的余量必须丢弃：外层不得移动"
    );
}

#[test]
fn new_sequence_after_idle_moves_outer_when_inner_at_end() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(148.0, 400.0);
    let base = std::time::Instant::now();
    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base,
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "前置条件：内层已到边界"
    );

    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base + std::time::Duration::from_millis(50),
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "同一序列内层停在边界"
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::ZERO),
        "同一序列的余量必须丢弃：旧链式会结转并让外层离开 0"
    );

    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base + std::time::Duration::from_millis(500),
    );
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "新序列不从内层边界继续"
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "间隔超过序列空闲阈值后重新仲裁：外层整包消费 48 px 并立即到位（旧动画实现此处仍是 0）"
    );
}

#[test]
fn wheel_sequence_latches_target_when_pointer_moves() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = std::time::Instant::now();
    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base,
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "前置条件：内层已滚 1 行"
    );

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(120.0)), Modifiers::empty()),
    );
    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(120.0)),
        -1.0,
        base + std::time::Duration::from_millis(50),
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(96.0))),
        "指针移到页面后同一序列仍锁定内层"
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::ZERO),
        "序列内不得因指针移动改滚外层"
    );
}

#[test]
fn new_sequence_after_idle_retargets_to_hovered_container() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = std::time::Instant::now();
    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(50.0)),
        -1.0,
        base,
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "前置条件：内层已滚 1 行"
    );

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(120.0)), Modifiers::empty()),
    );
    dispatch_wheel(
        &mut app,
        window,
        LogicalPoint::new(px(50.0), px(120.0)),
        -1.0,
        base + std::time::Duration::from_millis(500),
    );
    settle_frames(&mut app, window);
    assert_eq!(
        wheel_offset(&app, window, inner),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "新序列必须重新命中：内层不再接收"
    );
    assert_eq!(
        wheel_offset(&app, window, outer),
        Some(LogicalPoint::new(px(0.0), px(48.0))),
        "新序列按指针位置重定位到外层"
    );
}

#[test]
fn scroll_to_clamps_both_axes_and_keeps_the_other_axis_untouched() {
    let (_rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Both,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(600.0), px(600.0)))
        .expect("content");
    frame(&mut app, window);
    assert_eq!(
        app.scroll_state(&handle).expect("state").axes,
        ScrollAxes::Both
    );

    app.scroll_to(&handle, LogicalPoint::new(px(120.0), px(80.0)))
        .expect("both axes");
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(120.0), px(80.0)),
        "双轴目标一次写入两轴"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(200.0), px(80.0)))
        .expect("x only");
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(200.0), px(80.0)),
        "只滚 x 时 y 保持"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(200.0), px(140.0)))
        .expect("y only");
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(200.0), px(140.0)),
        "只滚 y 时 x 保持"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(10_000.0), px(10_000.0)))
        .expect("clamp");
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(400.0), px(450.0)),
        "两轴按各自滚动范围独立夹紧"
    );
}

#[test]
fn default_scroll_config_stays_on_the_vertical_single_axis() {
    let (_rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(window, container, ScrollConfig::default())
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(600.0), px(600.0)))
        .expect("content");
    frame(&mut app, window);

    let state = app.scroll_state(&handle).expect("state");
    assert_eq!(state.axes, ScrollAxes::Vertical);
    assert_eq!(state.content, LogicalSize::new(px(600.0), px(600.0)));
    app.scroll_to(&handle, LogicalPoint::new(px(120.0), px(80.0)))
        .expect("scroll");
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(0.0), px(80.0)),
        "默认纵向容器的横向偏移恒 0（旧行为不变）"
    );
}

fn scroll_event(
    position: LogicalPoint,
    delta: LogicalPoint,
    unit: ScrollUnit,
    phase: ScrollPhase,
    timestamp: Instant,
) -> InputEvent {
    InputEvent::Scroll {
        position,
        delta,
        unit,
        phase,
        modifiers: Modifiers::empty(),
        timestamp,
    }
}

fn slot_offset(app: &App, window: WindowId, node: NodeId) -> LogicalPoint {
    wheel_offset(app, window, node).expect("scroll slot")
}

fn scroll_session_of(app: &App, window: WindowId) -> Option<ScrollSession> {
    app.window(window).expect("window").pointer().scroll_session
}

fn mount_scrollable(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    size: LogicalSize,
    axes: ScrollAxes,
    line_height: f32,
    content: LogicalSize,
) -> (NodeId, ScrollHandle) {
    let mut style = StyleBuilder::new().size(size.width, size.height).build();
    style.clip = Clip::Bounds;
    let node = NodeBuilder::boxed()
        .style(style)
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount scrollable");
    frame(app, window);
    let handle = app
        .make_scroll(
            window,
            node,
            ScrollConfig {
                axes,
                line_height: px(line_height),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, content).expect("content");
    frame(app, window);
    (node, handle)
}

#[test]
fn continuous_phases_bound_sequence() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let base = Instant::now();
    let event = |phase: ScrollPhase, lines: f32, offset: Duration| {
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(lines)),
            ScrollUnit::Line,
            phase,
            base + offset,
        )
    };

    app.dispatch_input(window, event(ScrollPhase::Begin, -1.0, Duration::ZERO));
    let session = scroll_session_of(&app, window).expect("Begin 建立会话");
    assert_eq!(session.target, inner);
    assert_eq!(session.kind, SessionKind::Continuous);
    assert_eq!(session.ended_at, None);
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));

    app.dispatch_input(
        window,
        event(ScrollPhase::Update, -1.0, Duration::from_millis(50)),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(96.0));
    app.dispatch_input(
        window,
        event(ScrollPhase::Momentum, -1.0, Duration::from_millis(100)),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(144.0));

    app.dispatch_input(
        window,
        event(ScrollPhase::End, 0.0, Duration::from_millis(150)),
    );
    let session = scroll_session_of(&app, window).expect("End 只收盘，不清会话");
    assert_eq!(session.ended_at, Some(base + Duration::from_millis(150)));
    assert_eq!(session.last_event_at, base + Duration::from_millis(150));
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(144.0),
        "零 delta End 不得处理 delta"
    );

    app.dispatch_input(
        window,
        event(ScrollPhase::Cancel, -1.0, Duration::from_millis(160)),
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "Cancel 立即清会话"
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(144.0),
        "Cancel 不处理 delta"
    );

    app.dispatch_input(
        window,
        event(ScrollPhase::Begin, -1.0, Duration::from_millis(200)),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(192.0));
    app.dispatch_input(
        window,
        event(ScrollPhase::End, 0.0, Duration::from_millis(250)),
    );
    assert!(
        scroll_session_of(&app, window).is_some_and(|session| session.ended_at.is_some()),
        "零 delta End 对连续会话只置 ended_at"
    );

    app.dispatch_input(
        window,
        event(ScrollPhase::Begin, -1.0, Duration::from_millis(300)),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(240.0));
    app.dispatch_input(
        window,
        event(ScrollPhase::Cancel, 0.0, Duration::from_millis(350)),
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "零 delta Cancel 也生效"
    );

    app.dispatch_input(
        window,
        event(ScrollPhase::Discrete, -1.0, Duration::from_millis(400)),
    );
    let session = scroll_session_of(&app, window).expect("Discrete 建立会话");
    assert_eq!(session.kind, SessionKind::Discrete);
    assert_eq!(slot_offset(&app, window, inner).y, px(288.0));
    app.dispatch_input(
        window,
        event(ScrollPhase::End, 0.0, Duration::from_millis(450)),
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "Discrete 会话的 End 直接清"
    );
    let _ = outer;
}

#[test]
fn removing_latched_container_mid_sequence_does_not_panic() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(inner)
    );

    assert!(app.remove_node(window, inner).is_ok());
    assert!(
        scroll_session_of(&app, window).is_none(),
        "目标卸载必须清理会话"
    );
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(48.0),
        "下一事件重新仲裁到外层且不 panic"
    );
}

#[test]
fn removing_proxy_target_falls_back_to_ancestor() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(400.0)),
    );
    let track = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(120.0), px(0.0), px(20.0), px(80.0)),
    );
    app.set_scroll_proxy(window, track, Some(pane))
        .expect("proxy");
    frame(&mut app, window);

    let base = Instant::now();
    let position = LogicalPoint::new(px(125.0), px(40.0));
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, pane).y, px(48.0));
    assert_eq!(slot_offset(&app, window, page).y, px(0.0));

    assert!(app.remove_node(window, pane).is_ok());
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(48.0),
        "代理目标失效后落到祖先，不 panic"
    );
}

#[test]
fn wheel_over_scroll_proxy_scrolls_target() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(400.0)),
    );
    let track = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(120.0), px(0.0), px(20.0), px(80.0)),
    );
    app.set_scroll_proxy(window, track, Some(pane))
        .expect("proxy");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(125.0), px(40.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, pane).y,
        px(48.0),
        "命中代理节点必须滚它的目标容器"
    );
    assert_eq!(slot_offset(&app, window, page).y, px(0.0), "外层不得滚动");
}

#[test]
fn wheel_proxy_target_at_end_chains_to_ancestor_on_new_sequence() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(148.0)),
    );
    let track = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(120.0), px(0.0), px(20.0), px(80.0)),
    );
    app.set_scroll_proxy(window, track, Some(pane))
        .expect("proxy");
    frame(&mut app, window);

    let base = Instant::now();
    let position = LogicalPoint::new(px(125.0), px(40.0));
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, pane).y, px(48.0), "内层到边界");
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "同一序列余量丢弃"
    );

    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(500),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(48.0),
        "新序列重新仲裁：代理目标在边界，候选链继续到祖先"
    );
    assert_eq!(slot_offset(&app, window, pane).y, px(48.0));
}

#[test]
fn vertical_wheel_over_horizontal_inner_scrolls_outer() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 100.0);
    let mut inner_style = StyleBuilder::new().size(px(100.0), px(50.0)).build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount");
    frame(&mut app, window);
    let outer_handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("outer scrollable");
    app.set_scroll_content(&outer_handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("outer content");
    let inner_handle = app
        .make_scroll(
            window,
            inner,
            ScrollConfig {
                axes: ScrollAxes::Horizontal,
                line_height: px(48.0),
            },
        )
        .expect("inner scrollable");
    app.set_scroll_content(&inner_handle, LogicalSize::new(px(400.0), px(50.0)))
        .expect("inner content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(20.0), px(20.0)),
            LogicalPoint::new(px(0.0), px(-3.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        app.scroll_state(&inner_handle).expect("inner state").offset,
        LogicalPoint::ZERO,
        "横向内层不能消费纵向分量"
    );
    assert_eq!(
        app.scroll_state(&outer_handle)
            .expect("outer state")
            .offset
            .y,
        px(3.0),
        "候选链继续到可消费的外层"
    );
}

#[test]
fn shift_wheel_swaps_axes_before_target_resolution() {
    let (_rt, mut app, window) = setup();
    let outer = mount_scroll_container(&mut app, window, 100.0);
    let mut inner_style = StyleBuilder::new().size(px(100.0), px(50.0)).build();
    inner_style.clip = Clip::Bounds;
    let inner = NodeBuilder::boxed()
        .style(inner_style)
        .build(app.window_mut(window).expect("window").tree_mut(), outer)
        .expect("mount");
    frame(&mut app, window);
    let outer_handle = app
        .make_scroll(
            window,
            outer,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("outer scrollable");
    app.set_scroll_content(&outer_handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("outer content");
    let inner_handle = app
        .make_scroll(
            window,
            inner,
            ScrollConfig {
                axes: ScrollAxes::Horizontal,
                line_height: px(48.0),
            },
        )
        .expect("inner scrollable");
    app.set_scroll_content(&inner_handle, LogicalSize::new(px(400.0), px(50.0)))
        .expect("inner content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::Scroll {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            delta: LogicalPoint::new(px(0.0), px(-3.0)),
            unit: ScrollUnit::Pixel,
            phase: ScrollPhase::Discrete,
            modifiers: Modifiers::SHIFT,
            timestamp: Instant::now(),
        },
    );
    assert_eq!(
        app.scroll_state(&inner_handle)
            .expect("inner state")
            .offset
            .x,
        px(3.0),
        "SHIFT 必须在 raw 空间换轴后再解析目标"
    );
    assert_eq!(
        app.scroll_state(&outer_handle).expect("outer state").offset,
        LogicalPoint::ZERO
    );
}

#[test]
fn dual_axis_container_consumes_both_axes() {
    let (_rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Both,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(500.0), px(500.0)))
        .expect("content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(-12.0), px(-3.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(12.0), px(3.0)),
        "双轴容器一次 scroll_to 写入两轴"
    );
}

#[test]
fn dual_axis_clamps_each_axis_independently() {
    let (_rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Both,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(600.0), px(600.0)))
        .expect("content");
    frame(&mut app, window);
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let base = Instant::now();

    app.scroll_to(&handle, LogicalPoint::new(px(100.0), px(120.0)))
        .expect("baseline");
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-30.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(100.0), px(150.0)),
        "只滚一轴时另一轴保持"
    );

    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(-30.0), px(0.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(130.0), px(150.0)),
        "另一方向滚轮同样不重置对方轴"
    );

    app.scroll_to(&handle, LogicalPoint::new(px(400.0), px(10.0)))
        .expect("x 到边界");
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(-30.0), px(-30.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base + Duration::from_millis(500),
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(400.0), px(40.0)),
        "一轴到边界不影响另一轴"
    );
}

#[test]
fn disabled_axis_stays_zero_under_wheel() {
    let (_rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(500.0), px(500.0)))
        .expect("content");
    frame(&mut app, window);
    let base = Instant::now();

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(-30.0), px(0.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::ZERO,
        "未启用轴不得消费"
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "不可消费时不建立会话"
    );

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-30.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::new(px(0.0), px(30.0)),
        "启用轴照常消费"
    );
}

#[test]
fn wheel_scroll_refreshes_hover_under_pointer() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(700.0)),
    );
    let first = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0)),
    );
    let second = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(0.0), px(300.0), px(200.0), px(100.0)),
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(50.0)), Modifiers::empty()),
    );
    assert_eq!(app.hovered(window), Some(first));

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-300.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(slot_offset(&app, window, page).y, px(300.0));
    assert_eq!(
        app.hovered(window),
        Some(second),
        "滚动后必须按指针重新命中并刷新 hover"
    );
}

#[test]
fn wheel_without_movement_requests_no_frame() {
    let (_rt, mut app, window) = setup();
    let container = mount_scroll_container(&mut app, window, 150.0);
    frame(&mut app, window);
    let handle = app
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(150.0)))
        .expect("content");
    frame(&mut app, window);
    let requests = app.frame_requests();

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-30.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        app.scroll_state(&handle).expect("state").offset,
        LogicalPoint::ZERO
    );
    assert_eq!(
        app.frame_requests(),
        requests,
        "没有实际滚动不得请求帧（I7）"
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "没有可消费候选时不建立会话"
    );
}

#[test]
fn wheel_outside_modal_scope_is_dropped() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let mut spec = at_point(250.0, 150.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::Container,
    };
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    let _modal = open_box(&mut app, window, spec, (80.0, 60.0));
    frame(&mut app, window);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "模态作用域外的滚轮必须丢弃"
    );
    assert!(scroll_session_of(&app, window).is_none());
}

#[test]
fn modal_overlay_lifecycle_clears_scroll_sequence() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let base = Instant::now();
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, page).y, px(48.0));
    let session = scroll_session_of(&app, window).expect("会话已建立");
    assert_eq!(session.target, page);

    let mut spec = at_point(250.0, 150.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::Container,
    };
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    let modal = open_box(&mut app, window, spec, (200.0, 150.0));
    assert!(
        scroll_session_of(&app, window).is_none(),
        "模态浮层创建必须清会话"
    );

    let modal_content = popup_content(&app, window, modal);
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        modal_content,
        LogicalSize::new(px(150.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(150.0), px(400.0)),
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(300.0), px(200.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(slot_offset(&app, window, pane).y, px(48.0));
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(pane)
    );

    app.close_popup(modal).expect("关闭模态");
    assert!(
        scroll_session_of(&app, window).is_none(),
        "模态浮层关闭必须清会话"
    );
}

#[test]
fn closing_a_modal_clears_a_session_targeting_its_background() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let mut spec = at_point(250.0, 150.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::Container,
    };
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    let modal = open_box(&mut app, window, spec, (200.0, 150.0));
    app.window_mut(window)
        .expect("window")
        .pointer_mut()
        .scroll_session = Some(ScrollSession {
        target: page,
        kind: SessionKind::Discrete,
        last_event_at: Instant::now(),
        ended_at: None,
        velocity: LogicalPoint::ZERO,
    });
    app.close_popup(modal).expect("关闭模态");
    assert!(
        scroll_session_of(&app, window).is_none(),
        "关闭模态必须清掉指向背景容器的会话，不能只依赖目标节点被删除"
    );
}

#[test]
fn wheel_on_a_modal_scrim_is_dropped() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let mut spec = at_point(100.0, 50.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::Container,
    };
    spec.dismiss = DismissPolicy::Explicit {
        outside: false,
        escape: true,
    };
    spec.scrim = Some(ScrimSpec::default());
    let _modal = open_box(&mut app, window, spec, (100.0, 80.0));
    frame(&mut app, window);
    assert_eq!(popup_len(&app, window), 2, "模态必须有 scrim 条目");
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(250.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "滚轮落在 scrim 上不得滚背景页面"
    );
    assert!(scroll_session_of(&app, window).is_none());
}

#[test]
fn deeply_nested_candidates_no_panic() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let mut chain = Vec::new();
    let mut parent = root;
    for _ in 0..12 {
        let mut style = StyleBuilder::new().size(px(200.0), px(150.0)).build();
        style.clip = Clip::Bounds;
        let node = NodeBuilder::boxed()
            .style(style)
            .build(app.window_mut(window).expect("window").tree_mut(), parent)
            .expect("mount");
        chain.push(node);
        parent = node;
    }
    frame(&mut app, window);
    let scrollable = chain[3];
    let handle = app
        .make_scroll(
            window,
            scrollable,
            ScrollConfig {
                axes: ScrollAxes::Vertical,
                line_height: px(48.0),
            },
        )
        .expect("scrollable");
    app.set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
        .expect("content");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, scrollable).y,
        px(48.0),
        "12 层嵌套中距命中节点 9 层的容器仍可被候选链解析（不设 8 层截断）"
    );
}

#[test]
fn window_focus_loss_clears_scroll_sequence() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(148.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0), "内层到边界");
    assert!(scroll_session_of(&app, window).is_some());

    app.apply_window_focus(window, false);
    assert!(
        scroll_session_of(&app, window).is_none(),
        "窗口失焦必须清会话"
    );

    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(48.0),
        "失焦后的滚轮重新仲裁到外层"
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
}

#[test]
fn scroll_proxy_api_validates_and_clears() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (pane, _pane_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(400.0)),
    );
    let track = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(120.0), px(0.0), px(20.0), px(80.0)),
    );
    let bare = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(150.0), px(80.0), px(20.0), px(20.0)),
    );
    frame(&mut app, window);

    assert!(
        app.set_scroll_proxy(window, track, Some(pane)).is_ok(),
        "合法代理"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .scroll_proxy(track),
        Some(pane)
    );

    let unknown = WindowId::for_test(999);
    assert!(matches!(
        app.set_scroll_proxy(unknown, track, Some(pane)),
        Err(EngineError::UnknownWindow { window }) if window == unknown
    ));

    let gone = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(120.0), px(80.0), px(20.0), px(20.0)),
    );
    assert!(app.remove_node(window, gone).is_ok());
    assert!(matches!(
        app.set_scroll_proxy(window, gone, Some(pane)),
        Err(EngineError::StaleNode { node }) if node == gone
    ));

    assert!(matches!(
        app.set_scroll_proxy(window, track, Some(bare)),
        Err(EngineError::NotScrollable { node }) if node == bare
    ));
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .scroll_proxy(track),
        Some(pane),
        "校验失败不得半写代理"
    );

    assert!(matches!(
        app.set_scroll_proxy(window, pane, Some(pane)),
        Err(EngineError::InvalidScrollProxy { node, target }) if node == pane && target == pane
    ));
    assert!(matches!(
        app.set_scroll_proxy(window, page, Some(pane)),
        Err(EngineError::InvalidScrollProxy { node, target }) if node == page && target == pane
    ));

    assert!(app.set_scroll_proxy(window, track, None).is_ok());
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .scroll_proxy(track),
        None,
        "None 清除代理"
    );
}

#[test]
fn continuous_end_then_momentum_keeps_target() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let event = |phase: ScrollPhase, lines: f32, offset: Duration| {
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(lines)),
            ScrollUnit::Line,
            phase,
            base + offset,
        )
    };

    app.dispatch_input(window, event(ScrollPhase::Begin, -1.0, Duration::ZERO));
    app.dispatch_input(
        window,
        event(ScrollPhase::Update, -1.0, Duration::from_millis(50)),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(96.0));
    app.dispatch_input(
        window,
        event(ScrollPhase::End, 0.0, Duration::from_millis(100)),
    );
    assert!(
        scroll_session_of(&app, window).is_some_and(|session| session.ended_at.is_some()),
        "End 只进入 Grace"
    );

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(120.0)), Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        event(ScrollPhase::Momentum, -1.0, Duration::from_millis(150)),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(144.0),
        "IDLE 内的 Momentum 沿用闩锁目标"
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(0.0),
        "惯性不得因指针移动改滚外层"
    );
    let session = scroll_session_of(&app, window).expect("Grace 会话保持");
    assert_eq!(session.target, inner);
    assert_eq!(session.kind, SessionKind::Continuous);
}

#[test]
fn timestamp_sequence_boundaries_are_monotonic_and_robust() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(148.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let wheel = |offset: Duration| {
        scroll_event(
            position,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + offset,
        )
    };

    app.dispatch_input(window, wheel(Duration::ZERO));
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0), "内层到边界");
    app.dispatch_input(window, wheel(Duration::ZERO));
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(0.0),
        "同一时间戳仍在同一序列内"
    );
    app.dispatch_input(
        window,
        InputEvent::Scroll {
            position,
            delta: LogicalPoint::new(px(0.0), px(-1.0)),
            unit: ScrollUnit::Line,
            phase: ScrollPhase::Discrete,
            modifiers: Modifiers::empty(),
            timestamp: base - Duration::from_millis(50),
        },
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(0.0),
        "回退的时间戳按饱和零间隔处理，仍在同一序列"
    );
    app.dispatch_input(window, wheel(Duration::from_millis(500)));
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(48.0),
        "超过 IDLE 后新序列重新仲裁到外层"
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
}

#[test]
fn wheel_hover_refresh_skipped_during_pointer_capture() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(700.0)),
    );
    let first = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0)),
    );
    let _second = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(0.0), px(300.0), px(200.0), px(100.0)),
    );
    let third = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(0.0), px(450.0), px(200.0), px(100.0)),
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(50.0)), Modifiers::empty()),
    );
    assert_eq!(app.hovered(window), Some(first));
    assert!(app.capture_pointer(window, page));

    let base = Instant::now();
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-300.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, page).y, px(300.0));
    assert_eq!(
        app.hovered(window),
        Some(first),
        "指针捕获期间不得刷新 hover"
    );

    assert!(app.release_pointer(window));
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-150.0)),
            ScrollUnit::Pixel,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(slot_offset(&app, window, page).y, px(450.0));
    assert_eq!(
        app.hovered(window),
        Some(third),
        "释放捕获后滚动恢复 hover 刷新"
    );
}

#[test]
fn scroll_sequences_are_isolated_per_window() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(148.0)),
    );

    let other = app.create_window(WindowOptions {
        title: "other".into(),
        size: LogicalSize::new(px(400.0), px(300.0)),
        ..WindowOptions::default()
    });
    frame(&mut app, other);
    let other_root = root_of(&app, other);
    let (other_container, _other_handle) = mount_scrollable(
        &mut app,
        other,
        other_root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );

    let base = Instant::now();
    let first = LogicalPoint::new(px(50.0), px(50.0));
    app.dispatch_input(
        window,
        scroll_event(
            first,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "窗口 1 内层到边界"
    );
    app.dispatch_input(
        other,
        scroll_event(
            first,
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, other, other_container).y,
        px(48.0),
        "窗口 2 独立闩锁自己的容器"
    );

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(120.0)), Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(120.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(100),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "窗口 2 的会话不得影响窗口 1 的闩锁"
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
}

#[test]
fn hint_based_target_selection_uses_first_event_delta() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (outer, _outer_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(600.0)),
    );
    let (inner, _inner_handle) = mount_scrollable(
        &mut app,
        window,
        outer,
        LogicalSize::new(px(200.0), px(100.0)),
        ScrollAxes::Vertical,
        20.0,
        LogicalSize::new(px(200.0), px(600.0)),
    );
    frame(&mut app, window);
    let base = Instant::now();

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(20.0),
        "首事件按命中候选自己的 line_height 换算并选中内层"
    );
    assert_eq!(slot_offset(&app, window, outer).y, px(0.0));

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(50.0), px(120.0)), Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(120.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(40.0),
        "序列内沿用闩锁目标，不按新指针位置重新选择"
    );
    assert_eq!(slot_offset(&app, window, outer).y, px(0.0));
}

#[test]
fn wheel_without_hit_never_scrolls_the_latched_target() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = Instant::now();
    let inside = LogicalPoint::new(px(50.0), px(50.0));
    let outside = LogicalPoint::new(px(500.0), px(400.0));
    let delta = LogicalPoint::new(px(0.0), px(-1.0));

    app.dispatch_input(
        window,
        scroll_event(inside, delta, ScrollUnit::Line, ScrollPhase::Discrete, base),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "前置条件：内层已被闩锁并滚动"
    );
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(inner)
    );

    app.dispatch_input(
        window,
        scroll_event(
            outside,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "无命中时必须丢弃事件：不得滚动闩锁目标"
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(0.0),
        "无命中时也不得滚动其它容器"
    );
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(inner),
        "无命中的 Discrete 不改变闩锁目标"
    );

    app.dispatch_input(
        window,
        scroll_event(
            outside,
            LogicalPoint::ZERO,
            ScrollUnit::Line,
            ScrollPhase::End,
            base + Duration::from_millis(100),
        ),
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "无命中的零 delta End 仍必须清理离散会话"
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));

    app.dispatch_input(
        window,
        scroll_event(
            inside,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(150),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(96.0),
        "会话清空后重新仲裁"
    );

    app.dispatch_input(
        window,
        scroll_event(
            outside,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Update,
            base + Duration::from_millis(200),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(96.0),
        "无命中的 Update 不得滚动闩锁目标"
    );
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(inner)
    );

    app.dispatch_input(
        window,
        scroll_event(
            outside,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Cancel,
            base + Duration::from_millis(250),
        ),
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "无命中的 Cancel 必须清会话"
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(96.0),
        "Cancel 不处理 delta"
    );
    assert_eq!(slot_offset(&app, window, outer).y, px(0.0));
}

#[test]
fn end_without_session_does_not_scroll_or_create_a_session() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(50.0), px(50.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::End,
            Instant::now(),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(0.0),
        "无会话的非零 End 不得滚动任何容器"
    );
    assert_eq!(slot_offset(&app, window, outer).y, px(0.0));
    assert!(
        scroll_session_of(&app, window).is_none(),
        "无会话的非零 End 不得建立新会话"
    );
}

#[test]
fn zero_delta_begin_clears_the_session_without_a_new_target() {
    let (_rt, mut app, window, _outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let delta = LogicalPoint::new(px(0.0), px(-1.0));

    app.dispatch_input(
        window,
        scroll_event(
            position,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
    assert!(scroll_session_of(&app, window).is_some());

    app.dispatch_input(
        window,
        scroll_event(
            position,
            LogicalPoint::ZERO,
            ScrollUnit::Line,
            ScrollPhase::Begin,
            base + Duration::from_millis(50),
        ),
    );
    assert!(
        scroll_session_of(&app, window).is_none(),
        "零 delta Begin 必须清旧会话"
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "零 delta Begin 不得滚动"
    );

    app.dispatch_input(
        window,
        scroll_event(
            position,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Update,
            base + Duration::from_millis(100),
        ),
    );
    let session = scroll_session_of(&app, window).expect("Update 重新仲裁并建立会话");
    assert_eq!(session.target, inner);
    assert_eq!(session.kind, SessionKind::Continuous);
    assert_eq!(slot_offset(&app, window, inner).y, px(96.0));
}

#[test]
fn latched_target_hidden_mid_sequence_is_retargeted() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let delta = LogicalPoint::new(px(0.0), px(-1.0));

    app.dispatch_input(
        window,
        scroll_event(
            position,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(inner)
    );

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch(
            inner,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        scroll_event(
            position,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(48.0),
        "闩锁目标被隐藏后下一滚轮必须重新仲裁到外层"
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "隐藏后的旧目标不得再滚动"
    );
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(outer)
    );
}

#[test]
fn latched_target_disabled_mid_sequence_is_retargeted() {
    let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
    let base = Instant::now();
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let delta = LogicalPoint::new(px(0.0), px(-1.0));

    app.dispatch_input(
        window,
        scroll_event(
            position,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base,
        ),
    );
    assert_eq!(slot_offset(&app, window, inner).y, px(48.0));
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(inner)
    );

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch(
            inner,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        scroll_event(
            position,
            delta,
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            base + Duration::from_millis(50),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, outer).y,
        px(48.0),
        "闩锁目标被禁用后下一滚轮必须重新仲裁到外层"
    );
    assert_eq!(
        slot_offset(&app, window, inner).y,
        px(48.0),
        "禁用后的旧目标不得再滚动"
    );
    assert_eq!(
        scroll_session_of(&app, window).map(|session| session.target),
        Some(outer)
    );
}

#[test]
fn end_with_dead_latched_target_clears_session_without_scrolling() {
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let delta = LogicalPoint::new(px(0.0), px(-1.0));
    for (label, patch) in [
        (
            "隐藏",
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        ),
        (
            "禁用",
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        ),
    ] {
        let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
        let base = Instant::now();
        app.dispatch_input(
            window,
            scroll_event(
                position,
                delta,
                ScrollUnit::Line,
                ScrollPhase::Discrete,
                base,
            ),
        );
        assert_eq!(
            slot_offset(&app, window, inner).y,
            px(48.0),
            "{label}前内层已被闩锁并滚动"
        );
        assert_eq!(
            scroll_session_of(&app, window).map(|session| session.target),
            Some(inner)
        );

        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(inner, patch);
        frame(&mut app, window);
        app.dispatch_input(
            window,
            scroll_event(
                position,
                delta,
                ScrollUnit::Line,
                ScrollPhase::End,
                base + Duration::from_millis(50),
            ),
        );
        assert_eq!(
            slot_offset(&app, window, inner).y,
            px(48.0),
            "{label}后的 End 不得再滚动旧目标"
        );
        assert_eq!(
            slot_offset(&app, window, outer).y,
            px(0.0),
            "{label}目标的 End 不得按当前事件重新仲裁并滚动外层"
        );
        assert!(
            scroll_session_of(&app, window).is_none(),
            "{label}目标的 End 必须清会话且不得留下 Grace 会话"
        );
    }
}

#[test]
fn update_with_dead_latched_target_retargets_to_outer_in_current_event() {
    let position = LogicalPoint::new(px(50.0), px(50.0));
    let delta = LogicalPoint::new(px(0.0), px(-1.0));
    for (label, patch) in [
        (
            "隐藏",
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        ),
        (
            "禁用",
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        ),
    ] {
        let (_rt, mut app, window, outer, inner) = nested_wheel_app(400.0, 400.0);
        let base = Instant::now();
        app.dispatch_input(
            window,
            scroll_event(position, delta, ScrollUnit::Line, ScrollPhase::Begin, base),
        );
        assert_eq!(
            slot_offset(&app, window, inner).y,
            px(48.0),
            "{label}前内层已被闩锁并滚动"
        );
        assert_eq!(
            scroll_session_of(&app, window).map(|session| (session.target, session.kind)),
            Some((inner, SessionKind::Continuous))
        );

        app.window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(inner, patch);
        frame(&mut app, window);
        app.dispatch_input(
            window,
            scroll_event(
                position,
                delta,
                ScrollUnit::Line,
                ScrollPhase::Update,
                base + Duration::from_millis(50),
            ),
        );
        assert_eq!(
            slot_offset(&app, window, inner).y,
            px(48.0),
            "{label}后的 Update 不得再滚动旧目标"
        );
        assert_eq!(
            slot_offset(&app, window, outer).y,
            px(48.0),
            "{label}目标的 Update 必须按当前事件重新仲裁到外层"
        );
        assert_eq!(
            scroll_session_of(&app, window).map(|session| (session.target, session.kind)),
            Some((outer, SessionKind::Continuous)),
            "重新仲裁后会话必须闩锁外层"
        );
    }
}

#[test]
fn wheel_over_chained_proxy_scrolls_the_terminal_container() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (page, _page_handle) = mount_scrollable(
        &mut app,
        window,
        root,
        LogicalSize::new(px(200.0), px(150.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(200.0), px(400.0)),
    );
    let (middle, _middle_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(400.0)),
    );
    let (terminal, _terminal_handle) = mount_scrollable(
        &mut app,
        window,
        page,
        LogicalSize::new(px(100.0), px(100.0)),
        ScrollAxes::Vertical,
        48.0,
        LogicalSize::new(px(100.0), px(400.0)),
    );
    let hit = mount_override(
        &mut app,
        window,
        page,
        LogicalRect::new(px(150.0), px(0.0), px(50.0), px(50.0)),
    );
    app.set_scroll_proxy(window, hit, Some(middle))
        .expect("first hop");
    app.set_scroll_proxy(window, middle, Some(terminal))
        .expect("second hop");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        scroll_event(
            LogicalPoint::new(px(160.0), px(10.0)),
            LogicalPoint::new(px(0.0), px(-1.0)),
            ScrollUnit::Line,
            ScrollPhase::Discrete,
            Instant::now(),
        ),
    );
    assert_eq!(
        slot_offset(&app, window, terminal).y,
        px(48.0),
        "A 命中沿 A→B→C 代理链落到最终容器 C"
    );
    assert_eq!(
        slot_offset(&app, window, middle).y,
        px(0.0),
        "中间节点 B 不得被滚动"
    );
    assert_eq!(
        slot_offset(&app, window, page).y,
        px(0.0),
        "外层页面不得被滚动"
    );
}

#[test]
fn clear_scroll_drops_only_the_scroll_slot_and_its_container_registration() {
    let (_rt, mut app, window, container, child) = scrollable_app();
    app.set_scroll_proxy(window, child, Some(container))
        .expect("proxy to the scroll container");
    let handle = app.scroll_handle(window, container).expect("scroll handle");
    app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(40.0)))
        .expect("scroll");
    frame(&mut app, window);
    let _ = app.take_wake_request();

    app.clear_scroll(&handle).expect("clear scroll");

    assert!(app.scroll_state(&handle).is_none(), "滚动槽已清除");
    assert!(
        app.scroll_handle(window, container).is_none(),
        "不得再返回滚动句柄"
    );
    {
        let tree = app.window(window).expect("window").tree();
        assert!(tree.get(container).is_ok(), "节点本身保留");
        assert!(tree.scroll_slot(container).is_none(), "节点滚动槽为 None");
        assert!(
            !tree.scroll_containers().contains(&container),
            "节点必须从滚动容器登记中移除"
        );
        assert_eq!(
            tree.scroll_proxy(child),
            Some(container),
            "不得清除其它节点的代理交互"
        );
    }
    assert!(!app.take_wake_request(), "清理滚动槽不得请求帧");
    app.clear_scroll(&handle).expect("重复清理幂等");
    assert!(app.scroll_state(&handle).is_none());
}

#[test]
fn clear_scroll_accepts_a_missing_slot_and_reports_stale_or_closed_targets() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let plain = mount_override(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
    );
    let plain_handle = ScrollHandle::new(window, plain);
    app.clear_scroll(&plain_handle).expect("无滚动槽必须 Ok");
    {
        let tree = app.window(window).expect("window").tree();
        assert!(tree.get(plain).is_ok());
        assert!(
            tree.interaction(plain).is_none(),
            "清理不存在的滚动槽不得创建节点交互"
        );
    }
    app.remove_node(window, plain).expect("remove plain");
    let error = app
        .clear_scroll(&plain_handle)
        .expect_err("节点缺失必须报错");
    assert!(
        matches!(error, EngineError::StaleNode { node } if node == plain),
        "缺失节点必须报 StaleNode：{error:?}"
    );
    assert!(app.close_window(window));
    let closed_handle = ScrollHandle::new(window, root);
    app.clear_scroll(&closed_handle)
        .expect("窗口关闭后清理必须 Ok（与既有 handle API 一致）");
}

fn drag_interaction_reader(cx: &mut crate::node::dependency::ReadCtx<'_>) -> StylePatch {
    StylePatch {
        background: cx.hover().within.then_some(Color::WHITE),
        ..StylePatch::default()
    }
}

fn press_reader(cx: &mut crate::node::dependency::ReadCtx<'_>) -> StylePatch {
    StylePatch {
        background: cx.pressed().within.then_some(Color::WHITE),
        ..StylePatch::default()
    }
}

fn mount_style_probe(
    app: &mut App,
    window: WindowId,
    root: NodeId,
    rect: LogicalRect,
    bind: impl Fn(&mut crate::node::dependency::ReadCtx<'_>) -> StylePatch + 'static,
) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(rect)
        .bind_style(bind)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("probe")
}

fn hover_point() -> LogicalPoint {
    LogicalPoint::new(px(20.0), px(20.0))
}

fn away_point() -> LogicalPoint {
    LogicalPoint::new(px(380.0), px(280.0))
}

fn dirty_of(app: &App, window: WindowId, node: NodeId) -> DirtyFlags {
    app.window(window)
        .expect("window")
        .tree()
        .get(node)
        .expect("node")
        .dirty()
}

fn style_patch_of(app: &App, window: WindowId, node: NodeId) -> StylePatch {
    app.window(window)
        .expect("window")
        .tree()
        .get(node)
        .expect("node")
        .style_patch()
        .clone()
}

fn clear_dirty(app: &mut App, window: WindowId) {
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
}

#[test]
fn hover_rebinds_only_the_nodes_that_read_hover() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        drag_interaction_reader,
    );
    let plain = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(80.0), px(0.0), px(40.0), px(40.0)),
        |_| StylePatch {
            background: Some(Color::BLACK),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .interaction_subscriber_count(crate::interaction::InteractionState::Hover),
        1,
        "只有读 hover 的节点进订阅表"
    );
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND),
        "读者必须重算 bind：{dirty:?}"
    );
    assert!(dirty.contains(DirtyFlags::PAINT), "读者必须重绘：{dirty:?}");
    let plain_dirty = dirty_of(&app, window, plain);
    assert!(
        !plain_dirty.intersects(DirtyFlags::BIND | DirtyFlags::PAINT),
        "未读 hover 的节点必须零脏位：{plain_dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );

    frame(&mut app, window);
    clear_dirty(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(away_point(), Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "离开链上的读者必须重算并重绘：{dirty:?}"
    );
    assert!(!dirty_of(&app, window, plain).intersects(DirtyFlags::BIND | DirtyFlags::PAINT));
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[test]
fn unmounting_a_hover_subscriber_leaves_no_ghost_mark() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        drag_interaction_reader,
    );
    let subscribed_index = reader.index();
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .interaction_subscriber_count(crate::interaction::InteractionState::Hover),
        1
    );
    app.remove_node(window, reader).expect("unmount");
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .interaction_subscriber_count(crate::interaction::InteractionState::Hover),
        0,
        "卸载必须把 hover 订阅从桶里摘除"
    );
    let reused = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        |_| StylePatch {
            background: Some(Color::BLACK),
            ..StylePatch::default()
        },
    );
    assert_eq!(
        reused.index(),
        subscribed_index,
        "前置：新节点必须复用被卸载订阅者的槽位"
    );
    frame(&mut app, window);
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    let tree = app.window(window).expect("window").tree();
    assert!(
        !tree.subscribed_to(reused, crate::interaction::InteractionState::Hover),
        "复用槽位不得继承上一代 hover 订阅"
    );
    assert!(
        !tree
            .get(reused)
            .expect("reused")
            .dirty()
            .contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "幽灵订阅会让 hover 变化标到复用槽位（反向门禁）"
    );
}

#[test]
fn a_steady_hover_produces_no_frames() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let _reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        drag_interaction_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        frame(&mut app, window),
        FrameOutcome::Idle,
        "稳态悬停不得继续出帧（I3）"
    );
}

#[test]
fn press_rebinds_only_the_nodes_that_read_press() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        press_reader,
    );
    let plain = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(80.0), px(0.0), px(40.0), px(40.0)),
        |_| StylePatch {
            background: Some(Color::BLACK),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "按下必须重算读 press 的节点：{dirty:?}"
    );
    assert!(!dirty_of(&app, window, plain).intersects(DirtyFlags::BIND | DirtyFlags::PAINT));
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );

    clear_dirty(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_up(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "抬起必须重算读 press 的节点：{dirty:?}"
    );
    assert!(!dirty_of(&app, window, plain).intersects(DirtyFlags::BIND | DirtyFlags::PAINT));
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[test]
fn pointer_leave_clears_the_press_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        press_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );
    clear_dirty(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::PointerLeave {
            position: hover_point(),
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        },
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "指针离开窗口必须重算 press 读者：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[test]
fn hover_contains_reports_the_composite_control_chain() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let control = NodeBuilder::boxed()
        .style(StyleBuilder::new().size(px(200.0), px(40.0)).build())
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("control");
    let part = mount_style_probe(
        &mut app,
        window,
        control,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        move |cx| StylePatch {
            background: cx.hover_contains(control).then_some(Color::WHITE),
            ..StylePatch::default()
        },
    );
    let cell = mount_style_probe(
        &mut app,
        window,
        control,
        LogicalRect::new(px(80.0), px(0.0), px(40.0), px(40.0)),
        |_| StylePatch {
            background: Some(Color::BLACK),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(100.0), px(20.0)), Modifiers::empty()),
    );
    assert_eq!(app.hovered(window), Some(cell), "前置：命中格是 hover 目标");
    let dirty = dirty_of(&app, window, part);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "复合控件的部件必须按祖先链成员重算：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, part).background,
        Some(Color::WHITE),
        "格悬停时部件读到 control 在 hover 链上"
    );
}

#[test]
fn hover_and_press_do_not_emit_focus_events() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .focus(FocusBehavior::Tab)
        .on_click(Action::custom("hover.events"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    let _ = app.drain_events();
    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    let hover_focus_events = app
        .drain_events()
        .into_iter()
        .filter(|(_, event)| {
            matches!(
                event,
                Event::NodeFocusChanged { .. } | Event::WindowFocusChanged { .. }
            )
        })
        .count();
    assert_eq!(hover_focus_events, 0, "hover 不得产生焦点事件");

    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_up(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    let press_events: Vec<Event> = app
        .drain_events()
        .into_iter()
        .map(|(_, event)| event)
        .filter(|event| matches!(event, Event::NodeFocusChanged { .. }))
        .collect();
    assert_eq!(press_events.len(), 1, "按下只投递正常的焦点转移事件");
    assert_eq!(
        app.focus(window).node,
        Some(node),
        "指针按下把焦点交给可聚焦节点"
    );
}

#[test]
fn an_active_descendant_change_is_reported_with_its_value() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let focus = NodeBuilder::boxed()
        .style(StyleBuilder::new().size(px(80.0), px(40.0)).build())
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("focus node");
    let child = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), focus)
        .expect("child");
    assert!(app.set_focus(window, Some(focus)));
    let _ = app.drain_events();

    assert!(app.set_active_descendant(window, Some(child)));
    let events: Vec<Event> = app
        .drain_events()
        .into_iter()
        .map(|(_, event)| event)
        .filter(|event| matches!(event, Event::NodeFocusChanged { .. }))
        .collect();
    assert_eq!(events.len(), 1, "active descendant 变化必须投递一条事件");
    match &events[0] {
        Event::NodeFocusChanged {
            previous,
            current,
            active_descendant,
            ..
        } => {
            assert_eq!(previous, &Some(focus));
            assert_eq!(current, &Some(focus));
            assert_eq!(
                active_descendant,
                &Some(child),
                "事件必须携带当前 record 的 active descendant"
            );
        }
        other => panic!("不是节点焦点事件：{other:?}"),
    }

    assert!(app.set_active_descendant(window, None));
    let cleared: Vec<Event> = app
        .drain_events()
        .into_iter()
        .map(|(_, event)| event)
        .filter(|event| matches!(event, Event::NodeFocusChanged { .. }))
        .collect();
    assert!(
        cleared.iter().any(|event| matches!(
            event,
            Event::NodeFocusChanged {
                active_descendant: None,
                ..
            }
        )),
        "清空 active descendant 必须投递携带 None 的事件"
    );
}

#[test]
fn a_bind_observation_requests_the_frame_that_consumes_it() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let observed = Rc::new(Cell::new(false));
    let writer = Rc::clone(&observed);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        move |cx| {
            let hovered = cx.hover().within;
            if writer.replace(hovered) != hovered {
                cx.request_frame();
            }
            StylePatch {
                background: hovered.then_some(Color::WHITE),
                ..StylePatch::default()
            }
        },
    );
    let consumed = Rc::new(Cell::new(false));
    let sink = Rc::clone(&consumed);
    let source = Rc::clone(&observed);
    app.on_frame(move |_app| sink.set(source.get()));
    frame(&mut app, window);
    let _ = app.take_wake_request();

    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    app.run_frame_hook();
    frame(&mut app, window);
    assert!(observed.get(), "观测帧的样式求值必须写入观测");
    assert!(!consumed.get(), "帧钩子早于样式求值，只能看到旧观测");
    assert!(
        app.take_wake_request(),
        "消费观测的帧必须安排一次后续帧，否则真实泵在 GetMessageW 阻塞"
    );

    app.run_frame_hook();
    assert!(consumed.get(), "无新输入也必须有下一次帧钩子消费观测");
    frame(&mut app, window);
    assert!(!app.take_wake_request(), "观测从未变化时不得继续请求帧");
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );
}

#[test]
fn the_old_target_loses_hovered_when_the_pointer_moves_onto_its_child() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let parent = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .relative()
                .size(px(100.0), px(40.0))
                .build(),
        )
        .bind_style(|cx| StylePatch {
            background: cx.hover().hovered.then_some(Color::WHITE),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("parent");
    let child = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(50.0), px(0.0), px(40.0), px(40.0)))
        .bind_style(|cx| StylePatch {
            background: cx.hover().hovered.then_some(Color::BLACK),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("child");
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(10.0), px(20.0)), Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, parent).background,
        Some(Color::WHITE),
        "前置：父节点是悬停目标"
    );
    assert_eq!(style_patch_of(&app, window, child).background, None);
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(70.0), px(20.0)), Modifiers::empty()),
    );
    let parent_dirty = dirty_of(&app, window, parent);
    assert!(
        parent_dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "链上保持成员的旧目标必须被标脏：{parent_dirty:?}"
    );
    let child_dirty = dirty_of(&app, window, child);
    assert!(
        child_dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "新目标必须被标脏：{child_dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, parent).background,
        None,
        "指针移到子节点后父节点不再是悬停目标"
    );
    assert_eq!(
        style_patch_of(&app, window, child).background,
        Some(Color::BLACK)
    );
}

#[test]
fn hover_moving_between_siblings_invalidates_both_sides() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        drag_interaction_reader,
    );
    let second = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(80.0), px(0.0), px(40.0), px(40.0)),
        drag_interaction_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, first).background,
        Some(Color::WHITE)
    );
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_move(LogicalPoint::new(px(100.0), px(20.0)), Modifiers::empty()),
    );
    for (node, label) in [(first, "离开"), (second, "进入")] {
        let dirty = dirty_of(&app, window, node);
        assert!(
            dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
            "{label}侧的悬停读者必须重算：{dirty:?}"
        );
    }
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, first).background, None);
    assert_eq!(
        style_patch_of(&app, window, second).background,
        Some(Color::WHITE)
    );
}

#[test]
fn a_derived_hover_reader_is_invalidated_and_rebound() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let hovered: Derived<bool> = app.derived(|cx| cx.hover().within);
    let node = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        move |cx| StylePatch {
            background: (*cx.read_derived(&hovered).expect("无环")).then_some(Color::WHITE),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .subscribed_to(node, crate::interaction::InteractionState::Hover),
        "derived 里读 hover 必须传播到读它的节点"
    );
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_move(hover_point(), Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, node);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "derived 读 hover 的节点必须随 hover 变化重算：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, node).background,
        Some(Color::WHITE)
    );

    clear_dirty(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_move(away_point(), Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, node);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "离开悬停同样必须让 derived 读者重算：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, node).background, None);
}

#[test]
fn a_derived_press_reader_is_invalidated_and_rebound() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let pressed: Derived<bool> = app.derived(|cx| cx.pressed().within);
    let node = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        move |cx| StylePatch {
            background: (*cx.read_derived(&pressed).expect("无环")).then_some(Color::WHITE),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .subscribed_to(node, crate::interaction::InteractionState::Press),
        "derived 里读 press 必须传播到读它的节点"
    );
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, node);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "derived 读 press 的节点必须随按下重算：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, node).background,
        Some(Color::WHITE)
    );

    clear_dirty(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_up(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, node);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "抬起同样必须让 derived 读者重算：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, node).background, None);
}

#[test]
fn removing_a_pressed_subtree_recomputes_the_surviving_press_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let parent = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .relative()
                .size(px(100.0), px(40.0))
                .build(),
        )
        .bind_style(press_reader)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("parent");
    let child = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("child");
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, parent).background,
        Some(Color::WHITE),
        "前置：按链祖先读到 within"
    );
    clear_dirty(&mut app, window);

    app.remove_node(window, child).expect("删除按下的子树");
    let dirty = dirty_of(&app, window, parent);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "删除按下子树后存活祖先必须重算 press：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, parent).background, None);
}

#[test]
fn a_pointer_cancel_clears_the_press_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        press_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::PointerCancel {
            timestamp: Instant::now(),
        },
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "取消指针会话必须重算 press 读者：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[test]
fn losing_window_focus_clears_the_press_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        press_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );
    clear_dirty(&mut app, window);

    app.window_focus_lost(window);
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "窗口失活必须重算 press 读者：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[test]
fn a_press_consumed_by_a_modal_popup_clears_the_press_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        press_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );
    let mut spec = at_point(200.0, 100.0);
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::Container,
    };
    let _modal = open_box(&mut app, window, spec, (60.0, 24.0));
    frame(&mut app, window);
    clear_dirty(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "弹层吞掉按下后必须清除 press 读者：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[cfg(target_os = "linux")]
#[test]
fn ending_a_local_drag_session_clears_the_press_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        press_reader,
    );
    frame(&mut app, window);
    app.dispatch_input(
        window,
        InputEvent::pointer_down(hover_point(), PointerButton::Primary, Modifiers::empty()),
    );
    frame(&mut app, window);
    assert_eq!(
        style_patch_of(&app, window, reader).background,
        Some(Color::WHITE)
    );
    clear_dirty(&mut app, window);

    app.request_window_control(window, crate::window::WindowControl::BeginMove)
        .expect("本地拖拽窗口控制");
    let dirty = dirty_of(&app, window, reader);
    assert!(
        dirty.contains(DirtyFlags::BIND | DirtyFlags::PAINT),
        "Linux 本地拖拽开始必须清除 press 读者：{dirty:?}"
    );
    frame(&mut app, window);
    assert_eq!(style_patch_of(&app, window, reader).background, None);
}

#[test]
#[should_panic(expected = "hover_contains 的查询节点必须是读取节点的自身或祖先")]
fn a_hover_contains_query_must_name_a_self_or_ancestor() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let queried = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        |_| StylePatch::default(),
    );
    let _sibling = mount_style_probe(
        &mut app,
        window,
        root,
        LogicalRect::new(px(80.0), px(0.0), px(40.0), px(40.0)),
        move |cx| StylePatch {
            background: cx.hover_contains(queried).then_some(Color::WHITE),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
}
