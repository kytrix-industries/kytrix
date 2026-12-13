use proptest::prelude::*;
#[cfg(target_os = "windows")]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[cfg(target_os = "windows")]
use accesskit::{Action, ActionHandler, ActionRequest, NodeId as A11yNodeId, TreeId};
#[cfg(target_os = "windows")]
use parking_lot::Mutex;
#[cfg(target_os = "windows")]
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::ClientToScreen,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            Input::{
                Ime::{GCS_COMPSTR, GCS_RESULTSTR},
                KeyboardAndMouse::*,
            },
            Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP},
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
};

#[cfg(target_os = "windows")]
use crate::{
    app::{App, Window},
    error::{PlatformError, RenderError},
    event::{
        Appearance, EditorImeSnapshot, ImeClause, ImeClauseKind, ImeEvent, InputKind, KeyCode,
        KeyState, Modifiers, PointerButton,
    },
    math::{LogicalRect, LogicalSize, ScaleFactor},
    platform::{
        host::{
            open_external_url, open_external_url_cmd, replace_url_opener, run_native_desktop,
            spawn_detached,
        },
        types::{ChromeLayout, Clipboard, PlatformHost},
        windows::{
            a11y::{QueuedActionHandler, Win32A11yAdapter},
            chrome::{
                apply_autohide_taskbar_inset, compute_client_nchittest_code, frame_thickness_y,
                handle_nccalcsize, handle_nchittest, top_border_thickness_y,
            },
            clipboard::{
                ClipboardApi, RealWin32ClipboardApi, Win32Clipboard, alloc_and_write_unicode_text,
                clipboard_get_text, clipboard_set_text, decode_locked_utf16,
                open_clipboard_with_retry, write_locked_utf16,
            },
            cursor::{
                Win32CursorBank, cursor_pixel_size, rasterize_custom_cursors,
                rasterize_row_resize_cursor,
            },
            event_loop::{
                Win32EventLoop, clamp_timer_due_100ns, create_high_res_timer, create_wake_window,
                signal_wake,
            },
            ime::{
                build_ime_clauses, cancel_ime, char_index_to_byte, compose_ime_events,
                compute_ime_spot, decode_utf16_le_bytes, handle_ime_composition,
                query_imm_comp_string, read_comp_bytes, set_ime_spot_client, sync_ime_snapshot,
                with_imc,
            },
            window::{
                Win32Host, Win32Window, client_logical_size, decode_utf16_unit,
                display_refresh_rate_hz, dpi_scale, map_vk_to_keycode, modifiers_from_key_state,
                pointer_btn, read_hkcu_dword_is_dark, real_show_window,
                real_system_wheel_scroll_settings, replace_dark_mode_reader, replace_show_window,
                replace_wheel_settings_reader, run_desktop_with, to_wide, win32_raw_window_handle,
            },
        },
    },
    reactive::ReactiveRuntime,
    runtime::types::{
        ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
    },
    style::{Cursor, LayoutStyle, VisualStyle},
};
use crate::{
    event::ScrollDelta,
    math::{LogicalPoint, px},
    platform::scroll::{
        WIN32_DEFAULT_WHEEL_CHARS, WIN32_DEFAULT_WHEEL_LINES, WIN32_WHEEL_PAGESCROLL,
        normalize_macos_wheel, normalize_wayland_axis, normalize_win32_wheel,
    },
};

#[cfg(target_os = "windows")]
static HOOK_LOCK: Mutex<()> = Mutex::new(());

#[cfg(target_os = "windows")]
static RECORDED_URLS: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());

#[cfg(target_os = "windows")]
static RECORDED_SHOWS: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());

#[cfg(target_os = "windows")]
fn record_url(program: &str, args: &[&str]) {
    RECORDED_URLS.lock().push((
        program.to_owned(),
        args.iter().map(|s| (*s).to_owned()).collect(),
    ));
}

#[cfg(target_os = "windows")]
fn record_show(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    RECORDED_SHOWS.lock().push((hwnd.0 as usize, cmd.0));
}

#[cfg(target_os = "windows")]
struct UrlOpenerGuard(fn(&str, &[&str]));

#[cfg(target_os = "windows")]
impl Drop for UrlOpenerGuard {
    fn drop(&mut self) {
        let _ = replace_url_opener(self.0);
    }
}

#[cfg(target_os = "windows")]
struct ShowWindowGuard(fn(HWND, SHOW_WINDOW_CMD));

#[cfg(target_os = "windows")]
impl Drop for ShowWindowGuard {
    fn drop(&mut self) {
        let _ = replace_show_window(self.0);
    }
}

#[cfg(target_os = "windows")]
struct DarkModeGuard(fn() -> bool);

#[cfg(target_os = "windows")]
impl Drop for DarkModeGuard {
    fn drop(&mut self) {
        let _ = replace_dark_mode_reader(self.0);
    }
}

#[cfg(target_os = "windows")]
fn pack_pt(x: i32, y: i32) -> LPARAM {
    LPARAM(((x as u16) as isize) | (((y as u16) as isize) << 16))
}

#[cfg(target_os = "windows")]
fn test_config(borderless_chrome: bool, resizable: bool) -> WindowConfig {
    WindowConfig {
        title: String::from("Kytrix Platform Test"),
        size: LogicalSize::new(px(320.0), px(240.0)),
        min_size: Some(LogicalSize::new(px(160.0), px(120.0))),
        max_size: Some(LogicalSize::new(px(1600.0), px(1200.0))),
        resizable,
        borderless_chrome,
        dark_mode: true,
    }
}

#[cfg(target_os = "windows")]
struct CloseImmediatelyDelegate {
    mounted: bool,
    shutdown_called: bool,
}

#[cfg(target_os = "windows")]
impl WindowDelegate for CloseImmediatelyDelegate {
    fn mount(
        &mut self,
        _window: &mut Window,
        _reactive: &mut ReactiveRuntime,
        _ctx: &RuntimeContext,
    ) {
        self.mounted = true;
    }
    fn handle_input(
        &mut self,
        _window: &mut Window,
        _reactive: &mut ReactiveRuntime,
        _input: &InputKind,
    ) -> bool {
        false
    }
    fn tick(&mut self, _window: &mut Window, _reactive: &mut ReactiveRuntime, _dt_s: f64) -> bool {
        false
    }
    fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
        ChromeRegions::default()
    }
    fn current_cursor(&self) -> Cursor {
        Cursor::Default
    }
    fn set_maximized(&mut self, _maximized: bool) {}
    fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        vec![HostCommand::CloseWindow]
    }
    fn shutdown(&mut self) {
        self.shutdown_called = true;
    }
}

#[cfg(target_os = "windows")]
struct MockClipboardApi {
    open_failures_left: Mutex<usize>,
    empty_err: bool,
    get_res: Mutex<Result<String, PlatformError>>,
    set_err: bool,
    written: Mutex<Vec<u16>>,
    closed: AtomicUsize,
}

#[cfg(target_os = "windows")]
impl ClipboardApi for MockClipboardApi {
    fn open(&self, _owner: HWND) -> bool {
        let mut left = self.open_failures_left.lock();
        if *left > 0 {
            *left -= 1;
            false
        } else {
            true
        }
    }
    fn close(&self) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
    fn empty(&self) -> Result<(), PlatformError> {
        if self.empty_err {
            Err(PlatformError::Clipboard("mock empty failed".into()))
        } else {
            Ok(())
        }
    }
    fn get_unicode_text(&self) -> Result<String, PlatformError> {
        self.get_res.lock().clone()
    }
    fn set_unicode_text(&self, wide: &[u16]) -> Result<(), PlatformError> {
        if self.set_err {
            Err(PlatformError::Clipboard("mock set failed".into()))
        } else {
            *self.written.lock() = wide.to_vec();
            Ok(())
        }
    }
}

#[cfg(target_os = "windows")]
#[test]
fn ime_clauses_and_char_index_mapping_handle_cjk_and_emoji() {
    let text = "三沙😀ab";
    assert_eq!(char_index_to_byte(text, 0), 0);
    assert_eq!(char_index_to_byte(text, 1), 3);
    assert_eq!(char_index_to_byte(text, 2), 6);
    assert_eq!(char_index_to_byte(text, 3), 10);
    assert_eq!(char_index_to_byte(text, 99), text.len());

    let clauses = build_ime_clauses(text, &[1, 1, 2, 0, 0]);
    assert_eq!(
        clauses.as_slice(),
        &[
            ImeClause {
                range: 0..6,
                kind: ImeClauseKind::Target,
            },
            ImeClause {
                range: 6..10,
                kind: ImeClauseKind::Converted,
            },
            ImeClause {
                range: 10..12,
                kind: ImeClauseKind::Raw,
            },
        ]
    );
    assert!(build_ime_clauses("", &[1, 2]).is_empty());
}

#[cfg(target_os = "windows")]
#[test]
fn borderless_window_has_native_nc_borders_and_four_edge_resize_hittest() {
    let mut win = Win32Window::create_hidden(
        &WindowConfig {
            title: String::from("Kytrix Borderless Test"),
            size: LogicalSize::new(px(900.0), px(640.0)),
            min_size: Some(LogicalSize::new(px(400.0), px(300.0))),
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        Dispatcher::new(),
    )
    .expect("create hidden win32 window");

    let mut wr = RECT::default();
    let mut cr = RECT::default();
    let mut cli_origin = POINT::default();
    unsafe {
        GetWindowRect(win.hwnd(), &mut wr).expect("GetWindowRect");
        GetClientRect(win.hwnd(), &mut cr).expect("GetClientRect");
        assert!(ClientToScreen(win.hwnd(), &mut cli_origin).as_bool());
    }
    let win_w = wr.right - wr.left;
    let win_h = wr.bottom - wr.top;
    let cli_w = cr.right - cr.left;
    let cli_h = cr.bottom - cr.top;
    let dpr = win.scale_factor().value().max(1.0);
    let top_border = top_border_thickness_y((dpr * 96.0).round() as u32);
    assert_eq!(cli_w, (900.0 * dpr).round() as i32);
    assert_eq!(cli_h, (640.0 * dpr).round() as i32);
    assert_eq!(cli_origin.y, wr.top + top_border);
    assert!(cli_origin.x > wr.left);
    assert!(wr.right > cli_origin.x + cli_w);
    assert!(wr.bottom > cli_origin.y + cli_h);

    let border = (8.0 * dpr).round() as i32;
    win.set_chrome_layout(ChromeLayout {
        titlebar_height: (34.0 * dpr).round() as i32,
        resize_border: border,
        maximize_button_rect: Some([cli_w - 80, 0, 38, 34]),
        drag_rects: vec![[160, 0, 200, 34]],
    });

    let hit_win = |dx: i32, dy: i32| -> u32 {
        unsafe {
            SendMessageW(
                win.hwnd(),
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_pt(wr.left + dx, wr.top + dy)),
            )
            .0 as u32
        }
    };
    let hit_cli = |cx: i32, cy: i32| -> u32 {
        unsafe {
            SendMessageW(
                win.hwnd(),
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_pt(cli_origin.x + cx, cli_origin.y + cy)),
            )
            .0 as u32
        }
    };

    assert_eq!(hit_win(2, 0), HTTOPLEFT);
    assert_eq!(hit_win(win_w - 2, 0), HTTOPRIGHT);
    assert_eq!(hit_win(win_w / 2, 0), HTTOP);
    assert_eq!(hit_win(2, 2), HTTOPLEFT);
    assert_eq!(hit_win(win_w - 2, 2), HTTOPRIGHT);
    assert_eq!(hit_win(2, win_h - 2), HTBOTTOMLEFT);
    assert_eq!(hit_win(win_w - 2, win_h - 2), HTBOTTOMRIGHT);
    assert_eq!(hit_win(2, win_h / 2), HTLEFT);
    assert_eq!(hit_win(win_w - 2, win_h / 2), HTRIGHT);
    assert_eq!(hit_cli(cli_w / 2, 2), HTTOP);
    assert_eq!(hit_cli(cli_w / 2, (4.0 * dpr).round() as i32), HTCLIENT);
    assert_eq!(hit_win(win_w / 2, win_h - 2), HTBOTTOM);
    assert_eq!(hit_cli(200, 18), HTCAPTION);
    assert_eq!(hit_cli(cli_w - 60, 1), HTMAXBUTTON);
    assert_eq!(hit_cli(cli_w - 60, 18), HTMAXBUTTON);
    assert_eq!(hit_cli(cli_w / 2, cli_h / 2), HTCLIENT);
}

#[cfg(target_os = "windows")]
#[test]
fn host_url_opener_and_run_native_desktop() {
    let _lock = HOOK_LOCK.lock();
    RECORDED_URLS.lock().clear();
    RECORDED_SHOWS.lock().clear();

    assert_eq!(
        open_external_url_cmd("https://kytrix.io"),
        (
            "rundll32.exe",
            vec!["url.dll,FileProtocolHandler", "https://kytrix.io"]
        )
    );
    spawn_detached("__kytrix_nonexistent_test_bin__", &["--noop"]);

    let _url_guard = UrlOpenerGuard(replace_url_opener(record_url));
    let _show_guard = ShowWindowGuard(replace_show_window(record_show));

    open_external_url("https://kytrix.io");
    let urls = RECORDED_URLS.lock().clone();
    assert_eq!(urls.len(), 1);
    assert_eq!(urls[0].0, "rundll32.exe");
    assert_eq!(
        urls[0].1,
        vec!["url.dll,FileProtocolHandler", "https://kytrix.io"]
    );

    let cfg = WindowConfig {
        title: String::from("Native Desktop Test"),
        size: LogicalSize::new(px(160.0), px(120.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let mut delegate = CloseImmediatelyDelegate {
        mounted: false,
        shutdown_called: false,
    };
    run_native_desktop(cfg.clone(), &mut delegate).expect("run_native_desktop");
    assert!(delegate.mounted);
    assert!(delegate.shutdown_called);
    assert!(
        RECORDED_SHOWS
            .lock()
            .iter()
            .any(|&(_, cmd)| cmd == SW_SHOW.0)
    );

    let win = Win32Window::create(&cfg, Dispatcher::new()).expect("Win32Window::create");
    real_show_window(win.hwnd(), SW_HIDE);

    let mut d_err = CloseImmediatelyDelegate {
        mounted: false,
        shutdown_called: false,
    };
    assert!(
        run_desktop_with(
            cfg.clone(),
            &mut d_err,
            &mut |_| Err(PlatformError::Init("host fail".into())),
            &mut Win32Window::raw_window_handle,
            &mut |_, _, _, _| Err(RenderError::Surface("unused".into())),
        )
        .is_err()
    );
    assert!(
        run_desktop_with(
            cfg.clone(),
            &mut d_err,
            &mut |c| Win32Host::create(c, false),
            &mut |_| Err(PlatformError::WindowCreate("handle fail".into())),
            &mut |_, _, _, _| Err(RenderError::Surface("unused".into())),
        )
        .is_err()
    );
    assert!(
        run_desktop_with(
            cfg.clone(),
            &mut d_err,
            &mut |c| Win32Host::create(c, false),
            &mut Win32Window::raw_window_handle,
            &mut |_, _, _, _| Err(RenderError::Surface("renderer fail".into())),
        )
        .is_err()
    );

    assert!(
        Win32Host::create_with(
            &mut |_| Err(PlatformError::Init("loop fail".into())),
            &mut |d| Win32Window::create_hidden(&cfg, d),
        )
        .is_err()
    );
    assert!(
        Win32Host::create_with(&mut Win32EventLoop::new, &mut |_| {
            Err(PlatformError::WindowCreate("win fail".into()))
        })
        .is_err()
    );
}

#[cfg(target_os = "windows")]
#[test]
fn win32_a11y_adapter_lifecycle_and_actions() {
    let win = Win32Window::create_hidden(&test_config(false, true), Dispatcher::new())
        .expect("create hidden window");
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let dispatcher = Dispatcher::new();
    dispatcher.attach_waker(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::SeqCst);
    }));

    let mut adapter = Win32A11yAdapter::new(win.hwnd(), false, dispatcher.clone());
    let mut app = App::new();
    let win_id = app.create_window(
        String::from("A11y Win"),
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let ui_win = app.window_mut(win_id).expect("ui window");

    adapter.sync_window(ui_win);
    assert!(!ui_win.is_a11y_active());

    adapter.update_window_focus(false);
    assert!(adapter.handle_wm_getobject(WPARAM(0), LPARAM(-1)).is_none());
    assert!(
        adapter
            .handle_wm_getobject(WPARAM(0), LPARAM(-25))
            .is_some()
    );
    assert!(wakes.load(Ordering::SeqCst) >= 1);

    adapter.sync_window(ui_win);
    assert!(ui_win.is_a11y_active());
    adapter.sync_window(ui_win);

    adapter.update_window_focus(true);
    let root = ui_win.root();
    let _ = ui_win.create_box(root, LayoutStyle::default(), VisualStyle::default());
    adapter.sync_window(ui_win);

    assert!(adapter.drain_actions().is_empty());

    let queue = Arc::new(Mutex::new(Vec::new()));
    let mut handler = QueuedActionHandler::new(Arc::clone(&queue), dispatcher);
    let req = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: A11yNodeId(7),
        data: None,
    };
    handler.do_action(req.clone());
    assert_eq!(queue.lock().as_slice(), &[req]);
}

#[cfg(target_os = "windows")]
#[test]
fn chrome_nccalcsize_and_nchittest_all_branches() {
    let base = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let mut r = base;
    apply_autohide_taskbar_inset(&mut r, None);
    assert_eq!(r, base);
    apply_autohide_taskbar_inset(&mut r, Some(ABE_TOP));
    assert_eq!(r.top, 1);
    apply_autohide_taskbar_inset(&mut r, Some(ABE_LEFT));
    assert_eq!(r.left, 1);
    apply_autohide_taskbar_inset(&mut r, Some(ABE_RIGHT));
    assert_eq!(r.right, 1919);
    apply_autohide_taskbar_inset(&mut r, Some(ABE_BOTTOM));
    assert_eq!(r.bottom, 1079);

    assert!(frame_thickness_y(0) > 0);
    assert!(frame_thickness_y(96) > 0);
    assert_eq!(top_border_thickness_y(0), 1);
    assert_eq!(top_border_thickness_y(96), 1);

    let win = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("create hidden borderless window");
    let top_border =
        top_border_thickness_y((win.scale_factor().value().max(1.0) * 96.0).round() as u32);

    assert_eq!(
        handle_nccalcsize(win.hwnd(), WPARAM(0), LPARAM(0)),
        LRESULT(0)
    );
    assert_eq!(
        handle_nccalcsize(win.hwnd(), WPARAM(1), LPARAM(0)),
        LRESULT(0)
    );

    let mut plain_rect = RECT {
        left: 100,
        top: 100,
        right: 900,
        bottom: 700,
    };
    let plain_ptr = LPARAM(&mut plain_rect as *mut RECT as isize);
    let _ = handle_nccalcsize(win.hwnd(), WPARAM(0), plain_ptr);
    assert_eq!(plain_rect.top, 100 + top_border);
    assert!(plain_rect.left > 100);
    assert!(plain_rect.right < 900);
    assert!(plain_rect.bottom < 700);

    let mut wp = WINDOWPOS {
        hwnd: win.hwnd(),
        x: 100,
        y: 100,
        cx: 800,
        cy: 600,
        ..Default::default()
    };
    let mut params = NCCALCSIZE_PARAMS {
        rgrc: [
            RECT {
                left: 100,
                top: 100,
                right: 900,
                bottom: 700,
            },
            RECT::default(),
            RECT::default(),
        ],
        lppos: &mut wp,
    };
    let params_ptr = LPARAM(&mut params as *mut NCCALCSIZE_PARAMS as isize);
    assert_eq!(
        handle_nccalcsize(win.hwnd(), WPARAM(1), params_ptr),
        LRESULT(0)
    );
    assert_eq!(params.rgrc[0].top, 100 + top_border);
    assert!(params.rgrc[0].left > 100);
    assert!(params.rgrc[0].right < 900);
    assert!(params.rgrc[0].bottom < 700);

    let orig_style = unsafe { GetWindowLongW(win.hwnd(), GWL_STYLE) };
    unsafe {
        let _ = SetWindowLongW(win.hwnd(), GWL_STYLE, orig_style | WS_MAXIMIZE.0 as i32);
    }
    assert!(win.is_maximized());
    params.rgrc[0] = RECT {
        left: -9,
        top: -9,
        right: 1929,
        bottom: 1089,
    };
    let params_ptr = LPARAM(&mut params as *mut NCCALCSIZE_PARAMS as isize);
    assert_eq!(
        handle_nccalcsize(win.hwnd(), WPARAM(1), params_ptr),
        LRESULT(0)
    );
    assert!(params.rgrc[0].top > -9);
    unsafe {
        let _ = SetWindowLongW(win.hwnd(), GWL_STYLE, orig_style);
    }

    let cr = RECT {
        left: 0,
        top: 0,
        right: 400,
        bottom: 300,
    };
    let chrome = ChromeLayout {
        titlebar_height: 34,
        resize_border: 8,
        maximize_button_rect: Some([340, 4, 32, 26]),
        drag_rects: vec![[20, 4, 200, 26]],
    };
    assert_eq!(
        handle_nchittest(HWND::default(), LPARAM(0), &chrome),
        LRESULT(HTNOWHERE as isize)
    );

    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 2, y: 2 }, true, &chrome),
        HTCLIENT
    );
    let no_border = ChromeLayout {
        resize_border: 0,
        ..chrome.clone()
    };
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 2, y: 2 }, false, &no_border),
        HTCLIENT
    );
    let zero_w = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 300,
    };
    assert_eq!(
        compute_client_nchittest_code(zero_w, POINT { x: 0, y: 0 }, false, &chrome),
        HTCLIENT
    );
    let zero_h = RECT {
        left: 0,
        top: 0,
        right: 400,
        bottom: 0,
    };
    assert_eq!(
        compute_client_nchittest_code(zero_h, POINT { x: 0, y: 0 }, false, &chrome),
        HTCLIENT
    );

    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 350, y: 15 }, false, &chrome),
        HTMAXBUTTON
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 80, y: 15 }, false, &chrome),
        HTCAPTION
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 280, y: 15 }, false, &chrome),
        HTCLIENT
    );

    let invalid_rects = ChromeLayout {
        titlebar_height: 34,
        resize_border: 0,
        maximize_button_rect: Some([10, 10, 0, 20]),
        drag_rects: vec![[10, 10, 20, 0], [50, 50, 20, 20]],
    };
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 15, y: 15 }, false, &invalid_rects),
        HTCLIENT
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 80, y: 60 }, false, &invalid_rects),
        HTCLIENT
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 60, y: 20 }, false, &invalid_rects),
        HTCLIENT
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 60, y: 90 }, false, &invalid_rects),
        HTCLIENT
    );

    let titlebar_only = ChromeLayout {
        titlebar_height: 34,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    };
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 100, y: 20 }, false, &titlebar_only),
        HTCAPTION
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 100, y: 70 }, false, &titlebar_only),
        HTCLIENT
    );
    let no_titlebar = ChromeLayout {
        titlebar_height: 0,
        ..titlebar_only
    };
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 100, y: 20 }, false, &no_titlebar),
        HTCLIENT
    );
}

#[cfg(target_os = "windows")]
#[test]
fn clipboard_real_and_mock_api_all_branches() {
    let _lock = HOOK_LOCK.lock();
    assert!(decode_locked_utf16(std::ptr::null(), 4, &mut || {}).is_err());
    let mut unlocked = false;
    let buf: [u16; 3] = [b'h' as u16, b'i' as u16, 0];
    assert_eq!(
        decode_locked_utf16(buf.as_ptr(), buf.len(), &mut || unlocked = true).expect("decode"),
        "hi"
    );
    assert!(unlocked);
    let no_nul: [u16; 2] = [b'a' as u16, b'b' as u16];
    assert_eq!(
        decode_locked_utf16(no_nul.as_ptr(), no_nul.len(), &mut || {}).expect("decode no nul"),
        "ab"
    );

    assert!(write_locked_utf16(std::ptr::null_mut(), &buf, &mut || {}, &mut || Ok(())).is_err());
    let mut dst = [0u16; 3];
    let mut write_unlocked = false;
    write_locked_utf16(
        dst.as_mut_ptr(),
        &buf,
        &mut || write_unlocked = true,
        &mut || Ok(()),
    )
    .expect("write ok");
    assert!(write_unlocked);
    assert_eq!(dst, buf);
    assert!(
        write_locked_utf16(dst.as_mut_ptr(), &buf, &mut || {}, &mut || Err(
            PlatformError::Clipboard("commit fail".into())
        ),)
        .is_err()
    );

    let retry_api = MockClipboardApi {
        open_failures_left: Mutex::new(2),
        empty_err: false,
        get_res: Mutex::new(Ok(String::from("mock-text"))),
        set_err: false,
        written: Mutex::new(Vec::new()),
        closed: AtomicUsize::new(0),
    };
    assert_eq!(
        clipboard_get_text(&retry_api, HWND::default()).expect("retry get"),
        "mock-text"
    );
    clipboard_set_text(&retry_api, HWND::default(), "hello").expect("mock set");
    assert_eq!(retry_api.closed.load(Ordering::SeqCst), 2);

    let busy_api = MockClipboardApi {
        open_failures_left: Mutex::new(10),
        empty_err: false,
        get_res: Mutex::new(Ok(String::new())),
        set_err: false,
        written: Mutex::new(Vec::new()),
        closed: AtomicUsize::new(0),
    };
    assert!(open_clipboard_with_retry(&busy_api, HWND::default()).is_err());
    *busy_api.open_failures_left.lock() = 10;
    assert!(clipboard_get_text(&busy_api, HWND::default()).is_err());
    *busy_api.open_failures_left.lock() = 10;
    assert!(clipboard_set_text(&busy_api, HWND::default(), "x").is_err());

    let empty_fail_api = MockClipboardApi {
        open_failures_left: Mutex::new(0),
        empty_err: true,
        get_res: Mutex::new(Err(PlatformError::Clipboard("no data".into()))),
        set_err: false,
        written: Mutex::new(Vec::new()),
        closed: AtomicUsize::new(0),
    };
    assert!(clipboard_get_text(&empty_fail_api, HWND::default()).is_err());
    assert!(clipboard_set_text(&empty_fail_api, HWND::default(), "x").is_err());

    let set_fail_api = MockClipboardApi {
        open_failures_left: Mutex::new(0),
        empty_err: false,
        get_res: Mutex::new(Ok(String::new())),
        set_err: true,
        written: Mutex::new(Vec::new()),
        closed: AtomicUsize::new(0),
    };
    assert!(clipboard_set_text(&set_fail_api, HWND::default(), "x").is_err());

    assert!(alloc_and_write_unicode_text(usize::MAX, &[], &mut |_| Ok(())).is_err());

    let real_api = RealWin32ClipboardApi;
    assert!(!real_api.open(HWND(0xDEAD as *mut _)));
    assert!(real_api.empty().is_err());
    assert!(real_api.get_unicode_text().is_err());
    assert!(real_api.set_unicode_text(&[b'x' as u16, 0]).is_err());

    let win = Win32Window::create_hidden(&test_config(false, true), Dispatcher::new())
        .expect("window for clipboard");
    let mut cb = Win32Clipboard::new(win.hwnd());
    let saved = cb.get_text().ok();
    cb.set_text("kytrix-win32-clipboard-roundtrip")
        .expect("set clipboard");
    assert_eq!(
        cb.get_text().expect("get clipboard"),
        "kytrix-win32-clipboard-roundtrip"
    );
    if let Some(prev) = saved {
        let _ = cb.set_text(&prev);
    }
}

#[cfg(target_os = "windows")]
#[test]
fn event_loop_lifecycle_timers_wakes_and_errors() {
    assert_eq!(clamp_timer_due_100ns(f64::NAN), -1_000);
    assert_eq!(clamp_timer_due_100ns(f64::INFINITY), -1_000);
    assert_eq!(clamp_timer_due_100ns(0.01), -1_000);
    assert_eq!(clamp_timer_due_100ns(16.0), -160_000);
    assert_eq!(clamp_timer_due_100ns(999_999.0), -600_000_000);

    signal_wake(None);

    let fail = || windows::core::Error::from_hresult(E_FAIL);
    assert!(
        Win32EventLoop::new_with(
            Dispatcher::new(),
            &mut |_, _| Err(fail()),
            &mut create_high_res_timer,
            &mut || Err(fail()),
        )
        .is_err()
    );
    assert!(
        Win32EventLoop::new_with(
            Dispatcher::new(),
            &mut create_wake_window,
            &mut || Err(fail()),
            &mut || Err(fail()),
        )
        .is_err()
    );
    assert!(
        Win32EventLoop::new_with(
            Dispatcher::new(),
            &mut create_wake_window,
            &mut create_high_res_timer,
            &mut || Err(fail()),
        )
        .is_err()
    );

    let dispatcher = Dispatcher::new();
    let ev_loop = Win32EventLoop::new(dispatcher).expect("create event loop");
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_cb = Arc::clone(&ran);
    ev_loop.dispatcher().post(move || {
        ran_cb.fetch_add(1, Ordering::SeqCst);
    });

    ev_loop.wait_for_next_frame(true, 5.0);
    ev_loop.wait_for_events(None);
    assert!(ev_loop.pump_messages());
    assert_eq!(ran.load(Ordering::SeqCst), 1);

    ev_loop.wait_for_next_frame(false, 0.5);

    unsafe {
        PostQuitMessage(0);
    }
    assert!(!ev_loop.pump_messages());
}

#[cfg(target_os = "windows")]
#[test]
fn ime_helpers_composition_and_snapshot() {
    assert_eq!(decode_utf16_le_bytes(&[]), None);
    assert_eq!(decode_utf16_le_bytes(&[0x41]), None);
    let hi_bytes: Vec<u8> = "你好".encode_utf16().flat_map(u16::to_ne_bytes).collect();
    assert_eq!(decode_utf16_le_bytes(&hi_bytes), Some(String::from("你好")));

    assert!(read_comp_bytes(&mut |_| 0).is_empty());
    assert!(read_comp_bytes(&mut |_| -1).is_empty());
    let raw = read_comp_bytes(&mut |buf| match buf {
        None => 4,
        Some(b) => {
            b.copy_from_slice(&[0x41, 0x00, 0x42, 0x00]);
            4
        }
    });
    assert_eq!(decode_utf16_le_bytes(&raw), Some(String::from("AB")));

    let rect = LogicalRect::new(px(10.0), px(20.0), px(4.0), px(18.0));
    let pt_low = compute_ime_spot(rect, 0.5);
    assert_eq!((pt_low.x, pt_low.y), (10, 38));
    let pt_hi = compute_ime_spot(rect, 2.0);
    assert_eq!((pt_hi.x, pt_hi.y), (20, 76));

    let mut evs = Vec::new();
    compose_ime_events(0, None, None, 0, &[], &mut evs);
    assert!(evs.is_empty());
    compose_ime_events(GCS_RESULTSTR.0, None, None, 0, &[], &mut evs);
    assert!(evs.is_empty());
    compose_ime_events(
        GCS_RESULTSTR.0,
        Some(String::from("汉")),
        None,
        0,
        &[],
        &mut evs,
    );
    assert!(matches!(evs.as_slice(), [ImeEvent::Commit { text, .. }] if text == "汉"));

    evs.clear();
    compose_ime_events(GCS_COMPSTR.0, None, None, -1, &[], &mut evs);
    assert!(matches!(evs.as_slice(), [ImeEvent::Preedit(p)] if p.text.is_empty()));

    evs.clear();
    compose_ime_events(
        GCS_COMPSTR.0,
        None,
        Some(String::from("三沙")),
        1,
        &[1, 2],
        &mut evs,
    );
    assert!(
        matches!(evs.as_slice(), [ImeEvent::Preedit(p)] if p.text == "三沙" && p.cursor == Some(3..3) && p.clauses.len() == 2)
    );

    assert!(with_imc(HWND::default(), |_| ()).is_none());

    let win = Win32Window::create_hidden(&test_config(false, true), Dispatcher::new())
        .expect("window for ime");
    let got = with_imc(win.hwnd(), |himc| {
        let mut buf = [0u8; 8];
        query_imm_comp_string(himc, GCS_COMPSTR, Some(&mut buf))
    });
    assert!(got.is_some());

    evs.clear();
    handle_ime_composition(
        win.hwnd(),
        LPARAM((GCS_RESULTSTR.0 | GCS_COMPSTR.0) as isize),
        &mut evs,
    );
    handle_ime_composition(win.hwnd(), LPARAM(0), &mut evs);
    handle_ime_composition(HWND::default(), LPARAM(GCS_COMPSTR.0 as isize), &mut evs);

    set_ime_spot_client(win.hwnd(), rect, 1.5);
    cancel_ime(win.hwnd());

    let mut active = true;
    let mut editor_id = None;
    let snap1 = EditorImeSnapshot {
        editor_id: 1,
        text: String::new(),
        caret_rect: rect,
    };
    let snap2 = EditorImeSnapshot {
        editor_id: 2,
        text: String::new(),
        caret_rect: rect,
    };
    sync_ime_snapshot(win.hwnd(), &mut active, &mut editor_id, None, 1.0);
    assert!(!active);
    sync_ime_snapshot(win.hwnd(), &mut active, &mut editor_id, Some(&snap1), 1.0);
    assert!(active);
    assert_eq!(editor_id, Some(1));
    sync_ime_snapshot(win.hwnd(), &mut active, &mut editor_id, Some(&snap1), 1.0);
    sync_ime_snapshot(win.hwnd(), &mut active, &mut editor_id, Some(&snap2), 1.0);
    assert_eq!(editor_id, Some(2));
    sync_ime_snapshot(win.hwnd(), &mut active, &mut editor_id, None, 1.0);
    assert!(!active);
    assert_eq!(editor_id, None);
}

#[cfg(target_os = "windows")]
#[test]
fn window_helpers_and_wndproc_complete() {
    let _lock = HOOK_LOCK.lock();
    RECORDED_SHOWS.lock().clear();
    let _show_guard = ShowWindowGuard(replace_show_window(record_show));
    let _dark_guard = DarkModeGuard(replace_dark_mode_reader(|| true));

    assert!(win32_raw_window_handle(HWND::default(), 0).is_err());
    let fallback = LogicalSize::new(px(123.0), px(45.0));
    assert_eq!(client_logical_size(HWND::default(), fallback), fallback);
    assert_eq!(dpi_scale(HWND::default()), ScaleFactor::ONE);

    let bad_dev = to_wide("\\\\.\\KYTRIX_NO_DISPLAY");
    assert_eq!(display_refresh_rate_hz(PCWSTR(bad_dev.as_ptr()), 24), 60.0);
    assert_eq!(display_refresh_rate_hz(PCWSTR::null(), u32::MAX), 60.0);

    assert!(read_hkcu_dword_is_dark(
        "Software\\KytrixNonExistentTestKey_XYZ",
        "NoVal"
    ));
    let _ = read_hkcu_dword_is_dark(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    );

    assert_eq!(modifiers_from_key_state(&mut |_| false), Modifiers::empty());
    assert_eq!(
        modifiers_from_key_state(&mut |_| true),
        Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META
    );

    assert_eq!(
        pointer_btn(WM_LBUTTONDOWN, WPARAM(0)),
        (PointerButton::Primary, 1)
    );
    assert_eq!(
        pointer_btn(WM_RBUTTONUP, WPARAM(0)),
        (PointerButton::Secondary, 2)
    );
    assert_eq!(
        pointer_btn(WM_MBUTTONDOWN, WPARAM(0)),
        (PointerButton::Middle, 4)
    );
    assert_eq!(
        pointer_btn(WM_XBUTTONDOWN, WPARAM(1 << 16)),
        (PointerButton::Back, 8)
    );
    assert_eq!(
        pointer_btn(WM_XBUTTONDOWN, WPARAM(2 << 16)),
        (PointerButton::Forward, 16)
    );
    assert_eq!(
        pointer_btn(WM_XBUTTONUP, WPARAM(3 << 16)),
        (PointerButton::Other(3), 32)
    );

    let mut hs = None;
    assert_eq!(decode_utf16_unit(&mut hs, 0xD83D), None);
    assert_eq!(decode_utf16_unit(&mut hs, 0xDE00), Some('😀'));
    assert_eq!(decode_utf16_unit(&mut hs, 0xDE00), None);
    assert_eq!(decode_utf16_unit(&mut hs, 0xD83D), None);
    assert_eq!(decode_utf16_unit(&mut hs, b'A' as u16), Some('A'));

    for vk in 0x41u16..=0x5A {
        assert!(!matches!(map_vk_to_keycode(vk), KeyCode::Unknown(_)));
    }
    for vk in 0x30u16..=0x39 {
        assert!(!matches!(map_vk_to_keycode(vk), KeyCode::Unknown(_)));
    }
    for vk in VK_F1.0..=VK_F1.0 + 11 {
        assert!(!matches!(map_vk_to_keycode(vk), KeyCode::Unknown(_)));
    }
    for vk in [
        VK_RETURN,
        VK_ESCAPE,
        VK_BACK,
        VK_TAB,
        VK_SPACE,
        VK_DELETE,
        VK_INSERT,
        VK_HOME,
        VK_END,
        VK_PRIOR,
        VK_NEXT,
        VK_LEFT,
        VK_RIGHT,
        VK_UP,
        VK_DOWN,
        VK_LSHIFT,
        VK_SHIFT,
        VK_RSHIFT,
        VK_LCONTROL,
        VK_CONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_MENU,
        VK_RMENU,
        VK_LWIN,
        VK_RWIN,
        VK_OEM_MINUS,
        VK_OEM_PLUS,
        VK_OEM_4,
        VK_OEM_6,
        VK_OEM_5,
        VK_OEM_1,
        VK_OEM_7,
        VK_OEM_3,
        VK_OEM_COMMA,
        VK_OEM_PERIOD,
        VK_OEM_2,
    ] {
        assert!(!matches!(map_vk_to_keycode(vk.0), KeyCode::Unknown(_)));
    }
    assert_eq!(map_vk_to_keycode(0xFF), KeyCode::Unknown(0xFF));

    let fixed_win = Win32Window::create_hidden(&test_config(false, false), Dispatcher::new())
        .expect("non-resizable non-borderless window");
    let hinst = unsafe { GetModuleHandleW(None) }.expect("module handle");
    let bad_cls = to_wide("KytrixUnregisteredClass_Test");
    assert!(
        Win32Window::create_with_class(
            &test_config(false, true),
            Dispatcher::new(),
            false,
            hinst,
            &bad_cls,
        )
        .is_err()
    );
    let mut mmi = MINMAXINFO::default();
    unsafe {
        let _ = SendMessageW(
            fixed_win.hwnd(),
            WM_GETMINMAXINFO,
            Some(WPARAM(0)),
            Some(LPARAM(&mut mmi as *mut MINMAXINFO as isize)),
        );
        let _ = SendMessageW(
            fixed_win.hwnd(),
            WM_NCACTIVATE,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        );
        let _ = SendMessageW(
            fixed_win.hwnd(),
            WM_NCHITTEST,
            Some(WPARAM(0)),
            Some(pack_pt(10, 10)),
        );
        let _ = SendMessageW(
            fixed_win.hwnd(),
            WM_NCLBUTTONUP,
            Some(WPARAM(HTMAXBUTTON as usize)),
            Some(LPARAM(0)),
        );
    }
    assert!(mmi.ptMinTrackSize.x > 0);
    assert!(mmi.ptMaxTrackSize.x > 0);
    drop(fixed_win);

    let cls_w = to_wide("KytrixWindowClass");
    let null_param_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(cls_w.as_ptr()),
            PCWSTR(cls_w.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .expect("null param window");
    unsafe {
        let _ = DestroyWindow(null_param_hwnd);
    }

    let dispatcher = Dispatcher::new();
    let ev_loop = Win32EventLoop::new(dispatcher.clone()).expect("event loop");
    let mut win = Win32Window::create_hidden(
        &WindowConfig {
            title: String::from("WndProc Test"),
            size: LogicalSize::new(px(400.0), px(300.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        dispatcher,
    )
    .expect("borderless window");

    let win_hwnd = win.hwnd();
    let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
        unsafe { SendMessageW(win_hwnd, msg, Some(wp), Some(lp)) }
    };

    assert!(win.refresh_rate_hz() >= 24.0);
    let _ = win.raw_display_handle();
    assert!(win.raw_window_handle().is_ok());
    win.set_title("Updated Title");
    win.set_dark_mode(false);
    win.minimize();
    win.toggle_maximize();

    let _ = send(WM_GETOBJECT, WPARAM(0), LPARAM(-1));
    let _ = send(WM_GETOBJECT, WPARAM(0), LPARAM(-25));
    assert_eq!(send(WM_ERASEBKGND, WPARAM(0), LPARAM(0)), LRESULT(1));
    let _ = send(WM_NCACTIVATE, WPARAM(0), LPARAM(0));

    let _ = send(WM_NCLBUTTONDOWN, WPARAM(HTMAXBUTTON as usize), LPARAM(0));
    let _ = send(WM_NCLBUTTONUP, WPARAM(HTMAXBUTTON as usize), LPARAM(0));
    let _ = send(WM_NCLBUTTONUP, WPARAM(HTMAXBUTTON as usize), LPARAM(0));
    let _ = send(WM_NCLBUTTONUP, WPARAM(HTCAPTION as usize), LPARAM(0));
    let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));

    let orig_style = unsafe { GetWindowLongW(win.hwnd(), GWL_STYLE) };
    unsafe {
        let _ = SetWindowLongW(win.hwnd(), GWL_STYLE, orig_style | WS_MAXIMIZE.0 as i32);
    }
    win.toggle_maximize();
    unsafe {
        let _ = SetWindowLongW(win.hwnd(), GWL_STYLE, orig_style);
    }
    assert!(
        RECORDED_SHOWS
            .lock()
            .iter()
            .any(|&(_, c)| c == SW_MAXIMIZE.0)
    );
    assert!(
        RECORDED_SHOWS
            .lock()
            .iter()
            .any(|&(_, c)| c == SW_RESTORE.0)
    );

    let _ = send(WM_CAPTURECHANGED, WPARAM(0), LPARAM(0));
    let _ = send(WM_LBUTTONDOWN, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_CAPTURECHANGED, WPARAM(0), LPARAM(0));
    unsafe {
        let _ = ReleaseCapture();
    }

    let mut mmi2 = MINMAXINFO::default();
    let _ = send(
        WM_GETMINMAXINFO,
        WPARAM(0),
        LPARAM(&mut mmi2 as *mut MINMAXINFO as isize),
    );

    assert_eq!(
        send(
            WM_SETCURSOR,
            WPARAM(win.hwnd().0 as usize),
            LPARAM(HTCLIENT as isize)
        ),
        LRESULT(1)
    );
    win.set_cursor(Cursor::Pointer);
    win.set_cursor(Cursor::Pointer);
    let _ = send(
        WM_SETCURSOR,
        WPARAM(win.hwnd().0 as usize),
        LPARAM(HTCAPTION as isize),
    );
    win.set_cursor(Cursor::Text);

    let dpi_rect = RECT {
        left: 0,
        top: 0,
        right: 400,
        bottom: 300,
    };
    let _ = send(
        WM_DPICHANGED,
        WPARAM((144 << 16) | 144),
        LPARAM(&dpi_rect as *const RECT as isize),
    );
    let _ = send(
        WM_DPICHANGED,
        WPARAM(0),
        LPARAM(&dpi_rect as *const RECT as isize),
    );

    let _ = send(WM_SIZE, WPARAM(SIZE_MINIMIZED as usize), LPARAM(0));
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(0, 100));
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(100, 0));
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(360, 240));

    assert!(ev_loop.pump_messages());
    let hwnd_for_reenter = win.hwnd();
    unsafe {
        let _ = PostMessageW(
            Some(hwnd_for_reenter),
            WM_SIZE,
            WPARAM(SIZE_RESTORED as usize),
            pack_pt(420, 300),
        );
    }
    let mut resize_hits = 0usize;
    assert!(win.pump_with_live_resize(&ev_loop, &mut |_, _| {
        resize_hits += 1;
        unsafe {
            let _ = SendMessageW(
                hwnd_for_reenter,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(pack_pt(430, 310)),
            );
        }
        ChromeLayout::default()
    }));
    assert_eq!(resize_hits, 1);

    let _ = send(WM_SETFOCUS, WPARAM(0), LPARAM(0));
    let focus_in = win.drain_inputs();
    assert!(
        focus_in
            .iter()
            .any(|e| matches!(e, InputKind::WindowFocusChanged { focused: true }))
    );
    let _ = send(WM_KILLFOCUS, WPARAM(0), LPARAM(0));
    let focus_out = win.drain_inputs();
    assert!(
        focus_out
            .iter()
            .any(|e| matches!(e, InputKind::WindowFocusChanged { focused: false }))
    );

    let _ = send(WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
    let _ = replace_dark_mode_reader(|| false);
    let _ = send(WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
    let _ = replace_dark_mode_reader(|| true);
    let _ = send(WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
    let theme_evs = win.drain_inputs();
    assert!(
        theme_evs
            .iter()
            .any(|e| matches!(e, InputKind::AppearanceChanged(Appearance::Light)))
    );
    assert!(
        theme_evs
            .iter()
            .any(|e| matches!(e, InputKind::AppearanceChanged(Appearance::Dark)))
    );

    let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(20, 30));
    let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(25, 35));
    let _ = send(WM_MOUSELEAVE, WPARAM(0), LPARAM(0));

    let _ = win.drain_inputs();
    let _ = send(WM_LBUTTONDOWN, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_LBUTTONUP, WPARAM(0), pack_pt(10, 10));
    let click_evs = win.drain_inputs();
    assert!(
        click_evs
            .iter()
            .any(|e| matches!(e, InputKind::PointerDown { .. }))
    );
    assert!(
        click_evs
            .iter()
            .any(|e| matches!(e, InputKind::PointerUp { .. }))
    );
    assert!(
        !click_evs
            .iter()
            .any(|e| matches!(e, InputKind::PointerCancel))
    );

    let _ = send(WM_LBUTTONDOWN, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_RBUTTONDOWN, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_MBUTTONDOWN, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_XBUTTONDOWN, WPARAM(1 << 16), pack_pt(10, 10));
    let _ = send(WM_RBUTTONUP, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_MBUTTONUP, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_XBUTTONUP, WPARAM(1 << 16), pack_pt(10, 10));
    let _ = send(WM_LBUTTONUP, WPARAM(0), pack_pt(10, 10));
    let _ = send(WM_LBUTTONUP, WPARAM(0), pack_pt(10, 10));

    let _ = send(
        WM_MOUSEWHEEL,
        WPARAM((120i16 as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    let _ = send(
        WM_MOUSEWHEEL,
        WPARAM(((-120i16) as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    let _ = send(
        WM_MOUSEHWHEEL,
        WPARAM((120i16 as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    let _ = send(
        WM_MOUSEHWHEEL,
        WPARAM(((-120i16) as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    let scroll_evs = win.drain_inputs();
    assert!(scroll_evs.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y } | ScrollDelta::Pages { x, y },
            ..
        } if *x == 0.0 && *y < 0.0
    )));
    assert!(scroll_evs.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y } | ScrollDelta::Pages { x, y },
            ..
        } if *x == 0.0 && *y > 0.0
    )));
    assert!(scroll_evs.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y } | ScrollDelta::Pages { x, y },
            ..
        } if *x > 0.0 && *y == 0.0
    )));
    assert!(scroll_evs.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y } | ScrollDelta::Pages { x, y },
            ..
        } if *x < 0.0 && *y == 0.0
    )));

    let _ = send(WM_KEYDOWN, WPARAM(VK_PROCESSKEY.0 as usize), LPARAM(0));
    let _ = send(WM_KEYDOWN, WPARAM(VK_PACKET.0 as usize), LPARAM(0));
    let _ = send(WM_KEYDOWN, WPARAM(0x41), LPARAM(0));
    let _ = send(WM_SYSKEYDOWN, WPARAM(VK_F4.0 as usize), LPARAM(1 << 30));
    let _ = send(WM_KEYUP, WPARAM(0x41), LPARAM(0));
    let _ = send(WM_SYSKEYUP, WPARAM(VK_F4.0 as usize), LPARAM(0));

    let _ = send(WM_CHAR, WPARAM(b'a' as usize), LPARAM(0));
    let _ = send(WM_CHAR, WPARAM(0x0D), LPARAM(0));
    let _ = send(WM_CHAR, WPARAM(0xD83D), LPARAM(0));
    let _ = send(WM_CHAR, WPARAM(0xDE00), LPARAM(0));

    let _ = send(WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
    let _ = send(
        WM_IME_COMPOSITION,
        WPARAM(0),
        LPARAM(GCS_COMPSTR.0 as isize),
    );
    let _ = send(WM_IME_ENDCOMPOSITION, WPARAM(0), LPARAM(0));
    let _ = send(WM_CLOSE, WPARAM(0), LPARAM(0));
    assert!(win.close_requested());

    let rest = win.drain_inputs();
    assert!(rest.iter().any(|e| matches!(
        e,
        InputKind::Key {
            state: KeyState::Down,
            repeat: true,
            ..
        }
    )));
    assert!(
        rest.iter()
            .any(|e| matches!(e, InputKind::Key { text: Some(t), .. } if t == "😀"))
    );
    assert!(
        rest.iter()
            .any(|e| matches!(e, InputKind::Ime(ImeEvent::Enabled)))
    );
    assert!(
        rest.iter()
            .any(|e| matches!(e, InputKind::Ime(ImeEvent::Cancel)))
    );
    assert!(rest.iter().any(|e| matches!(e, InputKind::CloseRequested)));

    let mut app = App::new();
    let win_id = app.create_window(
        String::from("Win32 Sync"),
        LogicalSize::new(px(200.0), px(150.0)),
        ScaleFactor::ONE,
    );
    let ui_win = app.window_mut(win_id).expect("ui win");
    win.sync_a11y(ui_win);
    assert!(win.drain_a11y_actions().is_empty());
    win.sync_ime_state(None);
    win.close();
}

#[cfg(target_os = "windows")]
#[test]
fn win32_host_trait_methods_complete() {
    let _lock = HOOK_LOCK.lock();
    RECORDED_URLS.lock().clear();
    RECORDED_SHOWS.lock().clear();
    let _url_guard = UrlOpenerGuard(replace_url_opener(record_url));
    let _show_guard = ShowWindowGuard(replace_show_window(record_show));

    let mut host = Win32Host::create(&test_config(true, true), false).expect("create Win32Host");
    assert!(host.size().width.value() > 0.0);
    assert!(host.scale_factor().value() > 0.0);
    assert!(host.refresh_rate_hz() >= 24.0);
    assert!(!host.is_maximized());
    assert!(!host.close_requested());
    assert!(!host.uses_macos_chrome());

    let disp = host.dispatcher();
    let mut cb = host.take_clipboard();
    let saved = cb.get_text().ok();
    host.set_clipboard_text("kytrix-host-clip")
        .expect("host set clipboard");
    if let Some(prev) = saved {
        let _ = host.set_clipboard_text(&prev);
    }

    host.open_external_url("https://kytrix.io");
    assert_eq!(RECORDED_URLS.lock().len(), 1);

    host.set_title("Host Title");
    host.set_dark_mode(true);
    host.set_cursor(Cursor::Pointer);
    host.set_chrome_layout(ChromeLayout::default());
    host.sync_ime_state(None);

    let mut app = App::new();
    let win_id = app.create_window(
        String::from("Host A11y"),
        LogicalSize::new(px(200.0), px(150.0)),
        ScaleFactor::ONE,
    );
    let ui_win = app.window_mut(win_id).expect("ui win");
    host.sync_a11y(ui_win);
    let _ = host.drain_inputs();
    assert!(host.drain_a11y_actions().is_empty());
    assert!(host.pump_with_live_resize(&mut |_, _| ChromeLayout::default()));

    host.minimize();
    host.toggle_maximize();
    host.close();
    assert!(host.close_requested());

    disp.wake();
    host.wait_for_next_frame(true, 2.0);
    host.wait_for_next_frame(false, 0.5);
}

#[cfg(target_os = "windows")]
#[test]
fn chrome_nchittest_maximize_priority_over_top_border_and_default_client() {
    let cr = RECT {
        left: 0,
        top: 0,
        right: 400,
        bottom: 300,
    };
    let chrome = ChromeLayout {
        titlebar_height: 34,
        resize_border: 8,
        maximize_button_rect: Some([324, 0, 38, 34]),
        drag_rects: vec![[20, 0, 200, 34]],
    };
    for y in [0, 2, 4, 16, 33] {
        assert_eq!(
            compute_client_nchittest_code(cr, POINT { x: 340, y }, false, &chrome),
            HTMAXBUTTON
        );
    }
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 180, y: 2 }, false, &chrome),
        HTTOP
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 180, y: 4 }, false, &chrome),
        HTCAPTION
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 2, y: 2 }, false, &chrome),
        HTTOPLEFT
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 398, y: 2 }, false, &chrome),
        HTTOPRIGHT
    );

    let default_chrome = ChromeLayout::default();
    for (dx, dy) in [(0, 0), (2, 2), (200, 2), (340, 12), (398, 2), (200, 150)] {
        assert_eq!(
            compute_client_nchittest_code(cr, POINT { x: dx, y: dy }, false, &default_chrome),
            HTCLIENT
        );
    }
}

#[cfg(target_os = "windows")]
#[test]
fn win32_nc_maximize_hover_and_interleaved_client_transitions() {
    let mut win = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("create hidden borderless window");
    let hwnd = win.hwnd();
    let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
        unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
    };
    let screen_lp = |cx: i32, cy: i32| -> LPARAM {
        let mut pt = POINT { x: cx, y: cy };
        unsafe {
            let _ = ClientToScreen(hwnd, &mut pt);
        }
        pack_pt(pt.x, pt.y)
    };
    let dpr = win.scale_factor().value().max(1.0);
    let _ = win.drain_inputs();

    let _ = send(
        WM_NCMOUSEMOVE,
        WPARAM(HTMAXBUTTON as usize),
        screen_lp(340, 12),
    );
    let evs1 = win.drain_inputs();
    assert_eq!(
        evs1.iter()
            .filter(|e| matches!(e, InputKind::PointerEnter { .. }))
            .count(),
        1
    );
    assert!(evs1.iter().any(|e| matches!(
        e,
        InputKind::PointerMove { position, .. }
            if (position.x.0 - 340.0 / dpr).abs() < 1.0
                && (position.y.0 - 12.0 / dpr).abs() < 1.0
    )));

    let _ = send(
        WM_NCMOUSEMOVE,
        WPARAM(HTMAXBUTTON as usize),
        screen_lp(344, 14),
    );
    let evs2 = win.drain_inputs();
    assert!(
        !evs2
            .iter()
            .any(|e| matches!(e, InputKind::PointerEnter { .. }))
    );
    assert!(
        evs2.iter()
            .any(|e| matches!(e, InputKind::PointerMove { .. }))
    );

    let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(300, 14));
    let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));
    let evs3 = win.drain_inputs();
    assert!(!evs3.iter().any(|e| matches!(e, InputKind::PointerLeave)));

    let _ = send(
        WM_NCMOUSEMOVE,
        WPARAM(HTMAXBUTTON as usize),
        screen_lp(344, 14),
    );
    let _ = send(WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
    let evs4 = win.drain_inputs();
    assert!(!evs4.iter().any(|e| matches!(e, InputKind::PointerLeave)));

    let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));
    let evs5 = win.drain_inputs();
    assert!(evs5.iter().any(|e| matches!(e, InputKind::PointerLeave)));

    let _ = send(
        WM_NCMOUSEMOVE,
        WPARAM(HTMAXBUTTON as usize),
        screen_lp(344, 14),
    );
    let _ = win.drain_inputs();
    let _ = send(
        WM_NCMOUSEMOVE,
        WPARAM(HTCAPTION as usize),
        screen_lp(120, 14),
    );
    let evs6 = win.drain_inputs();
    assert!(evs6.iter().any(|e| matches!(e, InputKind::PointerLeave)));
}

#[cfg(target_os = "windows")]
#[test]
fn win32_live_resize_immediately_applies_returned_chrome_layout() {
    let ev_loop = Win32EventLoop::new(Dispatcher::new()).expect("event loop");
    let mut win =
        Win32Window::create_hidden(&test_config(true, true), ev_loop.dispatcher().clone())
            .expect("create hidden borderless window");
    win.set_chrome_layout(ChromeLayout {
        titlebar_height: 34,
        resize_border: 8,
        maximize_button_rect: Some([100, 0, 38, 34]),
        drag_rects: vec![],
    });
    unsafe {
        let _ = PostMessageW(
            Some(win.hwnd()),
            WM_SIZE,
            WPARAM(SIZE_RESTORED as usize),
            pack_pt(480, 320),
        );
    }
    let mut called = 0usize;
    assert!(win.pump_with_live_resize(&ev_loop, &mut |_, _| {
        called += 1;
        ChromeLayout {
            titlebar_height: 34,
            resize_border: 8,
            maximize_button_rect: Some([300, 0, 38, 34]),
            drag_rects: vec![[50, 0, 200, 34]],
        }
    }));
    assert_eq!(called, 1);

    let hit_client = |cx: i32, cy: i32| -> u32 {
        let mut pt = POINT { x: cx, y: cy };
        unsafe {
            let _ = ClientToScreen(win.hwnd(), &mut pt);
            SendMessageW(
                win.hwnd(),
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_pt(pt.x, pt.y)),
            )
            .0 as u32
        }
    };
    assert_eq!(hit_client(315, 2), HTMAXBUTTON);
    assert_eq!(hit_client(115, 16), HTCAPTION);
}

#[cfg(target_os = "windows")]
proptest! {
    #[test]
    fn prop_win32_ime_clause_partition_and_char_index_safe(
        text in "[a-z三沙😀]{0,32}",
        attrs in prop::collection::vec(0u8..6u8, 0..48),
        char_off in 0usize..64,
    ) {
        let clauses = build_ime_clauses(&text, &attrs);
        let mut cursor = 0usize;
        for cl in &clauses {
            prop_assert!(cl.range.start < cl.range.end);
            prop_assert_eq!(cl.range.start, cursor);
            prop_assert!(text.is_char_boundary(cl.range.start));
            prop_assert!(text.is_char_boundary(cl.range.end));
            cursor = cl.range.end;
        }
        prop_assert_eq!(cursor, text.len());
        let b = char_index_to_byte(&text, char_off);
        prop_assert!(b <= text.len() && text.is_char_boundary(b));
    }
}

#[cfg(target_os = "windows")]
#[test]
fn win32_custom_grab_and_grabbing_cursors_are_distinct_dpi_scaled_and_leak_free() {
    use windows::Win32::{
        System::Threading::{GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources},
        UI::HiDpi::GetSystemMetricsForDpi,
    };

    let expected_px =
        |dpi: u32| unsafe { GetSystemMetricsForDpi(SM_CXCURSOR, dpi) }.clamp(24, 256) as u32;
    let sz_1x = expected_px(96);
    let sz_125x = expected_px(120);
    let sz_15x = expected_px(144);
    let sz_175x = expected_px(168);
    let sz_2x = expected_px(192);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(1.0)), sz_1x);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(1.25)), sz_125x);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(1.5)), sz_15x);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(1.75)), sz_175x);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(2.0)), sz_2x);

    let alpha_bbox = |img: &crate::resources::DecodedImage| -> (u32, u32, u32, u32) {
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (img.width, 0, img.height, 0);
        for y in 0..img.height {
            for x in 0..img.width {
                let a = img.pixels[((y * img.width + x) * 4 + 3) as usize];
                if a > 16 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        (min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)
    };
    let (grab_img, grabbing_img) = rasterize_custom_cursors(32);
    let row_resize_img = rasterize_row_resize_cursor(32);
    let (gx, gy, gw, gh) = alpha_bbox(&grab_img);
    let (bx, by, bw, bh) = alpha_bbox(&grabbing_img);
    let (rx, ry, rw, rh) = alpha_bbox(&row_resize_img);
    assert_eq!((gw, gh), (18, 18));
    assert_eq!((bw, bh), (14, 14));
    assert_eq!(gy + gh, by + bh);
    assert!(gx < bx && gy < by);
    assert!(rw >= 16 && rh >= 20);
    assert_eq!(rx + (rx + rw - 1), 31);
    assert_eq!(ry + (ry + rh - 1), 31);

    let mut bank = Win32CursorBank::default();
    let move_h = bank.resolve(Cursor::Move, ScaleFactor::ONE);
    let ns_h = bank.resolve(Cursor::ResizeNs, ScaleFactor::ONE);
    let grab_1x = bank.resolve(Cursor::Grab, ScaleFactor::ONE);
    let grabbing_1x = bank.resolve(Cursor::Grabbing, ScaleFactor::ONE);
    let row_resize_1x = bank.resolve(Cursor::RowResize, ScaleFactor::ONE);
    assert!(!grab_1x.is_invalid());
    assert!(!grabbing_1x.is_invalid());
    assert!(!row_resize_1x.is_invalid());
    assert_ne!(grab_1x, grabbing_1x);
    assert_ne!(grab_1x, move_h);
    assert_ne!(grabbing_1x, move_h);
    assert_ne!(row_resize_1x, ns_h);
    assert_ne!(row_resize_1x, grab_1x);
    assert_eq!(bank.cached_custom_size_px(), sz_1x);

    let mut info = ICONINFO::default();
    unsafe {
        GetIconInfo(HICON(grab_1x.0), &mut info).expect("GetIconInfo");
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(info.hbmColor.into());
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(info.hbmMask.into());
    }
    assert!(!info.fIcon.as_bool());
    assert_eq!(info.xHotspot, sz_1x / 2);
    assert_eq!(info.yHotspot, sz_1x / 2);

    let mut rr_info = ICONINFO::default();
    unsafe {
        GetIconInfo(HICON(row_resize_1x.0), &mut rr_info).expect("GetIconInfo row_resize");
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(rr_info.hbmColor.into());
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(rr_info.hbmMask.into());
    }
    assert!(!rr_info.fIcon.as_bool());
    assert_eq!(rr_info.xHotspot, sz_1x / 2);
    assert_eq!(rr_info.yHotspot, sz_1x / 2);

    assert_eq!(bank.resolve(Cursor::Grab, ScaleFactor::ONE), grab_1x);
    assert_eq!(
        bank.resolve(Cursor::Grabbing, ScaleFactor::ONE),
        grabbing_1x
    );
    assert_eq!(
        bank.resolve(Cursor::RowResize, ScaleFactor::ONE),
        row_resize_1x
    );

    let grab_15x = bank.resolve(Cursor::Grab, ScaleFactor::new(1.5));
    let grabbing_15x = bank.resolve(Cursor::Grabbing, ScaleFactor::new(1.5));
    let row_resize_15x = bank.resolve(Cursor::RowResize, ScaleFactor::new(1.5));
    assert!(!grab_15x.is_invalid());
    assert!(!grabbing_15x.is_invalid());
    assert!(!row_resize_15x.is_invalid());
    assert_ne!(grab_15x, grabbing_15x);
    assert_ne!(row_resize_15x, grab_15x);
    assert_eq!(bank.cached_custom_size_px(), sz_15x);

    let grab_2x = bank.resolve(Cursor::Grab, ScaleFactor::new(2.0));
    assert!(!grab_2x.is_invalid());
    assert_eq!(bank.cached_custom_size_px(), sz_2x);
    drop(bank);

    let proc = unsafe { GetCurrentProcess() };
    let before_gdi = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    let before_user = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };
    for _ in 0..64 {
        let mut temp = Win32CursorBank::default();
        for s in [1.0f32, 1.5, 2.0, 1.25] {
            let g = temp.resolve(Cursor::Grab, ScaleFactor::new(s));
            let gb = temp.resolve(Cursor::Grabbing, ScaleFactor::new(s));
            let rr = temp.resolve(Cursor::RowResize, ScaleFactor::new(s));
            assert!(!g.is_invalid() && !gb.is_invalid() && !rr.is_invalid() && g != gb && g != rr);
        }
    }
    let after_gdi = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    let after_user = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };
    assert!(
        after_gdi <= before_gdi + 16,
        "GDI handles grew from {before_gdi} to {after_gdi}"
    );
    assert!(
        after_user <= before_user + 16,
        "USER handles grew from {before_user} to {after_user}"
    );
}

#[test]
fn platform_scroll_normalization_truth_table_for_all_operating_systems() {
    assert_eq!(
        normalize_win32_wheel(
            false,
            -120,
            WIN32_DEFAULT_WHEEL_LINES,
            WIN32_DEFAULT_WHEEL_CHARS
        ),
        Some(ScrollDelta::Lines { x: 0.0, y: 3.0 })
    );
    assert_eq!(
        normalize_win32_wheel(
            false,
            120,
            WIN32_DEFAULT_WHEEL_LINES,
            WIN32_DEFAULT_WHEEL_CHARS
        ),
        Some(ScrollDelta::Lines { x: 0.0, y: -3.0 })
    );
    assert_eq!(
        normalize_win32_wheel(false, -30, 3, 3),
        Some(ScrollDelta::Lines { x: 0.0, y: 0.75 })
    );
    assert_eq!(
        normalize_win32_wheel(false, 60, 6, 3),
        Some(ScrollDelta::Lines { x: 0.0, y: -3.0 })
    );
    assert_eq!(normalize_win32_wheel(false, -120, 0, 3), None);
    assert_eq!(normalize_win32_wheel(false, 0, 3, 3), None);
    assert_eq!(
        normalize_win32_wheel(false, -120, WIN32_WHEEL_PAGESCROLL, 3),
        Some(ScrollDelta::Pages { x: 0.0, y: 1.0 })
    );
    assert_eq!(
        normalize_win32_wheel(false, 120, WIN32_WHEEL_PAGESCROLL, 3),
        Some(ScrollDelta::Pages { x: 0.0, y: -1.0 })
    );
    assert_eq!(
        normalize_win32_wheel(true, 120, 3, 4),
        Some(ScrollDelta::Lines { x: 4.0, y: 0.0 })
    );
    assert_eq!(
        normalize_win32_wheel(true, -120, 3, 4),
        Some(ScrollDelta::Lines { x: -4.0, y: 0.0 })
    );
    assert_eq!(normalize_win32_wheel(true, 120, 3, 0), None);
    assert_eq!(
        normalize_win32_wheel(true, 120, 3, WIN32_WHEEL_PAGESCROLL),
        Some(ScrollDelta::Pages { x: 1.0, y: 0.0 })
    );

    for (raw_x, raw_y) in [
        (0.0, -10.0),
        (0.0, 10.0),
        (-8.0, 0.0),
        (8.0, 0.0),
        (-4.0, -6.0),
        (4.0, 6.0),
    ] {
        let precise = normalize_macos_wheel(true, raw_x, raw_y).expect("precise macos scroll");
        let discrete = normalize_macos_wheel(false, raw_x, raw_y).expect("discrete macos scroll");
        let (px_x, px_y) = match precise {
            ScrollDelta::Pixels(p) => (p.x.0, p.y.0),
            other => panic!("expected Pixels, got {other:?}"),
        };
        let (ln_x, ln_y) = match discrete {
            ScrollDelta::Lines { x, y } => (x, y),
            other => panic!("expected Lines, got {other:?}"),
        };
        assert_eq!(px_x, -(raw_x as f32));
        assert_eq!(px_y, -(raw_y as f32));
        assert_eq!(ln_x, px_x);
        assert_eq!(ln_y, px_y);
        assert!(!px_x.is_sign_negative() || px_x < 0.0);
        assert!(!px_y.is_sign_negative() || px_y < 0.0);
        assert!(!ln_x.is_sign_negative() || ln_x < 0.0);
        assert!(!ln_y.is_sign_negative() || ln_y < 0.0);
    }
    assert_eq!(normalize_macos_wheel(true, 0.0, 0.0), None);
    assert_eq!(normalize_macos_wheel(false, 0.0, 0.0), None);
    assert_eq!(normalize_macos_wheel(true, f64::NAN, f64::INFINITY), None);

    assert_eq!(
        normalize_wayland_axis(false, 12.0),
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(12.0))))
    );
    assert_eq!(
        normalize_wayland_axis(false, -12.0),
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-12.0))))
    );
    assert_eq!(
        normalize_wayland_axis(true, 15.0),
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(15.0), px(0.0))))
    );
    assert_eq!(
        normalize_wayland_axis(true, -15.0),
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(-15.0), px(0.0))))
    );
    assert_eq!(normalize_wayland_axis(false, 0.0), None);
    assert_eq!(normalize_wayland_axis(true, f64::NAN), None);
}

proptest! {
    #[test]
    fn platform_scroll_normalization_sign_invariants(
        raw_delta in any::<i16>().prop_filter("non-zero", |&v| v != 0),
        step in 1u32..=100u32,
        mac_dx in -500.0f64..=500.0f64,
        mac_dy in -500.0f64..=500.0f64,
    ) {
        let v = normalize_win32_wheel(false, raw_delta, step, step).expect("vertical win32");
        if let ScrollDelta::Lines { x, y } = v {
            prop_assert_eq!(x, 0.0);
            prop_assert!(y.is_finite());
            if raw_delta < 0 {
                prop_assert!(y > 0.0);
            } else {
                prop_assert!(y < 0.0);
            }
        } else {
            prop_assert!(false, "expected Lines");
        }

        let h = normalize_win32_wheel(true, raw_delta, step, step).expect("horizontal win32");
        if let ScrollDelta::Lines { x, y } = h {
            prop_assert_eq!(y, 0.0);
            prop_assert!(x.is_finite());
            if raw_delta > 0 {
                prop_assert!(x > 0.0);
            } else {
                prop_assert!(x < 0.0);
            }
        } else {
            prop_assert!(false, "expected Lines");
        }

        let vp = normalize_win32_wheel(false, raw_delta, WIN32_WHEEL_PAGESCROLL, step)
            .expect("page win32");
        if let ScrollDelta::Pages { x, y } = vp {
            prop_assert_eq!(x, 0.0);
            if raw_delta < 0 {
                prop_assert!(y > 0.0);
            } else {
                prop_assert!(y < 0.0);
            }
        } else {
            prop_assert!(false, "expected Pages");
        }

        let mac_p = normalize_macos_wheel(true, mac_dx, mac_dy);
        let mac_l = normalize_macos_wheel(false, mac_dx, mac_dy);
        prop_assert_eq!(mac_p.is_some(), mac_l.is_some());
        if let (Some(ScrollDelta::Pixels(p)), Some(ScrollDelta::Lines { x, y })) = (mac_p, mac_l) {
            prop_assert_eq!(p.x.0, x);
            prop_assert_eq!(p.y.0, y);
        }
    }
}

#[cfg(target_os = "windows")]
#[test]
fn win32_wheel_spi_settings_and_wm_settingchange_live_refresh() {
    let _guard = HOOK_LOCK.lock();
    let _ = real_system_wheel_scroll_settings();

    static ACTIVE_SETTINGS: Mutex<(u32, u32)> = Mutex::new((3, 3));
    fn mocked_wheel_settings() -> (u32, u32) {
        *ACTIVE_SETTINGS.lock()
    }

    *ACTIVE_SETTINGS.lock() = (3, 3);
    let prev_reader = replace_wheel_settings_reader(mocked_wheel_settings);
    let cfg = WindowConfig {
        title: "kytrix-win32-wheel-spi-test".into(),
        size: LogicalSize::new(px(320.0), px(200.0)),
        ..WindowConfig::default()
    };
    let mut win = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hidden win");
    let hwnd = win.hwnd();
    let send = |msg, wp, lp| unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) };
    let pt = pack_pt(60, 60);
    let _ = win.drain_inputs();

    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    let _ = send(WM_MOUSEWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    let _ = send(WM_MOUSEHWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    let evs = win.drain_inputs();
    assert_eq!(evs.len(), 3);
    assert!(matches!(
        evs[0],
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y },
            ..
        } if x == 0.0 && (y - 3.0).abs() < 1e-5
    ));
    assert!(matches!(
        evs[1],
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y },
            ..
        } if x == 0.0 && (y + 3.0).abs() < 1e-5
    ));
    assert!(matches!(
        evs[2],
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y },
            ..
        } if (x - 3.0).abs() < 1e-5 && y == 0.0
    ));

    *ACTIVE_SETTINGS.lock() = (6, 4);
    let _ = send(WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    let _ = send(WM_MOUSEHWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    let evs2 = win.drain_inputs();
    assert!(evs2.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y },
            ..
        } if *x == 0.0 && (*y - 6.0).abs() < 1e-5
    )));
    assert!(evs2.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Lines { x, y },
            ..
        } if (*x - 4.0).abs() < 1e-5 && *y == 0.0
    )));

    *ACTIVE_SETTINGS.lock() = (WIN32_WHEEL_PAGESCROLL, 3);
    let _ = send(WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    let _ = send(WM_MOUSEWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    let evs3 = win.drain_inputs();
    assert!(evs3.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Pages { x, y },
            ..
        } if *x == 0.0 && (*y - 1.0).abs() < 1e-5
    )));
    assert!(evs3.iter().any(|e| matches!(
        e,
        InputKind::Scroll {
            delta: ScrollDelta::Pages { x, y },
            ..
        } if *x == 0.0 && (*y + 1.0).abs() < 1e-5
    )));

    *ACTIVE_SETTINGS.lock() = (0, 0);
    let _ = send(WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
    let _ = win.drain_inputs();
    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    let _ = send(WM_MOUSEHWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    assert!(win.drain_inputs().is_empty());

    let _ = replace_wheel_settings_reader(prev_reader);
}
