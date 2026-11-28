use crate::{
    event::{Action, Event, InputEvent, Modifiers, PointerButton},
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, px},
    node::builder::NodeBuilder,
    test_support::app::TestApp,
    window::WindowOptions,
};

const P1: LogicalPoint = LogicalPoint::new(px(64.0), px(32.0));
const P2: LogicalPoint = LogicalPoint::new(px(80.0), px(48.0));

#[test]
fn nothing_is_reported_before_the_first_pointer_event() {
    let mut app = TestApp::new();
    assert_eq!(app.pointer_position(), None, "建窗后尚未收到指针事件");
    assert_eq!(app.app().pointer_position(app.window_id()), None);

    let extra = app.app_mut().create_window(WindowOptions::default());
    assert_eq!(app.app().pointer_position(extra), None);
    assert!(app.app_mut().close_window(extra), "关窗必须成功");
    assert_eq!(
        app.app().pointer_position(extra),
        None,
        "陈旧窗口句柄读作 None"
    );
}

#[test]
fn every_pointer_event_carrying_a_position_refreshes_it() {
    let mut app = TestApp::new();
    let enter = LogicalPoint::new(px(10.0), px(12.0));
    app.enter_pointer(enter);
    assert_eq!(app.pointer_position(), Some(enter), "PointerEnter 带进入点");

    app.move_pointer(P1);
    assert_eq!(app.pointer_position(), Some(P1), "PointerMove 刷新位置");

    let down = LogicalPoint::new(px(20.0), px(24.0));
    app.inject(InputEvent::pointer_down(
        down,
        PointerButton::Primary,
        Modifiers::empty(),
    ));
    assert_eq!(app.pointer_position(), Some(down), "PointerDown 刷新位置");

    let up = LogicalPoint::new(px(22.0), px(26.0));
    app.inject(InputEvent::pointer_up(
        up,
        PointerButton::Primary,
        Modifiers::empty(),
    ));
    assert_eq!(app.pointer_position(), Some(up), "PointerUp 刷新位置");

    let scrolled = LogicalPoint::new(px(30.0), px(36.0));
    app.inject(InputEvent::scroll_lines(
        scrolled,
        LogicalPoint::new(px(0.0), px(1.0)),
        Modifiers::empty(),
    ));
    assert_eq!(app.pointer_position(), Some(scrolled), "Scroll 刷新位置");
}

#[test]
fn leaving_keeps_the_last_known_position() {
    let mut app = TestApp::new();
    app.move_pointer(P1);
    let leave = LogicalPoint::new(px(795.0), px(300.0));
    app.leave_pointer(leave);
    assert_eq!(
        app.pointer_position(),
        Some(leave),
        "PointerLeave 自带离开点：保留最后值，不清成 None"
    );
    assert_eq!(app.pointer_position(), Some(leave), "重复读取稳定");
    assert_eq!(
        app.app().hovered(app.window_id()),
        None,
        "悬停已结束（保留坐标 ≠ 还在窗口内）"
    );

    app.dispatch_event(Event::WindowFocusChanged { active: false });
    assert_eq!(
        app.pointer_position(),
        Some(leave),
        "失焦不改变「最后已知位置」语义"
    );
}

#[test]
fn reentering_the_window_refreshes_the_position() {
    let mut app = TestApp::new();
    app.move_pointer(P1);
    app.leave_pointer(LogicalPoint::new(px(-3.0), px(5.0)));
    let reenter = LogicalPoint::new(px(400.0), px(200.0));
    app.enter_pointer(reenter);
    assert_eq!(app.pointer_position(), Some(reenter));
}

#[test]
fn resizing_or_changing_dpi_does_not_remap_the_logical_position() {
    let mut app = TestApp::new();
    let window = app.window_id();
    app.move_pointer(P1);

    app.app_mut()
        .window_mut(window)
        .expect("窗口")
        .set_size(LogicalSize::new(px(1600.0), px(1200.0)));
    app.dispatch_event(Event::Resized {
        size: LogicalSize::new(px(1600.0), px(1200.0)),
    });
    assert_eq!(app.pointer_position(), Some(P1), "缩放不清除 / 不重映射");

    let scale = DevicePixelRatio::new(2.0).expect("合法 scale");
    app.app_mut()
        .window_mut(window)
        .expect("窗口")
        .set_device_pixel_ratio(scale);
    app.dispatch_event(Event::DpiChanged { dpi: 192 });
    assert_eq!(app.pointer_position(), Some(P1), "DPI 变化不重算旧位置");
    let logical = LogicalPoint::new(px(120.0), px(90.0));
    app.move_pointer(logical);
    assert_eq!(
        app.pointer_position(),
        Some(logical),
        "DPI=2 时逻辑坐标原样入库（引擎不做二次换算）"
    );
}

#[test]
fn a_capture_drag_keeps_updating_the_position_outside_the_window() {
    let mut app = TestApp::new();
    let window = app.window_id();
    let root = app.app().window(window).expect("窗口").tree().root();
    let _grip = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(100.0), px(0.0), px(6.0), px(100.0)))
        .on_drag(Action::custom("split"))
        .build(
            app.app_mut().window_mut(window).expect("窗口").tree_mut(),
            root,
        )
        .expect("挂载拖动区");
    let _ = app.drain().expect("首帧");

    app.inject(InputEvent::pointer_down(
        LogicalPoint::new(px(103.0), px(20.0)),
        PointerButton::Primary,
        Modifiers::empty(),
    ));
    app.move_pointer(LogicalPoint::new(px(150.0), px(20.0)));
    assert!(
        app.app().pointer_captured(window).is_some(),
        "越过拖拽阈值必须取得指针捕获"
    );

    let outside = LogicalPoint::new(px(-40.5), px(-12.25));
    app.move_pointer(outside);
    assert_eq!(
        app.pointer_position(),
        Some(outside),
        "捕获拖拽期间的窗口外移动仍必须更新位置"
    );
    assert_eq!(app.app().pointer_position(window), Some(outside));

    let released = LogicalPoint::new(px(-52.0), px(-18.0));
    app.inject(InputEvent::pointer_up(
        released,
        PointerButton::Primary,
        Modifiers::empty(),
    ));
    assert_eq!(app.pointer_position(), Some(released));
    assert_eq!(app.app().pointer_captured(window), None, "抬起必须释放捕获");
}

#[test]
fn window_activation_follows_focus_events_in_both_directions() {
    let mut app = TestApp::new();
    let window = app.window_id();
    assert!(
        app.app().window(window).expect("窗口").is_active(),
        "建窗默认激活"
    );

    app.dispatch_event(Event::WindowFocusChanged { active: false });
    assert!(
        !app.app().window(window).expect("窗口").is_active(),
        "失焦事件必须清 Window.active"
    );

    app.dispatch_event(Event::WindowFocusChanged { active: true });
    assert!(
        app.app().window(window).expect("窗口").is_active(),
        "聚焦事件必须置 Window.active"
    );
}

#[test]
fn window_focus_entries_match_the_production_path() {
    let mut app = TestApp::new();
    let window = app.window_id();

    app.app_mut().window_focus_lost(window);
    assert!(
        !app.app().window(window).expect("窗口").is_active(),
        "公开失焦入口必须与生产路径同样维护 Window.active"
    );

    app.app_mut().window_focus_gained(window);
    assert!(
        app.app().window(window).expect("窗口").is_active(),
        "公开聚焦入口必须与 window_focus_lost 对称"
    );

    app.dispatch_event(Event::WindowFocusChanged { active: false });
    assert!(
        !app.app().window(window).expect("窗口").is_active(),
        "失焦事件路径与公开入口一致"
    );
    app.dispatch_event(Event::WindowFocusChanged { active: true });
    assert!(
        app.app().window(window).expect("窗口").is_active(),
        "重新激活后必须恢复 active"
    );
}

#[test]
fn reading_or_recording_the_position_never_requests_a_frame() {
    let mut app = TestApp::new();
    let _ = app.drain().expect("首帧");
    app.move_pointer(P1);
    let _ = app.drain().expect("悬停帧");

    let requests = app.app().frame_requests();
    let index = app.frame_record().frame_index;

    assert_eq!(app.pointer_position(), Some(P1));
    assert_eq!(app.app().pointer_position(app.window_id()), Some(P1));
    assert_eq!(app.app().frame_requests(), requests, "读位置不得请求帧");

    app.move_pointer(P2);
    assert_eq!(app.pointer_position(), Some(P2));
    assert_eq!(
        app.app().frame_requests(),
        requests,
        "位置记账本身不得请求帧（I3）"
    );
    let record = app.drain().expect("帧");
    assert!(!record.rendered, "纯位置记账不得产生像素帧");
    assert_eq!(record.frame_index, index, "FrameIndex 不得推进");

    app.move_pointer(P2);
    assert_eq!(app.app().frame_requests(), requests);
}

#[test]
fn repeated_window_focus_transitions_are_idempotent() {
    let mut app = TestApp::new();
    let window = app.window_id();
    let root = app.app().window(window).expect("窗口").tree().root();
    let button = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)))
        .on_click(Action::custom("e17.window_focus"))
        .focus(crate::focus::behavior::FocusBehavior::Tab)
        .bind_style(|_| crate::paint::style::StylePatch {
            focus_ring: Some(crate::paint::style::FocusRing::new(
                px(2.0),
                px(1.0),
                crate::paint::color::Color::BLACK,
            )),
            ..crate::paint::style::StylePatch::default()
        })
        .build(
            app.app_mut().window_mut(window).expect("窗口").tree_mut(),
            root,
        )
        .expect("环宿主");
    let _ = app.drain().expect("首帧");
    assert!(app.app_mut().set_focus(window, Some(button)));
    let _ = app.drain().expect("焦点帧");
    let _ = app.drain().expect("稳态帧");

    app.app_mut().window_focus_lost(window);
    let _ = app.drain().expect("失焦帧");
    let after_lost = app.app().frame_requests();
    let lost_index = app.frame_record().frame_index;
    assert!(!app.app().window(window).expect("窗口").is_active());

    app.app_mut().window_focus_lost(window);
    assert_eq!(
        app.app().frame_requests(),
        after_lost,
        "重复失焦不得再请求帧（各清理均幂等）"
    );
    let record = app.drain().expect("重复失焦帧");
    assert!(!record.rendered, "重复失焦不得产生像素帧");
    assert_eq!(record.frame_index, lost_index, "重复失焦不得提交新帧");

    app.app_mut().window_focus_gained(window);
    let _ = app.drain().expect("激活帧");
    let after_gained = app.app().frame_requests();
    let gained_index = app.frame_record().frame_index;
    assert!(app.app().window(window).expect("窗口").is_active());

    app.app_mut().window_focus_gained(window);
    assert_eq!(
        app.app().frame_requests(),
        after_gained,
        "重复激活不得再请求帧"
    );
    let record = app.drain().expect("重复激活帧");
    assert!(!record.rendered, "重复激活不得产生像素帧");
    assert_eq!(record.frame_index, gained_index, "重复激活不得提交新帧");
}

#[test]
fn window_focus_transitions_stay_symmetric_across_windows() {
    let mut app = TestApp::new();
    let first = app.window_id();
    let second = app.app_mut().create_window(WindowOptions::default());
    let _ = app.drain().expect("首帧");

    app.app_mut().window_focus_lost(first);
    app.app_mut().window_focus_gained(second);
    assert!(
        !app.app().window(first).expect("窗口").is_active(),
        "失焦入口只影响目标窗口"
    );
    assert!(
        app.app().window(second).expect("窗口").is_active(),
        "激活入口只影响目标窗口"
    );

    app.app_mut().window_focus_lost(second);
    app.app_mut().window_focus_gained(first);
    assert!(app.app().window(first).expect("窗口").is_active());
    assert!(!app.app().window(second).expect("窗口").is_active());

    app.dispatch_event(Event::WindowFocusChanged { active: false });
    assert!(
        !app.app().window(app.window_id()).expect("窗口").is_active(),
        "事件路径与公开入口对同一窗口等价"
    );
}
