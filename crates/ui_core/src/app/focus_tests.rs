use std::{cell::Cell, rc::Rc};

use super::App;
use crate::{
    event::{Action, Event, InputEvent, KeyCode, Modifiers, PointerButton},
    focus::{
        apply,
        behavior::{FocusBehavior, FocusDelegate},
        record::{FocusOptions, FocusOrigin as Origin},
        visible::FocusStyle,
    },
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, dirty::DirtyFlags, id::NodeId, signal::Derived},
    paint::{
        color::Color,
        style::{FocusRing, StylePatch},
        style_builder::StyleBuilder,
    },
    popup::{
        Anchor, FocusPolicy, InitialFocus, PlacementSpec, PopupAnimation, PopupSpec, PopupTier,
        RestoreFocus,
    },
    window::{FrameOutcome, WindowId, WindowOptions},
};

fn setup() -> (tokio::runtime::Runtime, App, WindowId) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    let mut app = App::new(rt.handle().clone());
    let window = app.create_window(WindowOptions {
        title: "focus tests".into(),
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

fn root_of(app: &App, window: WindowId) -> NodeId {
    app.window(window).expect("window").tree().root()
}

fn ring() -> FocusRing {
    FocusRing::new(px(2.0), px(2.0), Color::BLACK)
}

fn ringed() -> StylePatch {
    StylePatch {
        focus_ring: Some(ring()),
        ..StylePatch::default()
    }
}

fn mount_button(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(rect)
        .on_click(Action::custom("focus.test.button"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("button")
}

fn mount_ringed_button(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
) -> NodeId {
    let node = mount_button(app, window, parent, rect);
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(node, ringed());
    node
}

fn mount_editable(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    use crate::{a11y::A11yRole, paint::color::Color, text::TextStyle};
    let node = NodeBuilder::editable_text(crate::text_edit::EditableSpec {
        role: A11yRole::TextInput,
        label: smol_str::SmolStr::new_static(""),
        placeholder: smol_str::SmolStr::new_static(""),
        multiline: false,
        masked: false,
        readonly: false,
        disabled: false,
        max_length: None,
        submit: None,
        text_style: TextStyle::new(px(16.0)),
        caret_color: Color::BLACK,
        selection_color: Color::BLACK,
        placeholder_color: Color::BLACK,
        composition_color: Color::BLACK,
    })
    .layout_override(rect)
    .build(app.window_mut(window).expect("window").tree_mut(), parent)
    .expect("editable");
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            node,
            StylePatch {
                interactive: Some(true),
                ..StylePatch::default()
            },
        );
    node
}

fn click(app: &mut App, window: WindowId, point: LogicalPoint) {
    app.dispatch_input(
        window,
        InputEvent::pointer_down(point, PointerButton::Primary, Modifiers::empty()),
    );
    app.dispatch_input(
        window,
        InputEvent::pointer_up(point, PointerButton::Primary, Modifiers::empty()),
    );
}

fn press_key(app: &mut App, window: WindowId, code: KeyCode, modifiers: Modifiers) {
    app.dispatch_input(window, InputEvent::key_down(code, modifiers));
}

fn modality(app: &App, window: WindowId) -> (Option<Origin>, bool) {
    let target = app.window(window).expect("window");
    (
        target.modality().last_user_origin(),
        target.modality().had_keyboard_event(),
    )
}

fn visible(app: &App, window: WindowId) -> bool {
    app.window(window).expect("window").focus_record().visible()
}

fn dirty(app: &App, window: WindowId, node: NodeId) -> DirtyFlags {
    app.window(window)
        .expect("window")
        .tree()
        .get(node)
        .expect("node")
        .dirty()
}

fn focus_events(app: &mut App) -> Vec<Event> {
    app.drain_events()
        .into_iter()
        .map(|(_, event)| event)
        .filter(|event| matches!(event, Event::NodeFocusChanged { .. }))
        .collect()
}

fn ring_quads(app: &App, window: WindowId) -> Vec<(NodeId, LogicalRect)> {
    let record = app.window(window).expect("window").record().expect("frame");
    record
        .frame
        .as_ref()
        .map(|rendered| {
            rendered
                .quads
                .iter()
                .filter(|quad| quad.fill.is_transparent() && quad.border.is_some())
                .map(|quad| (quad.node, quad.bounds))
                .collect()
        })
        .unwrap_or_default()
}

fn damage_covers(app: &App, window: WindowId, area: LogicalRect) -> bool {
    let record = app.window(window).expect("window").record().expect("frame");
    let mut union = DeviceRect::default();
    for rect in &record.damage {
        union = union.union(*rect);
    }
    let target = DevicePixelRatio::ONE.to_covering_device_rect(area);
    !target.is_empty()
        && union.x0 <= target.x0
        && union.y0 <= target.y0
        && union.x1 >= target.x1
        && union.y1 >= target.y1
}

#[test]
fn pointer_on_button_hides_ring() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focused(window), Some(button));
    assert!(visible(&app, window), "Tab 夺焦必须可见");
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));

    assert_eq!(
        app.focused(window),
        Some(button),
        "命中可聚焦节点不改焦点值"
    );
    assert!(!visible(&app, window), "指针夺焦后焦点环必须隐藏");
    assert_eq!(
        modality(&app, window),
        (Some(Origin::Pointer), false),
        "指针必须写 last_user_origin=Pointer 并清键盘闩锁"
    );
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "环宿主的出现/消失必须标 PAINT"
    );
}

#[test]
fn pointer_on_press_host_focuses_its_delegate_target() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let shell = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(20.0))
                .top(px(20.0))
                .size(px(160.0), px(48.0))
                .build(),
        )
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("shell");
    let editable = mount_editable(
        &mut app,
        window,
        shell,
        LogicalRect::new(px(4.0), px(4.0), px(150.0), px(40.0)),
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_focus_delegate(shell, FocusDelegate::Node(editable))
        .expect("focus delegate");
    frame(&mut app, window);

    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));

    assert_eq!(
        app.focused(window),
        Some(editable),
        "命中 press 宿主必须把焦点交给它显式指定的目标"
    );
    assert_eq!(modality(&app, window).0, Some(Origin::Pointer));
    assert!(
        visible(&app, window),
        "delegate 目标是 editable ⇒ visible 由 editable 例外决定"
    );
}

#[test]
fn pointer_on_empty_area_keeps_the_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focused(window), Some(button));

    click(&mut app, window, LogicalPoint::new(px(320.0), px(240.0)));

    assert_eq!(
        app.focused(window),
        Some(button),
        "C8：命中不可聚焦区域不得改变焦点"
    );
    assert!(visible(&app, window), "可见性同样保持不变");
    assert_eq!(
        modality(&app, window).0,
        Some(Origin::Sequential),
        "不可聚焦区域的按下不写 last_user_origin"
    );
}

#[test]
fn tab_shows_ring() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focused(window), Some(button));
    assert!(visible(&app, window), "Tab 夺焦必须可见");
    assert_eq!(
        modality(&app, window),
        (Some(Origin::Sequential), true),
        "Tab 写 Sequential 且键盘事件闩锁已置位"
    );
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "环宿主必须标 PAINT 才能画环"
    );
    let events = focus_events(&mut app);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NodeFocusChanged {
                origin: Origin::Sequential,
                visible: true,
                ..
            }]
        ),
        "Tab 必须投递一条 origin=Sequential / visible=true 的焦点事件：{events:?}"
    );
}

#[test]
fn tab_from_a_programmatic_focus_continues_after_it() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let programmatic = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(120.0), px(20.0), px(80.0), px(40.0)))
        .focus(FocusBehavior::Programmatic)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("programmatic");
    let last = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(220.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);

    assert!(
        app.set_focus(window, Some(programmatic)),
        "Programmatic 必须可被程序聚焦"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(
        app.focused(window),
        Some(last),
        "Tab 必须从 Programmatic 当前焦点之后续走（不得回到窗口首个 Tab stop）"
    );
    assert_ne!(
        app.focused(window),
        Some(first),
        "Tab 不得回到窗口首个 Tab stop"
    );
}

#[test]
fn shift_tab_from_a_programmatic_focus_continues_before_it() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let programmatic = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(120.0), px(20.0), px(80.0), px(40.0)))
        .focus(FocusBehavior::Programmatic)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("programmatic");
    let last = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(220.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(programmatic)));
    press_key(&mut app, window, KeyCode::Tab, Modifiers::SHIFT);

    assert_eq!(
        app.focused(window),
        Some(first),
        "Shift+Tab 必须从 Programmatic 当前焦点之前续走（不得回到窗口末个 Tab stop）"
    );
    assert_ne!(
        app.focused(window),
        Some(last),
        "Shift+Tab 不得回到窗口末个 Tab stop"
    );
}

#[test]
fn directional_focus_writes_the_latch() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);

    assert!(apply::apply(
        &mut app,
        window,
        Some(button),
        Origin::Directional,
        FocusOptions::default(),
    ));

    assert_eq!(modality(&app, window), (Some(Origin::Directional), false));
    assert!(visible(&app, window), "方向键移动属于键盘来源 ⇒ 可见");
}

#[test]
fn programmatic_inherits_last_origin() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let second = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(first));
    assert!(!visible(&app, window));

    assert!(app.set_focus(window, Some(second)));

    assert_eq!(app.focused(window), Some(second));
    assert_eq!(
        modality(&app, window),
        (Some(Origin::Pointer), false),
        "Programmatic 不得写 last_user_origin、不得清闩锁"
    );
    assert!(
        !visible(&app, window),
        "Programmatic 继承上次来源：上次是点击 ⇒ 焦点环保持隐藏"
    );
}

#[test]
fn focus_with_options_overrides_visibility() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(button));
    assert!(!visible(&app, window));

    assert!(app.focus_with(
        window,
        Some(button),
        FocusOptions {
            visible: Some(true)
        }
    ));
    assert!(visible(&app, window), "opts.visible 优先于来源继承");
    assert_eq!(modality(&app, window).0, Some(Origin::Pointer));

    assert!(app.focus_with(
        window,
        Some(button),
        FocusOptions {
            visible: Some(false)
        }
    ));
    assert!(!visible(&app, window), "opts.visible=false 同样优先");
}

fn open_popup_with_button(app: &mut App, window: WindowId) -> (crate::popup::PopupId, NodeId) {
    let slot = Rc::new(Cell::new(None));
    let authored = slot.clone();
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(120.0), px(80.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.tier = PopupTier::Auto;
    spec.focus = FocusPolicy::Take {
        restore: crate::popup::RestoreFocus::Previous,
    };
    spec.animation = PopupAnimation::None;
    let id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let button = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(40.0)))
                    .on_click(Action::custom("focus.test.popup"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                authored.set(Some(button));
                Ok(())
            },
            None,
        )
        .expect("open popup");
    (id, slot.get().expect("popup button"))
}

#[test]
fn popup_open_from_mouse_keeps_hidden() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(trigger));
    let _ = focus_events(&mut app);
    let (_id, popup_button) = open_popup_with_button(&mut app, window);

    assert_eq!(
        app.focused(window),
        Some(popup_button),
        "Take 弹出层必须接管焦点"
    );
    assert_eq!(
        modality(&app, window),
        (Some(Origin::Pointer), false),
        "Popup 来源不得写 last_user_origin"
    );
    assert!(
        !visible(&app, window),
        "鼠标打开的弹出层继承可见性：鼠标来源 ⇒ 无环"
    );
    let events = focus_events(&mut app);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NodeFocusChanged {
                origin: Origin::Popup,
                visible: false,
                ..
            }]
        ),
        "弹出层夺焦必须投递 origin=Popup 的事件：{events:?}"
    );
}

#[test]
fn popup_open_from_keyboard_keeps_visible() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let _trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    let (_id, popup_button) = open_popup_with_button(&mut app, window);

    assert_eq!(app.focused(window), Some(popup_button));
    assert_eq!(modality(&app, window), (Some(Origin::Sequential), true));
    assert!(
        visible(&app, window),
        "键盘打开的弹出层继承可见性：Sequential ⇒ 有环"
    );
}

#[test]
fn popup_close_from_mouse_keeps_hidden() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(trigger));
    let (id, _popup_button) = open_popup_with_button(&mut app, window);
    frame(&mut app, window);
    let _ = focus_events(&mut app);

    app.close_popup(id).expect("close popup");

    assert_eq!(
        app.focused(window),
        Some(trigger),
        "关闭后焦点必须还原到 opener"
    );
    assert!(!visible(&app, window), "关闭还原继承鼠标来源 ⇒ 无环");
    let events = focus_events(&mut app);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NodeFocusChanged {
                origin: Origin::Popup,
                visible: false,
                ..
            }]
        ),
        "关闭还原必须投递 origin=Popup 的事件：{events:?}"
    );
}

#[test]
fn modal_scope_rejects_outside_focus_although_the_background_stays_focusable() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let background = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(background)));

    let slot = Rc::new(Cell::new(None));
    let authored = Rc::clone(&slot);
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::FirstFocusable,
    };
    spec.animation = PopupAnimation::None;
    let _modal = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let tree = app.window_mut(window).expect("window").tree_mut();
                let first = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(60.0), px(24.0)))
                    .on_click(Action::custom("focus.test.modal.first"))
                    .focus(FocusBehavior::Tab)
                    .build(tree, content)?;
                let second = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(30.0), px(60.0), px(24.0)))
                    .on_click(Action::custom("focus.test.modal.second"))
                    .focus(FocusBehavior::Tab)
                    .build(tree, content)?;
                authored.set(Some((first, second)));
                Ok(())
            },
            None,
        )
        .expect("modal");
    let (first, second) = slot.get().expect("modal buttons");
    frame(&mut app, window);

    assert_eq!(
        app.focused(window),
        Some(first),
        "模态打开必须把焦点移进作用域"
    );
    assert!(
        crate::interaction::focus::focusable(
            app.window(window).expect("window").tree(),
            background
        ),
        "可聚焦谓词不含模态作用域：背景节点仍然可聚焦"
    );
    assert!(
        !app.set_focus(window, Some(background)),
        "模态作用域必须拒绝作用域外的程序聚焦"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focused(window), Some(second), "Tab 必须在作用域内前进");
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focused(window), Some(first), "Tab 必须在作用域内回绕");
    press_key(&mut app, window, KeyCode::Tab, Modifiers::SHIFT);
    assert_eq!(
        app.focused(window),
        Some(second),
        "Shift+Tab 必须在作用域内反向回绕"
    );
}

#[test]
fn window_activation_inherits_the_latch() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let second = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(first));

    assert!(apply::apply(
        &mut app,
        window,
        Some(second),
        Origin::WindowActivation,
        FocusOptions::default(),
    ));

    assert_eq!(
        modality(&app, window),
        (Some(Origin::Pointer), false),
        "WindowActivation 不得写 last_user_origin、不得清闩锁"
    );
    assert!(!visible(&app, window), "窗口重新激活保持既有可见性");
}

#[test]
fn window_deactivation_hides_paint() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window)
            .iter()
            .any(|(node, _)| *node == button),
        "前置：窗口激活时必须画出焦点环"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    app.dispatch(window, Event::FocusChanged { focused: false });

    assert!(!app.window(window).expect("window").is_active());
    assert!(
        visible(&app, window),
        "失活只抑制呈现，不得改 record.visible"
    );
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "失活必须重画环宿主（擦掉环）"
    );
    frame(&mut app, window);
    assert!(
        !ring_quads(&app, window)
            .iter()
            .any(|(node, _)| *node == button),
        "失活后不得再画焦点环"
    );

    app.dispatch(window, Event::FocusChanged { focused: true });
    frame(&mut app, window);
    assert!(app.window(window).expect("window").is_active());
    assert!(visible(&app, window), "重新激活后 record 状态不变");
    assert!(
        ring_quads(&app, window)
            .iter()
            .any(|(node, _)| *node == button),
        "重新激活后焦点环必须按原状态恢复"
    );
}

#[test]
fn accessibility_origin_writes_the_latch() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);

    assert!(apply::apply(
        &mut app,
        window,
        Some(button),
        Origin::Accessibility,
        FocusOptions::default(),
    ));

    assert_eq!(modality(&app, window), (Some(Origin::Accessibility), false));
    assert!(visible(&app, window), "AT 夺焦必须可见");
}

#[test]
fn keydown_makes_the_ring_visible_without_moving_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(button));
    assert!(!visible(&app, window));
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
    let _ = focus_events(&mut app);

    press_key(&mut app, window, KeyCode::KeyA, Modifiers::empty());

    assert_eq!(app.focused(window), Some(button), "键盘事件不得移动焦点");
    assert!(visible(&app, window), "普通 keydown 必须把环翻成可见");
    assert_eq!(modality(&app, window), (Some(Origin::Pointer), true));
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "C3：焦点不变而环出现，只给环宿主标 PAINT"
    );
    assert!(
        focus_events(&mut app).is_empty(),
        "可见性翻转不得投递焦点变化事件"
    );
}

#[test]
fn ctrl_alt_meta_keydowns_do_not_set_the_latch() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let _button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert!(!visible(&app, window));

    for modifiers in [Modifiers::CONTROL, Modifiers::ALT, Modifiers::META] {
        press_key(&mut app, window, KeyCode::KeyA, modifiers);
        assert!(
            !modality(&app, window).1,
            "{modifiers:?} + 普通键不得置位键盘闩锁"
        );
        assert!(!visible(&app, window));
    }
}

#[test]
fn modifier_only_keydowns_do_not_set_the_latch() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let _button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));

    for code in [
        KeyCode::ShiftLeft,
        KeyCode::ControlLeft,
        KeyCode::AltLeft,
        KeyCode::MetaLeft,
    ] {
        press_key(&mut app, window, code, Modifiers::empty());
        assert!(
            !modality(&app, window).1,
            "纯修饰键 {code:?} 不得置位键盘闩锁"
        );
        assert!(!visible(&app, window));
    }
}

#[test]
fn reapplying_the_same_focus_has_no_side_effects() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
    let _ = app.drain_events();
    let requests = app.frame_requests();
    let before = (
        app.window(window).expect("window").focus_record().node(),
        visible(&app, window),
    );

    assert!(
        !app.set_focus(window, Some(button)),
        "同值 set_focus 必须返回 false"
    );

    assert_eq!(app.frame_requests(), requests, "无变化不得请求帧");
    assert_eq!(
        dirty(&app, window, button),
        DirtyFlags::empty(),
        "无变化不得标脏"
    );
    assert!(app.drain_events().is_empty(), "无变化不得投递事件");

    app.validate_focus(window);

    assert_eq!(
        app.frame_requests(),
        requests,
        "validate_focus 无变化时不得请求帧"
    );
    assert_eq!(
        dirty(&app, window, button),
        DirtyFlags::empty(),
        "validate_focus 无变化时不得标脏"
    );
    assert!(
        app.drain_events().is_empty(),
        "validate_focus 无变化时不得投递事件"
    );
    assert_eq!(
        (
            app.window(window).expect("window").focus_record().node(),
            visible(&app, window)
        ),
        before,
        "无变化不得改记录"
    );
}

#[test]
fn stale_focus_is_repaired_through_apply() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(button)));
    let _ = app.drain_events();

    app.remove_node(window, button)
        .expect("remove focused node");
    assert_eq!(app.focused(window), None, "死节点不得被读成焦点");
    assert_eq!(
        app.window(window).expect("window").focus_record().node(),
        Some(button),
        "前置：记录里仍留着死节点（修复由下一次输入驱动）"
    );

    press_key(&mut app, window, KeyCode::KeyA, Modifiers::empty());

    assert_eq!(
        app.window(window).expect("window").focus_record().node(),
        None,
        "下一次输入事件必须经 apply 清掉死节点"
    );
    let events = focus_events(&mut app);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NodeFocusChanged {
                previous: Some(previous),
                current: None,
                ..
            }] if *previous == button
        ),
        "修复必须投递 previous=死节点 / current=None 的事件：{events:?}"
    );
}

#[test]
fn focus_change_paints_old_and_new_ring_hosts() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let second = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(first)));
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(second)));

    assert!(
        dirty(&app, window, first).contains(DirtyFlags::PAINT),
        "旧环宿主必须重画（擦掉旧环）"
    );
    assert!(
        dirty(&app, window, second).contains(DirtyFlags::PAINT),
        "新环宿主必须重画（画出新环）"
    );
    frame(&mut app, window);
    let outer = ring().offset + ring().width;
    let first_screen = app
        .window(window)
        .expect("window")
        .tree()
        .node_screen_rect(first)
        .expect("screen rect")
        .outset(outer);
    let second_screen = app
        .window(window)
        .expect("window")
        .tree()
        .node_screen_rect(second)
        .expect("screen rect")
        .outset(outer);
    assert!(
        damage_covers(&app, window, first_screen),
        "旧环外扩区必须进 damage"
    );
    assert!(
        damage_covers(&app, window, second_screen),
        "新环外扩区必须进 damage"
    );
}

#[test]
fn ring_host_ancestor_is_painted_for_a_focused_descendant() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let shell = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(20.0))
                .top(px(20.0))
                .size(px(160.0), px(48.0))
                .build(),
        )
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("shell");
    let child = mount_button(
        &mut app,
        window,
        shell,
        LogicalRect::new(px(4.0), px(4.0), px(150.0), px(40.0)),
    );
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(shell, ringed());
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(child)));
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .get(shell)
            .expect("shell")
            .dirty()
            .contains(DirtyFlags::PAINT),
        "环宿主（新目标的带环祖先）也必须重画"
    );
    frame(&mut app, window);

    let rings = ring_quads(&app, window);
    let (host, bounds) = rings
        .iter()
        .find(|(node, _)| *node == shell)
        .copied()
        .unwrap_or_else(|| panic!("环必须画在最近的带环祖先上：{rings:?}"));
    assert_eq!(host, shell);
    assert_eq!(
        bounds,
        app.window(window)
            .expect("window")
            .tree()
            .get(shell)
            .expect("shell")
            .layout()
            .bounds
            .outset(ring().offset),
        "环几何必须按宿主边界外扩 offset"
    );
}

#[test]
fn reads_focus_nodes_are_rebound_on_focus_change() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let reader = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size(px(200.0), px(64.0))
                .build(),
        )
        .bind_style(|cx| {
            let _ = cx.focus();
            StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("reader");
    let child = mount_button(
        &mut app,
        window,
        reader,
        LogicalRect::new(px(8.0), px(8.0), px(120.0), px(40.0)),
    );
    let plain = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(220.0), px(0.0), px(80.0), px(40.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("plain");
    frame(&mut app, window);
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .get(reader)
            .expect("reader")
            .reads_focus(),
        "bind 读过 cx.focus() 的节点必须被登记"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(child)));

    assert!(
        dirty(&app, window, reader).contains(DirtyFlags::BIND),
        "读过焦点的新目标祖先链必须标 BIND"
    );
    assert!(
        !dirty(&app, window, plain).contains(DirtyFlags::BIND),
        "不读焦点的节点不得被焦点变化打搅"
    );
}

#[test]
fn node_focus_changed_reports_the_transition() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let second = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    let _ = app.drain_events();

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    let events = focus_events(&mut app);
    assert_eq!(
        events,
        vec![Event::NodeFocusChanged {
            window,
            previous: None,
            current: Some(first),
            active_descendant: None,
            origin: Origin::Sequential,
            visible: true,
        }],
        "首次 Tab 夺焦的事件字段必须完整"
    );

    click(&mut app, window, LogicalPoint::new(px(160.0), px(30.0)));
    let events = focus_events(&mut app);
    assert_eq!(
        events,
        vec![Event::NodeFocusChanged {
            window,
            previous: Some(first),
            current: Some(second),
            active_descendant: None,
            origin: Origin::Pointer,
            visible: false,
        }],
        "指针夺焦的事件字段必须完整"
    );
}

#[test]
fn ring_damage_covers_the_popup_transformed_origin() {
    let (_rt, mut app, window) = setup();
    let slot = Rc::new(Cell::new(None));
    let authored = slot.clone();
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(120.0), px(80.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.tier = PopupTier::Auto;
    spec.focus = FocusPolicy::None;
    spec.animation = PopupAnimation::None;
    let _id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let button = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(40.0)))
                    .on_click(Action::custom("focus.test.popup.ring"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                authored.set(Some((content, button)));
                Ok(())
            },
            None,
        )
        .expect("open popup");
    let (content, button) = slot.get().expect("popup button");
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(button, ringed());
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_popup_transform(
            content,
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::new(px(30.0), px(20.0)),
                opacity: 1.0,
                scale: 1.0,
                pivot: LogicalPoint::ZERO,
                blocked: false,
            }),
        );
    frame(&mut app, window);
    let screen = app
        .window(window)
        .expect("window")
        .node_screen_rect(button)
        .expect("screen rect");
    assert_ne!(
        screen.origin,
        app.window(window)
            .expect("window")
            .tree()
            .get(button)
            .expect("button")
            .layout()
            .bounds
            .origin,
        "祖先 transform 必须让 node_screen_rect 与 layout bounds 不同（否则测试不成立）"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(button)));
    frame(&mut app, window);

    let outer = ring().offset + ring().width;
    assert!(
        damage_covers(&app, window, screen.outset(outer)),
        "环伤害必须按 node_screen_rect（含 transform）计算，期望覆盖 {:?}",
        screen.outset(outer)
    );
}

#[test]
fn read_ctx_focus_reports_focused_visible_and_within() {
    use crate::focus::visible::FocusStyle;
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let container_style = Rc::new(Cell::new(None::<FocusStyle>));
    let container_seen = Rc::clone(&container_style);
    let container = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size(px(200.0), px(64.0))
                .build(),
        )
        .bind_style(move |cx| {
            container_seen.set(Some(cx.focus()));
            StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("container");
    let child_style = Rc::new(Cell::new(None::<FocusStyle>));
    let child_seen = Rc::clone(&child_style);
    let child = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(8.0), px(8.0), px(120.0), px(40.0)))
        .on_click(Action::custom("focus.test.read"))
        .focus(FocusBehavior::Tab)
        .bind_style(move |cx| {
            child_seen.set(Some(cx.focus()));
            StylePatch::default()
        })
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("child");
    frame(&mut app, window);
    let idle = container_style.get().expect("首帧必须求值 bind");
    assert!(!idle.focused && !idle.within, "无焦点时不得自认焦点");
    assert!(!idle.visible, "无焦点时 record.visible 保持默认 false");

    assert!(app.set_focus(window, Some(child)));
    frame(&mut app, window);
    let focused = container_style.get().expect("焦点变化必须重算 bind");
    assert!(!focused.focused, "focused 只对自己为真（容器不是目标）");
    assert!(
        focused.within,
        "within = self 是焦点节点或其祖先（:focus-within 语义）"
    );
    assert!(focused.visible);
    let target = child_style.get().expect("子节点 bind 必须求值");
    assert!(target.focused, "焦点目标自身 focused=true");
    assert!(target.within, "焦点目标自身 within=true");

    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    frame(&mut app, window);
    let hidden = container_style.get().expect("指针夺焦必须重算 bind");
    assert!(
        !hidden.visible,
        "指针来源 ⇒ FocusStyle.visible 必须翻成 false"
    );
}

#[test]
fn conditional_ring_appears_when_focus_becomes_visible() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)))
        .on_click(Action::custom("focus.test.conditional"))
        .focus(FocusBehavior::Tab)
        .bind_style(|cx| StylePatch {
            focus_ring: cx.focus().within.then(ring),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("button");
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window).is_empty(),
        "无焦点时条件环不得出现"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focused(window), Some(button));
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "读焦点的焦点目标必须同时标 PAINT（只标 BIND 不会出像素）"
    );
    let outcome = frame(&mut app, window);
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "焦点驱动的条件环必须提交一帧（实际 {outcome:?}）"
    );
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == button),
        "读焦点的条件环必须出现在焦点帧：{rings:?}"
    );

    let idle = frame(&mut app, window);
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "焦点帧之后必须回到 Idle（实际 {idle:?}）"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .record()
            .expect("record")
            .stats
            .styles
            .evaluated,
        0,
        "稳态 evaluated 必须为 0"
    );
}

#[test]
fn conditional_ring_follows_focus_between_sibling_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let first = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)))
        .on_click(Action::custom("focus.test.ring.first"))
        .focus(FocusBehavior::Tab)
        .bind_style(|cx| StylePatch {
            focus_ring: cx.focus().focused.then(ring),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("first");
    let second = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)))
        .on_click(Action::custom("focus.test.ring.second"))
        .focus(FocusBehavior::Tab)
        .bind_style(|cx| StylePatch {
            focus_ring: cx.focus().focused.then(ring),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("second");
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window).is_empty(),
        "无焦点时两个条件环都不得出现"
    );

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focused(window), Some(first));
    frame(&mut app, window);
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == first),
        "第一次 Tab 必须让 A 的条件环出现：{rings:?}"
    );
    assert!(
        !rings.iter().any(|(node, _)| *node == second),
        "A 聚焦时 B 不得有环：{rings:?}"
    );
    let idle = frame(&mut app, window);
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "A 帧之后必须回到 Idle（实际 {idle:?}）"
    );

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focused(window), Some(second));
    assert!(
        visible(&app, window),
        "兄弟间 Tab 不翻转 visible，本场景只走 node_changed 路径"
    );
    assert!(
        dirty(&app, window, second).contains(DirtyFlags::PAINT),
        "焦点链上的读焦点节点必须同时标 PAINT（只标 BIND 不会出像素）"
    );
    let outcome = frame(&mut app, window);
    assert!(
        matches!(outcome, FrameOutcome::Committed(_)),
        "焦点迁移必须提交一帧（实际 {outcome:?}）"
    );
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == second),
        "B 帧内必须出现条件环图元：{rings:?}"
    );
    assert!(
        !rings.iter().any(|(node, _)| *node == first),
        "A 失去焦点后必须擦掉条件环：{rings:?}"
    );
    let idle = frame(&mut app, window);
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "B 帧之后必须回到 Idle（实际 {idle:?}）"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .record()
            .expect("record")
            .stats
            .styles
            .evaluated,
        0,
        "稳态 evaluated 必须为 0"
    );
}

#[test]
fn visible_flip_recomputes_sibling_focus_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let seen = Rc::new(Cell::new(None::<FocusStyle>));
    let reader_seen = Rc::clone(&seen);
    let button = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let reader = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)))
        .bind_style(move |cx| {
            reader_seen.set(Some(cx.focus()));
            StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("reader");
    frame(&mut app, window);
    assert!(
        !seen.get().expect("reader 必须求值").visible,
        "无焦点时可见性为 false"
    );

    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));
    assert_eq!(app.focused(window), Some(button));
    assert!(!visible(&app, window), "指针夺焦 ⇒ 焦点隐藏");
    frame(&mut app, window);
    assert!(
        !seen.get().expect("reader 必须求值").visible,
        "链外读者在焦点变化时没有需要重算的值"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    press_key(&mut app, window, KeyCode::KeyA, Modifiers::empty());

    assert!(
        dirty(&app, window, reader).contains(DirtyFlags::BIND),
        "visible 翻转必须让窗口内所有读焦点的节点重算 BIND"
    );
    assert!(
        dirty(&app, window, reader).contains(DirtyFlags::PAINT),
        "visible 翻转必须让窗口内所有读焦点的节点重绘"
    );
    frame(&mut app, window);
    assert!(
        seen.get().expect("reader 必须被重算").visible,
        "链外读者必须读到新的 visible"
    );
}

#[test]
fn derived_focus_reads_are_rebound_on_focus_change() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let derived: Derived<bool> = app.derived(|cx| cx.focus().visible);
    let button = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)))
        .on_click(Action::custom("focus.test.derived"))
        .focus(FocusBehavior::Tab)
        .bind_style(move |cx| StylePatch {
            focus_ring: (*cx.read_derived(&derived).expect("无环")).then(ring),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("button");
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window).is_empty(),
        "无焦点时 derived 驱动的条件环不得出现"
    );
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .get(button)
            .expect("button")
            .reads_focus(),
        "derived 里读焦点必须传播到读它的节点"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert!(
        dirty(&app, window, button).contains(DirtyFlags::BIND),
        "读过 derived 的节点必须重算"
    );
    frame(&mut app, window);
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == button),
        "derived 把焦点状态带回样式时必须重绘：{rings:?}"
    );
}

fn a11y_label(app: &App, window: WindowId, node: NodeId) -> Option<String> {
    app.window(window)
        .expect("window")
        .tree()
        .a11y_of(node)?
        .patch
        .label
        .as_ref()
        .map(ToString::to_string)
}

#[test]
fn a11y_bind_focus_reads_are_rebound_on_focus_change() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let armed = app.signal(false);
    let gated = armed;
    let shell = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(20.0))
                .top(px(20.0))
                .size(px(160.0), px(48.0))
                .build(),
        )
        .bind_a11y(move |cx| crate::a11y::A11yPatch {
            label: Some(if !*cx.read(&gated) {
                smol_str::SmolStr::new_static("off")
            } else if cx.focus().within {
                smol_str::SmolStr::new_static("focused")
            } else {
                smol_str::SmolStr::new_static("idle")
            }),
            ..crate::a11y::A11yPatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("shell");
    let button = mount_button(
        &mut app,
        window,
        shell,
        LogicalRect::new(px(4.0), px(4.0), px(150.0), px(40.0)),
    );
    frame(&mut app, window);
    assert_eq!(a11y_label(&app, window, shell).as_deref(), Some("off"));
    assert!(
        !app.window(window)
            .expect("window")
            .tree()
            .get(shell)
            .expect("shell")
            .reads_focus(),
        "未读焦点的 a11y bind 不得登记 reads_focus"
    );

    assert!(app.write(&armed, true));
    frame(&mut app, window);

    assert_eq!(a11y_label(&app, window, shell).as_deref(), Some("idle"));
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .get(shell)
            .expect("shell")
            .reads_focus(),
        "a11y 绑定求值路径读焦点必须登记 reads_focus"
    );

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focused(window), Some(button));
    assert!(
        dirty(&app, window, shell).contains(DirtyFlags::BIND),
        "焦点变化必须让读焦点的 a11y bind 重算"
    );
    frame(&mut app, window);
    assert_eq!(
        a11y_label(&app, window, shell).as_deref(),
        Some("focused"),
        "a11y bind 读焦点必须在焦点变化后拿到新值"
    );
}

#[test]
fn focus_with_visible_true_is_cleared_by_the_next_pointer_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.focus_with(
        window,
        Some(button),
        FocusOptions {
            visible: Some(true)
        }
    ));
    assert!(visible(&app, window), "opts.visible=true 必须先强制可见");
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window)
            .iter()
            .any(|(node, _)| *node == button),
        "前置：强制可见时必须画出环"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
    let _ = focus_events(&mut app);

    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));

    assert_eq!(
        app.focused(window),
        Some(button),
        "点击已聚焦节点不改变焦点"
    );
    assert!(
        !visible(&app, window),
        "下一次指针 apply 必须清掉 forced 并按来源重算"
    );
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "环消失 ⇒ 环宿主必须重绘"
    );
    assert!(
        focus_events(&mut app).is_empty(),
        "焦点不变（只翻转 visible）不得投递焦点事件"
    );
}

#[test]
fn focus_with_visible_false_is_cleared_by_the_next_sequential_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focused(window), Some(button));
    assert!(visible(&app, window));
    assert!(app.focus_with(
        window,
        Some(button),
        FocusOptions {
            visible: Some(false)
        }
    ));
    assert!(!visible(&app, window), "opts.visible=false 必须先强制隐藏");

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focused(window), Some(button), "单焦点节点 Tab 回绕");
    assert!(
        visible(&app, window),
        "下一次 Sequential apply 必须清掉 forced 并按来源重新派生"
    );
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "环出现 ⇒ 环宿主必须重绘"
    );
}

#[test]
fn keydown_without_focus_neither_recomputes_nor_requests_a_frame() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
    let requests = app.frame_requests();

    press_key(&mut app, window, KeyCode::KeyA, Modifiers::empty());

    assert_eq!(
        app.frame_requests(),
        requests,
        "无焦点时的普通 keydown 不得请求帧"
    );
    assert!(
        !visible(&app, window),
        "无焦点时 record.visible 保持默认 false"
    );
    assert_eq!(
        dirty(&app, window, button),
        DirtyFlags::empty(),
        "无焦点时的普通 keydown 不得标脏"
    );
    assert!(modality(&app, window).1, "键盘闩锁本身仍必须置位");
}

#[test]
fn window_activation_does_not_rebind_focus_readers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let reader = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)))
        .bind_style(|cx| {
            let _ = cx.focus();
            StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("reader");
    frame(&mut app, window);
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    app.dispatch(window, Event::FocusChanged { focused: false });

    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "失活必须重画环宿主（擦掉环）"
    );
    assert!(
        !dirty(&app, window, reader).contains(DirtyFlags::BIND),
        "窗口态不进 FocusStyle ⇒ 失活不得重算读焦点的样式"
    );
    assert!(
        !dirty(&app, window, reader).contains(DirtyFlags::PAINT),
        "窗口态不进 FocusStyle ⇒ 失活不得重绘读焦点的节点"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    app.dispatch(window, Event::FocusChanged { focused: true });

    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "重新激活必须重画环宿主"
    );
    assert!(
        !dirty(&app, window, reader).contains(DirtyFlags::BIND),
        "重新激活同样不得重算读焦点的样式"
    );
}
