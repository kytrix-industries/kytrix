use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use accesskit::{Action, ActionHandler, ActionRequest, NodeId as AkNodeId, TreeId};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{
            E_FAIL, GlobalFree, HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE,
            S_OK, WAIT_OBJECT_0, WPARAM,
        },
        Graphics::{
            DirectComposition::DCompositionCreateDevice2,
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
                GetDC, GetPixel, ReleaseDC, SelectObject,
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
    core::{Error as WinError, IUnknown, PCWSTR},
};

use crate::{
    app::Window,
    error::{PlatformError, RenderError},
    event::{EditorImeSnapshot, InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HostIsolationGuard,
    kit::{context::UiContext, interactive::wire_click_handler},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        types::{ChromeLayout, Clipboard, PlatformHost},
        windows::{
            a11y::QueuedActionHandler,
            chrome::{
                apply_autohide_taskbar_inset, compute_client_nchittest_code, frame_thickness_y,
                handle_nccalcsize, handle_nchittest, noop_first_reveal_flush,
                replace_first_reveal_flush, resolve_autohide_edge, top_border_thickness_y,
            },
            clipboard::{
                ClipboardApi, Win32Clipboard, alloc_and_write_unicode_text, clipboard_err,
                clipboard_get_text, clipboard_set_text, decode_locked_utf16,
                open_clipboard_with_retry, write_locked_utf16,
            },
            cursor::{Win32CursorBank, linear_premul_rgba_to_srgb_premul_bgra},
            dcomp::{Win32DCompPresenter, set_compositor_clock_boost},
            event_loop::{
                CompositorWaitResult, EventHandleSlot, Win32EventLoop, clamp_timer_due_100ns,
                classify_compositor_wait, compute_jit_sample_hold_ms, create_event,
                create_high_res_timer, signal_wake_handle,
            },
            ime::{
                build_ime_clauses, cancel_ime, compose_ime_events, decode_utf16_le_bytes,
                handle_ime_composition, query_imm_comp_string, read_comp_bytes, sync_ime_snapshot,
                utf16_unit_to_byte, with_imc,
            },
            window::{
                ComStaGuard, HwndCommand, KYTRIX_CANVAS_BG_COLORREF,
                KYTRIX_CANVAS_LIGHT_BG_COLORREF, WM_UI_CMD, WM_UI_SHUTDOWN, Win32Host,
                Win32SharedBridge, Win32Window, apply_dark_mode_update, client_logical_size,
                decode_utf16_unit, display_refresh_rate_hz, dpi_scale, map_vk_to_keycode,
                measure_nc_size_delta, modifiers_from_key_state, noop_reveal_window, pointer_btn,
                query_spi_u32, replace_reveal_window, replace_show_window,
                resolve_monitor_refresh_rate, run_desktop_with, to_wide, toggle_zoom, window_proc,
            },
            window_ffi::{
                default_create_config, noop_post_create, real_first_reveal_flush,
                real_reveal_window, real_show_window,
            },
        },
    },
    reactive::ReactiveRuntime,
    render::{capacity::BackendMode, d3d12::renderer::D3d12Renderer},
    runtime::{
        desktop::DesktopApp,
        types::{
            ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
        },
    },
    style::{Cursor, LayoutStyle, VisualStyle},
    text::win_fonts::{
        build_targeted_font_context_from_paths, collect_family_paths_with, path_from_wide_buf,
        resolve_core_font_paths_for, resolve_core_font_paths_with, targeted_font_context_with,
    },
    theme::{Theme, ThemeConfig},
    tree::{NodeId, WindowId},
};

fn test_cfg(dark_mode: bool) -> WindowConfig {
    WindowConfig {
        title: String::from("Kytrix Win32 Test"),
        size: LogicalSize::new(px(320.0), px(240.0)),
        min_size: Some(LogicalSize::new(px(160.0), px(120.0))),
        max_size: Some(LogicalSize::new(px(1600.0), px(1200.0))),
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
fn win32_clipboard_unicode_helpers_and_isolated_roundtrip() {
    let _isolation = HostIsolationGuard::enter();

    let _ = clipboard_err(WinError::from(E_FAIL));
    let mut ok_wr = |_: windows::Win32::Foundation::HGLOBAL| Ok(());
    assert!(ok_wr(windows::Win32::Foundation::HGLOBAL::default()).is_ok());
    assert!(alloc_and_write_unicode_text(0, &[], &mut ok_wr).is_err());
    assert!(alloc_and_write_unicode_text(usize::MAX, &[65, 0], &mut ok_wr).is_err());
    assert!(
        alloc_and_write_unicode_text(4, &[65, 0], &mut |_| {
            Err(PlatformError::Clipboard("fail".into()))
        })
        .is_err()
    );
    assert!(
        alloc_and_write_unicode_text(4, &[65, 0], &mut |hg| {
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
            Ok(())
        })
        .is_ok()
    );

    let mut unlock_cb = || {};
    let mut ok_commit = || Ok(());
    let buf = [b'A' as u16, 0];
    let mut dst = [0u16; 2];
    assert!(decode_locked_utf16(std::ptr::null(), 0, &mut unlock_cb).is_err());
    assert_eq!(
        decode_locked_utf16(buf.as_ptr(), 2, &mut unlock_cb).unwrap(),
        "A"
    );
    assert!(
        write_locked_utf16(std::ptr::null_mut(), &buf, &mut unlock_cb, &mut ok_commit).is_err()
    );
    assert!(write_locked_utf16(dst.as_mut_ptr(), &buf, &mut unlock_cb, &mut ok_commit).is_ok());

    struct FailClip;
    impl ClipboardApi for FailClip {
        fn open(&self, _: HWND) -> bool {
            false
        }
        fn close(&self) {}
        fn empty(&self) -> Result<(), PlatformError> {
            Ok(())
        }
        fn get_unicode_text(&self) -> Result<String, PlatformError> {
            Ok(String::new())
        }
        fn set_unicode_text(&self, _: &[u16]) -> Result<(), PlatformError> {
            Ok(())
        }
    }
    struct FailEmptyClip;
    impl ClipboardApi for FailEmptyClip {
        fn open(&self, _: HWND) -> bool {
            true
        }
        fn close(&self) {}
        fn empty(&self) -> Result<(), PlatformError> {
            Err(PlatformError::Clipboard("empty".into()))
        }
        fn get_unicode_text(&self) -> Result<String, PlatformError> {
            Ok(String::new())
        }
        fn set_unicode_text(&self, _: &[u16]) -> Result<(), PlatformError> {
            Ok(())
        }
    }
    assert!(open_clipboard_with_retry(&FailClip, HWND::default()).is_err());
    assert!(clipboard_get_text(&FailClip, HWND::default()).is_err());
    assert!(clipboard_set_text(&FailClip, HWND::default(), "hi").is_err());
    assert!(clipboard_set_text(&FailEmptyClip, HWND::default(), "hi").is_err());
    let fc = FailClip;
    fc.close();
    let _ = (fc.empty(), fc.get_unicode_text(), fc.set_unicode_text(&[]));
    let fe = FailEmptyClip;
    let _ = (fe.get_unicode_text(), fe.set_unicode_text(&[]));

    let mut mem_cb = Win32Clipboard::new(HWND::default());
    mem_cb.set_text("isolated-win32").expect("set isolated");
    assert_eq!(mem_cb.get_text().expect("get isolated"), "isolated-win32");
}

#[test]
fn win32_cursor_bank_color_conversion_and_retirement() {
    let src = [0u8, 0, 0, 0, 12, 34, 56, 255, 188, 188, 188, 128];
    let mut dst = [0u8; 12];
    linear_premul_rgba_to_srgb_premul_bgra(&src, &mut dst);
    assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
    assert_eq!(&dst[4..8], &[56, 34, 12, 255]);
    assert_eq!(dst[11], 128);
    assert!(dst[8] <= dst[11] && dst[9] <= dst[11] && dst[10] <= dst[11]);
    assert!((dst[8] as i32 - 128).abs() <= 2);

    let mut bank = Win32CursorBank::default();
    bank.apply(Cursor::Default, ScaleFactor::ONE);
    bank.apply(Cursor::Default, ScaleFactor::ONE);
    bank.apply(Cursor::Pointer, ScaleFactor::ONE);
    let _ = bank.resolve(Cursor::Grab, ScaleFactor::ONE);
    assert_eq!(bank.retired_count(), 0);
    let _ = bank.resolve(Cursor::Grab, ScaleFactor::new(1.5));
    assert_eq!(bank.retired_count(), 3);
    bank.apply(Cursor::Grab, ScaleFactor::new(1.5));
    assert_eq!(bank.retired_count(), 0);
}

#[test]
fn win32_event_loop_wait_classification_timer_and_wake() {
    let _isolation = HostIsolationGuard::enter();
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
    let _isolation = HostIsolationGuard::enter();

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
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    ));
    let win = Win32Window::create_for_host(&cfg, Dispatcher::new(), bridge, false).expect("win");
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
        caret_rect: LogicalRect::new(px(2.0), px(3.0), px(1.5), px(14.0)),
    };
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, Some(&snap), 1.0);
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, Some(&snap), 1.0);
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, None, 1.0);
    assert!(!ime_act);
}

#[test]
fn win32_shared_bridge_refresh_rate_and_input_coalescing() {
    let bridge = Win32SharedBridge::new(
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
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
    bridge.extend_inputs(vec![InputKind::PointerLeave]);
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::ZERO,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::new(px(5.0), px(5.0)),
        modifiers: Modifiers::empty(),
    });
    for d in [
        ScrollDelta::Pixels(LogicalPoint::new(px(1.0), px(2.0))),
        ScrollDelta::Pixels(LogicalPoint::new(px(3.0), px(4.0))),
        ScrollDelta::Lines { x: 1.0, y: 1.0 },
        ScrollDelta::Lines { x: 2.0, y: 2.0 },
        ScrollDelta::Pages { x: 1.0, y: 1.0 },
        ScrollDelta::Pages { x: 1.0, y: 1.0 },
        ScrollDelta::Pixels(LogicalPoint::ZERO),
    ] {
        bridge.push_input(InputKind::Scroll {
            position: LogicalPoint::ZERO,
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
    bridge.push_input(InputKind::PointerLeave);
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
            false,
            false,
            Default::default(),
            &to_wide("__kytrix_missing_class__"),
        )
        .is_err()
    );

    let _ = (
        measure_nc_size_delta(HWND::default()),
        client_logical_size(HWND::default(), LogicalSize::new(px(10.0), px(10.0))),
        display_refresh_rate_hz(PCWSTR::null(), 9999),
        query_spi_u32(SYSTEM_PARAMETERS_INFO_ACTION(0xFFFF), 42),
        dpi_scale(HWND::default()),
    );
}

#[test]
fn win32_window_proc_messages_destroy_and_com_sta_guard() {
    let _isolation = HostIsolationGuard::enter();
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

    struct NoopDel {
        ticks: u8,
    }
    impl WindowDelegate for NoopDel {
        fn mount(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {}
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks = self.ticks.saturating_add(1);
            self.ticks < 2
        }
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.ticks >= 2 {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            Default::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn shutdown(&mut self) {}
    }

    let mut nd = NoopDel { ticks: 0 };
    let mut tmp_rt = ReactiveRuntime::new();
    let mut tmp_w = Window::new(
        WindowId::new(9, 1),
        "tmp",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    assert!(!nd.handle_input(&mut tmp_w, &mut tmp_rt, &InputKind::PointerLeave));
    let mut err_host = |_: &WindowConfig| Err(PlatformError::Init("h".into()));
    let mut err_ren = |_: HWND, _: LogicalSize, _: ScaleFactor| Err(RenderError::NoAdapter);
    assert!(
        run_desktop_with(
            WindowConfig::default(),
            &mut nd,
            &mut err_host,
            &mut err_ren
        )
        .is_err()
    );
    assert!(
        run_desktop_with(
            WindowConfig::default(),
            &mut nd,
            &mut |c| Win32Host::create(c, false),
            &mut err_ren,
        )
        .is_err()
    );
    let mut nd_ok = NoopDel { ticks: 0 };
    assert!(
        run_desktop_with(
            WindowConfig::default(),
            &mut nd_ok,
            &mut |c| Win32Host::create(c, false),
            &mut |_, _, _| D3d12Renderer::new_headless(100, 100, BackendMode::Auto),
        )
        .is_ok()
    );

    let cfg = test_cfg(true);
    let mut err_el = |_: Dispatcher| Err(PlatformError::Init("el".into()));
    let err_wc = |_: &WindowConfig, _: Dispatcher, _: Arc<Win32SharedBridge>, _: bool| {
        Err(PlatformError::WindowCreate("fail".into()))
    };
    assert!(Win32Host::create_with(&cfg, false, &mut err_el, err_wc).is_err());
    assert!(Win32Host::create_with(&cfg, false, &mut Win32EventLoop::new, err_wc).is_err());

    let cur_bridge = Arc::new(Win32SharedBridge::new(
        cfg.size,
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    ));
    cur_bridge.post_command(HWND(0x1234usize as _), HwndCommand::SetDarkMode(true));
    let drop_plain =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), false)
            .expect("drop_plain");
    drop(drop_plain);
    let drop_win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), false)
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
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), true)
            .expect("quit_win");
    let quit_hwnd = quit_win.hwnd();
    unsafe {
        let _ = DestroyWindow(quit_hwnd);
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
    }
    drop(quit_win);

    let cur_win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), false)
            .expect("cur_win");
    let cur_hwnd = cur_win.hwnd();
    cur_bridge.push_input(InputKind::WindowScaleChanged {
        scale: ScaleFactor::new(1.5),
    });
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
        cur_bridge.post_command(cur_hwnd, HwndCommand::SetCursor(Cursor::Grab));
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
fn win32_host_dcomp_presenter_seams_and_a11y_sync() {
    let isolation = HostIsolationGuard::enter();
    let cfg = test_cfg(true);
    let cl = ChromeLayout {
        titlebar_height: 32,
        resize_border: 8,
        maximize_button_rect: Some([80, 0, 20, 20]),
        drag_rects: vec![[0, 0, 60, 32]],
    };

    let mut host = Win32Host::create(&cfg, false).expect("host");
    host.bridge().push_input(InputKind::WindowScaleChanged {
        scale: ScaleFactor::new(1.5),
    });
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
    host.open_external_url("https://example.invalid");
    assert_eq!(isolation.take_captured_spawns().len(), 1);

    let mut a11y_win = Window::new(
        WindowId::new(2, 1),
        "a11y",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    host.sync_a11y(&mut a11y_win);
    host.bridge().set_a11y_activated(true);
    host.sync_a11y(&mut a11y_win);
    host.sync_a11y(&mut a11y_win);

    let hwnd = host.hwnd();
    for fail_at in 0..=4u8 {
        let res = Win32DCompPresenter::new_with(
            &mut || {
                if fail_at == 0 {
                    Err(RenderError::NoAdapter)
                } else {
                    unsafe { DCompositionCreateDevice2(None::<&IUnknown>) }
                        .map_err(crate::render::capacity::surface_err)
                }
            },
            &mut |dev| {
                if fail_at == 1 {
                    Err(RenderError::NoAdapter)
                } else {
                    unsafe { dev.CreateTargetForHwnd(hwnd, false) }
                        .map_err(crate::render::capacity::surface_err)
                }
            },
            &mut |dev| {
                if fail_at == 2 {
                    Err(RenderError::NoAdapter)
                } else {
                    unsafe { dev.CreateVisual() }.map_err(crate::render::capacity::surface_err)
                }
            },
            &mut |_vis, _tgt| {
                if fail_at == 3 {
                    Err(RenderError::NoAdapter)
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(res.is_ok(), fail_at == 4);
    }

    let _ = with_imc(hwnd, |himc| {
        let _ = query_imm_comp_string(himc, GCS_COMPSTR, None);
    });
    let mut ime_evs = Vec::new();
    handle_ime_composition(hwnd, LPARAM(GCS_RESULTSTR.0 as isize), &mut ime_evs);
    handle_ime_composition(hwnd, LPARAM(GCS_COMPSTR.0 as isize), &mut ime_evs);
    let (mut ime_act, mut ime_ed) = (false, None);
    let snap = EditorImeSnapshot {
        editor_id: 7,
        text: "hi".into(),
        caret_rect: LogicalRect::new(px(1.0), px(1.0), px(1.5), px(14.0)),
    };
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, Some(&snap), 1.0);
    sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, None, 1.0);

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
        let mut a11y_win_active = Window::new(
            WindowId::new(2, 2),
            "a11y-active",
            LogicalSize::new(px(100.0), px(100.0)),
            ScaleFactor::ONE,
        );
        host.sync_a11y(&mut a11y_win_active);
        send(WM_UI_CMD, 0, 0);
        a11y_win_active.set_title("a11y-updated");
        host.sync_a11y(&mut a11y_win_active);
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
        host.set_cursor(Cursor::Grab);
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
}

#[test]
fn win32_light_dark_erasebkgnd_and_show_window_lifecycle() {
    let _isolation = HostIsolationGuard::enter();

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
            InputKind::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(
            !down_evs
                .iter()
                .any(|e| matches!(e, InputKind::PointerLeave))
        );
        let _ = send(
            WM_NCLBUTTONUP,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let up_evs = win.drain_inputs();
        assert!(up_evs.iter().any(|e| matches!(
            e,
            InputKind::PointerUp {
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
            InputKind::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(dbl_evs.iter().any(|e| matches!(
            e,
            InputKind::PointerUp {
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
                .any(|e| matches!(e, InputKind::PointerCancel))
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
                .any(|e| matches!(e, InputKind::PointerLeave))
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
                .any(|e| matches!(e, InputKind::PointerMove { .. }))
        );
        assert!(
            close_evs
                .iter()
                .any(|e| matches!(e, InputKind::CloseRequested))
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
fn win32_nc_maximize_deferred_click_and_drag_cancel() {
    let _isolation = HostIsolationGuard::enter();

    fn record_and_apply_zoom(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
        RECORDED_SHOWS.lock().push((hwnd.0 as usize, cmd.0));
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let next = if cmd == SW_MAXIMIZE {
                style | WS_MAXIMIZE.0 as isize
            } else {
                style & !(WS_MAXIMIZE.0 as isize)
            };
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, next);
        }
    }

    struct NcMaxDelegate {
        hwnd: HWND,
        max_node: Option<NodeId>,
        cmds: Rc<RefCell<Vec<HostCommand>>>,
        step: u8,
        client_pt: POINT,
        screen_pt: POINT,
    }
    impl WindowDelegate for NcMaxDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let root = window.root();
            let mut ctx = UiContext::new(window, Theme::from_config(ThemeConfig::default()));
            let max_btn = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(260.0), px(0.0))
                    .size(px(38.0), px(40.0)),
                VisualStyle::default(),
            );
            let q = Rc::clone(&self.cmds);
            wire_click_handler(&mut ctx, max_btn, false, move || {
                q.borrow_mut().push(HostCommand::ToggleMaximize);
            });
            self.max_node = Some(max_btn);
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            let hwnd = self.hwnd;
            let send = |msg: u32, wp: usize, lp: LPARAM| unsafe {
                SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(lp))
            };
            let max_btn = self.max_node.expect("max_btn");
            match self.step {
                0 => {
                    self.step = 1;
                    true
                }
                1 => {
                    let r = window.snapped_device_rect(max_btn).expect("max rect");
                    let client_pt = POINT {
                        x: r[0] + r[2] / 2,
                        y: r[1] + r[3] / 2,
                    };
                    let mut screen_pt = client_pt;
                    let _ = unsafe { ClientToScreen(hwnd, &mut screen_pt) };
                    self.client_pt = client_pt;
                    self.screen_pt = screen_pt;
                    let screen_lp = pack_pt(screen_pt.x, screen_pt.y);
                    assert_eq!(send(WM_NCHITTEST, 0, screen_lp).0 as u32, HTMAXBUTTON);
                    RECORDED_SHOWS.lock().clear();
                    let _ = send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, screen_lp);
                    self.step = 2;
                    true
                }
                2 => {
                    assert_eq!(window.interaction().pressed_node, Some(max_btn));
                    assert!(RECORDED_SHOWS.lock().is_empty());
                    let client_lp = pack_pt(self.client_pt.x, self.client_pt.y);
                    let _ = send(WM_LBUTTONUP, 0, client_lp);
                    self.step = 3;
                    true
                }
                3 => {
                    self.step = 4;
                    true
                }
                4 => {
                    let _ = send(WM_NULL, 0, LPARAM(0));
                    assert_eq!(
                        RECORDED_SHOWS.lock().as_slice(),
                        &[(hwnd.0 as usize, SW_MAXIMIZE.0)]
                    );
                    assert!(unsafe { IsZoomed(hwnd).as_bool() });
                    RECORDED_SHOWS.lock().clear();
                    let screen_lp = pack_pt(self.screen_pt.x, self.screen_pt.y);
                    let _ = send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, screen_lp);
                    let _ = send(WM_NCLBUTTONUP, HTMAXBUTTON as usize, screen_lp);
                    self.step = 5;
                    true
                }
                5 => {
                    self.step = 6;
                    true
                }
                6 => {
                    let _ = send(WM_NULL, 0, LPARAM(0));
                    assert_eq!(
                        RECORDED_SHOWS.lock().as_slice(),
                        &[(hwnd.0 as usize, SW_RESTORE.0)]
                    );
                    assert!(!unsafe { IsZoomed(hwnd).as_bool() });
                    RECORDED_SHOWS.lock().clear();
                    let screen_lp = pack_pt(self.screen_pt.x, self.screen_pt.y);
                    let _ = send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, screen_lp);
                    let _ = send(WM_MOUSEMOVE, 0, pack_pt(8, 8));
                    let _ = send(WM_LBUTTONUP, 0, pack_pt(8, 8));
                    self.step = 7;
                    true
                }
                _ => {
                    let _ = send(WM_NULL, 0, LPARAM(0));
                    assert!(RECORDED_SHOWS.lock().is_empty());
                    assert_eq!(window.interaction().pressed_node, None);
                    self.cmds.borrow_mut().push(HostCommand::CloseWindow);
                    false
                }
            }
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions {
                titlebar_height: 40.0,
                resize_border: 8.0,
                maximize_button: self.max_node,
                drag_nodes: Vec::new(),
            }
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut *self.cmds.borrow_mut())
        }
        fn shutdown(&mut self) {}
    }

    RECORDED_SHOWS.lock().clear();
    let _show_guard = ShowWindowGuard(replace_show_window(record_and_apply_zoom));
    let cfg = test_cfg(true);
    let mut host = Win32Host::create(&cfg, false).expect("nc max host");
    let hwnd = host.hwnd();
    let dpr = host.scale_factor().value().max(1.0);
    let phys_w = (host.size().width.0 * dpr).round().max(1.0) as u32;
    let phys_h = (host.size().height.0 * dpr).round().max(1.0) as u32;
    let mut renderer =
        D3d12Renderer::new_headless(phys_w, phys_h, BackendMode::Software).expect("nc max d3d12");
    let mut delegate = NcMaxDelegate {
        hwnd,
        max_node: None,
        cmds: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        client_pt: POINT::default(),
        screen_pt: POINT::default(),
    };
    DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate)
        .expect("nc max desktop run");
}

#[test]
fn win32_startup_canvas_colorref_a11y_lazy_init_stealth_cloak_and_win_fonts() {
    let _isolation = HostIsolationGuard::enter();

    let [r, g, b, _] = Theme::dark().palette.canvas.to_srgb_u8();
    let expected_colorref = (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);
    assert_eq!(
        KYTRIX_CANVAS_BG_COLORREF, expected_colorref,
        "KYTRIX_CANVAS_BG_COLORREF must match Theme::dark().palette.canvas"
    );

    let prev_flush = replace_first_reveal_flush(real_first_reveal_flush);
    real_first_reveal_flush();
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
        "HostIsolationGuard stealth window must remain cloaked after reveal_after_first_present"
    );
    drop(live_host);

    assert_eq!(path_from_wide_buf(vec![b'a' as u16, 0]), PathBuf::from("a"));
    assert_eq!(path_from_wide_buf(vec![b'b' as u16]), PathBuf::from("b"));
    let mut fake_paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => None,
            _ => Some(PathBuf::from("C:\\Windows\\Fonts\\seg.ttf")),
        },
        &mut fake_paths,
    );
    assert_eq!(fake_paths.len(), 1);
    assert!(resolve_core_font_paths_with(&["Segoe UI"], &mut || None).is_empty());

    let core_paths = resolve_core_font_paths_for(&["Segoe UI", "NonExistentKytrixFamily12345"]);
    assert!(!core_paths.is_empty());
    assert!(build_targeted_font_context_from_paths(&[]).is_none());
    assert!(
        build_targeted_font_context_from_paths(&[PathBuf::from(
            "C:\\NonExistent\\kytrix_missing_font.ttf"
        )])
        .is_none()
    );
    let built_fc = build_targeted_font_context_from_paths(&core_paths).expect("targeted font ctx");
    let mut make_fallback = || built_fc.clone();
    let (_, sys_hit) = targeted_font_context_with(Some(&built_fc), &mut make_fallback);
    assert!(!sys_hit);
    let (_, sys_miss) = targeted_font_context_with(None, &mut make_fallback);
    assert!(sys_miss);
}
