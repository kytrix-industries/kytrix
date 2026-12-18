use std::{
    cell::Cell,
    ffi::c_void,
    io::{Read, Seek, SeekFrom, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::{Arc, atomic::AtomicBool},
};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node,
    NodeId as AkNodeId, Role, TreeId, TreeInfo, TreeUpdate,
};
use parking_lot::Mutex;
use wayland_client::{
    Connection, Dispatch, Proxy, WEnum,
    protocol::{wl_callback, wl_keyboard, wl_pointer, wl_seat, wl_surface},
};
use wayland_protocols::{
    wp::text_input::zv3::client::zwp_text_input_v3,
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};
use xkbcommon::xkb;

use super::{
    a11y::{DeferredActivation, DeferredDeactivation, LinuxA11yAdapter, QueuedActionHandler},
    event_loop::{WaylandEventLoop, init_err},
    ime::WaylandImeState,
    window::{
        WaylandHost, WaylandState, dispatch_text_input_event, dispatch_xdg_surface_event,
        dispatch_xdg_wm_base_event, map_linux_button, map_xkb_keysym, non_null_ptr,
    },
};
use crate::types::{
    A11ySyncCallbacks, ChromeLayout, CursorKind, Dispatcher, EditorImeSnapshot, ImeClauseKind,
    ImeEvent, KeyCode, KeyState, Modifiers, PointF, PointerButton, RectF, ScrollDelta, SizeF,
    WindowConfig, WindowEvent,
};

fn sample_tree_update() -> TreeUpdate {
    let root = AkNodeId(0);
    TreeUpdate {
        nodes: vec![(root, Node::new(Role::Window))],
        tree: Some(TreeInfo::new(root)),
        tree_id: TreeId::ROOT,
        focus: root,
    }
}

const MINIMAL_XKB_KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "test" {
        minimum = 8;
        maximum = 255;
        <AE01> = 10;
        <AD01> = 24;
        <LFSH> = 50;
        <LCTL> = 37;
        <LALT> = 64;
        <LWIN> = 133;
        <RTRN> = 36;
        indicator 1 = "Caps Lock";
    };
    xkb_types "test" {
        virtual_modifiers NumLock;
        type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
        type "ALPHABETIC" {
            modifiers = Shift+Lock;
            map[Shift] = Level2;
            map[Lock] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Caps";
        };
    };
    xkb_compatibility "test" {
        interpret Any+AnyOf(all) { action = SetMods(modifiers=modMapMods); };
    };
    xkb_symbols "test" {
        key <AE01> { [ 1, exclam ] };
        key <AD01> { [ q, Q ] };
        key <LFSH> { [ Shift_L ] };
        key <LCTL> { [ Control_L ] };
        key <LALT> { [ Alt_L ] };
        key <LWIN> { [ Super_L ] };
        key <RTRN> { [ Return ] };
        modifier_map Shift { <LFSH> };
        modifier_map Control { <LCTL> };
        modifier_map Mod1 { <LALT> };
        modifier_map Mod4 { <LWIN> };
    };
};"#;

#[test]
fn wayland_ime_state_preedit_commit_delete_and_snapshot() {
    let mut ime = WaylandImeState::default();
    assert!(!ime.is_composing());
    assert!(ime.on_leave().is_none());

    ime.on_enter();
    assert!(ime.entered);
    ime.on_preedit_string(Some("nihao".to_owned()), 2, 5);
    ime.on_delete_surrounding_text(1, 2);
    let evs = ime.on_done(10);
    assert_eq!(ime.serial, 10);
    assert!(ime.is_composing());
    assert_eq!(evs.len(), 2);
    assert!(matches!(
        evs[0],
        ImeEvent::DeleteSurrounding {
            before_bytes: 1,
            after_bytes: 2
        }
    ));
    assert!(matches!(
        &evs[1],
        ImeEvent::Preedit(p) if p.text == "nihao" && p.cursor == Some(2..5) && p.clauses[0].kind == ImeClauseKind::Target
    ));

    assert_eq!(ime.on_leave(), Some(ImeEvent::Cancel));
    assert!(!ime.is_composing());

    ime.on_preedit_string(None, -1, -1);
    let empty_evs = ime.on_done(11);
    assert!(!ime.is_composing());
    assert!(matches!(
        &empty_evs[0],
        ImeEvent::Preedit(p) if p.text.is_empty() && p.cursor.is_none() && p.clauses.is_empty()
    ));

    ime.on_commit_string(Some("ok".to_owned()));
    let commit_evs = ime.on_done(12);
    assert_eq!(commit_evs.len(), 1);
    assert!(matches!(
        &commit_evs[0],
        ImeEvent::Commit { text, replace_range: None } if text == "ok"
    ));

    let snap1 = EditorImeSnapshot {
        editor_id: 1,
        text: String::from("abc"),
        caret_rect: RectF::new(10.2, 20.6, 0.2, 0.4),
    };
    assert_eq!(ime.sync_snapshot(Some(&snap1)), (true, true));
    assert_eq!(ime.sync_snapshot(Some(&snap1)), (true, false));
    let snap2 = EditorImeSnapshot {
        editor_id: 2,
        text: String::from("def"),
        caret_rect: RectF::new(1.0, 2.0, 3.0, 14.0),
    };
    assert_eq!(ime.sync_snapshot(Some(&snap2)), (true, true));
    assert_eq!(ime.sync_snapshot(None), (false, true));
    assert_eq!(
        WaylandImeState::cursor_rect_i32(snap1.caret_rect),
        (10, 21, 1, 1)
    );
}

#[test]
fn linux_button_and_xkb_keysym_mapping() {
    assert_eq!(map_linux_button(0x110), PointerButton::Primary);
    assert_eq!(map_linux_button(0x111), PointerButton::Secondary);
    assert_eq!(map_linux_button(0x112), PointerButton::Middle);
    assert_eq!(map_linux_button(0x113), PointerButton::Back);
    assert_eq!(map_linux_button(0x114), PointerButton::Forward);
    assert_eq!(map_linux_button(0x120), PointerButton::Other(0x120));

    use xkb::keysyms::*;
    let expected = [
        (KEY_a, KeyCode::KeyA),
        (KEY_A, KeyCode::KeyA),
        (KEY_b, KeyCode::KeyB),
        (KEY_c, KeyCode::KeyC),
        (KEY_d, KeyCode::KeyD),
        (KEY_e, KeyCode::KeyE),
        (KEY_f, KeyCode::KeyF),
        (KEY_g, KeyCode::KeyG),
        (KEY_h, KeyCode::KeyH),
        (KEY_i, KeyCode::KeyI),
        (KEY_j, KeyCode::KeyJ),
        (KEY_k, KeyCode::KeyK),
        (KEY_l, KeyCode::KeyL),
        (KEY_m, KeyCode::KeyM),
        (KEY_n, KeyCode::KeyN),
        (KEY_o, KeyCode::KeyO),
        (KEY_p, KeyCode::KeyP),
        (KEY_q, KeyCode::KeyQ),
        (KEY_r, KeyCode::KeyR),
        (KEY_s, KeyCode::KeyS),
        (KEY_t, KeyCode::KeyT),
        (KEY_u, KeyCode::KeyU),
        (KEY_v, KeyCode::KeyV),
        (KEY_w, KeyCode::KeyW),
        (KEY_x, KeyCode::KeyX),
        (KEY_y, KeyCode::KeyY),
        (KEY_z, KeyCode::KeyZ),
        (KEY_0, KeyCode::Digit0),
        (KEY_1, KeyCode::Digit1),
        (KEY_2, KeyCode::Digit2),
        (KEY_3, KeyCode::Digit3),
        (KEY_4, KeyCode::Digit4),
        (KEY_5, KeyCode::Digit5),
        (KEY_6, KeyCode::Digit6),
        (KEY_7, KeyCode::Digit7),
        (KEY_8, KeyCode::Digit8),
        (KEY_9, KeyCode::Digit9),
        (KEY_Return, KeyCode::Enter),
        (KEY_KP_Enter, KeyCode::Enter),
        (KEY_Escape, KeyCode::Escape),
        (KEY_BackSpace, KeyCode::Backspace),
        (KEY_Tab, KeyCode::Tab),
        (KEY_ISO_Left_Tab, KeyCode::Tab),
        (KEY_space, KeyCode::Space),
        (KEY_Delete, KeyCode::Delete),
        (KEY_Insert, KeyCode::Insert),
        (KEY_Home, KeyCode::Home),
        (KEY_End, KeyCode::End),
        (KEY_Page_Up, KeyCode::PageUp),
        (KEY_Page_Down, KeyCode::PageDown),
        (KEY_Left, KeyCode::ArrowLeft),
        (KEY_Right, KeyCode::ArrowRight),
        (KEY_Up, KeyCode::ArrowUp),
        (KEY_Down, KeyCode::ArrowDown),
        (KEY_Shift_L, KeyCode::ShiftLeft),
        (KEY_Shift_R, KeyCode::ShiftRight),
        (KEY_Control_L, KeyCode::ControlLeft),
        (KEY_Control_R, KeyCode::ControlRight),
        (KEY_Alt_L, KeyCode::AltLeft),
        (KEY_Alt_R, KeyCode::AltRight),
        (KEY_Super_L, KeyCode::MetaLeft),
        (KEY_Super_R, KeyCode::MetaRight),
        (KEY_F1, KeyCode::F1),
        (KEY_F2, KeyCode::F2),
        (KEY_F3, KeyCode::F3),
        (KEY_F4, KeyCode::F4),
        (KEY_F5, KeyCode::F5),
        (KEY_F6, KeyCode::F6),
        (KEY_F7, KeyCode::F7),
        (KEY_F8, KeyCode::F8),
        (KEY_F9, KeyCode::F9),
        (KEY_F10, KeyCode::F10),
        (KEY_F11, KeyCode::F11),
        (KEY_F12, KeyCode::F12),
        (KEY_minus, KeyCode::Minus),
        (KEY_equal, KeyCode::Equal),
        (KEY_bracketleft, KeyCode::BracketLeft),
        (KEY_bracketright, KeyCode::BracketRight),
        (KEY_backslash, KeyCode::Backslash),
        (KEY_semicolon, KeyCode::Semicolon),
        (KEY_apostrophe, KeyCode::Quote),
        (KEY_grave, KeyCode::Backquote),
        (KEY_comma, KeyCode::Comma),
        (KEY_period, KeyCode::Period),
        (KEY_slash, KeyCode::Slash),
    ];
    for (sym, code) in expected {
        assert_eq!(map_xkb_keysym(sym), code);
    }
    assert_eq!(map_xkb_keysym(0xDEAD_BEEF), KeyCode::Unknown(0xDEAD_BEEF));
}

#[test]
fn linux_a11y_adapter_and_wayland_state_dispatch() {
    let disp = Dispatcher::new();
    let act_flag = Arc::new(AtomicBool::new(false));
    let mut act_handler = DeferredActivation {
        activated: Arc::clone(&act_flag),
        dispatcher: disp.clone(),
    };
    assert!(act_handler.request_initial_tree().is_none());
    assert!(act_flag.load(std::sync::atomic::Ordering::SeqCst));
    let mut deact_handler = DeferredDeactivation {
        activated: Arc::clone(&act_flag),
    };
    deact_handler.deactivate_accessibility();
    assert!(!act_flag.load(std::sync::atomic::Ordering::SeqCst));

    let action_q = Arc::new(Mutex::new(Vec::new()));
    let mut qa = QueuedActionHandler {
        queue: Arc::clone(&action_q),
        dispatcher: disp.clone(),
    };
    qa.do_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: AkNodeId(1),
        data: None,
    });
    assert_eq!(action_q.lock().len(), 1);

    let mut state = WaylandState::new(SizeF::new(400.0, 300.0), disp.clone());
    assert!(!state.is_configured());
    assert!(!state.is_maximized());
    assert!(!state.is_frame_pending());
    assert_eq!(state.size(), SizeF::new(400.0, 300.0));
    assert_eq!(state.scale(), 1.0);
    assert_eq!(state.cursor(), CursorKind::Default);
    assert_eq!(state.chrome(), &ChromeLayout::default());

    let a11y_active = Cell::new(true);
    let deactivations = Cell::new(0usize);
    let activations = Cell::new(0usize);
    let builds = Cell::new(0usize);
    state.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || a11y_active.get(),
        activate: &mut || {
            a11y_active.set(true);
            activations.set(activations.get() + 1);
        },
        deactivate: &mut || {
            a11y_active.set(false);
            deactivations.set(deactivations.get() + 1);
        },
        build_update: &mut || {
            builds.set(builds.get() + 1);
            Some(sample_tree_update())
        },
    });
    assert!(!a11y_active.get());
    assert_eq!(deactivations.get(), 1);

    state.set_a11y_activated_for_test(true);
    state.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || a11y_active.get(),
        activate: &mut || {
            a11y_active.set(true);
            activations.set(activations.get() + 1);
        },
        deactivate: &mut || {
            a11y_active.set(false);
            deactivations.set(deactivations.get() + 1);
        },
        build_update: &mut || {
            builds.set(builds.get() + 1);
            Some(sample_tree_update())
        },
    });
    assert!(a11y_active.get());
    assert_eq!(activations.get(), 1);
    assert_eq!(builds.get(), 1);
    assert!(state.drain_a11y_actions().is_empty());

    let mut direct_a11y = LinuxA11yAdapter::new(disp);
    direct_a11y.update_window_focus(true);
    assert!(direct_a11y.drain_actions().is_empty());

    state.on_surface_scale(0);
    state.on_surface_scale(2);
    assert_eq!(state.scale(), 2.0);
    let max_bytes = (2u32).to_ne_bytes();
    state.on_toplevel_configure(800, 600, &max_bytes);
    assert!(state.is_maximized());
    assert_eq!(state.size(), SizeF::new(800.0, 600.0));
    state.on_toplevel_configure(0, 0, &[]);
    assert!(!state.is_maximized());
    state.on_toplevel_close();

    state.on_pointer_enter(12.0, 24.0);
    state.on_pointer_motion(30.0, 40.0);
    state.on_pointer_button(0x110, true);
    state.on_pointer_button(0x110, false);
    state.on_pointer_axis(true, 0.0);
    state.on_pointer_axis(false, 5.0);
    state.on_pointer_leave();

    state.on_keyboard_focus(true);
    state.on_keyboard_focus(false);
    state.on_keyboard_key(24, true);
    assert!(!state.set_xkb_keymap_string(String::from("invalid")));
    assert!(state.set_xkb_keymap_string(String::from(MINIMAL_XKB_KEYMAP)));
    state.on_keyboard_modifiers(0x01 | 0x04 | 0x08 | 0x40, 0, 0, 0);
    assert!(state.modifiers().contains(Modifiers::SHIFT));
    assert!(state.modifiers().contains(Modifiers::CTRL));
    assert!(state.modifiers().contains(Modifiers::ALT));
    assert!(state.modifiers().contains(Modifiers::META));
    state.on_keyboard_modifiers(0, 0, 0, 0);
    assert_eq!(state.modifiers(), Modifiers::empty());
    state.on_keyboard_key(24 - 8, true);
    state.on_keyboard_key(24 - 8, false);
    state.on_keyboard_key(36 - 8, true);

    let (ti_client, ti_server) = UnixStream::pair().expect("ti stream pair");
    let ti_conn = Connection::from_socket(ti_client).expect("ti conn");
    let inert_surf = wl_surface::WlSurface::inert(ti_conn.backend().downgrade());
    let inert_wm = xdg_wm_base::XdgWmBase::inert(ti_conn.backend().downgrade());
    let inert_xdg = xdg_surface::XdgSurface::inert(ti_conn.backend().downgrade());
    dispatch_xdg_wm_base_event(&inert_wm, Some(xdg_wm_base::Event::Ping { serial: 1 }));
    dispatch_xdg_wm_base_event(&inert_wm, None);
    dispatch_xdg_surface_event(
        &mut state,
        &inert_xdg,
        &inert_surf,
        Some(xdg_surface::Event::Configure { serial: 2 }),
    );
    dispatch_xdg_surface_event(&mut state, &inert_xdg, &inert_surf, None);
    dispatch_text_input_event(
        &mut state,
        Some(zwp_text_input_v3::Event::Enter {
            surface: inert_surf.clone(),
        }),
    );
    dispatch_text_input_event(
        &mut state,
        Some(zwp_text_input_v3::Event::PreeditString {
            text: Some(String::from("ab")),
            cursor_begin: 0,
            cursor_end: 2,
        }),
    );
    dispatch_text_input_event(
        &mut state,
        Some(zwp_text_input_v3::Event::CommitString {
            text: Some(String::from("cd")),
        }),
    );
    dispatch_text_input_event(
        &mut state,
        Some(zwp_text_input_v3::Event::DeleteSurroundingText {
            before_length: 1,
            after_length: 0,
        }),
    );
    dispatch_text_input_event(
        &mut state,
        Some(zwp_text_input_v3::Event::Done { serial: 7 }),
    );
    dispatch_text_input_event(
        &mut state,
        Some(zwp_text_input_v3::Event::Leave {
            surface: inert_surf,
        }),
    );
    dispatch_text_input_event(&mut state, None);
    drop(ti_server);

    let drained = state.drain_inputs();
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::WindowScaleChanged { .. }))
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::WindowResized { .. }))
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::CloseRequested))
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::PointerEnter { .. }))
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::PointerMove { .. }))
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::PointerDown { .. }))
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::PointerUp { .. }))
    );
    assert!(drained.iter().any(|e| matches!(
        e,
        WindowEvent::Scroll {
            delta: ScrollDelta::Pixels(_),
            ..
        }
    )));
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::PointerLeave))
    );
    assert!(drained.iter().any(|e| matches!(
        e,
        WindowEvent::Key {
            code: KeyCode::KeyQ,
            state: KeyState::Down,
            text: Some(_),
            ..
        }
    )));
    assert!(drained.iter().any(|e| matches!(
        e,
        WindowEvent::Key {
            code: KeyCode::Enter,
            state: KeyState::Down,
            text: None,
            ..
        }
    )));
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, WindowEvent::Ime(ImeEvent::Commit { .. })))
    );
}

#[test]
fn linux_wayland_helpers_and_event_loop_socket() {
    let mut x = 1u8;
    let raw = (&raw mut x).cast::<c_void>();
    assert!(non_null_ptr(std::ptr::null_mut(), "null").is_err());
    assert!(non_null_ptr(raw, "ok").is_ok());
    let _ = init_err("err");

    let (client, server) = UnixStream::pair().expect("unix stream pair");
    let conn = Connection::from_socket(client).expect("wayland conn");
    let queue = conn.new_event_queue::<WaylandState>();
    let disp = Dispatcher::new();
    let mut ev_loop = WaylandEventLoop::new(conn.clone(), queue, disp.clone()).expect("ev loop");
    let mut state = WaylandState::new(SizeF::new(200.0, 150.0), disp.clone());
    disp.post(|| {});
    let _ = ev_loop.dispatcher();
    assert!(ev_loop.pump(&mut state));
    ev_loop.wait(&mut state, 1.0);
    drop(ev_loop);

    drop(server);
    let _ = WaylandHost::from_connection(conn, &WindowConfig::default()).is_err();
    let _ = PointF::ZERO;
}

fn push_wl_msg(out: &mut Vec<u8>, obj: u32, opcode: u16, payload: &[u8]) {
    let size = ((8 + payload.len()) as u32) << 16 | u32::from(opcode);
    out.extend_from_slice(&obj.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(payload);
}

fn push_wl_global(out: &mut Vec<u8>, reg_id: u32, name: u32, iface: &str, version: u32) {
    let mut payload = Vec::new();
    payload.extend_from_slice(&name.to_le_bytes());
    let str_len = (iface.len() + 1) as u32;
    payload.extend_from_slice(&str_len.to_le_bytes());
    payload.extend_from_slice(iface.as_bytes());
    payload.push(0);
    while payload.len() % 4 != 0 {
        payload.push(0);
    }
    payload.extend_from_slice(&version.to_le_bytes());
    push_wl_msg(out, reg_id, 0, &payload);
}

#[test]
fn linux_wayland_dispatch_handlers_and_mock_host() {
    let (client, server) = UnixStream::pair().expect("mock wayland pair");
    let srv_handle = std::thread::spawn(move || {
        let mut s = server;
        let mut reg_id = 0u32;
        let mut hdr = [0u8; 8];
        while s.read_exact(&mut hdr).is_ok() {
            let obj = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
            let word1 = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
            let size = (word1 >> 16) as usize;
            let opcode = (word1 & 0xffff) as u16;
            let mut payload = vec![0u8; size.saturating_sub(8)];
            if !payload.is_empty() && s.read_exact(&mut payload).is_err() {
                break;
            }
            let mut reply = Vec::new();
            if obj == 1 && opcode == 1 && payload.len() >= 4 {
                reg_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                push_wl_global(&mut reply, reg_id, 1, "wl_compositor", 4);
                push_wl_global(&mut reply, reg_id, 2, "xdg_wm_base", 2);
                push_wl_global(&mut reply, reg_id, 3, "wl_seat", 5);
                push_wl_global(&mut reply, reg_id, 4, "zwp_text_input_manager_v3", 1);
                push_wl_global(&mut reply, reg_id, 5, "wl_shm", 1);
            } else if obj == reg_id && opcode == 0 && payload.len() >= 16 {
                if payload.windows(8).any(|w| w == b"wl_seat\0") {
                    let tail = &payload[payload.len() - 4..];
                    let seat_id = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
                    push_wl_msg(&mut reply, seat_id, 0, &3u32.to_le_bytes());
                }
            } else if obj == 1 && opcode == 0 && payload.len() >= 4 {
                let cb_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                push_wl_msg(&mut reply, cb_id, 0, &0u32.to_le_bytes());
                push_wl_msg(&mut reply, 1, 1, &cb_id.to_le_bytes());
            }
            if !reply.is_empty() && s.write_all(&reply).is_err() {
                break;
            }
        }
    });

    let conn = Connection::from_socket(client).expect("mock conn");
    let cfg = WindowConfig {
        title: String::from("kytrix-mock"),
        size: SizeF::new(320.0, 240.0),
        min_size: Some(SizeF::new(100.0, 80.0)),
        max_size: Some(SizeF::new(800.0, 600.0)),
        ..WindowConfig::default()
    };
    let mut host = WaylandHost::from_connection(conn, &cfg).expect("mock WaylandHost");
    let _ = host.xdg_surface();
    let _ = host.surface_handle().expect("surface handle");
    assert_eq!(host.size(), SizeF::new(320.0, 240.0));
    assert_eq!(host.scale_factor(), 1.0);
    assert_eq!(host.refresh_rate_hz(), 60.0);
    assert!(!host.is_maximized());
    assert!(!host.is_minimized());
    assert!(!host.close_requested());
    assert!(!host.uses_macos_chrome());
    assert_eq!(host.macos_traffic_light_inset(), 0.0);
    host.dispatcher().wake();
    host.set_title("updated");
    host.set_dark_mode(false);
    host.set_cursor(CursorKind::Pointer);
    host.set_chrome_layout(ChromeLayout::default());

    let snap = EditorImeSnapshot {
        editor_id: 1,
        text: String::from("abc"),
        caret_rect: RectF::new(4.0, 6.0, 2.0, 14.0),
    };
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(None);

    let active = Cell::new(false);
    host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || active.get(),
        activate: &mut || active.set(true),
        deactivate: &mut || active.set(false),
        build_update: &mut || Some(sample_tree_update()),
    });
    assert!(host.pump());
    let modal_res = host.pump_with_modal_step(&mut |_h| Ok::<(), ()>(()));
    assert_eq!(modal_res, Ok(true));
    host.toggle_maximize();
    host.minimize();
    host.wait_for_next_frame(true, 1.0);
    host.wait_for_next_frame(false, 1.0);
    let _ = host.drain_inputs();
    let _ = host.drain_a11y_actions();
    host.close();
    assert!(host.close_requested());
    drop(host);
    let _ = srv_handle.join();

    let (d_client, d_server) = UnixStream::pair().expect("dispatch pair");
    let d_conn = Connection::from_socket(d_client).expect("dispatch conn");
    let d_queue = d_conn.new_event_queue::<WaylandState>();
    let qh = d_queue.handle();
    let mut state = WaylandState::new(SizeF::new(200.0, 100.0), Dispatcher::new());
    let backend = d_conn.backend().downgrade();
    let surf = wl_surface::WlSurface::inert(backend.clone());
    let cb = wl_callback::WlCallback::inert(backend.clone());
    let wm = xdg_wm_base::XdgWmBase::inert(backend.clone());
    let xdg_surf = xdg_surface::XdgSurface::inert(backend.clone());
    let toplevel = xdg_toplevel::XdgToplevel::inert(backend.clone());
    let seat = wl_seat::WlSeat::inert(backend.clone());
    let pointer = wl_pointer::WlPointer::inert(backend.clone());
    let keyboard = wl_keyboard::WlKeyboard::inert(backend.clone());
    let text_input = zwp_text_input_v3::ZwpTextInputV3::inert(backend);

    <WaylandState as Dispatch<wl_surface::WlSurface, ()>>::event(
        &mut state,
        &surf,
        wl_surface::Event::PreferredBufferScale { factor: 2 },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_callback::WlCallback, ()>>::event(
        &mut state,
        &cb,
        wl_callback::Event::Done { callback_data: 0 },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<xdg_wm_base::XdgWmBase, ()>>::event(
        &mut state,
        &wm,
        xdg_wm_base::Event::Ping { serial: 5 },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<xdg_surface::XdgSurface, wl_surface::WlSurface>>::event(
        &mut state,
        &xdg_surf,
        xdg_surface::Event::Configure { serial: 6 },
        &surf,
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<xdg_toplevel::XdgToplevel, ()>>::event(
        &mut state,
        &toplevel,
        xdg_toplevel::Event::Configure {
            width: 640,
            height: 480,
            states: vec![],
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<xdg_toplevel::XdgToplevel, ()>>::event(
        &mut state,
        &toplevel,
        xdg_toplevel::Event::ConfigureBounds {
            width: 800,
            height: 600,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<xdg_toplevel::XdgToplevel, ()>>::event(
        &mut state,
        &toplevel,
        xdg_toplevel::Event::Close,
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_seat::WlSeat, ()>>::event(
        &mut state,
        &seat,
        wl_seat::Event::Name {
            name: String::from("seat0"),
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Enter {
            serial: 1,
            surface: surf.clone(),
            surface_x: 10.0,
            surface_y: 20.0,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Motion {
            time: 1,
            surface_x: 15.0,
            surface_y: 25.0,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Button {
            serial: 2,
            time: 2,
            button: 0x110,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Button {
            serial: 3,
            time: 3,
            button: 0x110,
            state: WEnum::Value(wl_pointer::ButtonState::Released),
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Axis {
            time: 4,
            axis: WEnum::Value(wl_pointer::Axis::HorizontalScroll),
            value: 3.0,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Axis {
            time: 5,
            axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
            value: -4.0,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Frame,
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_pointer::WlPointer, ()>>::event(
        &mut state,
        &pointer,
        wl_pointer::Event::Leave {
            serial: 4,
            surface: surf.clone(),
        },
        &(),
        &d_conn,
        &qh,
    );

    let mut keymap_file = tempfile::tempfile().expect("keymap tmp");
    keymap_file
        .write_all(MINIMAL_XKB_KEYMAP.as_bytes())
        .expect("write keymap");
    keymap_file.flush().expect("flush keymap");
    keymap_file.seek(SeekFrom::Start(0)).expect("seek keymap");
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd: OwnedFd::from(keymap_file),
            size: MINIMAL_XKB_KEYMAP.len() as u32,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::Enter {
            serial: 5,
            surface: surf.clone(),
            keys: vec![],
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::Modifiers {
            serial: 6,
            mods_depressed: 1,
            mods_latched: 0,
            mods_locked: 0,
            group: 0,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::Key {
            serial: 7,
            time: 6,
            key: 24 - 8,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::Key {
            serial: 8,
            time: 7,
            key: 24 - 8,
            state: WEnum::Value(wl_keyboard::KeyState::Released),
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::RepeatInfo {
            rate: 25,
            delay: 400,
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(
        &mut state,
        &keyboard,
        wl_keyboard::Event::Leave {
            serial: 9,
            surface: surf.clone(),
        },
        &(),
        &d_conn,
        &qh,
    );
    <WaylandState as Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()>>::event(
        &mut state,
        &text_input,
        zwp_text_input_v3::Event::Enter { surface: surf },
        &(),
        &d_conn,
        &qh,
    );

    let events = state.drain_inputs();
    assert!(!events.is_empty());
    drop(d_server);
}
