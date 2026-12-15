#[cfg(target_os = "windows")]
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "windows")]
use accesskit::{Action, ActionHandler, ActionRequest, NodeId as A11yNodeId, TreeId};
#[cfg(target_os = "windows")]
use parking_lot::Mutex;
use proptest::prelude::*;
#[cfg(target_os = "windows")]
use windows::{
    Win32::{
        Foundation::{
            E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
            WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
        },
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
    animation::MotionTable,
    app::{App, Window},
    color::Color,
    error::{PlatformError, RenderError},
    event::{
        Appearance, EditorImeSnapshot, ImeClause, ImeClauseKind, ImeEvent, InputKind, KeyCode,
        KeyState, Modifiers, PointerButton,
    },
    headless::{RenderStats, RgbaImage},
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
                Win32CursorBank, cursor_pixel_size, linear_premul_rgba_to_srgb_premul_bgra,
                rasterize_custom_cursors, rasterize_row_resize_cursor,
            },
            dcomp::Win32DCompPresenter,
            event_loop::{
                CompositorWaitResult, EventHandleSlot, Win32EventLoop, clamp_timer_due_100ns,
                classify_compositor_wait, compute_jit_sample_hold_ms, create_event,
                create_high_res_timer, signal_wake_handle,
            },
            ime::{
                build_ime_clauses, cancel_ime, compose_ime_events, compute_ime_spot,
                decode_utf16_le_bytes, handle_ime_composition, query_imm_comp_string,
                read_comp_bytes, set_ime_spot_client, sync_ime_snapshot, utf16_unit_to_byte,
                with_imc,
            },
            window::{
                ComStaGuard, KYTRIX_CANVAS_LIGHT_BG_COLORREF, WIN32_GUI_TEST_LOCK as HOOK_LOCK,
                Win32Host, Win32SharedBridge, Win32Window, client_logical_size, decode_utf16_unit,
                display_refresh_rate_hz, dpi_scale, map_vk_to_keycode, modifiers_from_key_state,
                pointer_btn, read_hkcu_dword_is_dark, real_show_window,
                real_system_wheel_scroll_settings, replace_dark_mode_reader, replace_show_window,
                replace_wheel_settings_reader, resolve_monitor_refresh_rate, run_desktop_with,
                to_wide, window_proc,
            },
        },
    },
    reactive::ReactiveRuntime,
    render::{
        capacity::BackendMode,
        d3d12::renderer::D3d12Renderer,
        types::{RenderDamage, RendererBackend},
    },
    runtime::{
        desktop::DesktopApp,
        types::{
            ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
        },
    },
    scene::DisplayList,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::atlas::GlyphAtlas,
};
use crate::{
    event::{ScrollDelta, ScrollPhase},
    math::{LogicalPoint, px},
    platform::scroll::{
        WIN32_DEFAULT_WHEEL_CHARS, WIN32_DEFAULT_WHEEL_LINES, WIN32_WHEEL_PAGESCROLL,
        normalize_macos_wheel, normalize_wayland_axis, normalize_win32_wheel,
    },
};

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
    assert_eq!(utf16_unit_to_byte(text, 0), 0);
    assert_eq!(utf16_unit_to_byte(text, 1), 3);
    assert_eq!(utf16_unit_to_byte(text, 2), 6);
    assert_eq!(utf16_unit_to_byte(text, 3), 10);
    assert_eq!(utf16_unit_to_byte(text, 4), 10);
    assert_eq!(utf16_unit_to_byte(text, 5), 11);
    assert_eq!(utf16_unit_to_byte(text, 6), 12);
    assert_eq!(utf16_unit_to_byte(text, 99), text.len());

    let clauses = build_ime_clauses(text, &[1, 1, 2, 2, 0, 0]);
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

    let mut evs = Vec::new();
    compose_ime_events(
        GCS_COMPSTR.0,
        None,
        Some(String::from(text)),
        4,
        &[1, 1, 2, 2, 0, 0],
        &mut evs,
    );
    assert!(matches!(
        evs.as_slice(),
        [ImeEvent::Preedit(p)] if p.text == text && p.cursor == Some(10..10) && p.clauses.len() == 3
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn borderless_window_has_native_nc_borders_and_four_edge_resize_hittest() {
    let _lock = HOOK_LOCK.lock();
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
            &mut |_, _, _| Err(RenderError::Surface("unused".into())),
        )
        .is_err()
    );
    assert!(
        run_desktop_with(
            cfg.clone(),
            &mut d_err,
            &mut |c| Win32Host::create(c, false),
            &mut |_, _, _| Err(RenderError::Surface("renderer fail".into())),
        )
        .is_err()
    );

    fn fail_win(
        _cfg: &WindowConfig,
        _d: Dispatcher,
        _b: Arc<Win32SharedBridge>,
        _show: bool,
    ) -> Result<Win32Window, PlatformError> {
        Err(PlatformError::WindowCreate("win fail".into()))
    }
    assert!(
        Win32Host::create_with(
            &cfg,
            false,
            &mut |_| Err(PlatformError::Init("loop fail".into())),
            Win32Window::create_for_host,
        )
        .is_err()
    );
    assert!(Win32Host::create_with(&cfg, false, &mut Win32EventLoop::new, fail_win).is_err());
}

#[cfg(target_os = "windows")]
#[test]
fn win32_a11y_adapter_lifecycle_and_actions() {
    let _lock = HOOK_LOCK.lock();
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
    let _lock = HOOK_LOCK.lock();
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

    assert!(alloc_and_write_unicode_text(0, &[], &mut |_| Ok(())).is_err());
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

    signal_wake_handle(0);

    let fail = || windows::core::Error::from_hresult(E_FAIL);
    assert!(
        Win32EventLoop::new_with(Dispatcher::new(), &mut || Err(fail()), &mut create_event)
            .is_err()
    );
    assert!(
        Win32EventLoop::new_with(Dispatcher::new(), &mut create_high_res_timer, &mut |_| Err(
            fail()
        ),)
        .is_err()
    );
    let mut ev_calls = 0usize;
    assert!(
        Win32EventLoop::new_with(
            Dispatcher::new(),
            &mut create_high_res_timer,
            &mut |manual| {
                ev_calls += 1;
                if ev_calls == 1 {
                    create_event(manual)
                } else {
                    Err(fail())
                }
            },
        )
        .is_err()
    );

    let dispatcher = Dispatcher::new();
    let ev_loop = Win32EventLoop::new(dispatcher).expect("create event loop");
    assert_ne!(ev_loop.wake_event_raw(), 0);
    assert_ne!(ev_loop.close_event_raw(), 0);
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_cb = Arc::clone(&ran);
    ev_loop.dispatcher().post(move || {
        ran_cb.fetch_add(1, Ordering::SeqCst);
    });

    ev_loop.wait_for_next_frame(true, 5.0);
    ev_loop.wait_for_events(None);
    ev_loop.drain_dispatcher();
    assert_eq!(ran.load(Ordering::SeqCst), 1);

    ev_loop.wait_for_next_frame(false, 0.5);
}

#[cfg(target_os = "windows")]
#[test]
fn ime_helpers_composition_and_snapshot() {
    let _lock = HOOK_LOCK.lock();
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
    assert!(win.is_minimized());
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(0, 100));
    assert!(win.is_minimized());
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(100, 0));
    assert!(win.is_minimized());
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(360, 240));
    assert!(!win.is_minimized());
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(420, 300));
    let _ = send(WM_SIZE, WPARAM(SIZE_RESTORED as usize), pack_pt(480, 360));
    let resize_evs = win.drain_inputs();
    assert_eq!(
        resize_evs
            .iter()
            .filter(|e| matches!(e, InputKind::WindowResized { .. }))
            .count(),
        1
    );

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

    let mut scroll_evs = Vec::new();
    let _ = send(
        WM_MOUSEWHEEL,
        WPARAM((120i16 as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    scroll_evs.extend(win.drain_inputs());
    let _ = send(
        WM_MOUSEWHEEL,
        WPARAM(((-120i16) as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    scroll_evs.extend(win.drain_inputs());
    let _ = send(
        WM_MOUSEHWHEEL,
        WPARAM((120i16 as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    scroll_evs.extend(win.drain_inputs());
    let _ = send(
        WM_MOUSEHWHEEL,
        WPARAM(((-120i16) as u16 as usize) << 16),
        pack_pt(50, 50),
    );
    scroll_evs.extend(win.drain_inputs());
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
    assert!(!host.is_minimized());
    assert!(host.pump());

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
    let _lock = HOOK_LOCK.lock();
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
fn win32_chrome_layout_update_takes_effect_immediately_in_nchittest() {
    let _lock = HOOK_LOCK.lock();
    let mut win = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("create hidden borderless window");
    win.set_chrome_layout(ChromeLayout {
        titlebar_height: 34,
        resize_border: 8,
        maximize_button_rect: Some([100, 0, 38, 34]),
        drag_rects: vec![],
    });
    win.set_chrome_layout(ChromeLayout {
        titlebar_height: 34,
        resize_border: 8,
        maximize_button_rect: Some([300, 0, 38, 34]),
        drag_rects: vec![[50, 0, 200, 34]],
    });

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
        let b = utf16_unit_to_byte(&text, char_off);
        prop_assert!(b <= text.len() && text.is_char_boundary(b));
    }
}

#[cfg(target_os = "windows")]
#[test]
fn win32_custom_grab_and_grabbing_cursors_are_distinct_dpi_scaled_and_leak_free() {
    let _lock = HOOK_LOCK.lock();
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

    let mut evs = Vec::new();
    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    evs.extend(win.drain_inputs());
    let _ = send(WM_MOUSEWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    evs.extend(win.drain_inputs());
    let _ = send(WM_MOUSEHWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    evs.extend(win.drain_inputs());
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
    let mut evs2 = Vec::new();
    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    evs2.extend(win.drain_inputs());
    let _ = send(WM_MOUSEHWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    evs2.extend(win.drain_inputs());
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
    let mut evs3 = Vec::new();
    let _ = send(WM_MOUSEWHEEL, WPARAM(((-120i16) as u16 as usize) << 16), pt);
    evs3.extend(win.drain_inputs());
    let _ = send(WM_MOUSEWHEEL, WPARAM((120i16 as u16 as usize) << 16), pt);
    evs3.extend(win.drain_inputs());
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

#[cfg(target_os = "windows")]
fn run_real_modal_loop_regression(sys_command: u32) {
    struct CountingRenderer {
        renders: Arc<AtomicUsize>,
        fence: u64,
    }

    impl RendererBackend for CountingRenderer {
        fn backend_name(&self) -> &'static str {
            "modal-test"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.renders.fetch_add(1, Ordering::SeqCst);
            self.fence += 1;
            Ok(RenderStats {
                draw_calls: 1,
                backend_name: "modal-test",
                ..Default::default()
            })
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("mock".into()))
        }
    }

    struct ModalTestDelegate {
        hwnd: HWND,
        sys_command: u32,
        entered_modal: Arc<AtomicBool>,
        posted_modal: bool,
        exited_modal_sent: bool,
        modal_frames: usize,
        modal_dt_total: f64,
        max_modal_gap: Duration,
        last_modal_tick: Option<Instant>,
        bg_tasks_ran: Arc<AtomicUsize>,
        stop_bg: Arc<AtomicBool>,
        host_in_modal: Arc<AtomicBool>,
        close_now: bool,
        started: Instant,
    }

    impl WindowDelegate for ModalTestDelegate {
        fn mount(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            ctx: &RuntimeContext,
        ) {
            let disp = ctx.dispatcher().clone();
            let ran = Arc::clone(&self.bg_tasks_ran);
            let stop = Arc::clone(&self.stop_bg);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let ran_inner = Arc::clone(&ran);
                    disp.post(move || {
                        ran_inner.fetch_add(1, Ordering::SeqCst);
                    });
                    std::thread::sleep(Duration::from_millis(8));
                }
            });
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            dt_s: f64,
        ) -> bool {
            let color_seed = (self.modal_frames as u32).wrapping_mul(0x010203) & 0xFFFFFF;
            window.set_clear_color(Color::hex(color_seed));
            if !self.posted_modal {
                self.posted_modal = true;
                unsafe {
                    let _ = PostMessageW(
                        Some(self.hwnd),
                        WM_SYSCOMMAND,
                        WPARAM(self.sys_command as usize),
                        LPARAM(0),
                    );
                }
            }
            let in_modal = self.host_in_modal.load(Ordering::Acquire);
            if in_modal {
                self.entered_modal.store(true, Ordering::Release);
                self.modal_frames += 1;
                self.modal_dt_total += dt_s;
                let now = Instant::now();
                if let Some(prev) = self.last_modal_tick {
                    self.max_modal_gap =
                        self.max_modal_gap.max(now.saturating_duration_since(prev));
                }
                self.last_modal_tick = Some(now);
                if self.modal_frames >= 12 && !self.exited_modal_sent {
                    self.exited_modal_sent = true;
                    unsafe {
                        let _ = PostMessageW(
                            Some(self.hwnd),
                            WM_KEYDOWN,
                            WPARAM(VK_ESCAPE.0 as usize),
                            LPARAM(0),
                        );
                        let _ = PostMessageW(Some(self.hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
                    }
                }
            } else if self.exited_modal_sent || self.started.elapsed() > Duration::from_secs(4) {
                self.close_now = true;
            }
            true
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.close_now {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {
            self.stop_bg.store(true, Ordering::Release);
        }
    }

    struct ModalObserverHost {
        inner: Win32Host,
        in_modal: Arc<AtomicBool>,
    }

    impl PlatformHost for ModalObserverHost {
        fn size(&self) -> LogicalSize {
            self.inner.size()
        }
        fn scale_factor(&self) -> ScaleFactor {
            self.inner.scale_factor()
        }
        fn refresh_rate_hz(&self) -> f64 {
            self.inner.refresh_rate_hz()
        }
        fn is_maximized(&self) -> bool {
            self.inner.is_maximized()
        }
        fn is_minimized(&self) -> bool {
            self.inner.is_minimized()
        }
        fn close_requested(&self) -> bool {
            self.inner.close_requested()
        }
        fn uses_macos_chrome(&self) -> bool {
            self.inner.uses_macos_chrome()
        }
        fn dispatcher(&self) -> Dispatcher {
            self.inner.dispatcher()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            self.inner.take_clipboard()
        }
        fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
            self.inner.set_clipboard_text(text)
        }
        fn open_external_url(&mut self, url: &str) {
            self.inner.open_external_url(url);
        }
        fn set_title(&mut self, title: &str) {
            self.inner.set_title(title);
        }
        fn set_dark_mode(&mut self, dark: bool) {
            self.inner.set_dark_mode(dark);
        }
        fn set_cursor(&mut self, cursor: Cursor) {
            self.inner.set_cursor(cursor);
        }
        fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
            self.inner.set_chrome_layout(chrome);
        }
        fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
            self.inner.sync_ime_state(snapshot);
        }
        fn sync_a11y(&mut self, window: &mut Window) {
            self.inner.sync_a11y(window);
        }
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.inner.drain_inputs()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            self.inner.drain_a11y_actions()
        }
        fn pump(&mut self) -> bool {
            self.in_modal
                .store(self.inner.is_in_modal_loop(), Ordering::Release);
            self.inner.pump()
        }
        fn minimize(&mut self) {
            self.inner.minimize();
        }
        fn toggle_maximize(&mut self) {
            self.inner.toggle_maximize();
        }
        fn close(&mut self) {
            self.inner.close();
        }
        fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
            self.inner.wait_for_next_frame(active, timeout_ms);
        }
    }

    let _lock = HOOK_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("ModalLoopRegression"),
        size: LogicalSize::new(px(160.0), px(100.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let host = Win32Host::create(&cfg, true).expect("create visible Win32Host");
    let hwnd = host.hwnd();
    let in_modal = Arc::new(AtomicBool::new(false));
    let mut observer = ModalObserverHost {
        inner: host,
        in_modal: Arc::clone(&in_modal),
    };
    let renders = Arc::new(AtomicUsize::new(0));
    let mut renderer = CountingRenderer {
        renders: Arc::clone(&renders),
        fence: 0,
    };
    let entered_modal = Arc::new(AtomicBool::new(false));
    let bg_tasks_ran = Arc::new(AtomicUsize::new(0));
    let stop_bg = Arc::new(AtomicBool::new(false));
    let mut delegate = ModalTestDelegate {
        hwnd,
        sys_command,
        entered_modal: Arc::clone(&entered_modal),
        posted_modal: false,
        exited_modal_sent: false,
        modal_frames: 0,
        modal_dt_total: 0.0,
        max_modal_gap: Duration::ZERO,
        last_modal_tick: None,
        bg_tasks_ran: Arc::clone(&bg_tasks_ran),
        stop_bg: Arc::clone(&stop_bg),
        host_in_modal: in_modal,
        close_now: false,
        started: Instant::now(),
    };

    DesktopApp::run_with_host(&mut observer, &mut renderer, &cfg, &mut delegate)
        .expect("run_with_host during modal loop");
    stop_bg.store(true, Ordering::Release);

    assert!(
        entered_modal.load(Ordering::Acquire),
        "expected HWND thread to enter real Win32 modal loop"
    );
    assert!(
        delegate.modal_frames >= 12,
        "expected >= 12 frames during modal loop, got {}",
        delegate.modal_frames
    );
    assert!(
        delegate.modal_dt_total > 0.0,
        "expected real positive dt_s during modal loop"
    );
    assert!(
        renders.load(Ordering::SeqCst) >= 12,
        "expected continuous rendering during modal loop"
    );
    assert!(
        bg_tasks_ran.load(Ordering::SeqCst) >= 3,
        "expected background Dispatcher tasks to run during modal loop"
    );
    assert!(
        delegate.max_modal_gap < Duration::from_millis(500),
        "unexpected frame freeze during modal loop: {:?}",
        delegate.max_modal_gap
    );
    assert!(!observer.inner.is_in_modal_loop());
}

#[cfg(target_os = "windows")]
#[test]
fn win32_host_keeps_rendering_during_real_modal_move_loop() {
    run_real_modal_loop_regression(SC_MOVE);
}

#[cfg(target_os = "windows")]
#[test]
fn win32_host_keeps_rendering_during_real_modal_size_loop_without_dragging() {
    run_real_modal_loop_regression(SC_SIZE);
}

#[cfg(target_os = "windows")]
#[test]
fn win32_host_coalesces_resize_storm_and_renders_across_threads_with_real_d3d12() {
    struct ResizeCountingD3d12 {
        inner: D3d12Renderer,
        resizes: Vec<(u32, u32)>,
        renders: usize,
    }

    impl RendererBackend for ResizeCountingD3d12 {
        fn backend_name(&self) -> &'static str {
            self.inner.backend_name()
        }
        fn set_frame_damage(&mut self, damage: RenderDamage) {
            self.inner.set_frame_damage(damage);
        }
        fn set_in_modal_loop(&mut self, in_modal: bool) {
            self.inner.set_in_modal_loop(in_modal);
        }
        fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
            self.resizes.push((width, height));
            self.inner.resize_surface(width, height)
        }
        fn render_frame(
            &mut self,
            dl: &DisplayList,
            motion: &MotionTable,
            atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.renders += 1;
            self.inner.render_frame(dl, motion, atlas)
        }
        fn render_motion_only(
            &mut self,
            dl: &DisplayList,
            motion: &MotionTable,
            atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.renders += 1;
            self.inner.render_motion_only(dl, motion, atlas)
        }
        fn completed_fence(&self) -> u64 {
            self.inner.completed_fence()
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            self.inner.readback()
        }
    }

    struct StormDelegate {
        hwnd: HWND,
        storm_sent: bool,
        ticks: usize,
        last_size: LogicalSize,
    }

    impl WindowDelegate for StormDelegate {
        fn mount(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            if let InputKind::WindowResized { size, .. } = input {
                self.last_size = *size;
            }
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.ticks += 1;
            if !self.storm_sent {
                self.storm_sent = true;
                for i in 0..60i32 {
                    let w = 240 + i * 2;
                    let h = 160 + i;
                    unsafe {
                        let _ = PostMessageW(
                            Some(self.hwnd),
                            WM_SIZE,
                            WPARAM(SIZE_RESTORED as usize),
                            pack_pt(w, h),
                        );
                    }
                }
            }
            self.ticks < 10
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.ticks >= 10 {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {}
    }

    let _lock = HOOK_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("ResizeStormWgpu"),
        size: LogicalSize::new(px(220.0), px(140.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let mut host = Win32Host::create(&cfg, false).expect("create hidden Win32Host");
    let hwnd = host.hwnd();
    let d3d12 = D3d12Renderer::new_for_win32_window(
        hwnd,
        host.size(),
        host.scale_factor(),
        BackendMode::Auto,
    )
    .expect("create D3d12Renderer");
    let mut renderer = ResizeCountingD3d12 {
        inner: d3d12,
        resizes: Vec::new(),
        renders: 0,
    };
    let mut delegate = StormDelegate {
        hwnd,
        storm_sent: false,
        ticks: 0,
        last_size: LogicalSize::ZERO,
    };
    let res = DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate);
    let resize_calls = renderer.resizes.clone();
    let renders = renderer.renders;
    drop(renderer);
    drop(host);

    res.expect("resize storm run");
    assert!(renders >= 1);
    assert!(!resize_calls.is_empty());
    assert!(
        resize_calls.len() < 20,
        "expected resize storm coalescing (<20 of 60), got {}",
        resize_calls.len()
    );
    assert_eq!(resize_calls.last().copied(), Some((240 + 59 * 2, 160 + 59)));
}

#[cfg(target_os = "windows")]
#[test]
fn win32_host_shutdown_while_in_modal_loop_terminates_cleanly_without_hang() {
    use windows::Win32::System::Threading::{
        GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
    };

    let _lock = HOOK_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("ModalShutdownTest"),
        size: LogicalSize::new(px(160.0), px(100.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let run_cycle = || {
        let mut host = Win32Host::create(&cfg, true).expect("create visible Win32Host");
        let hwnd = host.hwnd();
        unsafe {
            let _ = PostMessageW(
                Some(hwnd),
                WM_SYSCOMMAND,
                WPARAM(SC_MOVE as usize),
                LPARAM(0),
            );
        }
        let wait_start = Instant::now();
        while !host.is_in_modal_loop() && wait_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            host.is_in_modal_loop(),
            "expected window to enter modal loop before shutdown"
        );
        let shutdown_start = Instant::now();
        host.close();
        assert!(host.close_requested());
        drop(host);
        assert!(
            shutdown_start.elapsed() < Duration::from_secs(2),
            "Win32Host::drop hung while closing from modal loop"
        );
    };
    run_cycle();
    let proc = unsafe { GetCurrentProcess() };
    let before_gdi = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    let before_user = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };
    for _ in 0..4 {
        run_cycle();
    }
    let after_gdi = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    let after_user = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };
    assert!(
        after_gdi <= before_gdi + 16,
        "GDI handles leaked across modal shutdowns: {before_gdi} -> {after_gdi}"
    );
    assert!(
        after_user <= before_user + 16,
        "USER handles leaked across modal shutdowns: {before_user} -> {after_user}"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn win32_bridge_wait_free_chrome_pointer_move_coalescing_and_clock_fallback() {
    let _lock = HOOK_LOCK.lock();
    assert_eq!(
        classify_compositor_wait(WAIT_OBJECT_0.0),
        CompositorWaitResult::CloseSignaled
    );
    assert_eq!(
        classify_compositor_wait(WAIT_OBJECT_0.0 + 1),
        CompositorWaitResult::CompositorTick
    );
    assert_eq!(
        classify_compositor_wait(WAIT_TIMEOUT.0),
        CompositorWaitResult::Timeout
    );
    assert_eq!(
        classify_compositor_wait(WAIT_FAILED.0),
        CompositorWaitResult::Unavailable
    );
    assert_eq!(
        classify_compositor_wait(0xC016_00B5),
        CompositorWaitResult::Unavailable
    );

    let mut win = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("create hidden borderless window");
    let hwnd = win.hwnd();
    let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
        unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
    };
    let _ = win.drain_inputs();

    for i in 1..=25i32 {
        let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(10 + i, 20 + i));
    }
    let evs = win.drain_inputs();
    let moves: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            InputKind::PointerMove { position, .. } => Some(*position),
            _ => None,
        })
        .collect();
    assert_eq!(moves.len(), 1);
    let dpr = win.scale_factor().value().max(1.0);
    assert!((moves[0].x.0 - 35.0 / dpr).abs() < 1.0);
    assert!((moves[0].y.0 - 45.0 / dpr).abs() < 1.0);

    let bridge = Win32SharedBridge::new(
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::new(px(1.0), px(2.0)),
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::new(px(3.0), px(4.0)),
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::new(px(5.0), px(6.0)),
        modifiers: Modifiers::SHIFT,
    });
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::new(px(7.0), px(8.0)),
        modifiers: Modifiers::SHIFT,
    });
    assert_eq!(
        bridge.drain_pending_inputs(),
        vec![
            InputKind::PointerMove {
                position: LogicalPoint::new(px(3.0), px(4.0)),
                modifiers: Modifiers::empty(),
            },
            InputKind::PointerMove {
                position: LogicalPoint::new(px(7.0), px(8.0)),
                modifiers: Modifiers::SHIFT,
            },
        ]
    );
    let mut win2 = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("second window");
    let _ = win2.drain_inputs();
    win2.set_chrome_layout(ChromeLayout {
        titlebar_height: 34,
        resize_border: 8,
        maximize_button_rect: Some([200, 0, 40, 34]),
        drag_rects: vec![[10, 0, 150, 34]],
    });
    let mut pt = POINT { x: 220, y: 12 };
    unsafe {
        let _ = ClientToScreen(win2.hwnd(), &mut pt);
        assert_eq!(
            SendMessageW(
                win2.hwnd(),
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_pt(pt.x, pt.y)),
            )
            .0 as u32,
            HTMAXBUTTON
        );
    }
}

#[cfg(target_os = "windows")]
#[test]
fn win32_dcomp_dx12_pooled_surface_modal_live_resize_zero_reconfigure_and_vblank_sync() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::{
        color::Color,
        reactive::ReactiveRuntime,
        render::{capacity::BackendMode, d3d12::renderer::D3d12Renderer},
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext},
        },
        style::{LayoutStyle, VisualStyle},
        tree::NodeId,
    };

    struct ModalLiveResizeDelegate {
        pane: Option<NodeId>,
        done: Arc<AtomicBool>,
        observed_widths_in_tick: Vec<f32>,
    }

    impl WindowDelegate for ModalLiveResizeDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let root = window.root();
            let _ = window.set_layout_style(root, LayoutStyle::default().row().fill());
            let _left = window
                .create_box(
                    root,
                    LayoutStyle::default().width(px(80.0)).height_percent(1.0),
                    VisualStyle::default().with_background(Color::hex(0x141A24)),
                )
                .expect("left");
            let pane = window
                .create_box(
                    root,
                    LayoutStyle::default().flex_grow(1.0).height_percent(1.0),
                    VisualStyle::default()
                        .with_background(Color::hex(0x1E293B))
                        .with_backdrop_blur(px(8.0)),
                )
                .expect("pane");
            self.pane = Some(pane);
        }

        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }

        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            if let Some(g) = self.pane.and_then(|n| window.node_geometry(n)) {
                self.observed_widths_in_tick
                    .push(g.world_rect.size.width.value());
            }
            !self.done.load(Ordering::Acquire)
        }

        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }

        fn set_maximized(&mut self, _maximized: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.done.load(Ordering::Acquire) {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }

        fn shutdown(&mut self) {}
    }

    let _lock = HOOK_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("ModalDCompResizeSync"),
        size: LogicalSize::new(px(320.0), px(220.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let mut host = Win32Host::create(&cfg, false).expect("create hidden Win32Host");
    let hwnd = host.hwnd();
    let mut renderer = D3d12Renderer::new_for_win32_window(
        hwnd,
        host.size(),
        host.scale_factor(),
        BackendMode::Auto,
    )
    .expect("create D3D12 DComp renderer");

    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetPixel, SelectObject,
    };

    assert!(renderer.backend_name().starts_with("D3D12("));
    let initial_cap = renderer
        .surface_capacity_dimensions()
        .expect("surface capacity");
    assert_eq!(initial_cap.0 % 512, 0);
    assert_eq!(initial_cap.1 % 512, 0);
    assert!(
        initial_cap.0 <= 1536 && initial_cap.1 <= 1536,
        "expected window-quantized startup capacity with headroom without 4K over-allocation, got {initial_cap:?}"
    );
    let dpr = host.scale_factor().value().max(1.0);
    let phys_w = (host.size().width.0 * dpr).round() as u32;
    let phys_h = (host.size().height.0 * dpr).round() as u32;
    assert!(
        initial_cap.0 >= phys_w + 256 && initial_cap.1 >= phys_h + 256,
        "expected >=256px opaque margin headroom in swapchain: cap={initial_cap:?}, active=({phys_w}, {phys_h})"
    );

    unsafe {
        let screen_dc = windows::Win32::Graphics::Gdi::GetDC(Some(hwnd));
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, 32, 32);
        let old = SelectObject(mem_dc, bmp.into());
        let erased = SendMessageW(
            hwnd,
            WM_ERASEBKGND,
            Some(WPARAM(mem_dc.0 as usize)),
            Some(LPARAM(0)),
        );
        assert_eq!(erased, LRESULT(1));
        let pixel = GetPixel(mem_dc, 4, 4);
        assert_eq!(
            pixel.0,
            crate::platform::windows::window::KYTRIX_CANVAS_BG_COLORREF,
            "WM_ERASEBKGND must fill opaque canvas background instead of leaving transparent surface"
        );
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(Some(hwnd), screen_dc);
    }

    let done = Arc::new(AtomicBool::new(false));
    let done_driver = Arc::clone(&done);
    let hwnd_raw = hwnd.0 as usize;
    let driver = std::thread::spawn(move || {
        let target_hwnd = HWND(hwnd_raw as *mut _);
        std::thread::sleep(Duration::from_millis(15));
        unsafe {
            let _ = SendMessageW(
                target_hwnd,
                WM_ENTERSIZEMOVE,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        let sizes = [
            (360, 240),
            (420, 280),
            (480, 320),
            (510, 350),
            (460, 300),
            (380, 260),
            (300, 210),
            (500, 360),
        ];
        for (w, h) in sizes {
            unsafe {
                let _ = SendMessageW(
                    target_hwnd,
                    WM_SIZE,
                    Some(WPARAM(SIZE_RESTORED as usize)),
                    Some(pack_pt(w, h)),
                );
            }
        }
        unsafe {
            let _ = SendMessageW(
                target_hwnd,
                WM_EXITSIZEMOVE,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        done_driver.store(true, Ordering::Release);
    });

    let mut delegate = ModalLiveResizeDelegate {
        pane: None,
        done,
        observed_widths_in_tick: Vec::new(),
    };
    let run_res = DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate);
    driver
        .join()
        .expect("modal driver thread joined without hang");
    let final_cap = renderer.surface_capacity_dimensions();
    let aux_gen = renderer.aux_alloc_generation();
    drop(renderer);
    drop(host);

    run_res.expect("DesktopApp run_with_host succeeded");
    assert_eq!(
        final_cap,
        Some(initial_cap),
        "expected zero swapchain capacity reconfigurations during modal resize"
    );
    assert!(
        aux_gen <= 2,
        "expected pooled backdrop textures without per-step churn, got aux_alloc_gen={aux_gen}"
    );
    assert!(
        delegate.observed_widths_in_tick.iter().all(|&w| w >= 100.0),
        "expected valid pre-tick pane widths on every frame: {:?}",
        delegate.observed_widths_in_tick
    );
}

#[cfg(target_os = "windows")]
#[test]
fn win32_event_loop_compositor_clock_ignores_resize_and_wakes_only_on_close() {
    let ev_loop = Win32EventLoop::new(Dispatcher::new()).expect("event loop");
    let wake_raw = ev_loop.wake_event_raw();
    let close_raw = ev_loop.close_event_raw();

    signal_wake_handle(wake_raw);
    let t_idle = Instant::now();
    ev_loop.wait_for_next_frame(false, 200.0);
    assert!(
        t_idle.elapsed() < Duration::from_millis(50),
        "idle wait should wake immediately on wake_event"
    );

    signal_wake_handle(wake_raw);
    let active_res = ev_loop.wait_for_compositor_clock(25);
    assert_ne!(
        active_res,
        CompositorWaitResult::CloseSignaled,
        "wake_event must never interrupt compositor clock wait"
    );

    signal_wake_handle(close_raw);
    let t_close = Instant::now();
    let close_res = ev_loop.wait_for_compositor_clock(250);
    assert_eq!(close_res, CompositorWaitResult::CloseSignaled);
    assert!(
        t_close.elapsed() < Duration::from_millis(50),
        "close_event must wake compositor clock immediately"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn win32_modal_resize_wm_size_never_stalls_hwnd_thread() {
    struct CountingRenderer {
        inner: D3d12Renderer,
        resizes: Vec<(u32, u32)>,
    }

    impl RendererBackend for CountingRenderer {
        fn backend_name(&self) -> &'static str {
            self.inner.backend_name()
        }
        fn completed_fence(&self) -> u64 {
            self.inner.completed_fence()
        }
        fn set_frame_damage(&mut self, damage: RenderDamage) {
            self.inner.set_frame_damage(damage);
        }
        fn set_in_modal_loop(&mut self, in_modal: bool) {
            self.inner.set_in_modal_loop(in_modal);
        }
        fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
            self.resizes.push((width, height));
            self.inner.resize_surface(width, height)
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            self.inner.trim_idle_resources()
        }
        fn render_frame(
            &mut self,
            dl: &DisplayList,
            motion: &MotionTable,
            atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.inner.render_frame(dl, motion, atlas)
        }
        fn render_motion_only(
            &mut self,
            dl: &DisplayList,
            motion: &MotionTable,
            atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.inner.render_motion_only(dl, motion, atlas)
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            self.inner.readback()
        }
    }

    struct ModalThroughputDelegate {
        done: Arc<AtomicBool>,
        final_seen: Arc<AtomicBool>,
        target_phys: (u32, u32),
        ticks_after_done: usize,
    }

    impl WindowDelegate for ModalThroughputDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let root = window.root();
            let _ = window.set_layout_style(root, LayoutStyle::default().fill());
            let _ = window.create_box(
                root,
                LayoutStyle::default().fill(),
                VisualStyle::default()
                    .with_background(Color::hex(0x1E293B))
                    .with_backdrop_blur(px(12.0)),
            );
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            let dpr = window.scale().value().max(1.0);
            let pw = (window.viewport().width.0 * dpr).round().max(1.0) as u32;
            let ph = (window.viewport().height.0 * dpr).round().max(1.0) as u32;
            if self.done.load(Ordering::Acquire) {
                if (pw, ph) == self.target_phys {
                    self.final_seen.store(true, Ordering::Release);
                }
                self.ticks_after_done += 1;
            }
            !(self.final_seen.load(Ordering::Acquire) || self.ticks_after_done >= 8)
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.final_seen.load(Ordering::Acquire) || self.ticks_after_done >= 8 {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {}
    }

    let _lock = HOOK_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("ModalThroughputGate"),
        size: LogicalSize::new(px(400.0), px(300.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let mut host = Win32Host::create(&cfg, false).expect("create hidden Win32Host");
    let hwnd = host.hwnd();
    let d3d12 = D3d12Renderer::new_for_win32_window(
        hwnd,
        host.size(),
        host.scale_factor(),
        BackendMode::Auto,
    )
    .expect("create D3D12 DComp renderer");
    let mut renderer = CountingRenderer {
        inner: d3d12,
        resizes: Vec::new(),
    };
    let done = Arc::new(AtomicBool::new(false));
    let final_seen = Arc::new(AtomicBool::new(false));
    let done_driver = Arc::clone(&done);
    let hwnd_raw = hwnd.0 as usize;
    let driver = std::thread::spawn(move || -> Duration {
        let target_hwnd = HWND(hwnd_raw as *mut _);
        std::thread::sleep(Duration::from_millis(20));
        unsafe {
            let _ = SendMessageW(
                target_hwnd,
                WM_ENTERSIZEMOVE,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        let t0 = Instant::now();
        for i in 0..60i32 {
            let w = 420 + i * 8;
            let h = 320 + i * 5;
            unsafe {
                let _ = SendMessageW(
                    target_hwnd,
                    WM_SIZE,
                    Some(WPARAM(SIZE_RESTORED as usize)),
                    Some(pack_pt(w, h)),
                );
            }
        }
        let elapsed = t0.elapsed();
        unsafe {
            let _ = SendMessageW(
                target_hwnd,
                WM_EXITSIZEMOVE,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        done_driver.store(true, Ordering::Release);
        elapsed
    });

    let target_phys = ((420 + 59 * 8) as u32, (320 + 59 * 5) as u32);
    let mut delegate = ModalThroughputDelegate {
        done,
        final_seen: Arc::clone(&final_seen),
        target_phys,
        ticks_after_done: 0,
    };
    let run_res = DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate);
    let storm_elapsed = driver.join().expect("modal driver joined");
    let resizes = renderer.resizes.clone();
    let max_in_flight = renderer.inner.max_observed_in_flight();
    drop(renderer);
    drop(host);

    run_res.expect("modal throughput run succeeded");
    assert!(
        storm_elapsed < Duration::from_millis(120),
        "60 modal WM_SIZE calls took {storm_elapsed:?} (>120ms budget / >2.0ms avg)"
    );
    assert!(
        resizes.len() < 30,
        "expected VBlank coalescing (<30 of 60 resizes), got {}",
        resizes.len()
    );
    assert_eq!(resizes.last().copied(), Some(target_phys));
    assert!(final_seen.load(Ordering::Acquire));
    assert!(max_in_flight <= 2);
}

#[cfg(target_os = "windows")]
#[test]
fn win32_dcomp_dx12_resize_storm_memory_and_backpressure_gate() {
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };

    use crate::{
        chart::{ChartContent, ChartLayer, PolylineLayer},
        text::shaper::TextContent,
        tree::{ChartNodeId, TextNodeId},
    };

    fn process_private_bytes() -> u64 {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                cb,
            )
        };
        assert!(ok.is_ok());
        pmc.PrivateUsage as u64
    }

    struct StormRenderer {
        inner: D3d12Renderer,
        last_dl_vp: [u32; 2],
        peak_private: u64,
    }

    impl RendererBackend for StormRenderer {
        fn backend_name(&self) -> &'static str {
            self.inner.backend_name()
        }
        fn completed_fence(&self) -> u64 {
            self.inner.completed_fence()
        }
        fn set_frame_damage(&mut self, damage: RenderDamage) {
            self.inner.set_frame_damage(damage);
        }
        fn set_in_modal_loop(&mut self, in_modal: bool) {
            self.inner.set_in_modal_loop(in_modal);
        }
        fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
            self.inner.resize_surface(width, height)
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            self.inner.trim_idle_resources()
        }
        fn render_frame(
            &mut self,
            dl: &DisplayList,
            motion: &MotionTable,
            atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.last_dl_vp = dl.viewport_px;
            let res = self.inner.render_frame(dl, motion, atlas);
            self.peak_private = self.peak_private.max(process_private_bytes());
            res
        }
        fn render_motion_only(
            &mut self,
            dl: &DisplayList,
            motion: &MotionTable,
            atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.last_dl_vp = dl.viewport_px;
            let res = self.inner.render_motion_only(dl, motion, atlas);
            self.peak_private = self.peak_private.max(process_private_bytes());
            res
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            self.inner.readback()
        }
    }

    struct StormSceneDelegate {
        done: Arc<AtomicBool>,
        final_seen: Arc<AtomicBool>,
        target_phys: (u32, u32),
        post_done_ticks: usize,
    }

    impl WindowDelegate for StormSceneDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let root = window.root();
            let _ = window.set_layout_style(root, LayoutStyle::default().column().fill());
            let top = window
                .create_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(56.0)),
                    VisualStyle::default().with_background(Color::hex(0x111827)),
                )
                .expect("top");
            for i in 0..3u32 {
                let card = window
                    .create_box(
                        top,
                        LayoutStyle::default().flex_grow(1.0).height_percent(1.0),
                        VisualStyle::default()
                            .with_background(Color::hex(0x1E293B))
                            .with_backdrop_blur(px(14.0)),
                    )
                    .expect("glass card");
                let _ = window.create_text(
                    card,
                    TextNodeId(i + 1),
                    LayoutStyle::default(),
                    VisualStyle::default(),
                    TextContent::plain("Kytrix Live Resize Memory Gate"),
                );
            }
            let pts: Vec<_> = (0..48)
                .map(|i| {
                    LogicalPoint::new(
                        px(i as f32 * 12.0),
                        px(40.0 + (i as f32 * 0.25).sin() * 25.0),
                    )
                })
                .collect();
            let _ = window.create_chart(
                root,
                ChartNodeId(1),
                LayoutStyle::default().flex_grow(1.0).width_percent(1.0),
                VisualStyle::default(),
                ChartContent {
                    layers: vec![ChartLayer::Polyline(
                        PolylineLayer::new(pts, px(2.0), Color::hex(0x22C55E)).with_glow(4.0, 0.35),
                    )],
                    version: 1,
                },
            );
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            let dpr = window.scale().value().max(1.0);
            let pw = (window.viewport().width.0 * dpr).round().max(1.0) as u32;
            let ph = (window.viewport().height.0 * dpr).round().max(1.0) as u32;
            if self.done.load(Ordering::Acquire) {
                if (pw, ph) == self.target_phys {
                    self.final_seen.store(true, Ordering::Release);
                }
                self.post_done_ticks += 1;
            }
            !(self.final_seen.load(Ordering::Acquire) && self.post_done_ticks >= 3
                || self.post_done_ticks >= 16)
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if (self.final_seen.load(Ordering::Acquire) && self.post_done_ticks >= 3)
                || self.post_done_ticks >= 16
            {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {}
    }

    let _lock = HOOK_LOCK.lock();
    let cfg = WindowConfig {
        title: String::from("ResizeStormMemoryGate"),
        size: LogicalSize::new(px(800.0), px(520.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let mut host = Win32Host::create(&cfg, false).expect("create hidden Win32Host");
    let hwnd = host.hwnd();
    let d3d12 = D3d12Renderer::new_for_win32_window(
        hwnd,
        host.size(),
        host.scale_factor(),
        BackendMode::Auto,
    )
    .expect("create D3D12 DComp renderer");
    assert!(d3d12.backend_name().starts_with("D3D12("));
    assert_eq!(d3d12.command_allocator_count(), 2);
    let baseline_private = process_private_bytes();

    let mut renderer = StormRenderer {
        inner: d3d12,
        last_dl_vp: [0, 0],
        peak_private: baseline_private,
    };
    let final_size = (880u32, 560u32);
    let done = Arc::new(AtomicBool::new(false));
    let final_seen = Arc::new(AtomicBool::new(false));
    let done_driver = Arc::clone(&done);
    let hwnd_raw = hwnd.0 as usize;

    let driver = std::thread::spawn(move || {
        let target_hwnd = HWND(hwnd_raw as *mut _);
        std::thread::sleep(Duration::from_millis(25));
        for phase in 0..2 {
            if phase == 1 {
                unsafe {
                    let _ = SendMessageW(
                        target_hwnd,
                        WM_ENTERSIZEMOVE,
                        Some(WPARAM(0)),
                        Some(LPARAM(0)),
                    );
                }
            }
            for step in 0..150i32 {
                let t = if step < 75 { step } else { 150 - step };
                let w = 640 + t * 25;
                let h = 420 + t * 13;
                unsafe {
                    let _ = SendMessageW(
                        target_hwnd,
                        WM_SIZE,
                        Some(WPARAM(SIZE_RESTORED as usize)),
                        Some(pack_pt(w, h)),
                    );
                }
                if step % 15 == 0 {
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
            if phase == 1 {
                unsafe {
                    let _ = SendMessageW(
                        target_hwnd,
                        WM_EXITSIZEMOVE,
                        Some(WPARAM(0)),
                        Some(LPARAM(0)),
                    );
                }
            }
        }
        unsafe {
            let _ = SendMessageW(
                target_hwnd,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(pack_pt(final_size.0 as i32, final_size.1 as i32)),
            );
        }
        done_driver.store(true, Ordering::Release);
    });

    let mut delegate = StormSceneDelegate {
        done,
        final_seen: Arc::clone(&final_seen),
        target_phys: final_size,
        post_done_ticks: 0,
    };
    let run_res = DesktopApp::run_with_host_trim(
        &mut host,
        &mut renderer,
        &cfg,
        &mut delegate,
        Duration::from_millis(30),
    );
    driver.join().expect("storm driver joined");
    renderer
        .inner
        .trim_idle_resources()
        .expect("trim idle resources");
    let settled_private = process_private_bytes();
    let peak_delta = renderer.peak_private.saturating_sub(baseline_private);
    let settled_delta = settled_private.saturating_sub(baseline_private);
    let committed_gpu = renderer.inner.committed_gpu_bytes();
    let max_in_flight = renderer.inner.max_observed_in_flight();
    let recreate_count = renderer.inner.swapchain_recreate_count();
    let resize_buf_count = renderer.inner.resize_buffers_count();
    let cmd_allocs = renderer.inner.command_allocator_count();
    let last_vp = renderer.last_dl_vp;
    drop(renderer);
    drop(host);

    run_res.expect("resize storm run succeeded");
    assert_eq!(last_vp, [final_size.0, final_size.1]);
    assert!(final_seen.load(Ordering::Acquire));
    assert_eq!(cmd_allocs, 2);
    assert_eq!(recreate_count, 0);
    assert!(resize_buf_count <= 8);
    assert!(
        max_in_flight <= 2,
        "GPU in-flight submission ring exceeded bound: {max_in_flight}"
    );
    const MIB: u64 = 1024 * 1024;
    assert!(
        committed_gpu <= 96 * MIB,
        "committed GPU bytes exceeded 96 MiB after trim: {} MiB",
        committed_gpu / MIB
    );
    assert!(
        peak_delta <= 256 * MIB,
        "process PrivateUsage peak delta exceeded 256 MiB: {} MiB",
        peak_delta / MIB
    );
    assert!(
        settled_delta <= 192 * MIB,
        "process PrivateUsage settled delta exceeded 192 MiB: {} MiB",
        settled_delta / MIB
    );
}

#[cfg(target_os = "windows")]
#[test]
fn win32_dcomp_seams_scroll_coalescing_wake_dedup_and_jit_sampling_covered() {
    let _lock = HOOK_LOCK.lock();
    let win = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("dcomp seam window");
    assert!(
        Win32DCompPresenter::new_with(
            &mut || Err(RenderError::Surface("dev fail".into())),
            &mut |_| unreachable!(),
            &mut |_| unreachable!(),
            &mut |_, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        Win32DCompPresenter::new_with(
            &mut || unsafe {
                windows::Win32::Graphics::DirectComposition::DCompositionCreateDevice2(
                    None::<&windows::core::IUnknown>,
                )
            }
            .map_err(|e| RenderError::Surface(e.to_string().into())),
            &mut |_| Err(RenderError::Surface("target fail".into())),
            &mut |_| unreachable!(),
            &mut |_, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        Win32DCompPresenter::new_with(
            &mut || unsafe {
                windows::Win32::Graphics::DirectComposition::DCompositionCreateDevice2(
                    None::<&windows::core::IUnknown>,
                )
            }
            .map_err(|e| RenderError::Surface(e.to_string().into())),
            &mut |d| unsafe { d.CreateTargetForHwnd(win.hwnd(), false) }
                .map_err(|e| RenderError::Surface(e.to_string().into())),
            &mut |_| Err(RenderError::Surface("visual fail".into())),
            &mut |_, _| unreachable!(),
        )
        .is_err()
    );
    assert!(
        Win32DCompPresenter::new_with(
            &mut || unsafe {
                windows::Win32::Graphics::DirectComposition::DCompositionCreateDevice2(
                    None::<&windows::core::IUnknown>,
                )
            }
            .map_err(|e| RenderError::Surface(e.to_string().into())),
            &mut |d| unsafe { d.CreateTargetForHwnd(win.hwnd(), false) }
                .map_err(|e| RenderError::Surface(e.to_string().into())),
            &mut |d| unsafe { d.CreateVisual() }
                .map_err(|e| RenderError::Surface(e.to_string().into())),
            &mut |_, _| Err(RenderError::Surface("config fail".into())),
        )
        .is_err()
    );
    let dcomp = Win32DCompPresenter::new(win.hwnd()).expect("real dcomp");
    assert!(
        dcomp
            .set_content_with(&mut || Err(RenderError::Surface("content fail".into())))
            .is_err()
    );
    drop(dcomp);
    drop(win);

    let bridge = Win32SharedBridge::new(
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    bridge.exit_modal_loop();
    bridge.extend_inputs(Vec::new());
    bridge.extend_inputs(vec![InputKind::PointerLeave]);
    assert_eq!(bridge.drain_pending_inputs().len(), 1);
    bridge.post_command(
        HWND(0xDEAD_BEEFusize as *mut _),
        crate::platform::windows::window::HwndCommand::Minimize,
    );
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(1.0), px(2.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(12.0), px(14.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(3.0), px(4.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(15.0), px(15.0)),
        delta: ScrollDelta::Lines { x: 1.0, y: -2.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(16.0), px(16.0)),
        delta: ScrollDelta::Lines { x: 0.5, y: -1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(17.0), px(17.0)),
        delta: ScrollDelta::Pages { x: 0.0, y: 1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::SHIFT,
    });
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(18.0), px(18.0)),
        delta: ScrollDelta::Pages { x: 0.0, y: 2.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::SHIFT,
    });
    bridge.push_input(InputKind::Scroll {
        position: LogicalPoint::new(px(19.0), px(19.0)),
        delta: ScrollDelta::Pages { x: 0.0, y: 1.0 },
        phase: ScrollPhase::End,
        modifiers: Modifiers::SHIFT,
    });
    let drained = bridge.drain_pending_inputs();
    assert_eq!(drained.len(), 4);
    assert_eq!(
        drained[0],
        InputKind::Scroll {
            position: LogicalPoint::new(px(12.0), px(14.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(4.0), px(6.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        }
    );
    assert_eq!(
        drained[1],
        InputKind::Scroll {
            position: LogicalPoint::new(px(16.0), px(16.0)),
            delta: ScrollDelta::Lines { x: 1.5, y: -3.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        }
    );
    assert_eq!(
        drained[2],
        InputKind::Scroll {
            position: LogicalPoint::new(px(18.0), px(18.0)),
            delta: ScrollDelta::Pages { x: 0.0, y: 3.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        }
    );

    assert_eq!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, true, false), 0.0);
    assert_eq!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, true), 0.0);
    assert_eq!(compute_jit_sample_hold_ms(0.0, 1.0, 0.0, false, false), 0.0);
    assert_eq!(
        compute_jit_sample_hold_ms(f64::NAN, 1.0, 0.0, false, false),
        0.0
    );
    assert_eq!(
        compute_jit_sample_hold_ms(60.0, 20.0, 0.0, false, false),
        0.0
    );
    let hold = compute_jit_sample_hold_ms(60.0, 1.0, 1.0, false, false);
    assert!((0.5..=(1000.0 / 60.0) * 0.65 + 1e-6).contains(&hold));

    let ev_loop = Win32EventLoop::new(Dispatcher::new()).expect("event loop");
    ev_loop.hold_high_res_ms(0.0);
    ev_loop.hold_high_res_ms(1.0);
    ev_loop.wait_for_next_frame_with(true, 1.0, &mut |_| CompositorWaitResult::Unavailable);
    let empty_slot = EventHandleSlot::empty();
    empty_slot.signal();
    empty_slot.reset();
    empty_slot.invalidate_and_close();
}

#[cfg(target_os = "windows")]
#[test]
fn win32_chrome_and_wndproc_remaining_branches_covered() {
    use windows::Win32::UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
        Shell::{ABE_BOTTOM, ABE_TOP, ABS_AUTOHIDE},
        WindowsAndMessaging::{
            DestroyWindow, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SYSTEM_PARAMETERS_INFO_ACTION,
            ShowWindow, WM_DPICHANGED, WM_ENTERMENULOOP, WM_ENTERSIZEMOVE, WM_EXITMENULOOP,
            WM_NCCALCSIZE, WM_NCMOUSEMOVE, WM_SETCURSOR, WM_SETFOCUS,
        },
    };

    let _lock = HOOK_LOCK.lock();

    assert_eq!(
        crate::platform::windows::chrome::resolve_autohide_edge(0, true, true, true, ABE_TOP),
        None
    );
    assert_eq!(
        crate::platform::windows::chrome::resolve_autohide_edge(
            ABS_AUTOHIDE as usize,
            false,
            true,
            true,
            ABE_TOP
        ),
        None
    );
    assert_eq!(
        crate::platform::windows::chrome::resolve_autohide_edge(
            ABS_AUTOHIDE as usize,
            true,
            false,
            true,
            ABE_TOP
        ),
        None
    );
    assert_eq!(
        crate::platform::windows::chrome::resolve_autohide_edge(
            ABS_AUTOHIDE as usize,
            true,
            true,
            true,
            ABE_TOP
        ),
        Some(ABE_TOP)
    );
    assert_eq!(
        crate::platform::windows::chrome::resolve_autohide_edge(
            ABS_AUTOHIDE as usize,
            true,
            true,
            false,
            ABE_TOP
        ),
        Some(ABE_BOTTOM)
    );

    assert_eq!(
        crate::platform::windows::window::measure_nc_size_delta(HWND::default()),
        (0, 0)
    );
    assert_eq!(
        crate::platform::windows::window::query_spi_u32(
            SYSTEM_PARAMETERS_INFO_ACTION(0xFFFF_FFFF),
            7
        ),
        7
    );

    let win_boost = Win32Window::create_hidden(&test_config(true, true), Dispatcher::new())
        .expect("boost window");
    let hwnd_b = win_boost.hwnd();
    unsafe {
        let _ = SendMessageW(hwnd_b, WM_ENTERSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(hwnd_b, WM_ENTERMENULOOP, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(hwnd_b, WM_EXITMENULOOP, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    drop(win_boost);

    let mut win_nc =
        Win32Window::create_hidden(&test_config(true, true), Dispatcher::new()).expect("nc window");
    let hwnd_n = win_nc.hwnd();
    win_nc.set_cursor(Cursor::Pointer);
    unsafe {
        let _ = SendMessageW(
            hwnd_n,
            WM_SETCURSOR,
            Some(WPARAM(0)),
            Some(LPARAM(HTCLIENT as isize)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_SETCURSOR,
            Some(WPARAM(0)),
            Some(LPARAM(HTCLIENT as isize)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_DPICHANGED,
            Some(WPARAM((108 << 16) | 108)),
            Some(LPARAM(&RECT {
                left: 10,
                top: 10,
                right: 210,
                bottom: 160,
            } as *const RECT as isize)),
        );
    }
    win_nc.set_cursor(Cursor::Grab);
    unsafe {
        let suggested = RECT {
            left: 10,
            top: 10,
            right: 210,
            bottom: 160,
        };
        let _ = SendMessageW(
            hwnd_n,
            WM_SETCURSOR,
            Some(WPARAM(0)),
            Some(LPARAM(HTCAPTION as isize)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_DPICHANGED,
            Some(WPARAM((120 << 16) | 120)),
            Some(LPARAM(&suggested as *const RECT as isize)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_SETCURSOR,
            Some(WPARAM(0)),
            Some(LPARAM(HTCLIENT as isize)),
        );
        let _ = SendMessageW(hwnd_n, WM_MOUSEMOVE, Some(WPARAM(0)), Some(pack_pt(10, 10)));
        let _ = SendMessageW(
            hwnd_n,
            WM_NCMOUSEMOVE,
            Some(WPARAM(HTMAXBUTTON as usize)),
            Some(pack_pt(10, 10)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_NCMOUSEMOVE,
            Some(WPARAM(HTCAPTION as usize)),
            Some(pack_pt(10, 10)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_DPICHANGED,
            Some(WPARAM((144 << 16) | 144)),
            Some(LPARAM(&suggested as *const RECT as isize)),
        );
        let _ = ShowWindow(hwnd_n, SW_MINIMIZE);
        let _ = ShowWindow(hwnd_n, SW_MAXIMIZE);
        let mut rc0 = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let _ = SendMessageW(
            hwnd_n,
            WM_NCCALCSIZE,
            Some(WPARAM(0)),
            Some(LPARAM(&mut rc0 as *mut RECT as isize)),
        );
        let _ = SendMessageW(
            hwnd_n,
            WM_DPICHANGED,
            Some(WPARAM((96 << 16) | 96)),
            Some(LPARAM(&suggested as *const RECT as isize)),
        );
        let _ = ShowWindow(hwnd_n, SW_RESTORE);
        let _ = SendMessageW(hwnd_n, WM_ENTERSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(
            hwnd_n,
            WM_GETOBJECT,
            Some(WPARAM(0)),
            Some(LPARAM(-25isize)),
        );
        let _ = SendMessageW(hwnd_n, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SetCapture(hwnd_n);
        if GetCapture() == hwnd_n {
            let _ = SendMessageW(
                hwnd_n,
                crate::platform::windows::window::WM_UI_SHUTDOWN,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
            let _ = ReleaseCapture();
        } else {
            let _ = DestroyWindow(hwnd_n);
        }
    }
    drop(win_nc);

    let mut host = Win32Host::create(&test_config(true, true), false).expect("host destroy test");
    let host_hwnd = host.hwnd();
    unsafe {
        let _ = SendMessageW(
            host_hwnd,
            WM_SETCURSOR,
            Some(WPARAM(0)),
            Some(LPARAM(HTCLIENT as isize)),
        );
        let _ = SendMessageW(
            host_hwnd,
            WM_GETOBJECT,
            Some(WPARAM(0)),
            Some(LPARAM(-25isize)),
        );
    }
    let mut a11y_app = App::new();
    let a11y_wid = a11y_app.create_window(
        "a11y-host",
        LogicalSize::new(px(160.0), px(120.0)),
        ScaleFactor::ONE,
    );
    let _ = a11y_app.flush_window_layout(a11y_wid);
    host.sync_a11y(a11y_app.window_mut(a11y_wid).unwrap());
    host.set_cursor(Cursor::Grab);
    std::thread::sleep(Duration::from_millis(20));
    unsafe {
        let _ = SendMessageW(
            host_hwnd,
            WM_SETCURSOR,
            Some(WPARAM(0)),
            Some(LPARAM(HTCAPTION as isize)),
        );
    }
    host.set_cursor(Cursor::Pointer);
    unsafe {
        let _ = SendMessageW(host_hwnd, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(host_hwnd, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(host_hwnd, WM_KILLFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(host_hwnd, WM_KILLFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    std::thread::sleep(Duration::from_millis(20));
    unsafe {
        let _ = SendMessageW(
            host_hwnd,
            crate::platform::windows::window::WM_UI_SHUTDOWN,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while host.pump() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(host);
}

#[cfg(target_os = "windows")]
#[test]
fn win32_cursor_srgb_premul_and_deferred_destroy_after_set_cursor() {
    let _lock = HOOK_LOCK.lock();
    let src = [0u8, 0, 0, 0, 12, 34, 56, 255, 188, 188, 188, 128];
    let mut dst = [0u8; 12];
    linear_premul_rgba_to_srgb_premul_bgra(&src, &mut dst);
    assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
    assert_eq!(&dst[4..8], &[56, 34, 12, 255]);
    assert_eq!(dst[11], 128);
    assert!(dst[8] <= dst[11] && dst[9] <= dst[11] && dst[10] <= dst[11]);
    assert!((dst[8] as i32 - 128).abs() <= 2);

    let mut bank = Win32CursorBank::default();
    let _ = bank.resolve(Cursor::Grab, ScaleFactor::ONE);
    assert_eq!(bank.retired_count(), 0);
    let _ = bank.resolve(Cursor::Grab, ScaleFactor::new(1.5));
    assert_eq!(bank.retired_count(), 3);
    bank.apply(Cursor::Grab, ScaleFactor::new(1.5));
    assert_eq!(bank.retired_count(), 0);
}

#[cfg(target_os = "windows")]
#[test]
fn win32_event_handle_slot_synchronization_and_stale_wake_cleanup() {
    let _lock = HOOK_LOCK.lock();
    let ev = create_event(false).expect("create event");
    let slot = EventHandleSlot::new(ev);
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();

    let bridge = Win32SharedBridge::new(
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    bridge.update_refresh_rate(144.0);
    assert_eq!(bridge.refresh_rate_hz(), 144.0);
    bridge.update_refresh_rate(10.0);
    assert_eq!(bridge.refresh_rate_hz(), 60.0);
    bridge.update_refresh_rate(f64::NAN);
    assert_eq!(bridge.refresh_rate_hz(), 60.0);
    assert!(!bridge.has_pending_work(0));
    bridge.push_input(InputKind::PointerLeave);
    assert!(bridge.has_pending_work(0));
    let _ = bridge.drain_pending_inputs();
    assert!(bridge.has_pending_work(1));
    assert_eq!(resolve_monitor_refresh_rate(false, &[]), 60.0);

    let mut host = Win32Host::create(&test_config(true, true), false).expect("host wake test");
    let _ = host.drain_inputs();
    assert!(host.pump());

    let stale_loop = Win32EventLoop::new(Dispatcher::new()).expect("stale loop");
    signal_wake_handle(stale_loop.wake_event_raw());
    stale_loop.reset_wake();
    let t_reset = Instant::now();
    stale_loop.wait_for_events(Some(25.0));
    assert!(t_reset.elapsed() >= Duration::from_millis(12));
    drop(stale_loop);

    let disp = host.dispatcher();
    let t_idle = Instant::now();
    host.wait_for_next_frame(false, 25.0);
    assert!(t_idle.elapsed() >= Duration::from_millis(12));

    disp.post(|| {});
    let t_pending = Instant::now();
    host.wait_for_next_frame(false, 200.0);
    assert!(t_pending.elapsed() < Duration::from_millis(50));
    assert!(host.pump());
}

#[cfg(target_os = "windows")]
#[test]
fn win32_com_sta_guard_and_light_dark_erasebkgnd() {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetPixel, SelectObject,
    };

    let _lock = HOOK_LOCK.lock();
    std::thread::spawn(|| {
        let g1 = ComStaGuard::enter();
        assert!(g1.will_uninit());
        let g2 = ComStaGuard::enter();
        assert!(g2.will_uninit());
        let g3 = ComStaGuard::from_hresult(RPC_E_CHANGED_MODE);
        assert!(!g3.will_uninit());
        let g_ok = ComStaGuard::from_hresult(S_OK);
        assert!(g_ok.will_uninit());
        std::mem::forget(g_ok);
        let g_false = ComStaGuard::from_hresult(S_FALSE);
        assert!(g_false.will_uninit());
        std::mem::forget(g_false);
    })
    .join()
    .expect("com sta thread");

    let mut light_cfg = test_config(true, true);
    light_cfg.dark_mode = false;
    let mut win = Win32Window::create_hidden(&light_cfg, Dispatcher::new()).expect("light window");
    let hwnd = win.hwnd();
    let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
        unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
    };

    unsafe {
        let screen_dc = windows::Win32::Graphics::Gdi::GetDC(Some(hwnd));
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, 16, 16);
        let old = SelectObject(mem_dc, bmp.into());
        assert_eq!(
            send(WM_ERASEBKGND, WPARAM(mem_dc.0 as usize), LPARAM(0)),
            LRESULT(1)
        );
        assert_eq!(GetPixel(mem_dc, 4, 4).0, KYTRIX_CANVAS_LIGHT_BG_COLORREF);
        win.set_dark_mode(true);
        assert_eq!(
            send(WM_ERASEBKGND, WPARAM(mem_dc.0 as usize), LPARAM(0)),
            LRESULT(1)
        );
        assert_eq!(
            GetPixel(mem_dc, 4, 4).0,
            crate::platform::windows::window::KYTRIX_CANVAS_BG_COLORREF
        );
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(Some(hwnd), screen_dc);
    }
}

#[cfg(target_os = "windows")]
#[test]
fn win32_null_lparam_displaychange_restore_htmax_and_syskey() {
    let _lock = HOOK_LOCK.lock();
    RECORDED_SHOWS.lock().clear();
    let _show_guard = ShowWindowGuard(replace_show_window(record_show));

    let mut win =
        Win32Window::create_hidden(&test_config(true, true), Dispatcher::new()).expect("window");
    let hwnd = win.hwnd();
    let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
        unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
    };

    assert_eq!(
        unsafe { window_proc(hwnd, WM_NCCREATE, WPARAM(0), LPARAM(0)) },
        LRESULT(0)
    );
    assert_eq!(
        unsafe { window_proc(hwnd, WM_GETMINMAXINFO, WPARAM(0), LPARAM(0)) },
        LRESULT(0)
    );
    assert_eq!(
        unsafe { window_proc(hwnd, WM_DPICHANGED, WPARAM((120 << 16) | 120), LPARAM(0)) },
        LRESULT(0)
    );
    let _ = send(WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));

    real_show_window(hwnd, SW_MINIMIZE);
    assert!(win.is_minimized());
    real_show_window(hwnd, SW_RESTORE);
    assert!(!win.is_minimized());

    let _ = win.drain_inputs();
    let _ = send(
        WM_NCLBUTTONDOWN,
        WPARAM(HTMAXBUTTON as usize),
        pack_pt(300, 12),
    );
    let _ = send(
        WM_NCLBUTTONUP,
        WPARAM(HTMAXBUTTON as usize),
        pack_pt(300, 12),
    );
    let nc_evs = win.drain_inputs();
    assert!(nc_evs.iter().any(|e| matches!(
        e,
        InputKind::PointerDown {
            button: PointerButton::Primary,
            ..
        }
    )));
    assert!(nc_evs.iter().any(|e| matches!(
        e,
        InputKind::PointerUp {
            button: PointerButton::Primary,
            ..
        }
    )));

    let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(12, 12));
    let _ = send(WM_SYSKEYDOWN, WPARAM(VK_F4.0 as usize), LPARAM(1 << 29));
    let _ = send(WM_SYSKEYUP, WPARAM(VK_F4.0 as usize), LPARAM(1 << 29));
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
    assert!(win.close_requested());
    let close_evs = win.drain_inputs();
    assert!(
        close_evs
            .iter()
            .any(|e| matches!(e, InputKind::PointerMove { .. }))
    );
    assert!(
        close_evs
            .iter()
            .any(|e| matches!(e, InputKind::CloseRequested))
    );
}

#[cfg(target_os = "windows")]
#[test]
fn win32_ui_cmd_stops_cleanly_after_destroy() {
    let _lock = HOOK_LOCK.lock();
    fn destroy_on_show(hwnd: HWND, _cmd: SHOW_WINDOW_CMD) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    let _show_guard = ShowWindowGuard(replace_show_window(destroy_on_show));
    let mut cmd_host =
        Win32Host::create(&test_config(true, true), false).expect("host cmd destroy test");
    let cmd_hwnd = cmd_host.hwnd();
    cmd_host.minimize();
    cmd_host.set_title("After Destroy");
    let deadline = Instant::now() + Duration::from_secs(2);
    while cmd_host.pump() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!unsafe { IsWindow(Some(cmd_hwnd)).as_bool() });
    drop(cmd_host);
}
