use std::{
    cell::Cell,
    sync::Arc,
    time::{Duration, Instant},
};

use accesskit::{
    Action, ActionHandler, ActionRequest, Node, NodeId as AkNodeId, Role, TreeId, TreeInfo,
    TreeUpdate,
};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{
            E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
            WAIT_OBJECT_0, WPARAM,
        },
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
                GetPixel, ReleaseDC, SelectObject,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            Input::{
                Ime::{ATTR_CONVERTED, ATTR_TARGET_CONVERTED, GCS_COMPSTR, GCS_RESULTSTR, HIMC},
                KeyboardAndMouse::{ReleaseCapture, SetActiveWindow, VK_F4},
            },
            Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABS_AUTOHIDE},
            WindowsAndMessaging::*,
        },
    },
    core::{Error as WinError, PCWSTR},
};

use super::{
    a11y::QueuedActionHandler,
    chrome::{
        apply_autohide_taskbar_inset, compute_client_nchittest_code, flush_dwm_for_first_reveal,
        frame_thickness_y, handle_nccalcsize, handle_nchittest, noop_first_reveal_flush,
        replace_first_reveal_flush, resolve_autohide_edge, top_border_thickness_y,
    },
    cursor::{Win32CursorBank, build_argb_cursor, rgba_premul_to_bgra_premul},
    event_loop::{
        CompositorWaitResult, EventHandleSlot, Win32EventLoop, clamp_timer_due_100ns,
        classify_compositor_wait, compute_jit_sample_hold_ms, create_event, create_high_res_timer,
        signal_wake_handle,
    },
    ime::{
        build_ime_clauses, cancel_ime, compose_ime_events, decode_utf16_le_bytes,
        handle_ime_composition, query_imm_comp_string, read_comp_bytes, sync_ime_snapshot,
        utf16_unit_to_byte, with_imc,
    },
    perf::bench_modal_wm_size_nonblocking_us,
    stealth::Win32StealthGuard,
    window::{
        ComStaGuard, HwndCommand, KYTRIX_CANVAS_BG_COLORREF, KYTRIX_CANVAS_LIGHT_BG_COLORREF,
        WM_UI_CMD, WM_UI_SHUTDOWN, Win32Host, Win32SharedBridge, Win32Window,
        apply_dark_mode_update, client_logical_size, decode_utf16_unit, display_refresh_rate_hz,
        dpi_scale, map_vk_to_keycode, measure_nc_size_delta, modifiers_from_key_state,
        noop_reveal_window, pointer_btn, query_spi_u32, replace_reveal_window, replace_show_window,
        resolve_monitor_refresh_rate, set_compositor_clock_boost, stealth_show_window, to_wide,
        toggle_zoom, window_proc,
    },
    window_ffi::{
        default_create_config, noop_post_create, real_first_reveal_flush, real_reveal_window,
        real_show_window,
    },
};
use crate::{
    error::WindowError,
    types::{
        A11ySyncCallbacks, ChromeLayout, CursorBitmap, CursorKind, CursorRasterizer, Dispatcher,
        EditorImeSnapshot, Modifiers, PointF, PointerButton, RectF, ScrollDelta, ScrollPhase,
        SizeF, WindowConfig, WindowEvent,
    },
};

fn test_cfg(dark_mode: bool) -> WindowConfig {
    WindowConfig {
        title: String::from("Kytrix Win32 Test"),
        size: SizeF::new(320.0, 240.0),
        min_size: Some(SizeF::new(160.0, 120.0)),
        max_size: Some(SizeF::new(1600.0, 1200.0)),
        resizable: true,
        borderless_chrome: true,
        dark_mode,
    }
}

fn pack_pt(x: i32, y: i32) -> LPARAM {
    LPARAM(((x as u16) as isize) | (((y as u16) as isize) << 16))
}

static RECORDED_SHOWS: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());

fn record_show(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    RECORDED_SHOWS.lock().push((hwnd.0 as usize, cmd.0));
}

struct ShowWindowGuard(fn(HWND, SHOW_WINDOW_CMD));

impl Drop for ShowWindowGuard {
    fn drop(&mut self) {
        let _ = replace_show_window(self.0);
    }
}

fn mock_cursor_rasterizer() -> CursorRasterizer {
    Arc::new(|_kind, size_px| {
        let side = size_px.max(4);
        let px_count = side as usize * side as usize;
        let mut rgba = vec![0u8; px_count * 4];
        for chunk in rgba.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&[12, 34, 56, 255]);
        }
        Some(CursorBitmap {
            width: side,
            height: side,
            hotspot_x: side as f32 * 0.5,
            hotspot_y: side as f32 * 0.5,
            rgba_premul: rgba,
        })
    })
}

fn sample_tree_update() -> TreeUpdate {
    let root = AkNodeId(0);
    TreeUpdate {
        nodes: vec![(root, Node::new(Role::Window))],
        tree: Some(TreeInfo::new(root)),
        tree_id: TreeId::ROOT,
        focus: root,
    }
}

#[test]
fn win32_a11y_queued_action_handler() {
    let q = Arc::new(Mutex::new(Vec::new()));
    let mut qa = QueuedActionHandler::new(Arc::clone(&q), Dispatcher::new());
    qa.do_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: AkNodeId(1),
        data: None,
    });
    assert_eq!(q.lock().len(), 1);
}

#[test]
fn win32_chrome_insets_autohide_and_nchittest() {
    let _ = (frame_thickness_y(0), top_border_thickness_y(0));
    let mut r_inset = RECT {
        left: 0,
        top: 0,
        right: 100,
        bottom: 100,
    };
    for e in [
        Some(ABE_TOP),
        Some(ABE_LEFT),
        Some(ABE_RIGHT),
        Some(ABE_BOTTOM),
        None,
    ] {
        apply_autohide_taskbar_inset(&mut r_inset, e);
    }
    assert_eq!(resolve_autohide_edge(0, true, true, true, ABE_TOP), None);
    assert_eq!(
        resolve_autohide_edge(ABS_AUTOHIDE as usize, true, true, true, ABE_TOP),
        Some(ABE_TOP)
    );
    assert_eq!(
        resolve_autohide_edge(ABS_AUTOHIDE as usize, true, true, false, ABE_TOP),
        Some(ABE_BOTTOM)
    );
    assert_eq!(
        resolve_autohide_edge(ABS_AUTOHIDE as usize, true, false, true, ABE_TOP),
        None
    );

    let cl = ChromeLayout {
        titlebar_height: 32,
        resize_border: 8,
        maximize_button_rect: Some([80, 0, 20, 20]),
        drag_rects: vec![[0, 0, 60, 32]],
    };
    let cl_bar = ChromeLayout {
        titlebar_height: 32,
        resize_border: 8,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    };
    let cr = RECT {
        left: 0,
        top: 0,
        right: 200,
        bottom: 200,
    };
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 85, y: 5 }, false, &cl),
        HTMAXBUTTON
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 2, y: 2 }, false, &cl),
        HTTOPLEFT
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 198, y: 2 }, false, &cl),
        HTTOPRIGHT
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 50, y: 2 }, false, &cl),
        HTTOP
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 30, y: 16 }, false, &cl),
        HTCAPTION
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 30, y: 16 }, true, &cl_bar),
        HTCAPTION
    );
    assert_eq!(
        compute_client_nchittest_code(cr, POINT { x: 30, y: 100 }, true, &cl),
        HTCLIENT
    );
}

#[test]
fn win32_cursor_bank_color_conversion_and_retirement() {
    let src = [0u8, 0, 0, 0, 12, 34, 56, 255, 188, 188, 188, 128];
    let mut dst = [0u8; 12];
    rgba_premul_to_bgra_premul(&src, &mut dst);
    assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
    assert_eq!(&dst[4..8], &[56, 34, 12, 255]);
    assert_eq!(&dst[8..12], &[188, 188, 188, 128]);

    let invalid_bmp = CursorBitmap {
        width: 0,
        height: 4,
        hotspot_x: 0.0,
        hotspot_y: 0.0,
        rgba_premul: Vec::new(),
    };
    assert!(build_argb_cursor(&invalid_bmp).is_invalid());

    let mut fallback_bank = Win32CursorBank::default();
    assert!(!fallback_bank.resolve(CursorKind::Grab, 1.0).is_invalid());
    assert!(
        !fallback_bank
            .resolve(CursorKind::Grabbing, 1.0)
            .is_invalid()
    );
    assert!(
        !fallback_bank
            .resolve(CursorKind::RowResize, 1.0)
            .is_invalid()
    );

    let mut bank = Win32CursorBank::new(Some(mock_cursor_rasterizer()));
    bank.apply(CursorKind::Default, 1.0);
    bank.apply(CursorKind::Default, 1.0);
    bank.apply(CursorKind::Pointer, 1.0);
    let _ = bank.resolve(CursorKind::Grab, 1.0);
    assert_eq!(bank.retired_count(), 0);
    let _ = bank.resolve(CursorKind::Grabbing, 1.0);
    let _ = bank.resolve(CursorKind::RowResize, 1.0);
    let _ = bank.resolve(CursorKind::Grab, 1.5);
    assert_eq!(bank.retired_count(), 3);
    bank.apply(CursorKind::Grab, 1.5);
    assert_eq!(bank.retired_count(), 0);
}

#[test]
fn win32_event_loop_wait_classification_timer_and_wake() {
    let _stealth = Win32StealthGuard::enter();
    let _nested = Win32StealthGuard::enter();
    set_compositor_clock_boost(false);

    let _ = (
        classify_compositor_wait(WAIT_OBJECT_0.0),
        classify_compositor_wait(WAIT_OBJECT_0.0 + 1),
        classify_compositor_wait(0x102),
        classify_compositor_wait(u32::MAX),
        clamp_timer_due_100ns(f64::NAN),
        clamp_timer_due_100ns(2.0),
    );
    let modal_hold_60 = compute_jit_sample_hold_ms(60.0, 1.5, 0.2, true, false);
    assert!(modal_hold_60 > 8.0 && modal_hold_60 <= 12.1);
    let modal_hold_144 = compute_jit_sample_hold_ms(144.0, 1.5, 0.2, true, false);
    assert!(modal_hold_144 > 2.0 && modal_hold_144 < 5.5);
    assert_eq!(compute_jit_sample_hold_ms(60.0, 1.5, 0.2, true, true), 0.0);
    assert_eq!(compute_jit_sample_hold_ms(0.0, 1.5, 0.2, false, false), 0.0);
    assert_eq!(
        compute_jit_sample_hold_ms(f64::NAN, 1.5, 0.2, false, false),
        0.0
    );
    assert_eq!(
        compute_jit_sample_hold_ms(60.0, 20.0, 0.0, true, false),
        0.0
    );
    let _ = (
        compute_jit_sample_hold_ms(60.0, 1.0, 0.0, true, false),
        compute_jit_sample_hold_ms(60.0, 50.0, 0.0, false, false),
        compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, false),
    );

    signal_wake_handle(0);
    let empty_slot = EventHandleSlot::empty();
    empty_slot.signal();
    empty_slot.reset();
    empty_slot.invalidate_and_close();

    let ev = create_event(false).expect("create event");
    let slot = EventHandleSlot::new(ev);
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();

    for fail_at in 0..3usize {
        let mut ev_calls = 0usize;
        assert!(
            Win32EventLoop::new_with(
                Dispatcher::new(),
                &mut || {
                    if fail_at == 0 {
                        Err(WinError::from(E_FAIL))
                    } else {
                        create_high_res_timer()
                    }
                },
                &mut |manual| {
                    ev_calls += 1;
                    if ev_calls == fail_at {
                        Err(WinError::from(E_FAIL))
                    } else {
                        create_event(manual)
                    }
                },
            )
            .is_err()
        );
    }

    let el = Win32EventLoop::new(Dispatcher::new()).expect("el");
    signal_wake_handle(el.wake_event_raw());
    el.wait_for_events(None);
    el.wait_for_events(Some(1.0));
    el.wait_for_next_frame_with(true, 1.0, &mut |_| CompositorWaitResult::Unavailable);
    el.wait_for_next_frame_with(false, 1.0, &mut |_| CompositorWaitResult::Timeout);
    el.hold_high_res_ms(0.0);
    el.hold_high_res_ms(1.0);

    let stale_loop = Win32EventLoop::new(Dispatcher::new()).expect("stale loop");
    let _ = stale_loop.close_event_raw();
    signal_wake_handle(stale_loop.wake_event_raw());
    stale_loop.reset_wake();
    let t_reset = Instant::now();
    stale_loop.wait_for_events(Some(25.0));
    assert!(t_reset.elapsed() >= Duration::from_millis(12));
    drop(stale_loop);

    let mut host = Win32Host::create(&test_cfg(true), false).expect("host wake test");
    let disp = host.dispatcher();
    let t_idle = Instant::now();
    host.wait_for_next_frame(false, 25.0);
    assert!(t_idle.elapsed() >= Duration::from_millis(12));

    disp.post(|| {});
    let t_pending = Instant::now();
    host.wait_for_next_frame(false, 200.0);
    assert!(t_pending.elapsed() < Duration::from_millis(50));
}

#[test]
fn win32_ime_composition_clauses_and_snapshot_sync() {
    let _stealth = Win32StealthGuard::enter();

    assert!(with_imc(HWND::default(), |_| ()).is_none());
    cancel_ime(HWND::default());
    assert!(read_comp_bytes(&mut |_| 0).is_empty());
    assert_eq!(
        read_comp_bytes(&mut |b| match b {
            None => 2,
            Some(sl) => {
                sl.copy_from_slice(&[0x41, 0x00]);
                2
            }
        }),
        vec![0x41, 0x00]
    );
    assert_eq!(decode_utf16_le_bytes(&[]), None);
    assert_eq!(decode_utf16_le_bytes(&[0x41, 0x00]).as_deref(), Some("A"));
    assert_eq!(
        build_ime_clauses(
            "aabb",
            &[
                ATTR_TARGET_CONVERTED as u8,
                ATTR_TARGET_CONVERTED as u8,
                ATTR_CONVERTED as u8,
                0,
            ],
        )
        .len(),
        3
    );
    assert_eq!(utf16_unit_to_byte("三沙😀ab", 3), 10);
    assert_eq!(utf16_unit_to_byte("ab", 5), 2);
    let mut ime_out = Vec::new();
    compose_ime_events(0, None, None, 0, &[], &mut ime_out);
    assert!(ime_out.is_empty());
    compose_ime_events(
        GCS_RESULTSTR.0 | GCS_COMPSTR.0,
        Some("ok".into()),
        Some("xy".into()),
        1,
        &[ATTR_TARGET_CONVERTED as u8, 0],
        &mut ime_out,
    );
    assert_eq!(ime_out.len(), 2);

    let cfg = test_cfg(true);
    let bridge = Arc::new(Win32SharedBridge::new(
        cfg.size,
        1.0,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    ));
    let win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), bridge, None, false).expect("win");
    let hwnd = win.hwnd();
    let mut dummy_ime = [0u8; 4];
    assert_eq!(
        query_imm_comp_string(HIMC::default(), GCS_COMPSTR, Some(&mut dummy_ime)),
        0
    );
    let _ = with_imc(hwnd, |himc| {
        let _ = query_imm_comp_string(himc, GCS_COMPSTR, None);
    });
    let (mut ime_act, mut ime_ed) = (false, None);
    let snap = EditorImeSnapshot {
        editor_id: 9,
        text: "abc".into(),
        caret_rect: RectF::new(2.0, 3.0, 1.5, 14.0),
    };
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, Some(&snap), 1.0);
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, Some(&snap), 1.0);
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, None, 1.0);
    assert!(!ime_act);
}

#[test]
fn win32_shared_bridge_refresh_rate_and_input_coalescing() {
    let bridge = Win32SharedBridge::new(
        SizeF::new(100.0, 100.0),
        1.0,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    bridge.post_command(HWND::default(), HwndCommand::SetDarkMode(true));
    let mut dark_flag = false;
    apply_dark_mode_update(&bridge, &mut dark_flag, true);
    apply_dark_mode_update(&bridge, &mut dark_flag, false);
    bridge.enter_modal_loop();
    bridge.exit_modal_loop();
    bridge.exit_modal_loop();
    bridge.extend_inputs(Vec::new());
    bridge.extend_inputs(vec![WindowEvent::PointerLeave]);
    bridge.push_input(WindowEvent::PointerMove {
        position: PointF::ZERO,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(WindowEvent::PointerMove {
        position: PointF::new(5.0, 5.0),
        modifiers: Modifiers::empty(),
    });
    for d in [
        ScrollDelta::Pixels(PointF::new(1.0, 2.0)),
        ScrollDelta::Pixels(PointF::new(3.0, 4.0)),
        ScrollDelta::Lines { x: 1.0, y: 1.0 },
        ScrollDelta::Lines { x: 2.0, y: 2.0 },
        ScrollDelta::Pages { x: 1.0, y: 1.0 },
        ScrollDelta::Pages { x: 1.0, y: 1.0 },
        ScrollDelta::Pixels(PointF::ZERO),
    ] {
        bridge.push_input(WindowEvent::Scroll {
            position: PointF::ZERO,
            delta: d,
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        });
    }

    bridge.update_refresh_rate(144.0);
    assert_eq!(bridge.refresh_rate_hz(), 144.0);
    bridge.update_refresh_rate(10.0);
    assert_eq!(bridge.refresh_rate_hz(), 60.0);
    bridge.update_refresh_rate(f64::NAN);
    assert_eq!(bridge.refresh_rate_hz(), 60.0);
    let _ = bridge.drain_pending_inputs();
    assert!(!bridge.has_pending_work(0));
    bridge.push_input(WindowEvent::PointerLeave);
    assert!(bridge.has_pending_work(0));
    let _ = bridge.drain_pending_inputs();
    assert!(bridge.has_pending_work(1));
    assert_eq!(resolve_monitor_refresh_rate(false, &[]), 60.0);

    let _ = (
        modifiers_from_key_state(&mut |_| true),
        pointer_btn(WM_LBUTTONDOWN, WPARAM(0)),
        pointer_btn(WM_RBUTTONDOWN, WPARAM(0)),
        pointer_btn(WM_MBUTTONDOWN, WPARAM(0)),
        pointer_btn(WM_XBUTTONDOWN, WPARAM(1 << 16)),
        pointer_btn(WM_XBUTTONDOWN, WPARAM(2 << 16)),
        pointer_btn(WM_XBUTTONDOWN, WPARAM(3 << 16)),
        decode_utf16_unit(&mut None, 0xD83D),
        decode_utf16_unit(&mut Some(0xD83D), 0xDE00),
        decode_utf16_unit(&mut None, b'A' as u16),
    );
    for vk in [0x41u16, 0x30, 0x70, 0x0D, 0xFF] {
        let _ = map_vk_to_keycode(vk);
    }

    assert!(
        Win32Window::create_with_class_and_bridge(
            &WindowConfig::default(),
            Dispatcher::new(),
            Arc::new(bridge),
            None,
            false,
            false,
            Default::default(),
            &to_wide("__kytrix_missing_class__"),
        )
        .is_err()
    );

    let _ = (
        measure_nc_size_delta(HWND::default()),
        client_logical_size(HWND::default(), SizeF::new(10.0, 10.0)),
        display_refresh_rate_hz(PCWSTR::null(), 9999),
        query_spi_u32(SYSTEM_PARAMETERS_INFO_ACTION(0xFFFF), 42),
        dpi_scale(HWND::default()),
    );
}

#[test]
fn win32_window_proc_messages_destroy_and_com_sta_guard() {
    let _stealth = Win32StealthGuard::enter();
    let _ = default_create_config();
    noop_post_create(HWND::default());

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

    let cfg = test_cfg(true);
    let mut err_el = |_: Dispatcher| Err(WindowError::Init("el".into()));
    let err_wc = |_: &WindowConfig,
                  _: Dispatcher,
                  _: Arc<Win32SharedBridge>,
                  _: Option<CursorRasterizer>,
                  _: bool| Err(WindowError::WindowCreate("fail".into()));
    assert!(Win32Host::create_with(&cfg, false, None, &mut err_el, err_wc).is_err());
    assert!(Win32Host::create_with(&cfg, false, None, &mut Win32EventLoop::new, err_wc).is_err());

    let cur_bridge = Arc::new(Win32SharedBridge::new(
        cfg.size,
        1.0,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    ));
    cur_bridge.post_command(HWND(0x1234usize as _), HwndCommand::SetDarkMode(true));
    let drop_plain = Win32Window::create_for_host(
        &cfg,
        Dispatcher::new(),
        Arc::clone(&cur_bridge),
        None,
        false,
    )
    .expect("drop_plain");
    drop(drop_plain);
    let drop_win = Win32Window::create_for_host(
        &cfg,
        Dispatcher::new(),
        Arc::clone(&cur_bridge),
        None,
        false,
    )
    .expect("drop_win");
    unsafe {
        let _ = window_proc(drop_win.hwnd(), WM_ENTERSIZEMOVE, WPARAM(0), LPARAM(0));
    }
    drop(drop_win);

    let hinst_nq = unsafe { GetModuleHandleW(None).expect("hinst_nq") };
    let nq_win = Win32Window::create_with_class_and_bridge(
        &cfg,
        Dispatcher::new(),
        Arc::clone(&cur_bridge),
        None,
        false,
        false,
        hinst_nq,
        &to_wide("KytrixWindowClass"),
    )
    .expect("nq_win");
    unsafe {
        let _ = DestroyWindow(nq_win.hwnd());
    }
    drop(nq_win);

    let quit_win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), None, true)
            .expect("quit_win");
    let quit_hwnd = quit_win.hwnd();
    unsafe {
        let _ = DestroyWindow(quit_hwnd);
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
    }
    drop(quit_win);

    let cur_win = Win32Window::create_for_host(
        &cfg,
        Dispatcher::new(),
        Arc::clone(&cur_bridge),
        Some(mock_cursor_rasterizer()),
        false,
    )
    .expect("cur_win");
    let cur_hwnd = cur_win.hwnd();
    cur_bridge.push_input(WindowEvent::WindowScaleChanged { scale: 1.5 });
    unsafe {
        let wp_call = |h: HWND, m: u32, w: usize, l: isize| {
            let _ = window_proc(h, m, WPARAM(w), LPARAM(l));
        };
        wp_call(HWND::default(), WM_ERASEBKGND, 0, 0);
        wp_call(HWND::default(), WM_NCDESTROY, 0, 0);
        let cs_null = CREATESTRUCTW::default();
        wp_call(cur_hwnd, WM_NCCREATE, 0, &raw const cs_null as isize);
        let cs_ptr = CREATESTRUCTW {
            lpCreateParams: std::ptr::null_mut(),
            ..Default::default()
        };
        wp_call(cur_hwnd, WM_NCCREATE, 0, &raw const cs_ptr as isize);
        wp_call(cur_hwnd, WM_ERASEBKGND, 0, 0);
        let hdc = GetDC(Some(cur_hwnd));
        wp_call(cur_hwnd, WM_ERASEBKGND, hdc.0 as usize, 0);
        let _ = ReleaseDC(Some(cur_hwnd), hdc);
        wp_call(cur_hwnd, WM_GETOBJECT, 0, OBJID_CLIENT.0 as isize);
        wp_call(cur_hwnd, WM_NCHITTEST, 0, 0);
        let mut wr_cur = RECT::default();
        let _ = GetWindowRect(cur_hwnd, &mut wr_cur);
        let cur_pt = (((wr_cur.top + 40) & 0xFFFF) << 16) | ((wr_cur.left + 40) & 0xFFFF);
        wp_call(cur_hwnd, WM_NCHITTEST, 0, cur_pt as isize);
        cur_bridge.post_command(cur_hwnd, HwndCommand::SetCursor(CursorKind::Grab));
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, Some(cur_hwnd), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        wp_call(cur_hwnd, WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_MOUSELEAVE, 0, 0);
        wp_call(cur_hwnd, WM_NCMOUSEMOVE, HTCLIENT as usize, 0);
        wp_call(cur_hwnd, WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCLBUTTONUP, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCLBUTTONUP, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCMOUSELEAVE, 0, 0);
        wp_call(cur_hwnd, WM_MOUSEMOVE, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_MOUSEMOVE, 0, (12 << 16) | 12);
        wp_call(cur_hwnd, WM_MOUSELEAVE, 0, 0);
        wp_call(cur_hwnd, WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_LBUTTONUP, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_RBUTTONDOWN, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_RBUTTONUP, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_CAPTURECHANGED, 0, 0);
        let dpr_rc = RECT {
            left: -30000,
            top: -30000,
            right: -29760,
            bottom: -29800,
        };
        wp_call(cur_hwnd, WM_DPICHANGED, 0, &raw const dpr_rc as isize);
        wp_call(cur_hwnd, WM_DPICHANGED, 120, &raw const dpr_rc as isize);
        wp_call(cur_hwnd, WM_DPICHANGED, 96, &raw const dpr_rc as isize);
        toggle_zoom(cur_hwnd);
        let cur_style = GetWindowLongPtrW(cur_hwnd, GWL_STYLE);
        let _ = SetWindowLongPtrW(cur_hwnd, GWL_STYLE, cur_style | WS_MAXIMIZE.0 as isize);
        wp_call(cur_hwnd, WM_DPICHANGED, 120, &raw const dpr_rc as isize);
        toggle_zoom(cur_hwnd);
        let _ = SetWindowLongPtrW(cur_hwnd, GWL_STYLE, cur_style);
        wp_call(cur_hwnd, WM_SETTINGCHANGE, 0, 0);
        wp_call(cur_hwnd, WM_ENTERSIZEMOVE, 0, 0);
        wp_call(cur_hwnd, WM_CLOSE, 0, 0);
        wp_call(cur_hwnd, WM_UI_SHUTDOWN, 0, 0);
        let _ = DestroyWindow(cur_hwnd);
    }
}

#[test]
fn win32_host_methods_a11y_sync_ime_and_chrome() {
    let _stealth = Win32StealthGuard::enter();
    let cfg = test_cfg(true);
    let cl = ChromeLayout {
        titlebar_height: 32,
        resize_border: 8,
        maximize_button_rect: Some([80, 0, 20, 20]),
        drag_rects: vec![[0, 0, 60, 32]],
    };

    let mut host = Win32Host::create_with_rasterizer(&cfg, false, Some(mock_cursor_rasterizer()))
        .expect("host");
    let surf = host.surface_handle();
    assert_eq!(surf.hwnd, host.hwnd().0 as isize);
    (surf.flush_first_reveal)();
    assert!(!host.uses_macos_chrome());
    assert_eq!(host.macos_traffic_light_inset(), 0.0);
    assert!(!host.is_maximized());
    assert!(!host.is_minimized());
    assert!(!host.close_requested());
    assert!(host.refresh_rate_hz() >= 24.0);
    let _ = host.size();
    let _ = host.scale_factor();
    host.hold_before_input_sample(1.0, false);
    host.wait_for_next_frame(true, 1.0);
    host.hold_before_input_sample(1.0, false);
    assert!(
        host.pump_with_modal_step::<()>(&mut |_| Ok(()))
            .expect("modal step")
    );

    host.bridge()
        .push_input(WindowEvent::WindowScaleChanged { scale: 1.5 });
    unsafe {
        let dpr_h = RECT {
            left: -30000,
            top: -30000,
            right: -29840,
            bottom: -29880,
        };
        let _ = SendMessageW(
            host.hwnd(),
            WM_DPICHANGED,
            Some(WPARAM(144)),
            Some(LPARAM(&raw const dpr_h as isize)),
        );
    }
    let _ = host.pump();
    let _ = host.drain_inputs();
    unsafe {
        let _ = SendMessageW(
            host.hwnd(),
            WM_SIZE,
            Some(WPARAM(SIZE_RESTORED as usize)),
            Some(LPARAM((140 << 16) | 180)),
        );
    }
    let _ = host.drain_inputs();
    host.set_title("x");
    host.set_dark_mode(true);
    host.set_chrome_layout(cl.clone());
    host.minimize();
    host.toggle_maximize();

    let snap = EditorImeSnapshot {
        editor_id: 7,
        text: "hi".into(),
        caret_rect: RectF::new(1.0, 1.0, 1.5, 14.0),
    };
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(None);

    let a11y_active = Cell::new(false);
    let activate_count = Cell::new(0usize);
    let deactivate_count = Cell::new(0usize);
    let build_count = Cell::new(0usize);
    host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || a11y_active.get(),
        activate: &mut || {
            a11y_active.set(true);
            activate_count.set(activate_count.get() + 1);
        },
        deactivate: &mut || {
            a11y_active.set(false);
            deactivate_count.set(deactivate_count.get() + 1);
        },
        build_update: &mut || {
            build_count.set(build_count.get() + 1);
            Some(sample_tree_update())
        },
    });
    assert_eq!(activate_count.get(), 0);
    host.bridge().set_a11y_activated(true);
    host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || a11y_active.get(),
        activate: &mut || {
            a11y_active.set(true);
            activate_count.set(activate_count.get() + 1);
        },
        deactivate: &mut || {
            a11y_active.set(false);
            deactivate_count.set(deactivate_count.get() + 1);
        },
        build_update: &mut || {
            build_count.set(build_count.get() + 1);
            Some(sample_tree_update())
        },
    });
    assert_eq!(activate_count.get(), 1);
    assert_eq!(build_count.get(), 1);
    assert_eq!(deactivate_count.get(), 0);
    let _ = host.drain_a11y_actions();

    let hwnd = host.hwnd();
    let _ = with_imc(hwnd, |himc| {
        let _ = query_imm_comp_string(himc, GCS_COMPSTR, None);
    });
    let mut ime_evs = Vec::new();
    handle_ime_composition(hwnd, LPARAM(GCS_RESULTSTR.0 as isize), &mut ime_evs);
    handle_ime_composition(hwnd, LPARAM(GCS_COMPSTR.0 as isize), &mut ime_evs);

    let _ = handle_nccalcsize(hwnd, WPARAM(0), LPARAM(0));
    let mut ncr = RECT {
        left: 0,
        top: 0,
        right: 200,
        bottom: 200,
    };
    let _ = handle_nccalcsize(hwnd, WPARAM(0), LPARAM(&raw mut ncr as isize));
    unsafe {
        let old_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, old_style | WS_MAXIMIZE.0 as isize);
        let _ = handle_nccalcsize(hwnd, WPARAM(0), LPARAM(&raw mut ncr as isize));
        let mut nccp = NCCALCSIZE_PARAMS::default();
        let _ = handle_nccalcsize(hwnd, WPARAM(1), LPARAM(&raw mut nccp as isize));
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, old_style);
        let old_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            old_ex | (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0 as isize,
        );
        let _ =
            SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 0, LWA_ALPHA);
        let _ = SetWindowPos(
            hwnd,
            None,
            -30000,
            -30000,
            100,
            100,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let mut wr = RECT::default();
        let _ = GetWindowRect(hwnd, &mut wr);
        let lp_pt = (((wr.top + 50) & 0xFFFF) << 16) | ((wr.left + 50) & 0xFFFF);
        let _ = handle_nchittest(hwnd, LPARAM(lp_pt as isize), &cl);
        let _ = ShowWindow(hwnd, SW_HIDE);
        toggle_zoom(hwnd);
        toggle_zoom(hwnd);
        let _ = ShowWindow(hwnd, SW_HIDE);

        let send = |m: u32, w: usize, l: isize| {
            let _ = SendMessageW(hwnd, m, Some(WPARAM(w)), Some(LPARAM(l)));
        };
        let cs_null = CREATESTRUCTW::default();
        send(WM_NCCREATE, 0, &raw const cs_null as isize);
        send(WM_ERASEBKGND, 0, 0);
        let hdc = GetDC(Some(hwnd));
        send(WM_ERASEBKGND, hdc.0 as usize, 0);
        let _ = ReleaseDC(Some(hwnd), hdc);
        send(WM_GETOBJECT, 0, OBJID_CLIENT.0 as isize);
        host.sync_a11y(A11ySyncCallbacks {
            is_active: &mut || a11y_active.get(),
            activate: &mut || a11y_active.set(true),
            deactivate: &mut || a11y_active.set(false),
            build_update: &mut || Some(sample_tree_update()),
        });
        send(WM_UI_CMD, 0, 0);
        send(WM_NCHITTEST, 0, 0);
        send(WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
        send(WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
        send(WM_NCMOUSEMOVE, HTCLIENT as usize, 0);
        send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, 0);
        send(WM_NCLBUTTONUP, HTMAXBUTTON as usize, 0);
        let _ = ShowWindow(hwnd, SW_HIDE);
        send(WM_NCMOUSELEAVE, 0, 0);
        send(WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        send(WM_CAPTURECHANGED, 0, 0);
        send(WM_ENTERSIZEMOVE, 0, 0);
        send(WM_ENTERMENULOOP, 0, 0);
        send(WM_EXITSIZEMOVE, 0, 0);
        send(WM_EXITMENULOOP, 0, 0);
        let wp = WINDOWPOS {
            hwnd,
            hwndInsertAfter: HWND::default(),
            x: 0,
            y: 0,
            cx: 120,
            cy: 120,
            flags: SWP_NOACTIVATE | SWP_NOZORDER,
        };
        send(WM_WINDOWPOSCHANGED, 0, &raw const wp as isize);
        let mut mmi = MINMAXINFO::default();
        send(WM_GETMINMAXINFO, 0, &raw mut mmi as isize);
        send(WM_SETCURSOR, 0, HTCLIENT as isize);
        send(WM_SETCURSOR, 0, HTCAPTION as isize);
        host.set_cursor(CursorKind::Grab);
        send(WM_SETCURSOR, 0, HTCLIENT as isize);
        let dpr_rc = RECT {
            left: -30000,
            top: -30000,
            right: -29760,
            bottom: -29800,
        };
        send(WM_DPICHANGED, 120, &raw const dpr_rc as isize);
        send(WM_SIZE, SIZE_MINIMIZED as usize, 0);
        send(WM_SIZE, SIZE_RESTORED as usize, (120 << 16) | 120);
        send(WM_SETFOCUS, 0, 0);
        send(WM_KILLFOCUS, 0, 0);
        send(WM_SETTINGCHANGE, 0, 0);
        send(WM_MOUSEMOVE, 0, (10 << 16) | 10);
        send(WM_MOUSEMOVE, 0, (12 << 16) | 12);
        send(WM_MOUSELEAVE, 0, 0);
        send(WM_LBUTTONUP, 0, (10 << 16) | 10);
        send(WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        send(WM_RBUTTONDOWN, 0, (10 << 16) | 10);
        send(WM_RBUTTONUP, 0, (10 << 16) | 10);
        send(WM_LBUTTONUP, 0, (10 << 16) | 10);
        send(WM_MOUSEWHEEL, 0, (10 << 16) | 10);
        send(WM_MOUSEWHEEL, 120 << 16, (10 << 16) | 10);
        send(WM_MOUSEHWHEEL, 120 << 16, (10 << 16) | 10);
        send(WM_KEYDOWN, 0xE5, 0);
        send(WM_KEYDOWN, 0x0D, 0);
        send(WM_KEYUP, 0x0D, 0);
        send(WM_CHAR, 0xD83D, 0);
        send(WM_CHAR, 0xDE00, 0);
        send(WM_CHAR, b'a' as usize, 0);
        send(WM_IME_STARTCOMPOSITION, 0, 0);
        send(WM_IME_COMPOSITION, 0, GCS_COMPSTR.0 as isize);
        send(WM_IME_ENDCOMPOSITION, 0, 0);
        send(WM_CLOSE, 0, 0);
        send(WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        send(WM_UI_SHUTDOWN, 0, 0);
    }
    host.close();
}

#[test]
fn win32_light_dark_erasebkgnd_and_show_window_lifecycle() {
    let _stealth = Win32StealthGuard::enter();

    let mut light_win =
        Win32Window::create_hidden(&test_cfg(false), Dispatcher::new()).expect("light");
    let light_hwnd = light_win.hwnd();
    unsafe {
        let screen_dc = GetDC(Some(light_hwnd));
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, 16, 16);
        let old = SelectObject(mem_dc, bmp.into());
        assert_eq!(
            SendMessageW(
                light_hwnd,
                WM_ERASEBKGND,
                Some(WPARAM(mem_dc.0 as usize)),
                Some(LPARAM(0)),
            ),
            LRESULT(1)
        );
        assert_eq!(GetPixel(mem_dc, 4, 4).0, KYTRIX_CANVAS_LIGHT_BG_COLORREF);
        light_win.set_dark_mode(true);
        assert_eq!(
            SendMessageW(
                light_hwnd,
                WM_ERASEBKGND,
                Some(WPARAM(mem_dc.0 as usize)),
                Some(LPARAM(0)),
            ),
            LRESULT(1)
        );
        assert_eq!(GetPixel(mem_dc, 4, 4).0, KYTRIX_CANVAS_BG_COLORREF);
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(Some(light_hwnd), screen_dc);
    }
    drop(light_win);

    {
        RECORDED_SHOWS.lock().clear();
        let _show_guard = ShowWindowGuard(replace_show_window(record_show));
        let mut win = Win32Window::create_hidden(&test_cfg(true), Dispatcher::new()).expect("win");
        let hwnd = win.hwnd();
        win.minimize();
        assert!(!RECORDED_SHOWS.lock().is_empty());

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
        let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
            unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
        };
        let _ = send(WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));

        real_show_window(hwnd, SW_SHOWMINNOACTIVE);
        assert!(win.is_minimized());
        real_show_window(hwnd, SW_SHOWNOACTIVATE);
        assert!(!win.is_minimized());

        RECORDED_SHOWS.lock().clear();
        let _ = win.drain_inputs();
        let _ = send(
            WM_NCMOUSEMOVE,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(
            WM_NCLBUTTONDOWN,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));
        let down_evs = win.drain_inputs();
        assert!(down_evs.iter().any(|e| matches!(
            e,
            WindowEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(
            !down_evs
                .iter()
                .any(|e| matches!(e, WindowEvent::PointerLeave))
        );
        let _ = send(
            WM_NCLBUTTONUP,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let up_evs = win.drain_inputs();
        assert!(up_evs.iter().any(|e| matches!(
            e,
            WindowEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(RECORDED_SHOWS.lock().is_empty());

        let _ = send(
            WM_NCLBUTTONDBLCLK,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_LBUTTONUP, WPARAM(0), pack_pt(300, 12));
        let dbl_evs = win.drain_inputs();
        assert!(dbl_evs.iter().any(|e| matches!(
            e,
            WindowEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(dbl_evs.iter().any(|e| matches!(
            e,
            WindowEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(RECORDED_SHOWS.lock().is_empty());

        let _ = send(
            WM_NCLBUTTONDOWN,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_CAPTURECHANGED, WPARAM(0), LPARAM(0));
        unsafe {
            let _ = ReleaseCapture();
        }
        assert!(
            win.drain_inputs()
                .iter()
                .any(|e| matches!(e, WindowEvent::PointerCancel))
        );

        let _ = send(
            WM_NCMOUSEMOVE,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));
        assert!(
            win.drain_inputs()
                .iter()
                .any(|e| matches!(e, WindowEvent::PointerLeave))
        );

        let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(12, 12));
        unsafe {
            let _ = SetActiveWindow(hwnd);
        }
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
                .any(|e| matches!(e, WindowEvent::PointerMove { .. }))
        );
        assert!(
            close_evs
                .iter()
                .any(|e| matches!(e, WindowEvent::CloseRequested))
        );
    }

    {
        fn destroy_on_show(hwnd: HWND, _cmd: SHOW_WINDOW_CMD) {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        let _show_guard = ShowWindowGuard(replace_show_window(destroy_on_show));
        let mut cmd_host =
            Win32Host::create(&test_cfg(true), false).expect("host cmd destroy test");
        let cmd_hwnd = cmd_host.hwnd();
        cmd_host.minimize();
        cmd_host.set_title("After Destroy");
        let deadline = Instant::now() + Duration::from_secs(2);
        while cmd_host.pump() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!unsafe { IsWindow(Some(cmd_hwnd)).as_bool() });
    }
}

#[test]
fn win32_a11y_lazy_init_stealth_cloak_and_modal_perf() {
    let _stealth = Win32StealthGuard::enter();

    let prev_flush = replace_first_reveal_flush(real_first_reveal_flush);
    real_first_reveal_flush();
    flush_dwm_for_first_reveal();
    noop_first_reveal_flush();
    let _ = replace_first_reveal_flush(prev_flush);

    let cfg = test_cfg(true);
    let win_a11y = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("a11y win");
    let hwnd_a11y = win_a11y.hwnd();
    assert!(!win_a11y.is_a11y_initialized());
    unsafe {
        let _ = SendMessageW(hwnd_a11y, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = SendMessageW(hwnd_a11y, WM_KILLFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    assert!(!win_a11y.is_a11y_initialized());
    unsafe {
        let _ = SendMessageW(
            hwnd_a11y,
            WM_GETOBJECT,
            Some(WPARAM(0)),
            Some(LPARAM(-25isize)),
        );
    }
    assert!(win_a11y.is_a11y_initialized());
    let prev_rev = replace_reveal_window(real_reveal_window);
    real_reveal_window(hwnd_a11y);
    noop_reveal_window(hwnd_a11y);
    let _ = replace_reveal_window(prev_rev);
    drop(win_a11y);

    let mut live_host = Win32Host::create(&cfg, true).expect("stealth live host");
    assert!(live_host.pending_geometry().is_none());
    live_host.reveal_after_first_present();
    let mut cloaked_val: u32 = 0;
    let _ = unsafe {
        DwmGetWindowAttribute(
            live_host.hwnd(),
            DWMWA_CLOAKED,
            (&raw mut cloaked_val).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    assert_ne!(
        cloaked_val, 0,
        "Win32StealthGuard stealth window must remain cloaked after reveal_after_first_present"
    );
    drop(live_host);

    let us = bench_modal_wm_size_nonblocking_us(2);
    assert!(us > 0.0);
}

#[test]
fn win32_stealth_guard_non_lifo_drop_preserves_hooks_until_last_drop() {
    let g1 = Win32StealthGuard::enter();
    let g2 = Win32StealthGuard::enter();
    assert!(Win32StealthGuard::is_locked());
    assert_eq!(Win32StealthGuard::depth(), 2);
    assert!(Win32StealthGuard::has_active_hooks());
    assert!(std::ptr::fn_addr_eq(
        replace_show_window(stealth_show_window),
        stealth_show_window as fn(HWND, SHOW_WINDOW_CMD),
    ));

    drop(g1);
    assert!(Win32StealthGuard::is_locked());
    assert_eq!(Win32StealthGuard::depth(), 1);
    assert!(Win32StealthGuard::has_active_hooks());
    assert!(std::ptr::fn_addr_eq(
        replace_show_window(stealth_show_window),
        stealth_show_window as fn(HWND, SHOW_WINDOW_CMD),
    ));

    drop(g2);
    assert_eq!(Win32StealthGuard::depth(), 0);
    assert!(!Win32StealthGuard::has_active_hooks());
    let g3 = Win32StealthGuard::enter();
    assert!(Win32StealthGuard::prev_show_window_was_real());
    drop(g3);
}
