use std::{
    io::{Read, Write},
    os::unix::{
        io::{AsRawFd, RawFd},
        net::UnixStream,
    },
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler,
    NodeId as A11yNodeId, TreeId,
};
use parking_lot::Mutex;
use xkbcommon::xkb;

use crate::{
    app::App,
    event::{
        EditorImeSnapshot, ImeEvent, InputKind, KeyCode, KeyState, PointerButton, ScrollDelta,
    },
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        host::{open_external_url, open_external_url_cmd, replace_url_opener, spawn_detached},
        linux::{
            a11y::{
                DeferredActivation, DeferredDeactivation, LinuxA11yAdapter, QueuedActionHandler,
            },
            clipboard::WaylandClipboard,
            event_loop::init_err,
            ime::WaylandImeState,
            window::{
                WaylandHost, dispatch_text_input_event, dispatch_xdg_surface_event,
                dispatch_xdg_wm_base_event, map_linux_button, map_xkb_keysym, non_null_ptr,
            },
        },
        types::{ChromeLayout, Clipboard, PlatformHost},
    },
    runtime::types::{Dispatcher, WindowConfig},
    style::Cursor,
};

fn wl_msg(obj: u32, op: u16, payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&obj.to_ne_bytes());
    out.extend_from_slice(&((size << 16) | u32::from(op)).to_ne_bytes());
    out.extend_from_slice(payload);
    out
}

fn wl_str(s: &str) -> Vec<u8> {
    let len = (s.len() + 1) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(&len.to_ne_bytes());
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

fn wl_array(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(bytes.len() as u32).to_ne_bytes());
    out.extend_from_slice(bytes);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

fn send_msg_with_fd(sock: &UnixStream, msg: &[u8], fd: RawFd) {
    let mut iov = libc::iovec {
        iov_base: msg.as_ptr() as *mut libc::c_void,
        iov_len: msg.len(),
    };
    let mut cbuf = [0u8; 64];
    unsafe {
        let space = libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) as usize;
        let mut hdr: libc::msghdr = std::mem::zeroed();
        hdr.msg_iov = &mut iov;
        hdr.msg_iovlen = 1;
        hdr.msg_control = cbuf.as_mut_ptr().cast();
        hdr.msg_controllen = space as _;
        let cmsg = libc::CMSG_FIRSTHDR(&hdr);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::copy_nonoverlapping(
            &fd as *const RawFd as *const u8,
            libc::CMSG_DATA(cmsg),
            std::mem::size_of::<RawFd>(),
        );
        let _ = libc::sendmsg(sock.as_raw_fd(), &hdr, 0);
    }
}

fn read_client_msg(sock: &mut UnixStream) -> Option<(u32, u16, Vec<u8>)> {
    let mut hdr = [0u8; 8];
    sock.read_exact(&mut hdr).ok()?;
    let obj = u32::from_ne_bytes(hdr[0..4].try_into().unwrap());
    let word = u32::from_ne_bytes(hdr[4..8].try_into().unwrap());
    let size = (word >> 16) as usize;
    let op = (word & 0xFFFF) as u16;
    let mut payload = vec![0u8; size.saturating_sub(8)];
    sock.read_exact(&mut payload).ok()?;
    Some((obj, op, payload))
}

fn u32_at(buf: &[u8], off: usize) -> u32 {
    u32::from_ne_bytes(buf[off..off + 4].try_into().unwrap())
}

fn spawn_mock_wayland_server(
    mut srv: UnixStream,
    advertise_compositor: bool,
    advertise_wm_base: bool,
    advertise_text_input: bool,
    reply_frame_cb: bool,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let _ = srv.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reg_id = 0u32;
        let mut comp_id = 0u32;
        let mut wm_id = 0u32;
        let mut seat_id = 0u32;
        let mut ti_mgr_id = 0u32;
        let mut surf_id = 0u32;
        let mut xdg_surf_id = 0u32;
        let mut xdg_top_id = 0u32;
        let mut ptr_id = 0u32;
        let mut kbd_id = 0u32;
        let mut ti_id = 0u32;
        let mut sent_surface = false;
        let mut sent_ptr = false;
        let mut sent_kbd = false;
        let mut sent_ti = false;

        let xkb_ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km_str = xkb::Keymap::new_from_names(
            &xkb_ctx,
            "",
            "",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .map(|k| k.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
        .unwrap_or_default();

        while let Some((obj, op, payload)) = read_client_msg(&mut srv) {
            if obj == 1 && op == 1 {
                reg_id = u32_at(&payload, 0);
                let mut globals: Vec<(u32, &str, u32)> = Vec::new();
                if advertise_compositor {
                    globals.push((1, "wl_compositor", 4));
                }
                if advertise_wm_base {
                    globals.push((2, "xdg_wm_base", 2));
                }
                globals.push((3, "wl_seat", 5));
                if advertise_text_input {
                    globals.push((4, "zwp_text_input_manager_v3", 1));
                }
                globals.push((5, "wl_unknown", 1));
                for (name, iface, ver) in globals {
                    let mut p = Vec::new();
                    p.extend_from_slice(&name.to_ne_bytes());
                    p.extend_from_slice(&wl_str(iface));
                    p.extend_from_slice(&ver.to_ne_bytes());
                    let _ = srv.write_all(&wl_msg(reg_id, 0, &p));
                }
                let _ = srv.write_all(&wl_msg(reg_id, 1, &5u32.to_ne_bytes()));
            } else if obj == 1 && op == 0 {
                let cb_id = u32_at(&payload, 0);
                let _ = srv.write_all(&wl_msg(cb_id, 0, &1u32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(1, 1, &cb_id.to_ne_bytes()));
            } else if obj == reg_id && op == 0 {
                let name = u32_at(&payload, 0);
                let new_id = u32_at(&payload, payload.len() - 4);
                match name {
                    1 => comp_id = new_id,
                    2 => wm_id = new_id,
                    3 => {
                        seat_id = new_id;
                        let _ = srv.write_all(&wl_msg(seat_id, 1, &wl_str("seat0")));
                        let _ = srv.write_all(&wl_msg(seat_id, 0, &0u32.to_ne_bytes()));
                        let caps: u32 = 1 | 2;
                        let _ = srv.write_all(&wl_msg(seat_id, 0, &caps.to_ne_bytes()));
                        let _ = srv.write_all(&wl_msg(seat_id, 0, &caps.to_ne_bytes()));
                    }
                    4 => ti_mgr_id = new_id,
                    _ => {}
                }
            } else if obj == comp_id && op == 0 {
                surf_id = u32_at(&payload, 0);
            } else if obj == wm_id && op == 2 {
                xdg_surf_id = u32_at(&payload, 0);
            } else if obj == xdg_surf_id && op == 1 {
                xdg_top_id = u32_at(&payload, 0);
            } else if obj == seat_id && op == 0 {
                ptr_id = u32_at(&payload, 0);
            } else if obj == seat_id && op == 1 {
                kbd_id = u32_at(&payload, 0);
            } else if obj == ti_mgr_id && op == 1 {
                ti_id = u32_at(&payload, 0);
            } else if obj == surf_id && op == 3 && reply_frame_cb {
                let cb_id = u32_at(&payload, 0);
                let _ = srv.write_all(&wl_msg(cb_id, 0, &2u32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(1, 1, &cb_id.to_ne_bytes()));
            }
            if obj == surf_id && op == 6 && !sent_surface && xdg_top_id != 0 {
                sent_surface = true;
                let _ = srv.write_all(&wl_msg(wm_id, 0, &99u32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(surf_id, 2, &2i32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(surf_id, 2, &0i32.to_ne_bytes()));
                let mut bounds = Vec::new();
                bounds.extend_from_slice(&800i32.to_ne_bytes());
                bounds.extend_from_slice(&600i32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(xdg_top_id, 2, &bounds));
                let mut top_zero = Vec::new();
                top_zero.extend_from_slice(&0i32.to_ne_bytes());
                top_zero.extend_from_slice(&0i32.to_ne_bytes());
                top_zero.extend_from_slice(&wl_array(&[]));
                let _ = srv.write_all(&wl_msg(xdg_top_id, 0, &top_zero));
                if reply_frame_cb {
                    let mut top_cfg = Vec::new();
                    top_cfg.extend_from_slice(&640i32.to_ne_bytes());
                    top_cfg.extend_from_slice(&400i32.to_ne_bytes());
                    top_cfg.extend_from_slice(&wl_array(&1u32.to_ne_bytes()));
                    let _ = srv.write_all(&wl_msg(xdg_top_id, 0, &top_cfg));
                }
                let _ = srv.write_all(&wl_msg(xdg_surf_id, 0, &7u32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(xdg_top_id, 1, &[]));
            }
            if surf_id != 0 && ptr_id != 0 && !sent_ptr {
                sent_ptr = true;
                let mut p = Vec::new();
                p.extend_from_slice(&1u32.to_ne_bytes());
                p.extend_from_slice(&surf_id.to_ne_bytes());
                p.extend_from_slice(&(10i32 << 8).to_ne_bytes());
                p.extend_from_slice(&(20i32 << 8).to_ne_bytes());
                let _ = srv.write_all(&wl_msg(ptr_id, 0, &p));
                let mut m = Vec::new();
                m.extend_from_slice(&2u32.to_ne_bytes());
                m.extend_from_slice(&(30i32 << 8).to_ne_bytes());
                m.extend_from_slice(&(40i32 << 8).to_ne_bytes());
                let _ = srv.write_all(&wl_msg(ptr_id, 2, &m));
                for st in [1u32, 0u32] {
                    let mut b = Vec::new();
                    b.extend_from_slice(&3u32.to_ne_bytes());
                    b.extend_from_slice(&4u32.to_ne_bytes());
                    b.extend_from_slice(&0x110u32.to_ne_bytes());
                    b.extend_from_slice(&st.to_ne_bytes());
                    let _ = srv.write_all(&wl_msg(ptr_id, 3, &b));
                }
                for ax in [0u32, 1u32] {
                    let mut a = Vec::new();
                    a.extend_from_slice(&5u32.to_ne_bytes());
                    a.extend_from_slice(&ax.to_ne_bytes());
                    a.extend_from_slice(&(12i32 << 8).to_ne_bytes());
                    let _ = srv.write_all(&wl_msg(ptr_id, 4, &a));
                }
                let _ = srv.write_all(&wl_msg(ptr_id, 5, &[]));
                let mut lv = Vec::new();
                lv.extend_from_slice(&6u32.to_ne_bytes());
                lv.extend_from_slice(&surf_id.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(ptr_id, 1, &lv));
            }
            if surf_id != 0 && kbd_id != 0 && !sent_kbd {
                sent_kbd = true;
                let mut pre_mods = Vec::new();
                for v in [1u32, 0, 0, 0, 0] {
                    pre_mods.extend_from_slice(&v.to_ne_bytes());
                }
                let _ = srv.write_all(&wl_msg(kbd_id, 4, &pre_mods));
                let mut raw_k = Vec::new();
                raw_k.extend_from_slice(&1u32.to_ne_bytes());
                raw_k.extend_from_slice(&2u32.to_ne_bytes());
                raw_k.extend_from_slice(&30u32.to_ne_bytes());
                raw_k.extend_from_slice(&1u32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(kbd_id, 3, &raw_k));

                if let Ok(mut bad_tmp) = tempfile::tempfile() {
                    let _ = bad_tmp.write_all(b"invalid-xkb\0");
                    let _ = bad_tmp.flush();
                    let mut bad_p = Vec::new();
                    bad_p.extend_from_slice(&1u32.to_ne_bytes());
                    bad_p.extend_from_slice(&12u32.to_ne_bytes());
                    send_msg_with_fd(&srv, &wl_msg(kbd_id, 0, &bad_p), bad_tmp.as_raw_fd());
                }
                if let Ok(mut tmp) = tempfile::tempfile() {
                    let bytes = km_str.as_bytes();
                    let _ = tmp.write_all(bytes);
                    let _ = tmp.write_all(&[0]);
                    let _ = tmp.flush();
                    let mut km_p = Vec::new();
                    km_p.extend_from_slice(&1u32.to_ne_bytes());
                    km_p.extend_from_slice(&((bytes.len() + 1) as u32).to_ne_bytes());
                    send_msg_with_fd(&srv, &wl_msg(kbd_id, 0, &km_p), tmp.as_raw_fd());
                }
                let mut rep = Vec::new();
                rep.extend_from_slice(&25i32.to_ne_bytes());
                rep.extend_from_slice(&400i32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(kbd_id, 5, &rep));
                let mut ent = Vec::new();
                ent.extend_from_slice(&7u32.to_ne_bytes());
                ent.extend_from_slice(&surf_id.to_ne_bytes());
                ent.extend_from_slice(&wl_array(&[]));
                let _ = srv.write_all(&wl_msg(kbd_id, 1, &ent));
                let mut mods = Vec::new();
                mods.extend_from_slice(&8u32.to_ne_bytes());
                mods.extend_from_slice(&(1u32 | 4 | 8 | 64).to_ne_bytes());
                mods.extend_from_slice(&0u32.to_ne_bytes());
                mods.extend_from_slice(&0u32.to_ne_bytes());
                mods.extend_from_slice(&0u32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(kbd_id, 4, &mods));
                let mut mods0 = Vec::new();
                mods0.extend_from_slice(&9u32.to_ne_bytes());
                mods0.extend_from_slice(&0u32.to_ne_bytes());
                mods0.extend_from_slice(&0u32.to_ne_bytes());
                mods0.extend_from_slice(&0u32.to_ne_bytes());
                mods0.extend_from_slice(&0u32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(kbd_id, 4, &mods0));
                for (kc, st) in [(30u32, 1u32), (30u32, 0u32), (1u32, 1u32)] {
                    let mut kp = Vec::new();
                    kp.extend_from_slice(&10u32.to_ne_bytes());
                    kp.extend_from_slice(&11u32.to_ne_bytes());
                    kp.extend_from_slice(&kc.to_ne_bytes());
                    kp.extend_from_slice(&st.to_ne_bytes());
                    let _ = srv.write_all(&wl_msg(kbd_id, 3, &kp));
                }
                let mut klv = Vec::new();
                klv.extend_from_slice(&12u32.to_ne_bytes());
                klv.extend_from_slice(&surf_id.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(kbd_id, 2, &klv));
            }
            if surf_id != 0 && ti_id != 0 && !sent_ti {
                sent_ti = true;
                let _ = srv.write_all(&wl_msg(ti_id, 0, &surf_id.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(ti_id, 1, &surf_id.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(ti_id, 0, &surf_id.to_ne_bytes()));
                let mut pre = Vec::new();
                pre.extend_from_slice(&wl_str("ni"));
                pre.extend_from_slice(&0i32.to_ne_bytes());
                pre.extend_from_slice(&2i32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(ti_id, 2, &pre));
                let _ = srv.write_all(&wl_msg(ti_id, 5, &1u32.to_ne_bytes()));
                let mut del = Vec::new();
                del.extend_from_slice(&1u32.to_ne_bytes());
                del.extend_from_slice(&0u32.to_ne_bytes());
                let _ = srv.write_all(&wl_msg(ti_id, 4, &del));
                let _ = srv.write_all(&wl_msg(ti_id, 3, &wl_str("你")));
                let _ = srv.write_all(&wl_msg(ti_id, 5, &2u32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(ti_id, 2, &pre));
                let _ = srv.write_all(&wl_msg(ti_id, 5, &3u32.to_ne_bytes()));
                let _ = srv.write_all(&wl_msg(ti_id, 1, &surf_id.to_ne_bytes()));
            }
        }
    })
}

#[test]
fn linux_host_clipboard_ime_a11y_and_keysym_helpers() {
    let (prog, args) = open_external_url_cmd("https://kytrix.io");
    assert_eq!(prog, "xdg-open");
    assert_eq!(args, vec!["https://kytrix.io"]);

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn fake_open(_: &str, _: &[&str]) {
        CALLS.fetch_add(1, Ordering::SeqCst);
    }
    let prev = replace_url_opener(fake_open);
    open_external_url("https://kytrix.io");
    let _ = replace_url_opener(prev);
    assert!(CALLS.load(Ordering::SeqCst) >= 1);
    spawn_detached("/nonexistent-kytrix-bin-path", &[]);

    let mut cb = WaylandClipboard::new();
    cb.set_text("hello").unwrap();
    assert_eq!(cb.get_text().unwrap(), "hello");

    let mut ime = WaylandImeState::default();
    assert!(!ime.is_composing());
    assert!(ime.on_leave().is_none());
    ime.on_enter();
    ime.on_preedit_string(Some("abc".into()), -1, -1);
    let evs = ime.on_done(1);
    assert_eq!(evs.len(), 1);
    assert!(ime.is_composing());
    assert!(matches!(ime.on_leave(), Some(ImeEvent::Cancel)));
    ime.on_preedit_string(None, 0, 0);
    let evs2 = ime.on_done(2);
    assert_eq!(evs2.len(), 1);
    assert!(!ime.is_composing());
    let snap = EditorImeSnapshot {
        editor_id: 5,
        text: "t".into(),
        caret_rect: LogicalRect::new(px(1.2), px(2.8), px(0.0), px(14.0)),
    };
    assert_eq!(ime.sync_snapshot(Some(&snap)), (true, true));
    assert_eq!(ime.sync_snapshot(Some(&snap)), (true, false));
    assert_eq!(ime.sync_snapshot(None), (false, true));
    assert_eq!(
        WaylandImeState::cursor_rect_i32(snap.caret_rect),
        (1, 3, 1, 14)
    );

    assert_eq!(map_linux_button(0x110), PointerButton::Primary);
    assert_eq!(map_linux_button(0x111), PointerButton::Secondary);
    assert_eq!(map_linux_button(0x112), PointerButton::Middle);
    assert_eq!(map_linux_button(0x113), PointerButton::Back);
    assert_eq!(map_linux_button(0x114), PointerButton::Forward);
    assert_eq!(map_linux_button(0x199), PointerButton::Other(0x199));

    #[allow(non_upper_case_globals)]
    {
        use xkb::keysyms::*;
        for sym in [
            KEY_a,
            KEY_b,
            KEY_c,
            KEY_d,
            KEY_e,
            KEY_f,
            KEY_g,
            KEY_h,
            KEY_i,
            KEY_j,
            KEY_k,
            KEY_l,
            KEY_m,
            KEY_n,
            KEY_o,
            KEY_p,
            KEY_q,
            KEY_r,
            KEY_s,
            KEY_t,
            KEY_u,
            KEY_v,
            KEY_w,
            KEY_x,
            KEY_y,
            KEY_z,
            KEY_0,
            KEY_1,
            KEY_2,
            KEY_3,
            KEY_4,
            KEY_5,
            KEY_6,
            KEY_7,
            KEY_8,
            KEY_9,
            KEY_Return,
            KEY_Escape,
            KEY_BackSpace,
            KEY_Tab,
            KEY_space,
            KEY_Delete,
            KEY_Insert,
            KEY_Home,
            KEY_End,
            KEY_Page_Up,
            KEY_Page_Down,
            KEY_Left,
            KEY_Right,
            KEY_Up,
            KEY_Down,
            KEY_Shift_L,
            KEY_Shift_R,
            KEY_Control_L,
            KEY_Control_R,
            KEY_Alt_L,
            KEY_Alt_R,
            KEY_Super_L,
            KEY_Super_R,
            KEY_F1,
            KEY_F2,
            KEY_F3,
            KEY_F4,
            KEY_F5,
            KEY_F6,
            KEY_F7,
            KEY_F8,
            KEY_F9,
            KEY_F10,
            KEY_F11,
            KEY_F12,
            KEY_minus,
            KEY_equal,
            KEY_bracketleft,
            KEY_bracketright,
            KEY_backslash,
            KEY_semicolon,
            KEY_apostrophe,
            KEY_grave,
            KEY_comma,
            KEY_period,
            KEY_slash,
            0xFFFF_FFFF,
        ] {
            let _ = map_xkb_keysym(sym);
        }
    }

    let disp = Dispatcher::new();
    let activated = Arc::new(AtomicBool::new(false));
    let mut act = DeferredActivation {
        activated: Arc::clone(&activated),
        dispatcher: disp.clone(),
    };
    assert!(act.request_initial_tree().is_none());
    assert!(activated.load(Ordering::SeqCst));
    let mut deact = DeferredDeactivation {
        activated: Arc::clone(&activated),
    };
    deact.deactivate_accessibility();
    assert!(!activated.load(Ordering::SeqCst));
    let queue = Arc::new(Mutex::new(Vec::new()));
    let mut qh = QueuedActionHandler {
        queue: Arc::clone(&queue),
        dispatcher: disp.clone(),
    };
    qh.do_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: A11yNodeId(1),
        data: None,
    });
    assert_eq!(queue.lock().len(), 1);

    assert!(init_err("boom").to_string().contains("boom"));
    assert!(non_null_ptr(std::ptr::null_mut(), "null").is_err());

    let mut a11y = LinuxA11yAdapter::new(disp);
    let mut app = App::new();
    let wid = app.create_window("a", LogicalSize::new(px(100.0), px(80.0)), ScaleFactor::ONE);
    app.window_mut(wid).unwrap().activate_a11y();
    a11y.sync_window(app.window_mut(wid).unwrap());
    assert!(!app.window(wid).unwrap().is_a11y_active());
    a11y.sync_window(app.window_mut(wid).unwrap());
    a11y.set_activated_for_test(true);
    a11y.sync_window(app.window_mut(wid).unwrap());
    assert!(app.window(wid).unwrap().is_a11y_active());
    a11y.sync_window(app.window_mut(wid).unwrap());
    a11y.set_activated_for_test(false);
    a11y.sync_window(app.window_mut(wid).unwrap());
    a11y.update_window_focus(true);
    assert!(a11y.drain_actions().is_empty());
}

#[test]
fn wayland_host_mock_server_events_lifecycle_and_errors() {
    let cfg = WindowConfig {
        title: "kytrix-wayland-test".into(),
        size: LogicalSize::new(px(320.0), px(200.0)),
        min_size: Some(LogicalSize::new(px(120.0), px(80.0))),
        max_size: Some(LogicalSize::new(px(1024.0), px(768.0))),
        ..WindowConfig::default()
    };

    let (c1, s1) = UnixStream::pair().unwrap();
    let h1 = spawn_mock_wayland_server(s1, false, true, false, false);
    assert!(WaylandHost::connect_socket(c1, &cfg).is_err());
    let _ = h1.join();

    let (c2, s2) = UnixStream::pair().unwrap();
    let h2 = spawn_mock_wayland_server(s2, true, false, false, false);
    assert!(WaylandHost::connect_socket(c2, &cfg).is_err());
    let _ = h2.join();

    let (c3, s3) = UnixStream::pair().unwrap();
    let h3 = spawn_mock_wayland_server(s3, true, true, false, false);
    let mut no_ti = WaylandHost::connect_socket(
        c3,
        &WindowConfig {
            min_size: None,
            max_size: None,
            ..WindowConfig::default()
        },
    )
    .expect("no ti");
    no_ti.sync_ime_state(None);
    assert!(!no_ti.is_maximized());
    no_ti.toggle_maximize();
    no_ti.wait_for_next_frame(true, 1.0);
    no_ti.wait_for_next_frame(true, 1.0);
    drop(no_ti);
    let _ = h3.join();

    let (client, server) = UnixStream::pair().unwrap();
    let srv_handle = spawn_mock_wayland_server(server, true, true, true, true);
    let mut host = WaylandHost::connect_socket(client, &cfg).expect("connect mock wayland");
    assert!(!host.uses_macos_chrome());
    assert_eq!(host.refresh_rate_hz(), 60.0);
    assert!(host.raw_display_handle().is_ok());
    assert!(host.raw_window_handle().is_ok());
    assert!(host.pump_with_live_resize(&mut |_, _| ChromeLayout::default()));
    host.wait_for_next_frame(true, 10.0);
    host.wait_for_next_frame(true, 1.0);
    host.wait_for_next_frame(false, 10.0);
    let mut inputs = Vec::new();
    for _ in 0..8 {
        let _ = host.pump_with_live_resize(&mut |_, _| ChromeLayout::default());
        inputs.extend(host.drain_inputs());
        if inputs.iter().any(|i| matches!(i, InputKind::Ime(_))) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        inputs
            .iter()
            .any(|i| matches!(i, InputKind::WindowResized { .. }))
    );
    assert!(inputs.iter().any(|i| matches!(
        i,
        InputKind::PointerDown {
            button: PointerButton::Primary,
            ..
        }
    )));
    assert!(inputs.iter().any(|i| matches!(
        i,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            ..
        }
    )));
    assert!(inputs.iter().any(|i| matches!(
        i,
        InputKind::Scroll {
            delta: ScrollDelta::Pixels(p),
            ..
        } if p.x.0 == 0.0 && (p.y.0 - 12.0).abs() < 1e-4
    )));
    assert!(inputs.iter().any(|i| matches!(
        i,
        InputKind::Scroll {
            delta: ScrollDelta::Pixels(p),
            ..
        } if (p.x.0 - 12.0).abs() < 1e-4 && p.y.0 == 0.0
    )));
    assert!(inputs.iter().any(|i| matches!(i, InputKind::Ime(_))));
    assert!(host.is_maximized());
    assert!(host.close_requested());
    assert!(host.size().width.0 >= 1.0);
    assert!(host.scale_factor().value() >= 1.0);

    let disp = host.dispatcher();
    disp.wake();
    let _ = host.pump_with_live_resize(&mut |_, _| {});
    let mut cb = host.take_clipboard();
    host.set_clipboard_text("wl-clip").unwrap();
    assert_eq!(cb.get_text().unwrap(), "wl-clip");
    fn noop_open(_: &str, _: &[&str]) {}
    let prev_open = replace_url_opener(noop_open);
    host.open_external_url("https://kytrix.io");
    let _ = replace_url_opener(prev_open);
    host.set_title("updated-wl");
    host.set_dark_mode(true);
    host.set_cursor(Cursor::Pointer);
    host.set_chrome_layout(ChromeLayout::default());
    let snap = EditorImeSnapshot {
        editor_id: 2,
        text: "wl".into(),
        caret_rect: LogicalRect::new(px(4.0), px(4.0), px(2.0), px(14.0)),
    };
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(None);
    host.sync_ime_state(None);
    let mut app = App::new();
    let wid = app.create_window(
        "wl",
        LogicalSize::new(px(100.0), px(80.0)),
        ScaleFactor::ONE,
    );
    host.sync_a11y(app.window_mut(wid).unwrap());
    let _ = host.drain_a11y_actions();
    host.minimize();
    host.toggle_maximize();
    host.close();
    {
        let (st, wm, xs, surf) = host.xdg_handles();
        dispatch_xdg_wm_base_event(&wm, None);
        dispatch_xdg_surface_event(st, xs, surf, None);
        dispatch_text_input_event(st, None);
    }
    drop(host);
    let _ = srv_handle.join();
}
