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
    node::{builder::NodeBuilder, dirty::DirtyFlags, id::NodeId},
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

fn mount_bound_button(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
    bind: impl Fn(&mut crate::node::dependency::ReadCtx<'_>) -> StylePatch + 'static,
) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(rect)
        .on_click(Action::custom("focus.test.bound"))
        .focus(FocusBehavior::Tab)
        .bind_style(bind)
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("bound button")
}

fn mount_editable(app: &mut App, window: WindowId, parent: NodeId, rect: LogicalRect) -> NodeId {
    use crate::{a11y::A11yRole, paint::color::Color, text::TextStylePatch};
    let node = NodeBuilder::editable_text(crate::text_edit::EditableSpec {
        role: A11yRole::TextInput,
        label: smol_str::SmolStr::new_static(""),
        placeholder: smol_str::SmolStr::new_static(""),
        multiline: false,
        masked: false,
        readonly: false,
        max_length: None,
        submit: None,
        text_style: TextStylePatch::new(px(16.0)),
        caret_color: Color::BLACK,
        selection_color: Color::BLACK,
        placeholder_color: Some(Color::BLACK),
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
    assert_eq!(app.focus(window).node, Some(button));
    assert!(visible(&app, window), "Tab 夺焦必须可见");
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    click(&mut app, window, LogicalPoint::new(px(40.0), px(30.0)));

    assert_eq!(
        app.focus(window).node,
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
        app.focus(window).node,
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
    assert_eq!(app.focus(window).node, Some(button));

    click(&mut app, window, LogicalPoint::new(px(320.0), px(240.0)));

    assert_eq!(
        app.focus(window).node,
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

    assert_eq!(app.focus(window).node, Some(button));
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
        app.focus(window).node,
        Some(last),
        "Tab 必须从 Programmatic 当前焦点之后续走（不得回到窗口首个 Tab stop）"
    );
    assert_ne!(
        app.focus(window).node,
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
        app.focus(window).node,
        Some(first),
        "Shift+Tab 必须从 Programmatic 当前焦点之前续走（不得回到窗口末个 Tab stop）"
    );
    assert_ne!(
        app.focus(window).node,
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
    assert_eq!(app.focus(window).node, Some(first));
    assert!(!visible(&app, window));

    assert!(app.set_focus(window, Some(second)));

    assert_eq!(app.focus(window).node, Some(second));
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
    assert_eq!(app.focus(window).node, Some(button));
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

fn open_empty_popup(
    app: &mut App,
    window: WindowId,
) -> (crate::popup::PopupId, Rc<Cell<Option<NodeId>>>) {
    open_empty_popup_with(
        app,
        window,
        FocusPolicy::Take {
            restore: RestoreFocus::Previous,
        },
    )
}

fn open_empty_trap_popup(
    app: &mut App,
    window: WindowId,
) -> (crate::popup::PopupId, Rc<Cell<Option<NodeId>>>) {
    open_empty_popup_with(
        app,
        window,
        FocusPolicy::Trap {
            restore: RestoreFocus::Previous,
            initial: InitialFocus::FirstFocusable,
        },
    )
}

fn open_empty_popup_with(
    app: &mut App,
    window: WindowId,
    focus: FocusPolicy,
) -> (crate::popup::PopupId, Rc<Cell<Option<NodeId>>>) {
    let slot = Rc::new(Cell::new(None));
    let authored = slot.clone();
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.focus = focus;
    spec.animation = PopupAnimation::None;
    let id = app
        .open_popup(
            window,
            spec,
            move |_, _, content| {
                authored.set(Some(content));
                Ok(())
            },
            None,
        )
        .expect("empty popup");
    (id, slot)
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
    assert_eq!(app.focus(window).node, Some(trigger));
    let _ = focus_events(&mut app);
    let (_id, popup_button) = open_popup_with_button(&mut app, window);

    assert_eq!(
        app.focus(window).node,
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

    assert_eq!(app.focus(window).node, Some(popup_button));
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
    assert_eq!(app.focus(window).node, Some(trigger));
    let (id, _popup_button) = open_popup_with_button(&mut app, window);
    frame(&mut app, window);
    let _ = focus_events(&mut app);

    app.close_popup(id).expect("close popup");

    assert_eq!(
        app.focus(window).node,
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
fn escape_closing_an_auto_popup_restores_the_opener_ring() {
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
    assert_eq!(app.focus(window).node, Some(trigger));
    assert!(!visible(&app, window), "鼠标聚焦不画环");
    let mut spec = PopupSpec::new(Anchor::Node { node: trigger }, PlacementSpec::default());
    spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Opener,
    };
    spec.opener = Some(trigger);
    spec.animation = PopupAnimation::None;
    let slot = Rc::new(Cell::new(None));
    let authored = slot.clone();
    let id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let button = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(40.0)))
                    .on_click(Action::custom("focus.test.escape.popup"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                authored.set(Some(button));
                Ok(())
            },
            None,
        )
        .expect("popup");
    frame(&mut app, window);
    let popup_button = slot.get().expect("popup button");
    assert_eq!(app.focus(window).node, Some(popup_button), "弹层接管焦点");

    press_key(&mut app, window, KeyCode::Escape, Modifiers::empty());

    assert!(app.popup_rect(id).is_none(), "Esc 必须关闭 Auto 弹层");
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "关闭后焦点必须还原到 opener"
    );
    assert!(visible(&app, window), "Esc 键盘事件后还原的焦点环必须可见");
    frame(&mut app, window);
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == trigger),
        "关闭后必须画出 opener 的焦点环：{rings:?}"
    );
}

#[test]
fn modal_scope_blocks_outside_focus_and_the_background_is_not_focusable() {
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
        app.focus(window).node,
        Some(first),
        "模态打开必须把焦点移进作用域"
    );
    assert!(
        !crate::focus::traversal::focusable(app.window(window).expect("window"), background),
        "§5.3 可聚焦谓词含最高 trap 作用域：模态外的背景节点被阻断"
    );
    assert!(
        !app.set_focus(window, Some(background)),
        "模态作用域必须拒绝作用域外的程序聚焦"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(second),
        "Tab 必须在作用域内前进"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(first),
        "Tab 必须在作用域内回绕"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::SHIFT);
    assert_eq!(
        app.focus(window).node,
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
    assert_eq!(app.focus(window).node, Some(first));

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

    app.dispatch(window, Event::WindowFocusChanged { active: false });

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

    app.dispatch(window, Event::WindowFocusChanged { active: true });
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
    assert_eq!(app.focus(window).node, Some(button));
    assert!(!visible(&app, window));
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();
    let _ = focus_events(&mut app);

    press_key(&mut app, window, KeyCode::KeyA, Modifiers::empty());

    assert_eq!(app.focus(window).node, Some(button), "键盘事件不得移动焦点");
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

    crate::focus::repair::repair(&mut app, window);

    assert_eq!(app.frame_requests(), requests, "repair 无变化时不得请求帧");
    assert_eq!(
        dirty(&app, window, button),
        DirtyFlags::empty(),
        "repair 无变化时不得标脏"
    );
    assert!(app.drain_events().is_empty(), "repair 无变化时不得投递事件");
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
    assert_eq!(app.focus(window).node, None, "死节点不得被读成焦点");
    assert_eq!(
        app.window(window).expect("window").focus_record().node(),
        None,
        "§5.9：清理被删子树时必须走 repair→apply 修掉死焦点"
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

    press_key(&mut app, window, KeyCode::KeyA, Modifiers::empty());

    assert!(
        focus_events(&mut app).is_empty(),
        "修复已在删除调用内完成，后续输入不得再投递焦点事件"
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
fn clearing_focus_repaints_the_old_ring_host_and_erases_the_ring() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(button)));
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window)
            .iter()
            .any(|(node, _)| *node == button),
        "前置：聚焦帧必须画出焦点环"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, None));

    assert_eq!(app.focus(window).node, None, "清空焦点后不得有焦点目标");
    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "清空焦点必须重画旧环宿主（擦掉旧环）"
    );
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window).is_empty(),
        "清空焦点后的帧不得残留焦点环：{:?}",
        ring_quads(&app, window)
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
            .subscribed_to(reader, crate::interaction::InteractionState::Focus),
        "bind 读过 cx.focus() 的节点必须被登记"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(child)));

    assert!(
        dirty(&app, window, reader).intersects(DirtyFlags::BIND),
        "读过焦点的新目标祖先链必须标 BIND"
    );
    assert!(
        !dirty(&app, window, plain).intersects(DirtyFlags::BIND),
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

    assert_eq!(app.focus(window).node, Some(button));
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

    assert_eq!(app.focus(window).node, Some(first));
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

    assert_eq!(app.focus(window).node, Some(second));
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
    assert_eq!(app.focus(window).node, Some(button));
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
        dirty(&app, window, reader).intersects(DirtyFlags::BIND),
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
fn focus_reads_are_rebound_on_focus_change() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)))
        .on_click(Action::custom("focus.test.direct"))
        .focus(FocusBehavior::Tab)
        .bind_style(|cx| StylePatch {
            focus_ring: cx.focus().visible.then(ring),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("button");
    frame(&mut app, window);
    assert!(
        ring_quads(&app, window).is_empty(),
        "无焦点时读焦点的条件环不得出现"
    );
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .subscribed_to(button, crate::interaction::InteractionState::Focus),
        "bind 里读焦点必须把节点登记为焦点订阅者"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert!(
        dirty(&app, window, button).intersects(DirtyFlags::BIND),
        "读焦点的节点必须在焦点变化后重算"
    );
    frame(&mut app, window);
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == button),
        "焦点状态变化必须重绘条件环：{rings:?}"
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
fn focus_change_marks_only_focus_subscribers() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let subscriber = NodeBuilder::boxed()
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
        .expect("subscriber");
    let button = mount_button(
        &mut app,
        window,
        subscriber,
        LogicalRect::new(px(8.0), px(8.0), px(120.0), px(40.0)),
    );
    let plain = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(220.0), px(0.0), px(80.0), px(40.0)))
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("plain");
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .interaction_subscriber_count(crate::interaction::InteractionState::Focus),
        1,
        "订阅表必须只登记读过焦点的绑定节点"
    );
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(button)));

    let tree = app.window(window).expect("window").tree();
    let subscriber_dirty = tree.get(subscriber).expect("subscriber").dirty();
    assert!(
        subscriber_dirty.has_bind_and(DirtyFlags::PAINT),
        "订阅者必须 BIND+PAINT：{subscriber_dirty:?}"
    );
    assert!(
        !tree
            .get(subscriber)
            .expect("subscriber")
            .damage()
            .is_empty(),
        "订阅者的 damage 必须非空"
    );
    let plain_dirty = tree.get(plain).expect("plain").dirty();
    assert!(
        !plain_dirty.intersects(DirtyFlags::BIND | DirtyFlags::PAINT),
        "非订阅者不得被焦点变化打搅：{plain_dirty:?}"
    );
    assert!(
        tree.get(plain).expect("plain").damage().is_empty(),
        "非订阅者不得被记入 damage"
    );
}

#[test]
fn unmounting_a_focus_subscriber_leaves_no_ghost_mark() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let subscriber = NodeBuilder::boxed()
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
        .expect("subscriber");
    let subscribed_index = subscriber.index();
    let _ = mount_button(
        &mut app,
        window,
        subscriber,
        LogicalRect::new(px(8.0), px(8.0), px(120.0), px(40.0)),
    );
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .interaction_subscriber_count(crate::interaction::InteractionState::Focus),
        1
    );

    app.remove_node(window, subscriber).expect("unmount");
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .interaction_subscriber_count(crate::interaction::InteractionState::Focus),
        0,
        "卸载必须把订阅从桶里摘除"
    );

    let reused = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size(px(200.0), px(64.0))
                .build(),
        )
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("reused");
    assert_eq!(
        reused.index(),
        subscribed_index,
        "前置：新节点必须复用被卸载订阅者的槽位"
    );
    let button = mount_button(
        &mut app,
        window,
        reused,
        LogicalRect::new(px(8.0), px(8.0), px(120.0), px(40.0)),
    );
    frame(&mut app, window);
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .clear_all_dirty_for_test();

    assert!(app.set_focus(window, Some(button)));

    let tree = app.window(window).expect("window").tree();
    assert!(
        !tree.subscribed_to(reused, crate::interaction::InteractionState::Focus),
        "复用槽位不得继承上一代订阅"
    );
    assert!(
        !tree
            .get(reused)
            .expect("reused")
            .dirty()
            .has_bind_and(DirtyFlags::PAINT),
        "幽灵订阅会让焦点变化标到复用槽位（反向门禁）"
    );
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
            .subscribed_to(shell, crate::interaction::InteractionState::Focus),
        "未读焦点的 a11y bind 不得登记 reads_focus"
    );

    assert!(app.write(&armed, true));
    frame(&mut app, window);

    assert_eq!(a11y_label(&app, window, shell).as_deref(), Some("idle"));
    assert!(
        app.window(window)
            .expect("window")
            .tree()
            .subscribed_to(shell, crate::interaction::InteractionState::Focus),
        "a11y 绑定求值路径读焦点必须登记 reads_focus"
    );

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());

    assert_eq!(app.focus(window).node, Some(button));
    assert!(
        dirty(&app, window, shell).intersects(DirtyFlags::BIND),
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
        app.focus(window).node,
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
    assert_eq!(app.focus(window).node, Some(button));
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

    assert_eq!(app.focus(window).node, Some(button), "单焦点节点 Tab 回绕");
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

    app.dispatch(window, Event::WindowFocusChanged { active: false });

    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "失活必须重画环宿主（擦掉环）"
    );
    assert!(
        !dirty(&app, window, reader).intersects(DirtyFlags::BIND),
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

    app.dispatch(window, Event::WindowFocusChanged { active: true });

    assert!(
        dirty(&app, window, button).contains(DirtyFlags::PAINT),
        "重新激活必须重画环宿主"
    );
    assert!(
        !dirty(&app, window, reader).intersects(DirtyFlags::BIND),
        "重新激活同样不得重算读焦点的样式"
    );
}

fn mount_roving_list(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rows: usize,
) -> (NodeId, Vec<NodeId>) {
    let scope = NodeBuilder::boxed()
        .focus_scope(crate::focus::scope::FocusScopeSpec {
            roving: Some(crate::layout::Axis::Y),
            trap: false,
            initial: InitialFocus::FirstFocusable,
            restore: RestoreFocus::Previous,
        })
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("roving list");
    let mut buttons = Vec::with_capacity(rows);
    for index in 0..rows {
        buttons.push(mount_button(
            app,
            window,
            scope,
            LogicalRect::new(px(0.0), px(index as f32 * 40.0), px(120.0), px(36.0)),
        ));
    }
    (scope, buttons)
}

#[test]
fn tab_enters_a_roving_scope_once_and_exits_as_a_unit() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let before = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let (_, rows) = mount_roving_list(&mut app, window, root, 2);
    let after = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(280.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(before)));

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(rows[0]),
        "Tab 必须整体进入 roving 作用域，落到记忆/首个子项"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(after),
        "第二次 Tab 必须整体离开 roving 作用域"
    );
}

#[test]
fn tab_returns_to_the_last_focused_roving_row() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (_, rows) = mount_roving_list(&mut app, window, root, 2);
    let after = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(280.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(rows[1])));

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focus(window).node, Some(after));
    press_key(&mut app, window, KeyCode::Tab, Modifiers::SHIFT);
    assert_eq!(
        app.focus(window).node,
        Some(rows[1]),
        "Shift+Tab 回到 roving 必须落回记忆的子项"
    );
}

#[test]
fn list_rows_are_not_tab_stops() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (list, rows) = mount_roving_list(&mut app, window, root, 3);
    let after = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(280.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(rows[0])));

    assert_eq!(
        app.focus_next(window),
        Some(after),
        "行不是 Tab 停靠点：从行内 Tab 直接离开整个列表"
    );
    assert_eq!(
        app.focus_prev(window),
        Some(rows[0]),
        "反向回到列表仍落回记忆的行"
    );
    app.window_mut(window).expect("window").ensure_focus_order();
    let order = app.window(window).expect("window").focus_order().to_vec();
    assert!(order.contains(&list), "roving 作用域本身是停靠点");
    for row in &rows {
        assert!(!order.contains(row), "行不得出现在 Tab 序里");
    }
}

#[test]
fn traversal_order_cache_follows_insertion_and_removal() {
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
        LogicalRect::new(px(120.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(first)));
    assert_eq!(app.focus_next(window), Some(second), "前置：first → second");

    let inserted = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(220.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(second),
        "前置：焦点仍在 second"
    );
    assert_eq!(
        app.focus_next(window),
        Some(inserted),
        "插入节点后缓存必须重建"
    );

    app.remove_node(window, second).expect("remove");
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(first)));
    assert_eq!(
        app.focus_next(window),
        Some(inserted),
        "删除节点后缓存必须重建"
    );
}

#[test]
fn container_initial_focus_lands_on_the_focusable_content_root() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let captured = Rc::new(Cell::new(None));
    let authored = Rc::clone(&captured);
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.tier = PopupTier::Modal;
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::Container,
    };
    spec.animation = PopupAnimation::None;
    let id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                let first = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)))
                    .on_click(Action::custom("focus.test.container.first"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                let second = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(30.0), px(80.0), px(24.0)))
                    .on_click(Action::custom("focus.test.container.second"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                authored.set(Some((content, first, second)));
                Ok(())
            },
            None,
        )
        .expect("modal");
    frame(&mut app, window);
    let (content, first, second) = captured.get().expect("content");
    assert_eq!(
        app.focus(window).node,
        Some(content),
        "显式 InitialFocus::Container 必须聚焦 content 根"
    );
    let target = app.window(window).expect("window");
    assert_eq!(
        target.tree().get(content).expect("content").focus(),
        FocusBehavior::Programmatic,
        "content 根必须是程序聚焦目标"
    );
    assert!(
        crate::focus::traversal::focusable(target, content),
        "content 根必须通过统一可聚焦谓词"
    );
    assert!(
        !crate::focus::traversal::tab_reachable(target, content),
        "Programmatic 不得新增 Tab 停靠点"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(first),
        "从 content 根 Tab 进首个子项"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::SHIFT);
    assert_eq!(
        app.focus(window).node,
        Some(second),
        "反向环绕仍在作用域内（首项 Shift+Tab 回绕到末项）"
    );
    app.close_popup(id).expect("close");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "关闭还原作用域外焦点"
    );
}

#[test]
fn empty_popup_keeps_the_trigger_focus_and_sets_an_active_descendant() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let slot = Rc::new(Cell::new(None));
    let authored = Rc::clone(&slot);
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Previous,
    };
    spec.animation = PopupAnimation::None;
    let id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)))
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                authored.set(Some(content));
                Ok(())
            },
            None,
        )
        .expect("empty popup");
    frame(&mut app, window);
    let content = slot.get().expect("content");
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "R6：无可聚焦子项的 popup 必须把焦点留在触发点"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        Some(content),
        "R6：只置 active descendant"
    );
    assert_eq!(
        app.window(window).expect("window").paint_target(),
        Some(content),
        "绘制目标必须是 active descendant"
    );
    assert_ne!(
        app.window(window).expect("window").focus_record().node(),
        Some(content),
        "R6：不得把焦点放到 content 根"
    );
    app.close_popup(id).expect("close");
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(trigger));
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        None,
        "关闭作用域必须清除 active descendant，不得悬空"
    );
}

#[test]
fn a_popup_that_builds_its_content_later_takes_the_initial_focus_on_the_next_frame() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (id, slot) = open_empty_popup(&mut app, window);
    let content = slot.get().expect("content");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "内容为空时 R6：焦点留在触发点"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        Some(content),
        "内容为空时 R6：只置 active descendant"
    );
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "空帧之后仍保持 R6，待解析标记不得丢失"
    );

    let child = mount_ringed_button(
        &mut app,
        window,
        content,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    let resolved = frame(&mut app, window);
    assert!(
        matches!(resolved, FrameOutcome::Committed(_)),
        "延迟解析必须提交一帧（实际 {resolved:?}）"
    );
    assert_eq!(
        app.focus(window).node,
        Some(child),
        "内容出现后必须补做 initial focus"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        None,
        "移焦必须清掉 R6 的 active descendant"
    );
    let rings = ring_quads(&app, window);
    assert!(
        rings.iter().any(|(node, _)| *node == child),
        "解析必须发生在 style/paint 之前，同一帧画出新焦点的环：{rings:?}"
    );
    let idle = frame(&mut app, window);
    assert!(
        matches!(idle, FrameOutcome::Idle),
        "解析帧之后必须回到 Idle（I3，实际 {idle:?}）"
    );
    assert_eq!(app.focus(window).node, Some(child));

    app.close_popup(id).expect("close");
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(trigger), "关闭还原触发点");
}

#[test]
fn a_pending_initial_focus_does_not_override_a_user_focus_change() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let elsewhere = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, slot) = open_empty_popup(&mut app, window);
    let content = slot.get().expect("content");
    frame(&mut app, window);
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        Some(content),
        "前置：空内容 popup 走 R6"
    );

    assert!(app.set_focus(window, Some(elsewhere)), "用户先移走焦点");
    mount_button(
        &mut app,
        window,
        content,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(elsewhere),
        "焦点已被用户移走，延迟解析不得抢焦"
    );

    assert!(app.set_focus(window, Some(trigger)));
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "待解析标记已放弃，焦点回到 fallback 也不得再抢"
    );
}

#[test]
fn an_empty_popup_keeps_the_pending_initial_focus_across_frames() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, slot) = open_empty_popup(&mut app, window);
    let content = slot.get().expect("content");
    for round in 0..3 {
        frame(&mut app, window);
        let state = app.window(window).expect("window");
        assert_eq!(
            app.focus(window).node,
            Some(trigger),
            "第 {round} 帧 R6：焦点留在触发点"
        );
        assert_eq!(
            state.focus_record().active_descendant(),
            Some(content),
            "第 {round} 帧 R6：active descendant 是 content 根"
        );
        assert_eq!(
            state.paint_target(),
            Some(content),
            "第 {round} 帧 R6：绘制目标是 active descendant"
        );
        assert_ne!(
            state.focus_record().node(),
            Some(content),
            "第 {round} 帧 R6：焦点不得搬到 content 根"
        );
    }
}

#[test]
fn active_descendant_drives_the_ring_and_the_focus_style() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let container = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(20.0))
                .top(px(20.0))
                .size(px(120.0), px(80.0))
                .build(),
        )
        .on_click(Action::custom("focus.test.active.container"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("container");
    let _ = app
        .window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(container, ringed());
    let row1 = mount_ringed_button(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(0.0), px(120.0), px(36.0)),
    );
    let observed = Rc::new(Cell::new(false));
    let focus_read = Rc::clone(&observed);
    let bind = move |cx: &mut crate::node::dependency::ReadCtx<'_>| {
        let focus = cx.focus();
        let focused = focus.focused;
        focus_read.set(focused);
        StylePatch {
            background: focused.then_some(Color::WHITE),
            focus_ring: Some(ring()),
            ..StylePatch::default()
        }
    };
    let row2 = NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(40.0), px(120.0), px(36.0)))
        .on_click(Action::custom("focus.test.active.row"))
        .focus(FocusBehavior::Tab)
        .bind_style(bind)
        .build(
            app.window_mut(window).expect("window").tree_mut(),
            container,
        )
        .expect("bound row");
    let _ = row1;
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(container)));
    frame(&mut app, window);
    assert_eq!(
        ring_quads(&app, window).first().map(|(node, _)| *node),
        Some(container),
        "无 active descendant 时环画在焦点节点上"
    );
    assert!(app.set_active_descendant(window, Some(row2)));
    frame(&mut app, window);
    let quads = ring_quads(&app, window);
    assert_eq!(
        quads.iter().map(|(node, _)| *node).collect::<Vec<_>>(),
        vec![row2],
        "active descendant 必须成为环宿主，且唯一"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .get(row2)
            .expect("row2")
            .style_patch()
            .background,
        Some(Color::WHITE),
        "ReadCtx::focus().focused 必须按 paint target 求值"
    );
    assert!(
        observed.get(),
        "绑定时读到的 focused 必须是 active descendant"
    );
    assert!(app.set_active_descendant(window, None));
    frame(&mut app, window);
    assert_eq!(
        ring_quads(&app, window).first().map(|(node, _)| *node),
        Some(container),
        "清空 active descendant 后环回到焦点节点"
    );
}

#[test]
fn nested_scopes_restore_focus_in_reverse_enter_order() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let inner = Rc::new(Cell::new(None));
    let inner_slot = Rc::clone(&inner);
    let mut outer_spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    outer_spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Opener,
    };
    outer_spec.opener = Some(trigger);
    outer_spec.animation = PopupAnimation::None;
    let outer = app
        .open_popup(
            window,
            outer_spec,
            move |app, window, content| {
                let button = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)))
                    .on_click(Action::custom("focus.test.nested.outer"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                inner_slot.set(Some(button));
                Ok(())
            },
            None,
        )
        .expect("outer");
    frame(&mut app, window);
    let outer_button = inner.get().expect("outer button");
    assert_eq!(app.focus(window).node, Some(outer_button));
    let mut inner_spec = PopupSpec::new(
        Anchor::NodeRect {
            node: outer_button,
            rect: LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
        },
        PlacementSpec::default(),
    );
    inner_spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Previous,
    };
    inner_spec.parent = Some(outer);
    inner_spec.animation = PopupAnimation::None;
    let inner_id = app
        .open_popup(
            window,
            inner_spec,
            |app, window, content| {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)))
                    .on_click(Action::custom("focus.test.nested.inner"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                Ok(())
            },
            None,
        )
        .expect("inner");
    frame(&mut app, window);
    let inner_button = app.focus(window).node.expect("inner focus");
    assert_ne!(inner_button, outer_button);
    app.close_popup(inner_id).expect("close inner");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(outer_button),
        "关闭内层作用域必须回到外层作用域的记录点"
    );
    app.close_popup(outer).expect("close outer");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "关闭外层作用域必须回到 opener"
    );
}

#[test]
fn removing_a_scope_content_node_never_leaves_focus_on_a_dead_node() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let other = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(120.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Previous,
    };
    spec.animation = PopupAnimation::None;
    let id = app
        .open_popup(
            window,
            spec,
            |app, window, content| {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)))
                    .on_click(Action::custom("focus.test.removed"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                Ok(())
            },
            None,
        )
        .expect("popup");
    frame(&mut app, window);
    let content = app
        .window(window)
        .expect("window")
        .popups()
        .entry(id)
        .expect("entry")
        .node;
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .remove(content)
        .expect("remove content node directly");
    assert_eq!(
        app.focus(window).node,
        None,
        "被删的作用域节点不得被读成焦点"
    );
    crate::focus::repair::repair(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "修复必须把焦点还给进入作用域前的记录点"
    );
    assert_eq!(
        app.focus_next(window),
        Some(other),
        "修复后的下一次 Tab 必须从还原点继续走正常顺序"
    );
}

#[test]
fn an_empty_trap_popup_keeps_focus_and_consumes_tab_without_targets() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let other = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(120.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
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
    let id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)))
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                authored.set(Some(content));
                Ok(())
            },
            None,
        )
        .expect("empty modal");
    frame(&mut app, window);
    let content = slot.get().expect("content");
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "R6（FirstFocusable fallback）：空模态不得把焦点放到 content 根"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        Some(content)
    );
    assert_eq!(
        app.focus_next(window),
        None,
        "空 trap 作用域没有停靠点时 Tab 不得跳到作用域外"
    );
    assert_eq!(app.focus(window).node, Some(trigger), "Tab 之后焦点保持");
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "空 trap 作用域必须消费 Tab，不得把焦点送到背景按钮"
    );
    assert_ne!(app.focus(window).node, Some(other));
    app.close_popup(id).expect("close");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "关闭空模态后焦点仍在触发点"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        None,
        "关闭必须清掉 active descendant"
    );
}

#[test]
fn removing_an_unrelated_roving_scope_keeps_the_live_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let button = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let (list, rows) = mount_roving_list(&mut app, window, root, 2);
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(rows[1])));
    assert!(app.set_focus(window, Some(button)));

    app.remove_node(window, list).expect("remove roving scope");
    assert_eq!(
        app.focus(window).node,
        Some(button),
        "删除与当前焦点无关的 roving 作用域不得清掉存活焦点"
    );
}

#[test]
fn closing_a_popup_with_a_roving_list_restores_the_trigger_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Previous,
    };
    spec.animation = PopupAnimation::None;
    let id = app
        .open_popup(
            window,
            spec,
            |app, window, content| {
                mount_roving_list(app, window, content, 2);
                Ok(())
            },
            None,
        )
        .expect("popup");
    frame(&mut app, window);
    let content = app
        .window(window)
        .expect("window")
        .popups()
        .entry(id)
        .expect("entry")
        .node;
    let list = app
        .window(window)
        .expect("window")
        .tree()
        .child_at(content, 0)
        .expect("list");
    let rows: Vec<NodeId> = app
        .window(window)
        .expect("window")
        .tree()
        .children_ids(list)
        .collect();
    assert_eq!(
        app.focus(window).node,
        Some(rows[0]),
        "进入含 roving 列表的弹层必须落首个可聚焦行"
    );

    app.close_popup(id).expect("close");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "关闭含 roving 作用域的弹层必须还原触发点焦点"
    );
}

#[test]
fn set_active_descendant_rejects_nodes_outside_the_focused_subtree() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let container = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(20.0))
                .top(px(20.0))
                .size(px(120.0), px(80.0))
                .build(),
        )
        .on_click(Action::custom("focus.test.validation.container"))
        .focus(FocusBehavior::Tab)
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("container");
    let row = mount_button(
        &mut app,
        window,
        container,
        LogicalRect::new(px(0.0), px(0.0), px(120.0), px(36.0)),
    );
    let sibling = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(200.0), px(20.0), px(80.0), px(40.0)),
    );
    let doomed = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(300.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(container)));
    frame(&mut app, window);

    assert!(
        !app.set_active_descendant(window, Some(sibling)),
        "焦点子树之外的节点不得成为 active descendant"
    );
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        None,
        "非法 active descendant 不得改变状态"
    );
    assert_eq!(
        app.window(window).expect("window").paint_target(),
        Some(container),
        "非法 active descendant 不得移动绘制目标"
    );
    assert!(
        app.set_active_descendant(window, Some(row)),
        "焦点节点的后代必须被接受"
    );
    assert_eq!(
        app.window(window).expect("window").paint_target(),
        Some(row)
    );

    app.remove_node(window, doomed).expect("remove doomed");
    assert!(!app.set_active_descendant(window, Some(doomed)));
    assert_eq!(
        app.window(window)
            .expect("window")
            .focus_record()
            .active_descendant(),
        Some(row),
        "死节点不得成为 active descendant，也不得清掉现有值"
    );
}

#[test]
fn a_plain_trap_scope_wraps_tab_and_blocks_outside_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let before = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let trap = NodeBuilder::boxed()
        .focus_scope(crate::focus::scope::FocusScopeSpec {
            roving: None,
            trap: true,
            initial: InitialFocus::FirstFocusable,
            restore: RestoreFocus::Previous,
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("plain trap");
    let first = mount_button(
        &mut app,
        window,
        trap,
        LogicalRect::new(px(20.0), px(80.0), px(80.0), px(40.0)),
    );
    let second = mount_button(
        &mut app,
        window,
        trap,
        LogicalRect::new(px(120.0), px(80.0), px(80.0), px(40.0)),
    );
    let after = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(200.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(before)));
    assert!(app.set_focus(window, Some(first)));
    frame(&mut app, window);
    assert_eq!(
        app.modal_scope(window),
        Some(trap),
        "普通节点上的 trap 作用域必须成为焦点模态"
    );
    let target = app.window(window).expect("window");
    assert!(
        !crate::focus::traversal::focusable(target, before),
        "trap 外的节点必须不可聚焦"
    );
    assert!(!crate::focus::traversal::focusable(target, after));
    assert!(
        !app.set_focus(window, Some(after)),
        "trap 外的节点不得被程序聚焦"
    );

    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(app.focus(window).node, Some(second));
    press_key(&mut app, window, KeyCode::Tab, Modifiers::empty());
    assert_eq!(
        app.focus(window).node,
        Some(first),
        "普通 trap 作用域内 Tab 必须闭环"
    );
    press_key(&mut app, window, KeyCode::Tab, Modifiers::SHIFT);
    assert_eq!(
        app.focus(window).node,
        Some(second),
        "普通 trap 作用域内 Shift+Tab 必须反向闭环"
    );
}

#[test]
fn the_topmost_modal_popup_is_the_single_focus_scope() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));

    let mut take_spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    take_spec.focus = FocusPolicy::Take {
        restore: RestoreFocus::Previous,
    };
    take_spec.animation = PopupAnimation::None;
    let take = app
        .open_popup(
            window,
            take_spec,
            |app, window, content| {
                NodeBuilder::boxed()
                    .on_click(Action::custom("focus.test.take.item"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                Ok(())
            },
            None,
        )
        .expect("take popup");
    frame(&mut app, window);
    assert_eq!(app.modal_scope(window), None, "非模态弹层不得成为焦点模态");
    app.close_popup(take).expect("close take");
    frame(&mut app, window);

    let mut modal_spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(100.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    modal_spec.tier = PopupTier::Modal;
    modal_spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::FirstFocusable,
    };
    modal_spec.animation = PopupAnimation::None;
    let modal = app
        .open_popup(
            window,
            modal_spec,
            |app, window, content| {
                NodeBuilder::boxed()
                    .on_click(Action::custom("focus.test.modal.item"))
                    .focus(FocusBehavior::Tab)
                    .build(app.window_mut(window).expect("window").tree_mut(), content)?;
                Ok(())
            },
            None,
        )
        .expect("modal popup");
    frame(&mut app, window);
    let stack = app.popup_stack(window).expect("popup stack");
    let topmost_modal = stack
        .entries
        .iter()
        .rev()
        .find(|entry| entry.focus.is_modal())
        .map(|entry| entry.node);
    assert_eq!(
        topmost_modal,
        Some(app.modal_scope(window).expect("modal scope"))
    );
    assert_eq!(
        app.modal_scope(window),
        Some(
            app.window(window)
                .expect("window")
                .popups()
                .entry(modal)
                .expect("entry")
                .node
        ),
        "输入阻断的最上层模态与焦点阻断必须同源"
    );
}

fn mount_scroll_viewport(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    rect: LogicalRect,
    content: LogicalSize,
) -> (NodeId, crate::interaction::ScrollHandle) {
    use crate::{interaction::ScrollConfig, paint::style::Clip};
    let mut style = StyleBuilder::new()
        .absolute()
        .left(rect.origin.x)
        .top(rect.origin.y)
        .size(rect.size.width, rect.size.height)
        .build();
    style.clip = Clip::Bounds;
    let viewport = NodeBuilder::boxed()
        .style(style)
        .build(app.window_mut(window).expect("window").tree_mut(), parent)
        .expect("viewport");
    let handle = app
        .make_scroll(window, viewport, ScrollConfig::default())
        .expect("scroll");
    app.set_scroll_content(&handle, content).expect("content");
    (viewport, handle)
}

fn scroll_offset(app: &App, window: WindowId, node: NodeId) -> LogicalPoint {
    app.scroll_state(&crate::interaction::ScrollHandle::new(window, node))
        .expect("scroll state")
        .offset
}

#[test]
fn focusing_an_offscreen_node_scrolls_it_into_view_in_the_same_frame() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (viewport, _handle) = mount_scroll_viewport(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(120.0), px(120.0)),
        LogicalSize::new(px(120.0), px(240.0)),
    );
    let row = mount_ringed_button(
        &mut app,
        window,
        viewport,
        LogicalRect::new(px(0.0), px(6.0 * 24.0), px(120.0), px(24.0)),
    );
    frame(&mut app, window);
    assert_eq!(scroll_offset(&app, window, viewport), LogicalPoint::ZERO);

    assert!(app.set_focus(window, Some(row)));

    assert_eq!(
        scroll_offset(&app, window, viewport),
        LogicalPoint::new(px(0.0), px(48.0)),
        "§5.9：焦点变化后最小滚动使节点完全可见，且必须在 apply 内完成（同帧）"
    );
}

#[test]
fn focusing_a_visible_node_leaves_the_scroll_offset_alone() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (viewport, _handle) = mount_scroll_viewport(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(120.0), px(120.0)),
        LogicalSize::new(px(120.0), px(240.0)),
    );
    let first = mount_ringed_button(
        &mut app,
        window,
        viewport,
        LogicalRect::new(px(0.0), px(0.0), px(120.0), px(24.0)),
    );
    let second = mount_ringed_button(
        &mut app,
        window,
        viewport,
        LogicalRect::new(px(0.0), px(24.0), px(120.0), px(24.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(first)));
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(second)));

    assert_eq!(
        scroll_offset(&app, window, viewport),
        LogicalPoint::ZERO,
        "节点已完全可见时 reveal 不得滚动（零副作用）"
    );
}

#[test]
fn revealing_scrolls_each_nested_container_minimally() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (outer, _outer_handle) = mount_scroll_viewport(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(120.0), px(160.0)),
        LogicalSize::new(px(120.0), px(400.0)),
    );
    let (inner, _inner_handle) = mount_scroll_viewport(
        &mut app,
        window,
        outer,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(60.0)),
        LogicalSize::new(px(80.0), px(300.0)),
    );
    let row = mount_ringed_button(
        &mut app,
        window,
        inner,
        LogicalRect::new(px(0.0), px(200.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(row)));

    assert_eq!(
        scroll_offset(&app, window, inner),
        LogicalPoint::new(px(0.0), px(164.0)),
        "内层容器必须最小滚动使行可见"
    );
    assert_eq!(
        scroll_offset(&app, window, outer),
        LogicalPoint::ZERO,
        "内层滚动已使行进入外层视口，外层必须用滚动后的几何判定为 0"
    );
    let tree = app.window(window).expect("window").tree();
    let screen = tree.node_screen_rect(row).expect("row screen rect");
    for container in [inner, outer] {
        let visible = crate::interaction::scroll::to_screen(
            tree,
            container,
            crate::interaction::scroll::viewport(tree, container),
        );
        assert!(
            screen.origin.y >= visible.origin.y && screen.max().y <= visible.max().y,
            "reveal 之后焦点环宿主必须完整落在每个滚动视口内：row={screen:?} viewport={visible:?}"
        );
    }
}

#[test]
fn revealing_keeps_a_prescrolled_inner_container_and_leaves_the_outer_still() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (outer, _outer_handle) = mount_scroll_viewport(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(120.0), px(160.0)),
        LogicalSize::new(px(120.0), px(400.0)),
    );
    let (inner, inner_handle) = mount_scroll_viewport(
        &mut app,
        window,
        outer,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(60.0)),
        LogicalSize::new(px(80.0), px(300.0)),
    );
    let row = mount_ringed_button(
        &mut app,
        window,
        inner,
        LogicalRect::new(px(0.0), px(200.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);
    app.scroll_to(&inner_handle, LogicalPoint::new(px(0.0), px(164.0)))
        .expect("预滚内层");
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(row)));

    assert_eq!(
        scroll_offset(&app, window, inner),
        LogicalPoint::new(px(0.0), px(164.0)),
        "行在内层已完全可见时 reveal 不得改动内层"
    );
    assert_eq!(
        scroll_offset(&app, window, outer),
        LogicalPoint::ZERO,
        "内层已生效的 offset 必须计入外层几何折算：外层不需要滚动，offset 必须保持 0"
    );
    let tree = app.window(window).expect("window").tree();
    let screen = tree.node_screen_rect(row).expect("row screen rect");
    for container in [inner, outer] {
        let visible = crate::interaction::scroll::to_screen(
            tree,
            container,
            crate::interaction::scroll::viewport(tree, container),
        );
        assert!(
            screen.origin.y >= visible.origin.y && screen.max().y <= visible.max().y,
            "reveal 之后焦点环宿主必须完整落在每个滚动视口内：row={screen:?} viewport={visible:?}"
        );
    }
}

#[test]
fn focusing_before_the_first_layout_is_revealed_by_the_layout_frame() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let (viewport, _handle) = mount_scroll_viewport(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(120.0), px(120.0)),
        LogicalSize::new(px(120.0), px(240.0)),
    );
    let row = mount_ringed_button(
        &mut app,
        window,
        viewport,
        LogicalRect::new(px(0.0), px(6.0 * 24.0), px(120.0), px(24.0)),
    );
    assert!(app.set_focus(window, Some(row)));
    assert_eq!(
        scroll_offset(&app, window, viewport),
        LogicalPoint::ZERO,
        "未布局时 reveal 无法计算，不得凭空滚动"
    );

    frame(&mut app, window);

    assert_eq!(
        scroll_offset(&app, window, viewport),
        LogicalPoint::new(px(0.0), px(48.0)),
        "布局就绪后必须补做 pending reveal"
    );
    assert!(
        matches!(frame(&mut app, window), FrameOutcome::Idle),
        "补做 reveal 之后不得多出稳态帧"
    );
}

#[test]
fn a_bind_driven_disable_repairs_focus_in_the_same_frame() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let enabled = app.signal(true);
    let source = enabled;
    let button = mount_bound_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
        move |cx| StylePatch {
            enabled: (!*cx.read(&source)).then_some(false),
            pointer_events: (!*cx.read(&source)).then_some(false),
            focus_ring: Some(ring()),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(button)));
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(button));
    assert!(!ring_quads(&app, window).is_empty(), "前置：焦点环必须画出");
    let _ = focus_events(&mut app);

    assert!(app.write(&enabled, false));
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        None,
        "bind 驱动的 enabled:false 必须在同一帧失去焦点"
    );
    assert!(
        ring_quads(&app, window).is_empty(),
        "同一帧必须擦掉焦点环：{:?}",
        ring_quads(&app, window)
    );
    assert!(
        matches!(
            focus_events(&mut app).as_slice(),
            [Event::NodeFocusChanged {
                previous: Some(previous),
                current: None,
                ..
            }] if *previous == button
        ),
        "修复必须走 apply 投递焦点事件"
    );
    assert!(
        matches!(frame(&mut app, window), FrameOutcome::Idle),
        "修复完成后下一帧必须 Idle"
    );
}

#[test]
fn a_bind_driven_hide_repairs_focus_in_the_same_frame() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let shown = app.signal(true);
    let source = shown;
    let button = mount_bound_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
        move |cx| StylePatch {
            visible: (!*cx.read(&source)).then_some(false),
            focus_ring: Some(ring()),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(button)));
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(button));
    assert!(!ring_quads(&app, window).is_empty(), "前置：焦点环必须画出");
    let _ = focus_events(&mut app);

    assert!(app.write(&shown, false));
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        None,
        "bind 驱动的 visible:false 必须在同一帧失去焦点"
    );
    assert!(
        ring_quads(&app, window).is_empty(),
        "同一帧必须擦掉焦点环：{:?}",
        ring_quads(&app, window)
    );
}

#[test]
fn hiding_a_focused_scope_node_repairs_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let shown = app.signal(true);
    let source = shown;
    let scope = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(20.0))
                .top(px(20.0))
                .size(px(120.0), px(80.0))
                .build(),
        )
        .focus(FocusBehavior::Tab)
        .focus_scope(crate::focus::scope::FocusScopeSpec {
            roving: Some(crate::layout::Axis::Y),
            trap: false,
            initial: InitialFocus::FirstFocusable,
            restore: RestoreFocus::Previous,
        })
        .bind_style(move |cx| StylePatch {
            visible: (!*cx.read(&source)).then_some(false),
            focus_ring: Some(ring()),
            ..StylePatch::default()
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("scope");
    mount_button(
        &mut app,
        window,
        scope,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(scope)));
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(scope));

    assert!(app.write(&shown, false));
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        None,
        "隐藏的作用域节点不得享受可聚焦旁路（§5.9 隐形焦点）"
    );
}

#[test]
fn a_pending_initial_focus_does_not_freeze_repair() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let doomed = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(doomed)));
    let (_id, slot) = open_empty_popup(&mut app, window);
    frame(&mut app, window);
    let content = slot.get().expect("content");
    assert_eq!(
        app.focus(window).node,
        Some(doomed),
        "前置：R6 焦点留在 fallback"
    );
    let _ = focus_events(&mut app);

    app.remove_node(window, doomed).expect("remove fallback");

    assert_eq!(
        app.focus(window).node,
        None,
        "存在 pending 作用域时死焦点仍必须立即修复"
    );
    assert!(
        matches!(
            focus_events(&mut app).as_slice(),
            [Event::NodeFocusChanged {
                previous: Some(previous),
                current: None,
                ..
            }] if *previous == doomed
        ),
        "死焦点修复必须投递焦点事件"
    );

    let child = mount_ringed_button(
        &mut app,
        window,
        content,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(child),
        "fallback 被修复后，pending initial focus 仍必须补做"
    );
}

#[test]
fn a_pending_initial_focus_does_not_freeze_repair_of_a_disabled_fallback() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let enabled = app.signal(true);
    let source = enabled;
    let trigger = mount_bound_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
        move |cx| StylePatch {
            enabled: (!*cx.read(&source)).then_some(false),
            pointer_events: (!*cx.read(&source)).then_some(false),
            focus_ring: Some(ring()),
            ..StylePatch::default()
        },
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, slot) = open_empty_popup(&mut app, window);
    frame(&mut app, window);
    let content = slot.get().expect("content");
    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "前置：R6 焦点留在 fallback"
    );
    let _ = focus_events(&mut app);

    assert!(app.write(&enabled, false));
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        None,
        "空 Take 弹层 pending 期间 fallback 变不可聚焦时，repair 不得再让位"
    );
    assert!(
        ring_quads(&app, window).is_empty(),
        "不得把焦点环留在不可聚焦控件上：{:?}",
        ring_quads(&app, window)
    );
    assert!(
        matches!(
            focus_events(&mut app).as_slice(),
            [Event::NodeFocusChanged {
                previous: Some(previous),
                current: None,
                ..
            }] if *previous == trigger
        ),
        "让位条件修正后修复必须走 apply 投递焦点事件"
    );
    assert!(
        matches!(frame(&mut app, window), FrameOutcome::Idle),
        "修复完成后下一帧必须 Idle"
    );

    let child = mount_ringed_button(
        &mut app,
        window,
        content,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        Some(child),
        "fallback 被修复后，pending initial focus 仍必须补做"
    );
}

#[test]
fn a_pending_initial_focus_does_not_discard_retired_scopes() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, _slot) = open_empty_trap_popup(&mut app, window);
    frame(&mut app, window);
    let scope = NodeBuilder::boxed()
        .focus_scope(crate::focus::scope::FocusScopeSpec {
            roving: Some(crate::layout::Axis::Y),
            trap: false,
            initial: InitialFocus::FirstFocusable,
            restore: RestoreFocus::Previous,
        })
        .build(app.window_mut(window).expect("window").tree_mut(), root)
        .expect("scope");
    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_scope_slot(
            scope,
            crate::focus::scope::ScopeSlot {
                previous_focus: Some(trigger),
                last_focused_child: None,
                pending_initial: false,
                enter_epoch: 0,
            },
        );

    app.remove_node(window, scope).expect("remove scope");

    assert_eq!(
        app.window(window)
            .expect("window")
            .tree()
            .retired_scope_count(),
        1,
        "让位 pending 时不得丢弃已退休的作用域还原点"
    );
}

fn open_two_button_trap_popup(
    app: &mut App,
    window: WindowId,
) -> (crate::popup::PopupId, [NodeId; 2]) {
    let mut spec = PopupSpec::new(
        Anchor::WindowRect(LogicalRect::new(px(150.0), px(50.0), px(0.0), px(0.0))),
        PlacementSpec::default(),
    );
    spec.focus = FocusPolicy::Trap {
        restore: RestoreFocus::Previous,
        initial: InitialFocus::FirstFocusable,
    };
    spec.animation = PopupAnimation::None;
    let first = Rc::new(Cell::new(None));
    let second = Rc::new(Cell::new(None));
    let first_slot = Rc::clone(&first);
    let second_slot = Rc::clone(&second);
    let id = app
        .open_popup(
            window,
            spec,
            move |app, window, content| {
                first_slot.set(Some(mount_ringed_button(
                    app,
                    window,
                    content,
                    LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
                )));
                second_slot.set(Some(mount_ringed_button(
                    app,
                    window,
                    content,
                    LogicalRect::new(px(0.0), px(30.0), px(80.0), px(24.0)),
                )));
                Ok(())
            },
            None,
        )
        .expect("trap popup");
    (
        id,
        [first.get().expect("first"), second.get().expect("second")],
    )
}

#[test]
fn a_focused_node_that_becomes_unfocusable_is_repaired_to_the_trap_target() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, [first, second]) = open_two_button_trap_popup(&mut app, window);
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(first), "进入落首个可聚焦按钮");
    assert!(app.set_focus(window, Some(second)));
    let _ = app.drain_events();

    app.window_mut(window)
        .expect("window")
        .tree_mut()
        .set_style_patch_for_test(
            second,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        Some(first),
        "§5.9：焦点节点变不可聚焦时 repair 必须把它交给作用域内替代目标"
    );
    let events = focus_events(&mut app);
    assert!(
        matches!(
            events.as_slice(),
            [Event::NodeFocusChanged {
                previous: Some(previous),
                current: Some(current),
                origin: Origin::Popup,
                ..
            }] if *previous == second && *current == first
        ),
        "修复必须走 apply 投递焦点事件：{events:?}"
    );
}

#[test]
fn a_focus_node_outside_the_top_trap_is_repaired_into_the_trap() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, [first, _second]) = open_two_button_trap_popup(&mut app, window);
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(first));
    let _ = app.drain_events();

    app.window_mut(window)
        .expect("window")
        .focus_record_mut()
        .set_node(Some(root));
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        Some(first),
        "§5.9：焦点被移出最内层 trap 作用域时 repair 必须拉回作用域内目标"
    );
}

#[test]
fn a_same_frame_focus_round_trip_abandons_the_pending_initial_focus() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    let elsewhere = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(140.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, slot) = open_empty_popup(&mut app, window);
    let content = slot.get().expect("content");
    frame(&mut app, window);

    assert!(app.set_focus(window, Some(elsewhere)));
    assert!(app.set_focus(window, Some(trigger)));
    mount_button(
        &mut app,
        window,
        content,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        Some(trigger),
        "P4-1：同帧 A→B→A 往返是用户改动焦点，pending 必须按 epoch 放弃而不是按值相等误抢"
    );
}

#[test]
fn a_pending_initial_focus_resolves_after_its_fallback_node_is_removed() {
    let (_rt, mut app, window) = setup();
    let root = root_of(&app, window);
    let trigger = mount_ringed_button(
        &mut app,
        window,
        root,
        LogicalRect::new(px(20.0), px(20.0), px(80.0), px(40.0)),
    );
    frame(&mut app, window);
    assert!(app.set_focus(window, Some(trigger)));
    let (_id, slot) = open_empty_popup(&mut app, window);
    let content = slot.get().expect("content");
    frame(&mut app, window);
    assert_eq!(app.focus(window).node, Some(trigger));

    app.remove_node(window, trigger).expect("remove fallback");
    frame(&mut app, window);
    assert_eq!(
        app.focus(window).node,
        None,
        "fallback 被删后焦点为空，pending 不得被永久放弃"
    );

    let child = mount_ringed_button(
        &mut app,
        window,
        content,
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(24.0)),
    );
    frame(&mut app, window);

    assert_eq!(
        app.focus(window).node,
        Some(child),
        "P4-1：fallback 死亡按 repair 处理，内容出现后仍必须补做 initial focus"
    );
}
