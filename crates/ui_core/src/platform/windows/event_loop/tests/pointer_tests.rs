use std::sync::Arc;

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Controls::WM_MOUSELEAVE,
        WindowsAndMessaging::{
            SendMessageW, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
            WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

use super::super::native_window::collect_events;
use crate::{
    app::App,
    event::{Event, InputEvent, Modifiers},
    math::{DevicePoint, LogicalPoint, LogicalSize, dp, px},
    platform::{dispatcher::Dispatcher, windows::window::NativeWindow},
    window::{WindowId, WindowOptions},
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn raw_hwnd(native: &NativeWindow) -> HWND {
    HWND(native.hwnd_raw() as *mut core::ffi::c_void)
}

fn encoded_point(x: i32, y: i32) -> isize {
    ((((y as u32) << 16) | (x as u32 & 0xFFFF)) as i32) as isize
}

fn send_mouse(hwnd: HWND, msg: u32, x: i32, y: i32) {
    unsafe {
        SendMessageW(
            hwnd,
            msg,
            Some(WPARAM(0)),
            Some(LPARAM(encoded_point(x, y))),
        );
    }
}

fn key_lparam(scancode: u16, down: bool) -> isize {
    let mut raw = 1u32 | (u32::from(scancode) << 16);
    if !down {
        raw |= (1 << 30) | (1 << 31);
    }
    raw as isize
}

fn sys_key_lparam(scancode: u16, down: bool) -> isize {
    ((key_lparam(scancode, down) as u32) | (1 << 29)) as isize
}

fn send_key(hwnd: HWND, msg: u32, vk: u16, scancode: u16) {
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let raw = if matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP) {
        sys_key_lparam(scancode, down)
    } else {
        key_lparam(scancode, down)
    };
    unsafe {
        SendMessageW(hwnd, msg, Some(WPARAM(usize::from(vk))), Some(LPARAM(raw)));
    }
}

fn send_wheel(hwnd: HWND, ticks: i16, x: i32, y: i32) {
    let delta = u32::from((i32::from(ticks) * 120) as u16);
    unsafe {
        SendMessageW(
            hwnd,
            WM_MOUSEWHEEL,
            Some(WPARAM((delta << 16) as usize)),
            Some(LPARAM(encoded_point(x, y))),
        );
    }
}

fn modifier_log(app: &mut App, id: WindowId) -> Vec<(&'static str, Modifiers)> {
    app.drain_events()
        .into_iter()
        .filter_map(|(window, event)| {
            if window != id {
                return None;
            }
            let Event::Input(input) = event else {
                return None;
            };
            let kind = match &input {
                InputEvent::PointerMove { .. } => "move",
                InputEvent::PointerDown { .. } => "down",
                InputEvent::PointerUp { .. } => "up",
                InputEvent::Scroll { .. } => "scroll",
                InputEvent::Key { .. } => "key",
                _ => return None,
            };
            Some((kind, input.modifiers()))
        })
        .collect()
}

fn setup() -> (
    tokio::runtime::Runtime,
    App,
    WindowId,
    Arc<Dispatcher>,
    Vec<NativeWindow>,
) {
    let runtime = runtime();
    let mut app = App::new(runtime.handle().clone());
    let options = WindowOptions {
        size: LogicalSize::new(px(320.0), px(240.0)),
        ..WindowOptions::default()
    };
    let id = app.create_window(options.clone());
    let dispatcher = Dispatcher::new();
    let native = NativeWindow::create(
        id,
        &options,
        None,
        dispatcher.clone(),
        None,
        crate::platform::windows::window::test_a11y_epoch(),
    )
    .expect("NativeWindow::create");
    let mut windows = vec![native];
    windows[0].state_mut().take_events();
    let _ = app.drain_events();
    app.frame(id).expect("window exists").expect("frame");
    (runtime, app, id, dispatcher, windows)
}

#[test]
fn wm_mousemove_stores_the_logical_position_and_leave_keeps_it() {
    let (_runtime, mut app, id, dispatcher, mut windows) = setup();
    let hwnd = raw_hwnd(&windows[0]);
    let scale = windows[0].scale();

    send_mouse(hwnd, WM_MOUSEMOVE, 300, 150);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");
    let first = scale.to_logical_point(DevicePoint::new(dp(300), dp(150)));
    assert_eq!(
        app.pointer_position(id),
        Some(first),
        "WM_MOUSEMOVE 必须按消息 scale 换算后入库（物理 {scale:?}）"
    );
    if scale.factor() != 1.0 {
        assert_ne!(
            app.pointer_position(id),
            Some(LogicalPoint::new(px(300.0), px(150.0))),
            "非 100% DPI 下不得把物理坐标直接当逻辑坐标"
        );
    }

    let requests = app.frame_requests();
    send_mouse(hwnd, WM_MOUSEMOVE, 320, 160);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");
    let moved = scale.to_logical_point(DevicePoint::new(dp(320), dp(160)));
    assert_eq!(app.pointer_position(id), Some(moved));
    assert_eq!(
        app.frame_requests(),
        requests,
        "指针位置记账不得请求帧（I3）"
    );

    send_mouse(hwnd, WM_MOUSELEAVE, 0, 0);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");
    assert_eq!(
        app.pointer_position(id),
        Some(moved),
        "离开窗口后保留最后已知位置（离开点），不清成 None"
    );
    assert_eq!(
        app.hovered(id),
        None,
        "PointerLeave 必须结束悬停（保留坐标 ≠ 还在窗口内）"
    );
}

#[test]
fn a_move_outside_the_client_area_still_updates_the_position() {
    let (_runtime, mut app, id, dispatcher, mut windows) = setup();
    let hwnd = raw_hwnd(&windows[0]);
    let scale = windows[0].scale();

    send_mouse(hwnd, WM_LBUTTONDOWN, 10, 12);
    let outside = (-48, -20);
    send_mouse(hwnd, WM_MOUSEMOVE, outside.0, outside.1);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");
    let expected = scale.to_logical_point(DevicePoint::new(dp(outside.0), dp(outside.1)));
    assert_eq!(
        app.pointer_position(id),
        Some(expected),
        "窗口外坐标（捕获期间）必须照常入库"
    );

    send_mouse(hwnd, WM_LBUTTONUP, outside.0, outside.1);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");
    assert_eq!(app.pointer_position(id), Some(expected), "抬起后保留最后值");
}

#[test]
fn ctrl_click_keeps_control_in_each_pointer_and_keyboard_snapshot() {
    let (_runtime, mut app, id, dispatcher, mut windows) = setup();
    let hwnd = raw_hwnd(&windows[0]);

    send_key(hwnd, WM_KEYDOWN, 0x11, 0x1D);
    send_mouse(hwnd, WM_LBUTTONDOWN, 40, 30);
    send_mouse(hwnd, WM_LBUTTONUP, 40, 30);
    send_wheel(hwnd, 1, 40, 30);
    send_key(hwnd, WM_KEYDOWN, 0x43, 0x2E);
    send_key(hwnd, WM_KEYUP, 0x43, 0x2E);
    send_key(hwnd, WM_KEYUP, 0x11, 0x1D);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");

    assert_eq!(
        modifier_log(&mut app, id),
        vec![
            ("key", Modifiers::CONTROL),
            ("down", Modifiers::CONTROL),
            ("up", Modifiers::CONTROL),
            ("scroll", Modifiers::CONTROL),
            ("key", Modifiers::CONTROL),
            ("key", Modifiers::CONTROL),
            ("key", Modifiers::empty()),
        ],
        "同一批里的 Ctrl↓/点击/滚轮/键盘/↑ 必须各自携带自己消息处理后的修饰键快照，而不是 apply 时的最终状态"
    );
}

#[test]
fn shift_selection_and_alt_drag_keep_per_message_modifier_snapshots() {
    let (_runtime, mut app, id, dispatcher, mut windows) = setup();
    let hwnd = raw_hwnd(&windows[0]);

    send_key(hwnd, WM_KEYDOWN, 0x10, 0x2A);
    send_mouse(hwnd, WM_MOUSEMOVE, 10, 10);
    send_mouse(hwnd, WM_LBUTTONDOWN, 10, 10);
    send_mouse(hwnd, WM_MOUSEMOVE, 20, 10);
    send_mouse(hwnd, WM_LBUTTONUP, 20, 10);
    send_key(hwnd, WM_KEYUP, 0x10, 0x2A);

    send_key(hwnd, WM_SYSKEYDOWN, 0x12, 0x38);
    send_mouse(hwnd, WM_MOUSEMOVE, 30, 10);
    send_mouse(hwnd, WM_LBUTTONDOWN, 30, 10);
    send_key(hwnd, WM_SYSKEYUP, 0x12, 0x38);
    send_mouse(hwnd, WM_MOUSEMOVE, 40, 10);
    send_mouse(hwnd, WM_LBUTTONUP, 40, 10);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");

    assert_eq!(
        modifier_log(&mut app, id),
        vec![
            ("key", Modifiers::SHIFT),
            ("move", Modifiers::SHIFT),
            ("down", Modifiers::SHIFT),
            ("move", Modifiers::SHIFT),
            ("up", Modifiers::SHIFT),
            ("key", Modifiers::empty()),
            ("key", Modifiers::ALT),
            ("move", Modifiers::ALT),
            ("down", Modifiers::ALT),
            ("key", Modifiers::empty()),
            ("move", Modifiers::empty()),
            ("up", Modifiers::empty()),
        ],
        "Shift 选择与 Alt 拖拽期间修饰键变化：每个 Move/Down/Up 必须是各自消息的快照"
    );
}

#[test]
fn losing_focus_drops_modifiers_for_later_input_snapshots() {
    let (_runtime, mut app, id, dispatcher, mut windows) = setup();
    let hwnd = raw_hwnd(&windows[0]);

    send_key(hwnd, WM_KEYDOWN, 0x11, 0x1D);
    send_mouse(hwnd, WM_LBUTTONDOWN, 10, 10);
    unsafe {
        SendMessageW(hwnd, WM_KILLFOCUS, None, None);
    }
    send_mouse(hwnd, WM_MOUSEMOVE, 20, 20);
    send_key(hwnd, WM_KEYDOWN, 0x43, 0x2E);
    collect_events(&mut app, &mut windows, &dispatcher).expect("collect_events");

    assert_eq!(
        modifier_log(&mut app, id),
        vec![
            ("key", Modifiers::CONTROL),
            ("down", Modifiers::CONTROL),
            ("move", Modifiers::empty()),
            ("key", Modifiers::empty()),
        ],
        "失焦必须清空卡住的修饰键，之后的消息快照不得再带着 Ctrl"
    );
}
