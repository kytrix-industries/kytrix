#[cfg(target_os = "windows")]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    use platform_desktop_window::{
        linux::window::WaylandHost,
        types::{
            A11ySyncCallbacks, ChromeLayout, CursorKind, EditorImeSnapshot, PointF, RectF, SizeF,
            WindowConfig,
        },
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut sway = Command::new("sway")
        .args(["-c", "/dev/null"])
        .env("XDG_RUNTIME_DIR", tmp.path())
        .env("WLR_BACKENDS", "headless")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("WLR_RENDERER", "pixman")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn headless sway");

    let sock_path = tmp.path().join("wayland-1");
    let start = Instant::now();
    while !sock_path.exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(sock_path.exists(), "headless sway socket not created");

    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", tmp.path());
        std::env::set_var("WAYLAND_DISPLAY", "wayland-1");
    }

    let cfg = WindowConfig {
        title: "kytrix-linux-window".into(),
        size: SizeF::new(240.0, 160.0),
        ..WindowConfig::default()
    };
    let mut host = WaylandHost::connect(&cfg).expect("connect to headless sway");
    assert!(!host.uses_macos_chrome());
    assert_eq!(host.macos_traffic_light_inset(), 0.0);
    assert!(host.refresh_rate_hz() > 0.0);
    let _ = host.surface_handle().expect("wayland surface handle");
    host.dispatcher().wake();
    host.set_title("kytrix-linux-live");
    host.set_dark_mode(false);
    host.set_cursor(CursorKind::Pointer);
    host.set_chrome_layout(ChromeLayout::default());
    let snap = EditorImeSnapshot {
        editor_id: 1,
        text: String::from("hello"),
        caret_rect: RectF {
            origin: PointF::new(10.0, 10.0),
            size: SizeF::new(2.0, 16.0),
        },
    };
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(None);
    let active = std::cell::Cell::new(false);
    host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || active.get(),
        activate: &mut || active.set(true),
        deactivate: &mut || active.set(false),
        build_update: &mut || None,
    });
    assert!(host.pump());
    host.toggle_maximize();
    host.minimize();
    host.wait_for_next_frame(false, 1.0);
    let _ = host.drain_inputs();
    let _ = host.drain_a11y_actions();
    host.close();
    assert!(host.close_requested());
    drop(host);

    let _ = sway.kill();
    let _ = sway.wait();
}

#[cfg(target_os = "macos")]
fn main() {
    use std::{cell::Cell, sync::Arc};

    use accesskit::{Node, NodeId as AkNodeId, Role, TreeId, TreeInfo, TreeUpdate};
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSEvent,
        NSEventModifierFlags, NSEventType, NSView, NSWindow,
    };
    use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
    use objc2_foundation::{
        MainThreadMarker, NSAttributedString, NSNotFound, NSNotification, NSPoint, NSRange, NSRect,
        NSSize, NSString, NSUserDefaults, ns_string,
    };
    use platform_desktop_window::{
        macos::{event_loop::MacOsEventLoop, stealth::MacOsStealthGuard, window::MacOsHost},
        types::{
            A11ySyncCallbacks, ChromeLayout, CursorBitmap, CursorKind, CursorRasterizer,
            Dispatcher, EditorImeSnapshot, PointF, RectF, SizeF, WindowConfig,
        },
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

    let _stealth = MacOsStealthGuard::enter();
    let mtm = MainThreadMarker::new().expect("macOS desktop_platform must run on main thread");
    let app = NSApplication::sharedApplication(mtm);

    let ev_loop = MacOsEventLoop::new(Dispatcher::new()).expect("main-thread event loop");
    let app_def = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def");
    app.postEvent_atStart(&app_def, false);
    assert!(ev_loop.pump_events(&mut |_| true));
    app.postEvent_atStart(&app_def, false);
    assert!(ev_loop.pump_events(&mut |_| false));
    ev_loop.wait_for_next_frame_with(false, 1.0, &|| false, &|| true, &|_| {});
    ev_loop.wait_for_next_frame_with(true, 1.0, &|| true, &|| false, &|_| {});
    ev_loop.wait_for_next_frame_with(true, 2.0, &|| false, &|| false, &|_| {});
    drop(ev_loop);

    let cfg_plain = WindowConfig {
        title: String::from("kytrix-macos-plain"),
        size: SizeF::new(260.0, 180.0),
        min_size: None,
        max_size: None,
        resizable: false,
        borderless_chrome: false,
        dark_mode: false,
    };
    let mut plain_host = MacOsHost::create(&cfg_plain).expect("create plain MacOsHost");
    plain_host.set_cursor(CursorKind::ResizeNwse);
    plain_host.toggle_maximize();
    let pre_active = Cell::new(true);
    plain_host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || pre_active.get(),
        activate: &mut || pre_active.set(true),
        deactivate: &mut || pre_active.set(false),
        build_update: &mut || Some(sample_tree_update()),
    });
    plain_host.close();
    drop(plain_host);

    let cfg = WindowConfig {
        title: String::from("kytrix-macos-window"),
        size: SizeF::new(320.0, 220.0),
        min_size: Some(SizeF::new(120.0, 80.0)),
        max_size: Some(SizeF::new(900.0, 700.0)),
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let rasterizer: CursorRasterizer = Arc::new(|kind, size_px| match kind {
        CursorKind::RowResize => Some(CursorBitmap {
            width: 0,
            height: 4,
            hotspot_x: 0.0,
            hotspot_y: 0.0,
            rgba_premul: Vec::new(),
        }),
        CursorKind::Move => Some(CursorBitmap {
            width: size_px.max(4),
            height: size_px.max(4),
            hotspot_x: 2.0,
            hotspot_y: 2.0,
            rgba_premul: vec![255; size_px.max(4) as usize * size_px.max(4) as usize * 4],
        }),
        _ => None,
    });
    let mut host =
        MacOsHost::create_with_rasterizer(&cfg, Some(rasterizer)).expect("create MacOsHost");
    assert!(host.uses_macos_chrome());
    assert!(host.scale_factor() >= 1.0);
    assert!(host.refresh_rate_hz() > 0.0);
    assert!(!host.is_maximized());
    assert!(!host.is_minimized());
    let _ = host.macos_traffic_light_inset();
    let _ = host.window().metal_layer();
    let dl_slot = host.window().display_link_slot();
    assert!(!dl_slot.is_attached());
    host.window_mut().attach_display_link();
    assert!(dl_slot.is_attached());
    host.window().set_display_link_paused(false);
    host.window().set_display_link_paused(true);
    let _ = host.window().has_display_link_drawable();
    host.window().set_in_modal_loop(true);
    assert!(host.is_in_modal_loop());
    host.window().set_in_modal_loop(false);
    assert!(!host.is_in_modal_loop());
    let _ = host.pending_geometry();
    let handle = host.surface_handle();
    assert!((handle.take_drawable)().is_none());

    host.dispatcher().wake();
    host.set_title("kytrix-macos-live");
    host.set_dark_mode(false);
    host.set_dark_mode(true);
    for cursor in [
        CursorKind::Default,
        CursorKind::Pointer,
        CursorKind::Text,
        CursorKind::Grab,
        CursorKind::Grabbing,
        CursorKind::RowResize,
        CursorKind::Move,
        CursorKind::Move,
        CursorKind::NotAllowed,
    ] {
        host.set_cursor(cursor);
    }
    host.set_chrome_layout(ChromeLayout {
        titlebar_height: 0,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    host.set_chrome_layout(ChromeLayout {
        titlebar_height: 48,
        resize_border: 6,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    host.set_chrome_layout(ChromeLayout {
        titlebar_height: 40,
        resize_border: 6,
        maximize_button_rect: None,
        drag_rects: vec![[0, 0, 260, 40]],
    });

    let ns_win: Retained<NSWindow> = Retained::from(host.window().ns_window());
    let ns_view: Retained<NSView> = Retained::from(host.window().ns_view());
    let _ = ns_win.makeFirstResponder(Some(&ns_view));
    ns_win.setFrame_display(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(340.0, 240.0)),
        false,
    );
    ns_win.setFrame_display_animate(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(320.0, 220.0)),
        false,
        false,
    );
    ns_win.layoutIfNeeded();
    ns_win.update();

    let active = Cell::new(false);
    host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || active.get(),
        activate: &mut || active.set(true),
        deactivate: &mut || active.set(false),
        build_update: &mut || Some(sample_tree_update()),
    });
    assert!(!active.get());

    unsafe {
        let _: bool = msg_send![&*ns_view, acceptsFirstResponder];
        let can_move: bool = msg_send![&*ns_view, mouseDownCanMoveWindow];
        assert!(!can_move);
        let first_mouse: bool = msg_send![&*ns_view, acceptsFirstMouse: None::<&NSEvent>];
        assert!(first_mouse);
        let _: bool = msg_send![&*ns_view, isAccessibilityElement];
        let _: Option<Retained<objc2_foundation::NSArray>> =
            msg_send![&*ns_view, accessibilityChildren];
        let _: Option<Retained<AnyObject>> = msg_send![&*ns_view, accessibilityFocusedUIElement];
        let _: Option<Retained<AnyObject>> =
            msg_send![&*ns_view, accessibilityHitTest: NSPoint::new(10.0, 10.0)];
    }

    host.sync_a11y(A11ySyncCallbacks {
        is_active: &mut || active.get(),
        activate: &mut || active.set(true),
        deactivate: &mut || active.set(false),
        build_update: &mut || Some(sample_tree_update()),
    });
    assert!(active.get());
    let _ = host.drain_a11y_actions();

    let snap = EditorImeSnapshot {
        editor_id: 1,
        text: String::from("hello world"),
        caret_rect: RectF {
            origin: PointF::new(12.0, 14.0),
            size: SizeF::new(2.0, 16.0),
        },
    };
    host.sync_ime_state(Some(&snap));
    host.sync_ime_state(Some(&snap));

    unsafe {
        let marked_s = NSString::from_str("ab");
        let marked_obj: &AnyObject = &marked_s;
        let _: () = msg_send![
            &*ns_view,
            setMarkedText: marked_obj,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        let _: NSRange = msg_send![&*ns_view, selectedRange];
        let _: NSRange = msg_send![&*ns_view, markedRange];
        let _: bool = msg_send![&*ns_view, hasMarkedText];
        let _: Retained<AnyObject> = msg_send![&*ns_view, validAttributesForMarkedText];
        let mut actual_r = NSRange::new(0, 0);
        let _: NSRect = msg_send![
            &*ns_view,
            firstRectForCharacterRange: NSRange::new(0, 1),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: usize = msg_send![&*ns_view, characterIndexForPoint: NSPoint::new(12.0, 14.0)];
        let _: Option<Retained<NSAttributedString>> = msg_send![
            &*ns_view,
            attributedSubstringForProposedRange: NSRange::new(0, 2),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: Option<Retained<NSAttributedString>> = msg_send![
            &*ns_view,
            attributedSubstringForProposedRange: NSRange::new(0, 2),
            actualRange: std::ptr::null_mut::<NSRange>()
        ];
        let _: () = msg_send![&*ns_view, doCommandBySelector: objc2::sel!(noop:)];
        let ins_s = NSString::from_str("x");
        let _: () = msg_send![
            &*ns_view,
            insertText: &*ins_s,
            replacementRange: NSRange::new(NSNotFound as usize, 0)
        ];
        let _: () = msg_send![&*ns_view, unmarkText];
        let _: () = msg_send![&*ns_view, resetCursorRects];
        let _: () = msg_send![&*ns_view, viewDidChangeEffectiveAppearance];
        for name in [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] {
            app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
        app.setAppearance(None);
        let _: () = msg_send![&*ns_view, viewDidChangeEffectiveAppearance];
    }

    let win_num = ns_win.windowNumber();
    let tl_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(14.0, 200.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        1,
        1.0,
    )
    .expect("tl ev");
    let _ = host.window_mut().handle_ns_event(&tl_ev);

    let drag_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 205.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag ev");
    let _ = host.window_mut().handle_ns_event(&drag_ev);
    unsafe {
        let _: () = msg_send![&*ns_view, mouseDown: &*drag_ev];
    }

    let defaults = NSUserDefaults::standardUserDefaults();
    let dbl_key = ns_string!("AppleActionOnDoubleClick");
    let prev_dbl = defaults.objectForKey(dbl_key);
    let max_str = NSString::from_str("Maximize");
    unsafe {
        defaults.setObject_forKey(Some(&max_str), dbl_key);
    }
    let drag_dbl_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 205.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        2,
        1.0,
    )
    .expect("drag dbl ev");
    let _ = host.window_mut().handle_ns_event(&drag_dbl_ev);
    unsafe {
        let _: () = msg_send![&*ns_view, mouseDown: &*drag_dbl_ev];
    }
    let min_str = NSString::from_str("Minimize");
    unsafe {
        defaults.setObject_forKey(Some(&min_str), dbl_key);
    }
    let _ = host.window_mut().handle_ns_event(&drag_dbl_ev);
    unsafe {
        let _: () = msg_send![&*ns_view, mouseDown: &*drag_dbl_ev];
        if let Some(v) = prev_dbl {
            defaults.setObject_forKey(Some(&v), dbl_key);
        } else {
            defaults.removeObjectForKey(dbl_key);
        }
    }

    let l_down = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(50.0, 50.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("l down");
    let l_up = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseUp,
        NSPoint::new(50.0, 50.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("l up");
    let _ = host.window_mut().handle_ns_event(&l_down);
    for btn in [2isize, 3, 4] {
        for ty in [NSEventType::OtherMouseDown, NSEventType::OtherMouseUp] {
            let mev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                ty,
                NSPoint::new(50.0, 50.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                btn,
                1,
                1.0,
            )
            .expect("mev");
            let _ = host.window_mut().handle_ns_event(&mev);
        }
    }
    for ty in [NSEventType::RightMouseDown, NSEventType::RightMouseUp] {
        let rev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            ty,
            NSPoint::new(60.0, 60.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            1,
            1,
            1.0,
        )
        .expect("rev");
        let _ = host.window_mut().handle_ns_event(&rev);
    }
    let _ = host.window_mut().handle_ns_event(&l_up);

    let move_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::MouseMoved,
        NSPoint::new(20.0, 20.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("move ev");
    let _ = host.window_mut().handle_ns_event(&move_ev);
    unsafe {
        let _: () = msg_send![&*ns_view, mouseEntered: &*move_ev];
        let _: () = msg_send![&*ns_view, mouseEntered: &*move_ev];
        let _: () = msg_send![&*ns_view, cursorUpdate: &*move_ev];
        let _: () = msg_send![&*ns_view, mouseExited: &*move_ev];
        let _: () = msg_send![&*ns_view, mouseExited: &*move_ev];
    }

    for (unit, dx, dy) in [
        (CGScrollEventUnit::Pixel, 0i32, 0i32),
        (CGScrollEventUnit::Pixel, 4, -8),
        (CGScrollEventUnit::Line, 0, -2),
    ] {
        let cg_scroll =
            CGEvent::new_scroll_wheel_event2(None, unit, 2, dy, dx, 0).expect("cg scroll");
        let scroll_ev = NSEvent::eventWithCGEvent(&cg_scroll).expect("scroll ev");
        let _ = host.window_mut().handle_ns_event(&scroll_ev);
    }

    for (ty, kc, flags, chars) in [
        (
            NSEventType::KeyDown,
            122u16,
            NSEventModifierFlags::empty(),
            "",
        ),
        (
            NSEventType::KeyDown,
            0u16,
            NSEventModifierFlags::empty(),
            "a",
        ),
        (NSEventType::KeyUp, 0u16, NSEventModifierFlags::empty(), "a"),
        (
            NSEventType::KeyDown,
            0u16,
            NSEventModifierFlags::Command,
            "a",
        ),
        (NSEventType::KeyUp, 0u16, NSEventModifierFlags::Command, "a"),
        (
            NSEventType::KeyDown,
            12u16,
            NSEventModifierFlags::Command,
            "q",
        ),
    ] {
        let ch = NSString::from_str(chars);
        let kev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            ty,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &ch,
            &ch,
            false,
            kc,
        )
        .expect("kev");
        unsafe {
            let _: bool = msg_send![&*ns_view, performKeyEquivalent: &*kev];
        }
        let _ = host.window_mut().handle_ns_event(&kev);
    }
    for flags in [NSEventModifierFlags::Command, NSEventModifierFlags::empty()] {
        let empty = NSString::from_str("");
        let fev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::FlagsChanged,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &empty,
            &empty,
            false,
            55,
        )
        .expect("fev");
        let _ = host.window_mut().handle_ns_event(&fev);
    }

    let del = ns_win.delegate().expect("window delegate");
    let notif = unsafe {
        NSNotification::notificationWithName_object(ns_string!("KytrixNotif"), Some(&ns_win))
    };
    let notif_none = unsafe {
        NSNotification::notificationWithName_object(
            ns_string!("KytrixNotifNone"),
            None::<&AnyObject>,
        )
    };
    unsafe {
        let _: () = msg_send![&*del, windowWillStartLiveResize: &*notif];
        assert!(host.is_in_modal_loop());
        let _: () = msg_send![&*del, windowDidResize: &*notif];
        let _: () = msg_send![&*del, windowDidResize: &*notif_none];
        assert!(host.pending_geometry().is_some());
        let _: () = msg_send![&*del, windowDidChangeBackingProperties: &*notif];
        let _: () = msg_send![&*del, windowDidChangeBackingProperties: &*notif_none];
        let _: () = msg_send![&*del, windowDidChangeScreen: &*notif];
        let _: () = msg_send![&*del, windowDidChangeScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidMiniaturize: &*notif];
        let _: () = msg_send![&*del, windowDidDeminiaturize: &*notif];
        let _: () = msg_send![&*del, windowDidEnterFullScreen: &*notif];
        let _: () = msg_send![&*del, windowDidEnterFullScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidExitFullScreen: &*notif];
        let _: () = msg_send![&*del, windowDidExitFullScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidBecomeKey: &*notif];
        let _ = host.window_mut().handle_ns_event(&l_down);
        host.sync_ime_state(Some(&snap));
        let marked_s2 = NSString::from_str("xy");
        let marked_obj2: &AnyObject = &marked_s2;
        let _: () = msg_send![
            &*ns_view,
            setMarkedText: marked_obj2,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        let _: () = msg_send![&*del, windowDidResignKey: &*notif];
        let _: () = msg_send![&*del, windowDidEndLiveResize: &*notif];
        let close_ret: bool = msg_send![&*del, windowShouldClose: &*ns_win];
        assert!(!close_ret);
        assert!(host.close_requested());
    }

    ns_win.setContentView(None);
    unsafe {
        let mut actual_r = NSRange::new(0, 0);
        let _: NSRect = msg_send![
            &*ns_view,
            firstRectForCharacterRange: NSRange::new(0, 0),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: usize = msg_send![&*ns_view, characterIndexForPoint: NSPoint::new(10.0, 10.0)];
        let _: () = msg_send![&*ns_view, mouseDown: &*l_down];
    }
    ns_win.setContentView(Some(&ns_view));

    host.sync_ime_state(None);
    host.hold_before_input_sample(1.0, false);
    host.hold_before_input_sample(1.0, true);
    host.reveal_after_first_present();
    host.wait_for_next_frame(true, 1.0);
    host.wait_for_next_frame(false, 1.0);
    app.postEvent_atStart(&app_def, false);
    assert!(host.pump());
    host.window().set_in_modal_loop(true);
    app.postEvent_atStart(&app_def, false);
    let modal_ok = host.pump_with_modal_step(&mut |_wh| Ok::<(), ()>(()));
    assert_eq!(modal_ok, Ok(true));
    host.window().set_in_modal_loop(false);
    {
        let wh = host.window_host_mut();
        assert!(wh.uses_macos_chrome());
        let _ = wh.macos_traffic_light_inset();
        let _ = wh.dispatcher();
    }
    let _ = host.drain_inputs();
    let _ = host.drain_a11y_actions();
    host.toggle_maximize();
    host.minimize();
    host.close();
    assert!(host.close_requested());
    drop(host);
    assert!(!dl_slot.is_attached());
}
