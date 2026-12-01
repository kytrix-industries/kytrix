use crate::{
    app::App,
    event::{InputEvent, Modifiers},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{
        color::Color,
        style::{PaintSpec, StylePatch},
    },
    perf::FrameClass,
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn app_with_hover_rows() -> (App, WindowId, NodeId, NodeId) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let mut app = App::new(runtime.handle().clone());
    let window = app.create_window(WindowOptions {
        title: smol_str::SmolStr::new_static("input latency"),
        size: LogicalSize::new(px(320.0), px(240.0)),
        ..WindowOptions::default()
    });
    let root = app.window(window).expect("窗口存在").tree().root();
    let row = |app: &mut App, y: f32| {
        let tree = app.window_mut(window).expect("窗口存在").tree_mut();
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(y), px(200.0), px(40.0)))
            .bind_style(|cx| StylePatch {
                background: cx.hover().within.then_some(Color::WHITE),
                ..StylePatch::default()
            })
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("行")
    };
    let first = row(&mut app, 0.0);
    let second = row(&mut app, 40.0);
    (app, window, first, second)
}

fn profile(app: &App, window: WindowId) -> crate::perf::FrameProfile {
    *app.window(window)
        .expect("窗口存在")
        .frame_profile()
        .expect("帧必须产出 FrameProfile")
}

#[test]
fn a_pump_with_several_pointer_moves_builds_one_frame_from_the_last_position() {
    let (mut app, window, _first, second) = app_with_hover_rows();
    let outcome = app.frame(window).expect("窗口存在").expect("首帧");
    assert!(matches!(outcome, FrameOutcome::Committed(_)));
    let settled = app.window(window).expect("窗口存在").frame_index();

    for y in [10.0_f32, 50.0, 52.0] {
        app.dispatch_input(
            window,
            InputEvent::pointer_move(LogicalPoint::new(px(20.0), px(y)), Modifiers::empty()),
        );
    }
    assert_eq!(
        app.window(window).expect("窗口存在").frame_index(),
        settled,
        "事件到达时不得构造中间帧"
    );

    let outcome = app.frame(window).expect("窗口存在").expect("输入帧");
    let FrameOutcome::Committed(index) = outcome else {
        panic!("输入帧必须提交");
    };
    assert_eq!(
        index.get(),
        settled.get() + 1,
        "同一泵内多次 pointer move 只允许构建 1 帧"
    );
    assert_eq!(
        app.hovered(window),
        Some(second),
        "帧构建必须采样最后位置（late-latch）"
    );
    let latched = profile(&app, window);
    assert_eq!(latched.frame_class, FrameClass::Input);
    assert_eq!(
        latched.input_events, 3,
        "同一泵的三次 move 都要计入 dispatch 段"
    );
    assert!(latched.input_dispatch_ns > 0);
    assert_eq!(
        latched.input_submit_ns,
        latched.input_dispatch_ns
            + latched.styles_ns
            + latched.text_ns
            + latched.layout_ns
            + latched.paint_ns
            + latched.delta_ns
            + latched.absorb_ns
            + latched.encode_ns,
        "T = dispatch + 帧构建段，且不与 pre/commit/nested 段重复计时"
    );

    assert!(
        app.request_node_repaint(window, second).expect("节点存在"),
        "可见节点必须接受重绘请求"
    );
    let outcome = app.frame(window).expect("窗口存在").expect("增量帧");
    assert!(matches!(outcome, FrameOutcome::Committed(_)));
    let plain = profile(&app, window);
    assert_eq!(plain.frame_class, FrameClass::Incremental);
    assert_eq!(plain.input_events, 0, "latch 只属于紧随其后的那一帧");
    assert_eq!(plain.input_dispatch_ns, 0);
    assert_eq!(plain.input_submit_ns, 0, "无输入的帧 T 必须为 0");
}

#[test]
fn the_s3b_cost_counts_frame_build_but_not_the_prologue_or_the_present_path() {
    use std::time::Duration;

    use crate::perf::profile::Segment;

    let window = crate::window::WindowId::for_test(1);
    crate::perf::probe::note_input_dispatch(
        window,
        Duration::from_micros(30),
        Duration::from_micros(7),
    );
    crate::perf::probe::begin_frame(window);
    for (segment, micros) in [
        (Segment::Pre, 900),
        (Segment::Styles, 100),
        (Segment::Text, 40),
        (Segment::Layout, 60),
        (Segment::Paint, 200),
        (Segment::Order, 70),
        (Segment::Delta, 80),
        (Segment::Absorb, 10),
        (Segment::Encode, 20),
        (Segment::Commit, 500),
        (Segment::Trailing, 15),
    ] {
        crate::perf::probe::note_elapsed(segment, Duration::from_micros(micros));
    }
    let profile = crate::perf::probe::finish(true, None).expect("open frame");
    assert_eq!(profile.input_events, 1);
    assert_eq!(profile.input_dispatch_ns, 30_000);
    assert_eq!(profile.input_action_ns, 7_000);
    assert_eq!(
        profile.input_submit_ns,
        30_000 + 100_000 + 40_000 + 60_000 + 200_000 + 80_000 + 10_000 + 20_000,
        "S3b 的 T 只包含 dispatch 与帧构建段；应用逻辑（action）、pre/commit/trailing 与嵌套的 order 段不进 T"
    );
    assert!(
        profile.summed_segment_ns() >= profile.input_submit_ns,
        "T 是帧分段之和的子集"
    );
}

#[test]
fn an_action_handler_is_application_work_outside_t() {
    use std::time::Duration;

    use crate::event::{Action, PointerButton};

    let (mut app, window, _first, _second) = app_with_hover_rows();
    let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let seen = calls.clone();
    app.on_action(Action::custom("slow"), move |_ctx| {
        seen.set(seen.get() + 1);
        std::thread::sleep(Duration::from_millis(5));
    });
    let root = app.window(window).expect("窗口存在").tree().root();
    let _node = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)))
        .on_click(Action::custom("slow"))
        .build(app.window_mut(window).expect("窗口存在").tree_mut(), root)
        .expect("节点");
    let _ = app.frame(window).expect("窗口存在").expect("首帧");
    let position = LogicalPoint::new(px(20.0), px(20.0));
    let _ = app.dispatch_input(
        window,
        InputEvent::pointer_down(position, PointerButton::Primary, Modifiers::empty()),
    );
    let _ = app.dispatch_input(
        window,
        InputEvent::pointer_up(position, PointerButton::Primary, Modifiers::empty()),
    );
    let outcome = app.frame(window).expect("窗口存在").expect("输入帧");
    assert!(matches!(outcome, FrameOutcome::Committed(_)));
    let input = profile(&app, window);
    assert_eq!(calls.get(), 1, "动作必须分发一次");
    assert!(
        input.input_action_ns >= 5_000_000,
        "5 ms 的动作回调必须计入 input_action_ns（实测 {input:?}）"
    );
    assert!(
        input.input_submit_ns < 5_000_000,
        "应用逻辑不得计入 T（实测 {input:?}）"
    );
    assert_eq!(
        input.input_submit_ns,
        input.input_dispatch_ns
            + input.styles_ns
            + input.text_ns
            + input.layout_ns
            + input.paint_ns
            + input.delta_ns
            + input.absorb_ns
            + input.encode_ns,
        "T 只由非应用的 dispatch 与帧构建段组成"
    );
}
