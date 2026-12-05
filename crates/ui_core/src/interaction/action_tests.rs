use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use accesskit::{Action as AkAction, ActionRequest, NodeId as AkNodeId, TreeId};

use crate::{
    app::App,
    event::{Action, ActionSource, InputEvent, KeyCode, Modifiers, PointerButton},
    focus::behavior::FocusBehavior,
    interaction::{ActionCtx, DragPhase},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::style_builder::StyleBuilder,
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn setup() -> (tokio::runtime::Runtime, App, WindowId) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    let mut app = App::new(rt.handle().clone());
    let window = app.create_window(WindowOptions {
        title: "action".into(),
        size: LogicalSize::new(px(400.0), px(300.0)),
        ..WindowOptions::default()
    });
    (rt, app, window)
}

fn root_of(app: &App, window: WindowId) -> NodeId {
    app.window(window).expect("window").tree().root()
}

fn frame(app: &mut App, window: WindowId) -> FrameOutcome {
    app.frame(window)
        .expect("window exists")
        .expect("frame succeeds")
}

fn build(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
    handler: Option<impl FnMut(&mut ActionCtx<'_>) + 'static>,
) -> NodeId {
    let mut builder = NodeBuilder::boxed().style(
        StyleBuilder::new()
            .absolute()
            .left(rect.origin.x)
            .top(rect.origin.y)
            .size(rect.size.width, rect.size.height)
            .build(),
    );
    if let Some(handler) = handler {
        builder = builder.on_action_handler(Action::custom("press"), handler);
    }
    builder
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount")
}

fn click_at(app: &mut App, window: WindowId, position: LogicalPoint) {
    app.dispatch_input(
        window,
        InputEvent::pointer_down(position, PointerButton::Primary, Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_up(position, PointerButton::Primary, Modifiers::empty()),
    );
}

fn at(x: f32, y: f32) -> LogicalPoint {
    LogicalPoint::new(px(x), px(y))
}

fn square(x: f32, y: f32) -> LogicalRect {
    LogicalRect::new(px(x), px(y), px(40.0), px(40.0))
}

fn sized(x: f32, y: f32, side: f32) -> crate::paint::style::Style {
    StyleBuilder::new()
        .absolute()
        .left(px(x))
        .top(px(y))
        .size(px(side), px(side))
        .build()
}

#[test]
fn a_click_invokes_the_handler_registered_on_the_declaring_node() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(Cell::new(0_u32));
    let sources = Rc::new(Cell::new(None::<ActionSource>));
    let seen_calls = Rc::clone(&calls);
    let seen_sources = Rc::clone(&sources);
    build(
        &mut app,
        window,
        root,
        square(10.0, 10.0),
        Some(move |ctx: &mut ActionCtx<'_>| {
            seen_calls.set(seen_calls.get() + 1);
            seen_sources.set(Some(ctx.source()));
        }),
    );
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(calls.get(), 1, "节点 handler 必须收到这次点击");
    assert!(
        matches!(
            sources.get(),
            Some(ActionSource::Click {
                button: PointerButton::Primary,
                ..
            })
        ),
        "handler 必须拿到真实点击来源：{:?}",
        sources.get()
    );
}

#[test]
fn handlers_bubble_from_the_innermost_ancestor_outwards() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let order = Rc::new(std::cell::RefCell::new(Vec::new()));
    let outer_order = Rc::clone(&order);
    let grandparent = build(
        &mut app,
        window,
        root,
        square(10.0, 10.0),
        Some(move |_ctx: &mut ActionCtx<'_>| {
            outer_order.borrow_mut().push("grandparent");
        }),
    );
    let inner_order = Rc::clone(&order);
    let parent = build(
        &mut app,
        window,
        grandparent,
        square(20.0, 20.0),
        Some(move |_ctx: &mut ActionCtx<'_>| {
            inner_order.borrow_mut().push("parent");
        }),
    );
    let child = NodeBuilder::boxed()
        .style(sized(0.0, 0.0, 20.0))
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount child");
    assert!(child != parent);
    frame(&mut app, window);

    click_at(&mut app, window, at(40.0, 40.0));

    assert_eq!(
        order.borrow().as_slice(),
        &["parent", "grandparent"],
        "冒泡必须由内向外且只走一次"
    );
}

#[test]
fn stopping_propagation_truncates_the_ancestor_chain() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
    let outer_calls = Rc::clone(&calls);
    let grandparent = build(
        &mut app,
        window,
        root,
        square(10.0, 10.0),
        Some(move |_ctx: &mut ActionCtx<'_>| {
            outer_calls.borrow_mut().push("grandparent");
        }),
    );
    let inner_calls = Rc::clone(&calls);
    let parent = build(
        &mut app,
        window,
        grandparent,
        square(20.0, 20.0),
        Some(move |ctx: &mut ActionCtx<'_>| {
            inner_calls.borrow_mut().push("parent");
            ctx.stop_propagation();
        }),
    );
    NodeBuilder::boxed()
        .style(sized(0.0, 0.0, 20.0))
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount child");
    frame(&mut app, window);

    click_at(&mut app, window, at(40.0, 40.0));

    assert_eq!(
        calls.borrow().as_slice(),
        &["parent"],
        "stop_propagation 必须截断祖先 handler"
    );
}

#[test]
fn handlers_only_react_to_their_own_action() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(Cell::new(0_u32));
    let seen = Rc::clone(&calls);
    let node = NodeBuilder::boxed()
        .layout_override(square(10.0, 10.0))
        .on_action(Action::custom("press"))
        .on_action_handler(Action::custom("other"), move |_ctx| {
            seen.set(seen.get() + 1);
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(calls.get(), 0, "不同 Action 的 handler 不得触发");
    assert!(!app.dispatch_action(
        window,
        node,
        Action::custom("press"),
        ActionSource::Programmatic
    ));
}

#[test]
fn programmatic_dispatch_bubbles_from_the_given_node() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
    let outer_calls = Rc::clone(&calls);
    let parent = NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 40.0))
        .on_action_handler(Action::custom("run"), move |_ctx| {
            outer_calls.borrow_mut().push("parent");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount parent");
    let inner_calls = Rc::clone(&calls);
    let node = NodeBuilder::boxed()
        .style(sized(0.0, 0.0, 30.0))
        .on_action_handler(Action::custom("run"), move |_ctx| {
            inner_calls.borrow_mut().push("node");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount");
    frame(&mut app, window);

    assert!(app.dispatch_action(
        window,
        node,
        Action::custom("run"),
        ActionSource::Programmatic
    ));
    assert_eq!(calls.borrow().as_slice(), &["node", "parent"]);
}

#[test]
fn removed_nodes_do_not_keep_their_handlers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(Cell::new(0_u32));
    let seen = Rc::clone(&calls);
    let node = NodeBuilder::boxed()
        .layout_override(square(10.0, 10.0))
        .on_action(Action::custom("press"))
        .on_action_handler(Action::custom("press"), move |_ctx| {
            seen.set(seen.get() + 1);
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    app.remove_node(window, node).expect("remove");
    frame(&mut app, window);

    assert!(!app.dispatch_action(
        window,
        node,
        Action::custom("press"),
        ActionSource::Programmatic
    ));
    assert_eq!(calls.get(), 0, "已释放节点的 handler 不得触发");
}

#[test]
fn the_global_handler_path_still_receives_actions() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(Cell::new(0_u32));
    let seen = Rc::clone(&calls);
    app.on_action(Action::custom("press"), move |_ctx| {
        seen.set(seen.get() + 1);
    });
    NodeBuilder::boxed()
        .layout_override(square(10.0, 10.0))
        .on_click(Action::custom("press"))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(calls.get(), 1, "全局 map 双轨在本批必须保持可用");
}

#[test]
fn a_node_handler_shadows_the_global_handler_for_the_same_action() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let global_calls = Rc::new(Cell::new(0_u32));
    let node_calls = Rc::new(Cell::new(0_u32));
    let seen_global = Rc::clone(&global_calls);
    let seen_node = Rc::clone(&node_calls);
    app.on_action(Action::custom("press"), move |_ctx| {
        seen_global.set(seen_global.get() + 1);
    });
    NodeBuilder::boxed()
        .layout_override(square(10.0, 10.0))
        .on_click(Action::custom("press"))
        .on_action_handler(Action::custom("press"), move |_ctx| {
            seen_node.set(seen_node.get() + 1);
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(node_calls.get(), 1, "节点 handler 必须优先");
    assert_eq!(global_calls.get(), 0, "节点命中后不得再落入全局 map");
}

#[test]
fn enter_activation_bubbles_to_node_handlers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let sources = Rc::new(Cell::new(None::<ActionSource>));
    let seen = Rc::clone(&sources);
    let node = NodeBuilder::boxed()
        .layout_override(square(10.0, 10.0))
        .on_click(Action::custom("activate"))
        .focus(FocusBehavior::Tab)
        .on_action_handler(
            Action::custom("activate"),
            move |ctx: &mut ActionCtx<'_>| {
                seen.set(Some(ctx.source()));
            },
        )
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(node)));

    app.dispatch_input(
        window,
        InputEvent::key_down(KeyCode::Enter, Modifiers::empty()),
    );

    assert!(
        matches!(sources.get(), Some(ActionSource::Activate)),
        "Enter 激活必须到达节点 handler：{:?}",
        sources.get()
    );
}

#[test]
fn re_registering_an_action_handler_replaces_the_previous_handler() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = Rc::new(Cell::new(0_u32));
    let second = Rc::new(Cell::new(0_u32));
    let seen_first = Rc::clone(&first);
    let seen_second = Rc::clone(&second);
    NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 40.0))
        .on_action_handler(Action::custom("press"), move |_ctx: &mut ActionCtx<'_>| {
            seen_first.set(seen_first.get() + 1);
        })
        .on_action_handler(Action::custom("press"), move |_ctx: &mut ActionCtx<'_>| {
            seen_second.set(seen_second.get() + 1);
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(first.get(), 0, "同 Action 重复注册必须替换旧 handler");
    assert_eq!(second.get(), 1, "替换后的 handler 必须生效");
}

#[test]
fn a_node_keeps_one_handler_per_action() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let clicks = Rc::new(Cell::new(0_u32));
    let runs = Rc::new(Cell::new(0_u32));
    let seen_clicks = Rc::clone(&clicks);
    let seen_runs = Rc::clone(&runs);
    let node = NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 40.0))
        .on_click(Action::custom("press"))
        .on_action_handler(Action::custom("press"), move |_ctx: &mut ActionCtx<'_>| {
            seen_clicks.set(seen_clicks.get() + 1);
        })
        .on_action_handler(Action::custom("run"), move |_ctx: &mut ActionCtx<'_>| {
            seen_runs.set(seen_runs.get() + 1);
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));
    assert_eq!(clicks.get(), 1);
    assert_eq!(runs.get(), 0);

    assert!(app.dispatch_action(
        window,
        node,
        Action::custom("run"),
        ActionSource::Programmatic
    ));
    assert_eq!(clicks.get(), 1, "不同 Action 的 handler 不得互相触发");
    assert_eq!(runs.get(), 1);
}

#[test]
fn reentrant_dispatch_calls_each_node_handler_at_most_once() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let parent_calls = Rc::clone(&calls);
    let parent = NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 80.0))
        .on_action_handler(Action::custom("run"), move |_ctx: &mut ActionCtx<'_>| {
            parent_calls.borrow_mut().push("parent");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount parent");
    let child_calls = Rc::clone(&calls);
    let child = NodeBuilder::boxed()
        .style(sized(0.0, 0.0, 40.0))
        .on_action_handler(Action::custom("run"), move |ctx: &mut ActionCtx<'_>| {
            child_calls.borrow_mut().push("child");
            let window = ctx.window();
            let node = ctx.node();
            assert!(
                ctx.app_mut().dispatch_action(
                    window,
                    node,
                    Action::custom("run"),
                    ActionSource::Programmatic,
                ),
                "重入派发必须仍由祖先 handler 处理"
            );
        })
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount child");
    frame(&mut app, window);

    assert!(app.dispatch_action(
        window,
        child,
        Action::custom("run"),
        ActionSource::Programmatic
    ));
    assert_eq!(
        calls.borrow().as_slice(),
        &["child", "parent"],
        "重入派发不得让祖先 handler 二次触发"
    );
}

#[test]
fn a_drag_dispatches_to_the_node_handler() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let phases = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&phases);
    NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 60.0))
        .on_click(Action::custom("click"))
        .on_drag(Action::custom("drag"))
        .on_action_handler(Action::custom("drag"), move |ctx: &mut ActionCtx<'_>| {
            if let ActionSource::Drag { phase, .. } = ctx.source() {
                seen.borrow_mut().push(phase);
            }
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    app.dispatch_input(
        window,
        InputEvent::pointer_down(at(20.0, 20.0), PointerButton::Primary, Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(at(30.0, 20.0), Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_move(at(40.0, 20.0), Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_up(at(40.0, 20.0), PointerButton::Primary, Modifiers::empty()),
    );

    assert_eq!(
        phases.borrow().as_slice(),
        &[DragPhase::Start, DragPhase::Move, DragPhase::End],
        "节点 handler 必须收到完整 drag 阶段"
    );
}

fn dispatch_a11y_click(app: &mut App, window: WindowId, node: NodeId) {
    let stable = app
        .window(window)
        .and_then(|state| state.a11y_stable_id(node))
        .or_else(|| {
            let _ = app.a11y_take(window);
            app.window(window)
                .and_then(|state| state.a11y_stable_id(node))
        })
        .expect("节点必须获得 a11y stable id");
    crate::a11y::action::dispatch(
        app,
        window,
        ActionRequest {
            action: AkAction::Click,
            target_tree: TreeId::ROOT,
            target_node: AkNodeId(stable.get()),
            data: None,
        },
    );
}

#[test]
fn an_a11y_click_reaches_the_node_handler() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(Cell::new(0_u32));
    let sources = Rc::new(Cell::new(None::<ActionSource>));
    let seen_calls = Rc::clone(&calls);
    let seen_sources = Rc::clone(&sources);
    let node = NodeBuilder::boxed()
        .layout_override(square(10.0, 10.0))
        .on_click(Action::custom("press"))
        .on_action_handler(Action::custom("press"), move |ctx: &mut ActionCtx<'_>| {
            seen_calls.set(seen_calls.get() + 1);
            seen_sources.set(Some(ctx.source()));
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount");
    frame(&mut app, window);

    dispatch_a11y_click(&mut app, window, node);

    assert_eq!(calls.get(), 1, "AT Click 必须到达节点 handler");
    assert!(
        matches!(sources.get(), Some(ActionSource::Programmatic)),
        "AT Click 经程序化派发路径到达 handler：{:?}",
        sources.get()
    );
}

#[test]
fn a_handler_that_removes_its_own_node_does_not_break_bubbling() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let parent_calls = Rc::clone(&calls);
    let parent = NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 80.0))
        .on_action_handler(Action::custom("press"), move |_ctx: &mut ActionCtx<'_>| {
            parent_calls.borrow_mut().push("parent");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount parent");
    let child_calls = Rc::clone(&calls);
    let child = NodeBuilder::boxed()
        .style(sized(0.0, 0.0, 40.0))
        .on_action_handler(Action::custom("press"), move |ctx: &mut ActionCtx<'_>| {
            child_calls.borrow_mut().push("child");
            let window = ctx.window();
            let node = ctx.node();
            ctx.app_mut()
                .remove_node(window, node)
                .expect("remove self");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount child");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(
        calls.borrow().as_slice(),
        &["child", "parent"],
        "handler 删除自身后祖先冒泡必须继续"
    );
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .get(child)
            .is_err(),
        "节点必须已被释放"
    );
}

#[test]
fn a_handler_that_removes_an_ancestor_skips_the_removed_handlers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let parent_calls = Rc::clone(&calls);
    let parent = NodeBuilder::boxed()
        .style(sized(10.0, 10.0, 80.0))
        .on_action_handler(Action::custom("press"), move |_ctx: &mut ActionCtx<'_>| {
            parent_calls.borrow_mut().push("parent");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("mount parent");
    let child_calls = Rc::clone(&calls);
    let removed_parent = parent;
    let child = NodeBuilder::boxed()
        .style(sized(0.0, 0.0, 40.0))
        .on_action_handler(Action::custom("press"), move |ctx: &mut ActionCtx<'_>| {
            child_calls.borrow_mut().push("child");
            let window = ctx.window();
            ctx.app_mut()
                .remove_node(window, removed_parent)
                .expect("remove ancestor");
        })
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("mount child");
    frame(&mut app, window);

    click_at(&mut app, window, at(20.0, 20.0));

    assert_eq!(
        calls.borrow().as_slice(),
        &["child"],
        "祖先被释放后其 handler 不得再被调用"
    );
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .get(child)
            .is_err(),
        "被删除祖先的子树必须一并释放"
    );
}
