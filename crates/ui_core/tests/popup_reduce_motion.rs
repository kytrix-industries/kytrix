#![cfg(feature = "test-support")]

use std::time::Duration;

use ui_core::{
    math::{LogicalPoint, LogicalRect, px},
    node::builder::NodeBuilder,
    paint::{color::Color, style::PaintSpec, style_builder::StyleBuilder},
    popup::{
        Anchor, DismissPolicy, DismissReason, FocusPolicy, InitialFocus, PlacementSpec,
        PopupAnimation, PopupId, PopupSnapshotEntry, PopupSpec, PopupState, PopupTier,
        RestoreFocus, ScrimSpec,
    },
    test_support::app::TestApp,
    window::WindowId,
};

fn rect(x: f32, y: f32, width: f32, height: f32) -> LogicalRect {
    LogicalRect::new(px(x), px(y), px(width), px(height))
}

fn win(app: &TestApp) -> WindowId {
    app.window_id()
}

fn anchor() -> Anchor {
    Anchor::WindowRect(rect(100.0, 100.0, 60.0, 20.0))
}

fn frame(app: &mut TestApp) {
    let _ = app.drain().expect("frame");
}

fn open_box(app: &mut TestApp, spec: PopupSpec, size: (f32, f32)) -> PopupId {
    let window = win(app);
    app.app_mut()
        .open_popup(
            window,
            spec,
            move |app, window, node| {
                NodeBuilder::boxed()
                    .style(StyleBuilder::new().size(px(size.0), px(size.1)).build())
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(app.window_mut(window).expect("window").tree_mut(), node)
                    .map(|_| ())
            },
            None,
        )
        .expect("popup")
}

fn dialog_spec() -> PopupSpec {
    let mut spec = PopupSpec::new(anchor(), PlacementSpec::default());
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Opener,
        initial: InitialFocus::Container,
    };
    spec.scrim = Some(ScrimSpec {
        density: 0.5,
        ..ScrimSpec::default()
    });
    spec.animation = PopupAnimation::FadeScale;
    spec
}

fn menu_spec() -> PopupSpec {
    let mut spec = PopupSpec::new(anchor(), PlacementSpec::default());
    spec.animation = PopupAnimation::FadeSlide;
    spec
}

fn tooltip_spec() -> PopupSpec {
    let mut spec = PopupSpec::new(anchor(), PlacementSpec::default());
    spec.tier = PopupTier::Hint;
    spec.dismiss = DismissPolicy::Hint { escape: true };
    spec.animation = PopupAnimation::Fade;
    spec
}

fn entry(app: &TestApp, id: PopupId) -> PopupSnapshotEntry {
    app.app()
        .popup_stack(win(app))
        .expect("stack")
        .entries
        .into_iter()
        .find(|entry| entry.id == id)
        .expect("popup entry")
}

fn scrim_id(app: &TestApp) -> PopupId {
    app.app()
        .popup_stack(win(app))
        .expect("stack")
        .entries
        .into_iter()
        .find(|entry| entry.tier == PopupTier::Scrim)
        .map(|entry| entry.id)
        .expect("scrim entry")
}

fn assert_no_popup_animation_frames(app: &mut TestApp) {
    frame(app);
    let requests = app.app().frame_requests();
    for _ in 0..3 {
        app.advance(Duration::from_millis(50));
        frame(app);
        assert_eq!(
            app.frame_record().stats.popup_animation_records,
            0,
            "reduce_motion 下弹层帧不得携带动画记录"
        );
        assert!(
            !app.frame_record().stats.popup_opening && !app.frame_record().stats.popup_closing,
            "reduce_motion 下弹层帧不得报告开合动画"
        );
    }
    assert_eq!(
        app.app().frame_requests(),
        requests,
        "reduce_motion 下弹层不得为动画请求帧"
    );
}

#[test]
fn reduce_motion_opens_a_dialog_at_its_final_frame() {
    let mut app = TestApp::new();
    app.app_mut().set_reduce_motion(true);
    let dialog = open_box(&mut app, dialog_spec(), (200.0, 120.0));
    let scrim = scrim_id(&app);
    assert_eq!(
        app.app().popup_state(dialog),
        Some(PopupState::Open),
        "reduce_motion 下 Dialog 打开即终态"
    );
    assert_eq!(
        app.app().popup_state(scrim),
        Some(PopupState::Open),
        "reduce_motion 下 scrim 打开即终态"
    );
    assert_eq!(entry(&app, dialog).paint_offset, LogicalPoint::ZERO);
    assert_eq!(entry(&app, dialog).paint_scale, 1.0);
    frame(&mut app);
    assert_eq!(
        app.app().popup_rect(dialog).expect("rect").hit,
        rect(100.0, 124.0, 200.0, 120.0),
        "首帧必须是最终几何"
    );
    assert_eq!(app.frame_record().stats.popup_animation_records, 0);
    assert!(!app.frame_record().stats.popup_opening);
    assert_no_popup_animation_frames(&mut app);
}

#[test]
fn reduce_motion_closes_a_dialog_without_closing_animation_frames() {
    let mut app = TestApp::new();
    app.app_mut().set_reduce_motion(true);
    let dialog = open_box(&mut app, dialog_spec(), (200.0, 120.0));
    let scrim = scrim_id(&app);
    frame(&mut app);
    frame(&mut app);
    assert!(
        app.app_mut()
            .begin_close_popup(dialog, DismissReason::Programmatic)
            .expect("begin close")
    );
    assert!(
        app.app().popup_rect(dialog).is_none(),
        "reduce_motion 下 Dialog 关闭必须一次落终态"
    );
    assert!(
        app.app().popup_rect(scrim).is_none(),
        "scrim 必须随 Dialog 一起移除"
    );
    assert_eq!(app.app().popup_state(dialog), None);
    frame(&mut app);
    assert_eq!(app.frame_record().stats.popup_animation_records, 0);
    assert!(!app.frame_record().stats.popup_closing);
    assert_no_popup_animation_frames(&mut app);
}

#[test]
fn reduce_motion_opens_a_menu_without_slide_frames() {
    let mut app = TestApp::new();
    app.app_mut().set_reduce_motion(true);
    let menu = open_box(&mut app, menu_spec(), (160.0, 96.0));
    assert_eq!(
        app.app().popup_state(menu),
        Some(PopupState::Open),
        "reduce_motion 下 Menu 打开即终态"
    );
    assert_eq!(
        entry(&app, menu).paint_offset,
        LogicalPoint::ZERO,
        "reduce_motion 下不得留下滑动起点偏移"
    );
    assert_eq!(entry(&app, menu).paint_scale, 1.0);
    frame(&mut app);
    assert_eq!(entry(&app, menu).paint_offset, LogicalPoint::ZERO);
    assert_no_popup_animation_frames(&mut app);
    assert!(
        app.app_mut()
            .begin_close_popup(menu, DismissReason::Escape)
            .expect("begin close")
    );
    assert!(
        app.app().popup_rect(menu).is_none(),
        "reduce_motion 下 Menu 关闭必须一次落终态"
    );
}

#[test]
fn reduce_motion_opens_a_tooltip_without_animation_frames() {
    let mut app = TestApp::new();
    app.app_mut().set_reduce_motion(true);
    let tooltip = open_box(&mut app, tooltip_spec(), (120.0, 32.0));
    assert_eq!(
        app.app().popup_state(tooltip),
        Some(PopupState::Open),
        "reduce_motion 下 Tooltip 打开即终态"
    );
    frame(&mut app);
    assert_eq!(app.frame_record().stats.popup_animation_records, 0);
    assert!(!app.frame_record().stats.popup_opening);
    assert_no_popup_animation_frames(&mut app);
}

#[test]
fn motion_opens_a_tooltip_frame_by_frame() {
    let mut app = TestApp::new();
    let tooltip = open_box(&mut app, tooltip_spec(), (120.0, 32.0));
    assert_eq!(
        app.app().popup_state(tooltip),
        Some(PopupState::Opening),
        "未开 reduce_motion 时 Tooltip 必须进入 Opening"
    );
    frame(&mut app);
    assert_eq!(app.frame_record().stats.popup_animation_records, 1);
    assert!(app.frame_record().stats.popup_opening);
    app.advance(Duration::from_millis(130));
    frame(&mut app);
    assert_eq!(app.app().popup_state(tooltip), Some(PopupState::Open));
    assert_eq!(entry(&app, tooltip).paint_scale, 1.0);
}

#[test]
fn motion_advances_a_menu_slide_frame_by_frame() {
    let mut app = TestApp::new();
    let menu = open_box(&mut app, menu_spec(), (160.0, 96.0));
    assert_eq!(app.app().popup_state(menu), Some(PopupState::Opening));
    frame(&mut app);
    let start = entry(&app, menu).paint_offset;
    assert!(
        start.y > px(0.0),
        "FadeSlide 首帧必须仍在滑动起点：{start:?}"
    );
    assert_eq!(app.frame_record().stats.popup_animation_records, 1);
    assert!(app.frame_record().stats.popup_opening);
    app.advance(Duration::from_millis(40));
    frame(&mut app);
    let mid = entry(&app, menu).paint_offset;
    assert!(
        mid.y >= px(0.0) && mid.y < start.y,
        "FadeSlide 必须逐帧收敛：{start:?} -> {mid:?}"
    );
    assert_eq!(
        app.frame_record().stats.popup_animation_records,
        1,
        "滑动未完成前每帧都必须携带动画记录"
    );
    app.advance(Duration::from_millis(130));
    frame(&mut app);
    assert_eq!(app.app().popup_state(menu), Some(PopupState::Open));
    assert_eq!(entry(&app, menu).paint_offset, LogicalPoint::ZERO);
    assert_eq!(entry(&app, menu).paint_scale, 1.0);
    assert_eq!(
        app.frame_record().stats.popup_animation_records,
        1,
        "完成帧消费最后一条动画记录"
    );
    frame(&mut app);
    assert_eq!(
        app.frame_record().stats.popup_animation_records,
        0,
        "动画完成后不得再产生动画帧"
    );
}

#[test]
fn turning_reduce_motion_on_settles_an_opening_popup_once() {
    let mut app = TestApp::new();
    let menu = open_box(&mut app, menu_spec(), (160.0, 96.0));
    frame(&mut app);
    let in_flight = entry(&app, menu).paint_offset;
    assert!(
        in_flight.y > px(0.0),
        "首帧必须仍在进行中的滑动动画：{in_flight:?}"
    );
    assert_eq!(app.frame_record().stats.popup_animation_records, 1);
    app.app_mut().set_reduce_motion(true);
    frame(&mut app);
    assert_eq!(
        app.app().popup_state(menu),
        Some(PopupState::Open),
        "中途开启 reduce_motion 必须在下一帧落终态"
    );
    assert_eq!(entry(&app, menu).paint_offset, LogicalPoint::ZERO);
    assert_eq!(entry(&app, menu).paint_scale, 1.0);
    assert_eq!(
        app.frame_record().stats.popup_animation_records,
        1,
        "settle 帧只消费一次进行中的动画记录"
    );
    frame(&mut app);
    assert_eq!(
        app.frame_record().stats.popup_animation_records,
        0,
        "settle 后不得再产生动画帧"
    );
    assert_no_popup_animation_frames(&mut app);
}

#[test]
fn turning_reduce_motion_on_finalizes_a_closing_popup_once() {
    let mut app = TestApp::new();
    let menu = open_box(&mut app, menu_spec(), (160.0, 96.0));
    app.advance(Duration::from_millis(130));
    frame(&mut app);
    assert_eq!(app.app().popup_state(menu), Some(PopupState::Open));
    assert!(
        app.app_mut()
            .begin_close_popup(menu, DismissReason::Programmatic)
            .expect("begin close")
    );
    assert_eq!(app.app().popup_state(menu), Some(PopupState::Closing));
    frame(&mut app);
    assert!(app.frame_record().stats.popup_closing);
    app.app_mut().set_reduce_motion(true);
    frame(&mut app);
    assert!(
        app.app().popup_rect(menu).is_none(),
        "中途开启 reduce_motion 必须在下一帧完成关闭"
    );
    assert_eq!(
        app.frame_record().stats.popup_animation_records,
        1,
        "关闭的 settle 帧只消费一次进行中的动画记录"
    );
    assert_no_popup_animation_frames(&mut app);
}
