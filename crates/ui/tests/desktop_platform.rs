#[cfg(target_os = "windows")]
fn main() {
    use ui::{
        app::Window,
        color::Color,
        event::InputKind,
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        text::{edit::TextEditor, shaper::TextContent},
        tree::{FocusPolicy, NodeId, TextNodeId},
    };

    const CURSORS: [Cursor; 14] = [
        Cursor::Pointer,
        Cursor::Text,
        Cursor::Grab,
        Cursor::Move,
        Cursor::Grabbing,
        Cursor::NotAllowed,
        Cursor::ResizeEw,
        Cursor::ResizeNs,
        Cursor::RowResize,
        Cursor::ResizeNwse,
        Cursor::ResizeNesw,
        Cursor::Crosshair,
        Cursor::Default,
        Cursor::Default,
    ];

    struct WinDesktopTestDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
        drag_node: Option<NodeId>,
        max_node: Option<NodeId>,
        borderless: bool,
    }

    impl WindowDelegate for WinDesktopTestDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            assert!(!ctx.uses_macos_chrome());
            assert_eq!(ctx.macos_traffic_light_inset(), 0.0);
            let root = window.root();
            let drag = window
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(200.0), px(32.0)),
                    VisualStyle::default().with_background(Color::hex(0x1E293B)),
                )
                .unwrap();
            let max_b = window
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(210.0), px(4.0))
                        .size(px(24.0), px(24.0)),
                    VisualStyle::default().with_background(Color::hex(0x334155)),
                )
                .unwrap();
            let ed = window
                .create_text(
                    root,
                    TextNodeId(1),
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(12.0), px(48.0))
                        .size(px(160.0), px(28.0)),
                    VisualStyle::default(),
                    TextContent::plain("win-ime"),
                )
                .unwrap();
            window.set_focus_policy(ed, FocusPolicy::TabStop);
            window.insert_editor(ed, TextEditor::with_text("win-ime"));
            let _ = window.focus_node(ed, true);
            window.activate_a11y();
            self.drag_node = Some(drag);
            self.max_node = Some(max_b);
            ctx.dispatcher().wake();
            self.cmds
                .push(HostCommand::SetTitle("kytrix-win-live".into()));
            self.cmds.push(HostCommand::SetDarkMode(!self.borderless));
            self.cmds
                .push(HostCommand::CopyClipboard("kytrix-win".into()));
            if self.borderless {
                self.cmds.push(HostCommand::ToggleMaximize);
            }
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            true
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            if self.ticks == 1 && self.borderless {
                self.cmds.push(HostCommand::Minimize);
            } else if self.ticks >= CURSORS.len() {
                self.cmds.push(HostCommand::CloseWindow);
            }
            self.ticks <= CURSORS.len()
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            if self.borderless {
                ChromeRegions {
                    titlebar_height: 36.0,
                    resize_border: 6.0,
                    maximize_button: self.max_node,
                    drag_nodes: self.drag_node.into_iter().collect(),
                }
            } else {
                ChromeRegions::default()
            }
        }
        fn current_cursor(&self) -> Cursor {
            CURSORS[self.ticks.min(CURSORS.len() - 1)]
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }
        fn shutdown(&mut self) {}
    }

    let _isolation = ui::headless::HostIsolationGuard::enter();

    DesktopApp::run(
        WindowConfig {
            title: "kytrix-win-borderless".into(),
            size: LogicalSize::new(px(260.0), px(180.0)),
            min_size: Some(LogicalSize::new(px(120.0), px(80.0))),
            max_size: Some(LogicalSize::new(px(900.0), px(700.0))),
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        WinDesktopTestDelegate {
            ticks: 0,
            cmds: Vec::new(),
            drag_node: None,
            max_node: None,
            borderless: true,
        },
    )
    .expect("win desktop borderless");

    DesktopApp::run(
        WindowConfig {
            title: "kytrix-win-plain".into(),
            size: LogicalSize::new(px(220.0), px(150.0)),
            min_size: None,
            max_size: None,
            resizable: false,
            borderless_chrome: false,
            dark_mode: false,
        },
        WinDesktopTestDelegate {
            ticks: 0,
            cmds: Vec::new(),
            drag_node: None,
            max_node: None,
            borderless: false,
        },
    )
    .expect("win desktop plain");
}

#[cfg(target_os = "linux")]
fn main() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    use ui::{
        app::Window,
        color::Color,
        event::InputKind,
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle, VisualStyle},
    };

    let _isolation = ui::headless::HostIsolationGuard::enter();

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

    struct LinuxDesktopTestDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
    }

    impl WindowDelegate for LinuxDesktopTestDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            assert!(!ctx.uses_macos_chrome());
            assert_eq!(ctx.macos_traffic_light_inset(), 0.0);
            let root = window.root();
            let _ = window.create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x2563EB)),
            );
            ctx.dispatcher().wake();
            self.cmds
                .push(HostCommand::SetTitle("kytrix-linux-live".into()));
            self.cmds.push(HostCommand::SetDarkMode(false));
            self.cmds
                .push(HostCommand::CopyClipboard("kytrix-wayland".into()));
            self.cmds.push(HostCommand::ToggleMaximize);
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            true
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            if self.ticks == 1 {
                self.cmds.push(HostCommand::Minimize);
            } else if self.ticks >= 2 {
                self.cmds.push(HostCommand::CloseWindow);
            }
            self.ticks < 2
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            if self.ticks == 0 {
                Cursor::Default
            } else {
                Cursor::Pointer
            }
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }
        fn shutdown(&mut self) {}
    }

    let cfg = WindowConfig {
        title: "kytrix-linux-desktop".into(),
        size: LogicalSize::new(px(240.0), px(160.0)),
        ..WindowConfig::default()
    };
    let res = DesktopApp::run(
        cfg,
        LinuxDesktopTestDelegate {
            ticks: 0,
            cmds: Vec::new(),
        },
    );
    let _ = sway.kill();
    let _ = sway.wait();
    res.expect("linux desktop run");
}

#[cfg(target_os = "macos")]
fn main() {
    use std::cell::Cell;

    use objc2::{
        msg_send,
        rc::Retained,
        runtime::{AnyObject, NSObject},
        sel,
    };
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSAttributedString, NSPoint, NSRange, NSRect, NSSize, NSString,
    };
    use ui::{
        app::Window,
        color::Color,
        event::InputKind,
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{
                ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig,
                WindowDelegate,
            },
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        text::{edit::TextEditor, shaper::TextContent},
        tree::{FocusPolicy, NodeId, TextNodeId},
    };

    const CURSORS: [Cursor; 14] = [
        Cursor::Pointer,
        Cursor::Text,
        Cursor::Grab,
        Cursor::Move,
        Cursor::Grabbing,
        Cursor::NotAllowed,
        Cursor::ResizeEw,
        Cursor::ResizeNs,
        Cursor::RowResize,
        Cursor::ResizeNwse,
        Cursor::ResizeNesw,
        Cursor::Crosshair,
        Cursor::Default,
        Cursor::Default,
    ];

    struct MacOsDesktopTestDelegate {
        ticks: usize,
        cursor_idx: Cell<usize>,
        cmds: Vec<HostCommand>,
        ed_node: Option<NodeId>,
        drag_node: Option<NodeId>,
        dispatcher: Option<Dispatcher>,
        close_immediately: bool,
    }

    impl WindowDelegate for MacOsDesktopTestDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            assert!(ctx.uses_macos_chrome());
            assert!(ctx.macos_traffic_light_inset() >= 72.0);
            self.dispatcher = Some(ctx.dispatcher().clone());
            let root = window.root();
            let drag = window
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(240.0), px(32.0)),
                    VisualStyle::default().with_background(Color::hex(0x1E293B)),
                )
                .expect("drag");
            let ed = window
                .create_text(
                    root,
                    TextNodeId(1),
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(12.0), px(48.0))
                        .size(px(160.0), px(28.0)),
                    VisualStyle::default(),
                    TextContent::plain("hi"),
                )
                .expect("ed");
            window.set_focus_policy(ed, FocusPolicy::TabStop);
            window.insert_editor(ed, TextEditor::new());
            assert!(window.focus_node(ed, true));
            self.drag_node = Some(drag);
            self.ed_node = Some(ed);
            if self.close_immediately {
                self.cmds.push(HostCommand::CloseWindow);
            } else {
                ctx.dispatcher().wake();
                self.cmds
                    .push(HostCommand::SetTitle("kytrix-macos-live".into()));
                self.cmds.push(HostCommand::SetDarkMode(false));
                self.cmds
                    .push(HostCommand::CopyClipboard("kytrix-macos".into()));
                self.cmds
                    .push(HostCommand::OpenUrl("https://example.invalid".into()));
            }
        }

        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            true
        }

        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            if self.close_immediately {
                self.cmds.push(HostCommand::CloseWindow);
                return false;
            }
            let mtm = MainThreadMarker::new().expect("main thread");
            let app = NSApplication::sharedApplication(mtm);
            match self.ticks {
                1 => {
                    if let Some(d) = &self.dispatcher {
                        d.post(|| {});
                    }
                    if let Some(win) = app.windows().firstObject() {
                        win.orderOut(None);
                    }
                    self.cmds.push(HostCommand::SetDarkMode(true));
                }
                2 => {
                    window.activate_a11y();
                    if let Some(win) = app.windows().firstObject() {
                        win.orderOut(None);
                        let frame = win.frame();
                        win.setFrame_display(
                            NSRect::new(
                                frame.origin,
                                NSSize::new(frame.size.width + 40.0, frame.size.height + 20.0),
                            ),
                            true,
                        );
                        let content_h = win.contentRectForFrameRect(win.frame()).size.height;
                        let drag_pt = NSPoint::new(120.0, (content_h - 10.0).max(1.0));
                        for ty in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
                            if let Some(ev) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                                ty,
                                drag_pt,
                                NSEventModifierFlags::empty(),
                                0.0,
                                0,
                                None,
                                0,
                                2,
                                1.0,
                            ) {
                                app.postEvent_atStart(&ev, false);
                            }
                        }
                        if let Some(view) = win.contentView() {
                            let ns_plain = NSString::from_str("hello");
                            let ns_attr = NSAttributedString::from_nsstring(&ns_plain);
                            let ns_other = NSObject::new();
                            let plain_obj: &AnyObject = &ns_plain;
                            let attr_obj: &AnyObject = &ns_attr;
                            let other_obj: &AnyObject = &ns_other;
                            unsafe {
                                let _: () = msg_send![
                                    &*view,
                                    setMarkedText: plain_obj,
                                    selectedRange: NSRange::new(0, 2),
                                    replacementRange: NSRange::new(0, 0)
                                ];
                                let _: () = msg_send![
                                    &*view,
                                    setMarkedText: other_obj,
                                    selectedRange: NSRange::new(0, 0),
                                    replacementRange: NSRange::new(0, 0)
                                ];
                                let _: () = msg_send![
                                    &*view,
                                    setMarkedText: plain_obj,
                                    selectedRange: NSRange::new(0, 2),
                                    replacementRange: NSRange::new(0, 0)
                                ];
                                let _: bool = msg_send![&*view, hasMarkedText];
                                let _: NSRange = msg_send![&*view, markedRange];
                                let _: NSRange = msg_send![&*view, selectedRange];
                                let _: Option<Retained<NSAttributedString>> = msg_send![
                                    &*view,
                                    attributedSubstringForProposedRange: NSRange::new(0, 0),
                                    actualRange: std::ptr::null_mut::<NSRange>()
                                ];
                                let _: Retained<NSArray<NSString>> =
                                    msg_send![&*view, validAttributesForMarkedText];
                                let _: NSRect = msg_send![
                                    &*view,
                                    firstRectForCharacterRange: NSRange::new(0, 1),
                                    actualRange: std::ptr::null_mut::<NSRange>()
                                ];
                                let _: usize = msg_send![
                                    &*view,
                                    characterIndexForPoint: NSPoint::new(0.0, 0.0)
                                ];
                                let _: () = msg_send![&*view, unmarkText];
                                let _: () = msg_send![
                                    &*view,
                                    insertText: attr_obj,
                                    replacementRange: NSRange::new(0, 0)
                                ];
                                let _: () = msg_send![
                                    &*view,
                                    doCommandBySelector: sel!(deleteBackward:)
                                ];
                                let _: () = msg_send![
                                    &*view,
                                    doCommandBySelector: sel!(unknownNoopSelector:)
                                ];
                            }
                        }
                    }
                    let ch = NSString::from_str("z");
                    let empty = NSString::from_str("");
                    if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                        NSEventType::KeyDown,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        &ch,
                        &ch,
                        false,
                        6,
                    ) {
                        app.postEvent_atStart(&ev, false);
                    }
                    if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                        NSEventType::KeyDown,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::Command,
                        0.0,
                        0,
                        None,
                        &empty,
                        &empty,
                        false,
                        55,
                    ) {
                        app.postEvent_atStart(&ev, false);
                    }
                }
                3 => {
                    window.set_title("kytrix-macos-a11y");
                    if let Some(win) = app.windows().firstObject()
                        && let Some(view) = win.contentView()
                    {
                        let ns_plain = NSString::from_str("ab");
                        let plain_obj: &AnyObject = &ns_plain;
                        unsafe {
                            let _: () = msg_send![
                                &*view,
                                setMarkedText: plain_obj,
                                selectedRange: NSRange::new(0, 1),
                                replacementRange: NSRange::new(0, 0)
                            ];
                        }
                    }
                }
                4 => {
                    if let Some(win) = app.windows().firstObject()
                        && let Some(view) = win.contentView()
                    {
                        unsafe {
                            let _: bool = msg_send![&*view, hasMarkedText];
                            let _: NSRange = msg_send![&*view, markedRange];
                            let _: () = msg_send![&*view, unmarkText];
                        }
                    }
                    window.blur_focus();
                    for ty in [
                        NSEventType::MouseMoved,
                        NSEventType::LeftMouseDown,
                        NSEventType::LeftMouseUp,
                        NSEventType::RightMouseDown,
                        NSEventType::RightMouseUp,
                    ] {
                        if let Some(ev) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                            ty,
                            NSPoint::new(100.0, 40.0),
                            NSEventModifierFlags::Shift,
                            0.0,
                            0,
                            None,
                            0,
                            1,
                            1.0,
                        ) {
                            app.postEvent_atStart(&ev, false);
                        }
                    }
                    for unit in [CGScrollEventUnit::Pixel, CGScrollEventUnit::Line] {
                        if let Some(cg) = CGEvent::new_scroll_wheel_event2(None, unit, 2, -4, 2, 0)
                            && let Some(ev) = NSEvent::eventWithCGEvent(&cg)
                        {
                            app.postEvent_atStart(&ev, false);
                        }
                    }
                    let ch = NSString::from_str("a");
                    for (ty, rep) in [
                        (NSEventType::KeyDown, false),
                        (NSEventType::KeyDown, true),
                        (NSEventType::KeyUp, false),
                    ] {
                        if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                            ty,
                            NSPoint::new(0.0, 0.0),
                            NSEventModifierFlags::empty(),
                            0.0,
                            0,
                            None,
                            &ch,
                            &ch,
                            rep,
                            0,
                        ) {
                            app.postEvent_atStart(&ev, false);
                        }
                    }
                    if let Some(ev) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                        NSEventType::ApplicationDefined,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        0,
                        0,
                        0,
                    ) {
                        app.postEvent_atStart(&ev, false);
                    }
                    self.cmds.push(HostCommand::ToggleMaximize);
                }
                5 => {
                    if let Some(win) = app.windows().firstObject() {
                        win.orderOut(None);
                    }
                }
                6 => {
                    if let Some(win) = app.windows().firstObject() {
                        win.orderOut(None);
                    }
                }
                8 | 9 => {
                    return false;
                }
                15 => {
                    self.cmds.push(HostCommand::Minimize);
                }
                16 => {
                    self.cmds.push(HostCommand::CloseWindow);
                }
                _ => {}
            }
            self.ticks < 16
        }

        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions {
                titlebar_height: 32.0,
                resize_border: 6.0,
                maximize_button: None,
                drag_nodes: self.drag_node.into_iter().collect(),
            }
        }

        fn current_cursor(&self) -> Cursor {
            let idx = self.cursor_idx.get();
            self.cursor_idx.set(idx + 1);
            CURSORS[idx.min(CURSORS.len() - 1)]
        }

        fn set_maximized(&mut self, _: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }

        fn shutdown(&mut self) {}
    }

    let mtm = MainThreadMarker::new().expect("main thread");
    let _ = NSApplication::sharedApplication(mtm);
    let isolation = ui::headless::HostIsolationGuard::enter();
    std::thread::spawn(|| {
        let res = DesktopApp::run(
            WindowConfig::default(),
            MacOsDesktopTestDelegate {
                ticks: 0,
                cursor_idx: Cell::new(0),
                cmds: Vec::new(),
                ed_node: None,
                drag_node: None,
                dispatcher: None,
                close_immediately: true,
            },
        );
        assert!(res.is_err());
    })
    .join()
    .expect("off-thread check");

    DesktopApp::run(
        WindowConfig {
            title: "kytrix-macos-desktop".into(),
            size: LogicalSize::new(px(260.0), px(180.0)),
            min_size: Some(LogicalSize::new(px(120.0), px(80.0))),
            max_size: Some(LogicalSize::new(px(900.0), px(700.0))),
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        MacOsDesktopTestDelegate {
            ticks: 0,
            cursor_idx: Cell::new(0),
            cmds: Vec::new(),
            ed_node: None,
            drag_node: None,
            dispatcher: None,
            close_immediately: false,
        },
    )
    .expect("macos desktop run 1");

    DesktopApp::run(
        WindowConfig {
            title: "kytrix-macos-plain".into(),
            size: LogicalSize::new(px(200.0), px(140.0)),
            min_size: None,
            max_size: None,
            resizable: false,
            borderless_chrome: false,
            dark_mode: false,
        },
        MacOsDesktopTestDelegate {
            ticks: 0,
            cursor_idx: Cell::new(0),
            cmds: Vec::new(),
            ed_node: None,
            drag_node: None,
            dispatcher: None,
            close_immediately: true,
        },
    )
    .expect("macos desktop run 2");
    assert!(!isolation.take_captured_spawns().is_empty());
    drop(isolation);
    macos_desktop_chrome_ime_keyboard_cursors_and_a11y();
    macos_dark_appearance_offscreen_ime_discard_and_plain_attr_parity();
    macos_modal_live_resize_and_display_link_fallback_probe();
    macos_a11y_reentrancy_and_raise_probe();
    macos_keyboard_ime_utf16_and_pointer_boundary_probe();
}

#[cfg(target_os = "macos")]
fn macos_desktop_chrome_ime_keyboard_cursors_and_a11y() {
    use std::{cell::RefCell, rc::Rc};

    use objc2::{
        AnyThread, msg_send,
        rc::Retained,
        runtime::{AnyObject, NSObject},
        sel,
    };
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventModifierFlags, NSEventType,
        NSMarkedClauseSegmentAttributeName, NSUnderlineStyle, NSUnderlineStyleAttributeName,
    };
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSAttributedString, NSDictionary, NSNumber, NSPoint, NSRange,
        NSRect, NSString,
    };
    use ui::{
        app::Window,
        controls::{
            button::{Button, ButtonTone},
            input::TextInput,
        },
        event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
        kit::{context::UiContext, surface::CanvasRoot},
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        text::{edit::TextEditor, shaper::TextContent},
        theme::Theme,
        tree::{FocusPolicy, NodeId, TextNodeId},
    };

    struct FullParityDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
        events: Rc<RefCell<Vec<InputKind>>>,
        btn_node: Option<NodeId>,
        ed_node: Option<NodeId>,
        cursor_idx: usize,
    }

    const ALL_CURSORS: [Cursor; 13] = [
        Cursor::Default,
        Cursor::Pointer,
        Cursor::Text,
        Cursor::Grab,
        Cursor::Grabbing,
        Cursor::ResizeNwse,
        Cursor::ResizeNesw,
        Cursor::ResizeNs,
        Cursor::ResizeEw,
        Cursor::Crosshair,
        Cursor::Move,
        Cursor::NotAllowed,
        Cursor::RowResize,
    ];

    impl WindowDelegate for FullParityDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            assert!(ctx.uses_macos_chrome());
            assert!(ctx.macos_traffic_light_inset() >= 72.0);
            let mut uctx = UiContext::new(window, Theme::dark());
            let root = CanvasRoot::mount(&mut uctx, LayoutStyle::default().column());
            let btn = Button::new("Action")
                .tone(ButtonTone::Primary)
                .mount(&mut uctx, root);
            self.btn_node = Some(btn.root());
            let input = TextInput::new("hello")
                .width(px(180.0))
                .mount(&mut uctx, root);
            self.ed_node = Some(input.root());
            let ed = uctx.window.create_text(
                root,
                TextNodeId(99),
                LayoutStyle::default().size(px(180.0), px(28.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            );
            if let Ok(ed_n) = ed {
                uctx.window.set_focus_policy(ed_n, FocusPolicy::TabStop);
                uctx.window
                    .insert_editor(ed_n, TextEditor::with_text("abc"));
                let _ = uctx.window.focus_node(ed_n, true);
                self.ed_node = Some(ed_n);
            }
            uctx.window.activate_a11y();
            self.cmds.push(HostCommand::SetDarkMode(false));
            self.cmds.push(HostCommand::SetDarkMode(true));
        }

        fn handle_input(
            &mut self,
            window: &mut Window,
            _: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            self.events.borrow_mut().push(input.clone());
            window.handle_input(input).handled
        }

        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            self.cursor_idx = (self.cursor_idx + 1) % ALL_CURSORS.len();
            let mtm = MainThreadMarker::new().expect("main thread");
            let app = NSApplication::sharedApplication(mtm);
            if self.ticks == 1
                && let Some(win) = app.windows().firstObject()
                && let Some(view) = win.contentView()
            {
                unsafe {
                    let valid: Retained<NSArray<NSString>> =
                        msg_send![&*view, validAttributesForMarkedText];
                    assert!(valid.len() >= 3);
                    let _: bool = msg_send![&*view, acceptsFirstResponder];
                    let is_ax_el: bool = msg_send![&*view, isAccessibilityElement];
                    assert!(!is_ax_el);
                    let _: Option<Retained<NSArray>> = msg_send![&*view, accessibilityChildren];
                    let _: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityFocusedUIElement];
                    let _: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityHitTest: NSPoint::new(10.0, 10.0)];

                    let seg_txt = NSString::from_str("你好");
                    let thick: Retained<AnyObject> =
                        Retained::cast_unchecked(NSNumber::new_isize(NSUnderlineStyle::Thick.0));
                    let seg_n: Retained<AnyObject> =
                        Retained::cast_unchecked(NSNumber::new_isize(0));
                    let dict = NSDictionary::from_slices(
                        &[
                            NSUnderlineStyleAttributeName,
                            NSMarkedClauseSegmentAttributeName,
                        ],
                        &[&*thick, &*seg_n],
                    );
                    let attr = NSAttributedString::initWithString_attributes(
                        NSAttributedString::alloc(),
                        &seg_txt,
                        Some(&dict),
                    );
                    let attr_obj: &AnyObject = &attr;
                    let _: () = msg_send![
                        &*view,
                        setMarkedText: attr_obj,
                        selectedRange: NSRange::new(0, 2),
                        replacementRange: NSRange::new(0, 0)
                    ];
                    let has_m: bool = msg_send![&*view, hasMarkedText];
                    assert!(has_m);
                    let screen_rect: NSRect = msg_send![
                        &*view,
                        firstRectForCharacterRange: NSRange::new(0, 1),
                        actualRange: std::ptr::null_mut::<NSRange>()
                    ];
                    assert!(screen_rect.size.width >= 1.0);
                    let _: () = msg_send![&*view, unmarkText];
                    let commit_s = NSString::from_str("世界");
                    let commit_obj: &AnyObject = &commit_s;
                    let _: () = msg_send![
                        &*view,
                        insertText: commit_obj,
                        replacementRange: NSRange::new(0, 0)
                    ];
                    let _: () = msg_send![&*view, doCommandBySelector: sel!(deleteBackward:)];
                    let _: () = msg_send![&*view, viewDidChangeEffectiveAppearance];
                    let _ = NSObject::new();
                }

                if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    NSEventType::FlagsChanged,
                    NSPoint::new(0.0, 0.0),
                    NSEventModifierFlags::Command,
                    0.0,
                    0,
                    None,
                    &NSString::from_str(""),
                    &NSString::from_str(""),
                    false,
                    55,
                ) {
                    app.postEvent_atStart(&ev, false);
                }
                if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    NSEventType::KeyDown,
                    NSPoint::new(0.0, 0.0),
                    NSEventModifierFlags::Command,
                    0.0,
                    0,
                    None,
                    &NSString::from_str("a"),
                    &NSString::from_str("a"),
                    false,
                    0,
                ) {
                    app.postEvent_atStart(&ev, false);
                }
                if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    NSEventType::FlagsChanged,
                    NSPoint::new(0.0, 0.0),
                    NSEventModifierFlags::empty(),
                    0.0,
                    0,
                    None,
                    &NSString::from_str(""),
                    &NSString::from_str(""),
                    false,
                    55,
                ) {
                    app.postEvent_atStart(&ev, false);
                }
                if let Some(ev) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    NSEventType::OtherMouseDown,
                    NSPoint::new(40.0, 40.0),
                    NSEventModifierFlags::empty(),
                    0.0,
                    0,
                    None,
                    2,
                    1,
                    1.0,
                ) {
                    app.postEvent_atStart(&ev, false);
                }
                if let Some(ev) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    NSEventType::OtherMouseUp,
                    NSPoint::new(40.0, 40.0),
                    NSEventModifierFlags::empty(),
                    0.0,
                    0,
                    None,
                    2,
                    1,
                    1.0,
                ) {
                    app.postEvent_atStart(&ev, false);
                }
            }
            if self.ticks > ALL_CURSORS.len() {
                self.cmds.push(HostCommand::CloseWindow);
                false
            } else {
                true
            }
        }

        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions {
                titlebar_height: 40.0,
                resize_border: 0.0,
                maximize_button: self.btn_node,
                drag_nodes: Vec::new(),
            }
        }

        fn current_cursor(&self) -> Cursor {
            ALL_CURSORS[self.cursor_idx]
        }

        fn set_maximized(&mut self, _: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }

        fn shutdown(&mut self) {}
    }

    let _isolation = ui::headless::HostIsolationGuard::enter();
    let captured = Rc::new(RefCell::new(Vec::new()));
    DesktopApp::run(
        WindowConfig {
            title: String::from("macos-parity"),
            size: LogicalSize::new(px(320.0), px(220.0)),
            min_size: Some(LogicalSize::new(px(160.0), px(120.0))),
            max_size: Some(LogicalSize::new(px(1024.0), px(768.0))),
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        FullParityDelegate {
            ticks: 0,
            cmds: Vec::new(),
            events: Rc::clone(&captured),
            btn_node: None,
            ed_node: None,
            cursor_idx: 0,
        },
    )
    .expect("macos parity desktop run");

    let evs = captured.borrow();
    assert!(evs.iter().any(|e| matches!(
        e,
        InputKind::Key {
            code: KeyCode::MetaLeft,
            state: KeyState::Down,
            ..
        }
    )));
    assert!(evs.iter().any(|e| matches!(
        e,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers,
            ..
        } if modifiers.contains(Modifiers::META)
    )));
    assert!(evs.iter().any(|e| matches!(
        e,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Up,
            ..
        }
    )));
    assert!(evs.iter().any(|e| matches!(
        e,
        InputKind::PointerDown {
            button: PointerButton::Middle,
            ..
        }
    )));
}

#[cfg(target_os = "macos")]
fn macos_dark_appearance_offscreen_ime_discard_and_plain_attr_parity() {
    use std::{cell::RefCell, rc::Rc};

    use objc2::{AnyThread, msg_send, rc::Retained, runtime::AnyObject, sel};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameDarkAqua, NSApplication, NSEvent, NSEventModifierFlags,
        NSEventType, NSFont, NSFontAttributeName, NSWindow,
    };
    use objc2_foundation::{
        MainThreadMarker, NSAttributedString, NSDictionary, NSNotification, NSPoint, NSRange,
        NSString, ns_string,
    };
    use ui::{
        app::Window,
        event::{ImeEvent, InputKind},
        kit::{context::UiContext, surface::CanvasRoot},
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        text::{edit::TextEditor, shaper::TextContent},
        theme::Theme,
        tree::{FocusPolicy, NodeId, TextNodeId},
    };

    struct ParityDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
        events: Rc<RefCell<Vec<InputKind>>>,
        ed_node: Option<NodeId>,
    }

    impl WindowDelegate for ParityDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            let mut uctx = UiContext::new(window, Theme::dark());
            let root = CanvasRoot::mount(&mut uctx, LayoutStyle::default().column());
            let ed = uctx
                .window
                .create_text(
                    root,
                    TextNodeId(101),
                    LayoutStyle::default().size(px(180.0), px(28.0)),
                    VisualStyle::default(),
                    TextContent::plain("abc"),
                )
                .expect("ed");
            uctx.window.set_focus_policy(ed, FocusPolicy::TabStop);
            uctx.window.insert_editor(ed, TextEditor::with_text("abc"));
            assert!(uctx.window.focus_node(ed, true));
            self.ed_node = Some(ed);
            self.cmds.push(HostCommand::SetDarkMode(false));
        }

        fn handle_input(
            &mut self,
            window: &mut Window,
            _: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            self.events.borrow_mut().push(input.clone());
            window.handle_input(input).handled
        }

        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            let mtm = MainThreadMarker::new().expect("main thread");
            let app = NSApplication::sharedApplication(mtm);
            let current_win: Option<Retained<NSWindow>> = app
                .windows()
                .iter()
                .filter(|w| {
                    w.contentView().is_some_and(|v| unsafe {
                        msg_send![
                            &*v,
                            respondsToSelector: sel!(setMarkedText:selectedRange:replacementRange:)
                        ]
                    })
                })
                .last();
            match self.ticks {
                1 => {
                    if let Some(win) = current_win {
                        win.setFrameOrigin(NSPoint::new(-50000.0, -50000.0));
                        if let Some(del) = win.delegate() {
                            let notif = unsafe {
                                NSNotification::notificationWithName_object(
                                    ns_string!("KytrixScreenFallback"),
                                    Some(&win),
                                )
                            };
                            unsafe {
                                let _: () = msg_send![&*del, windowDidChangeScreen: &*notif];
                            }
                        }
                        if let Some(view) = win.contentView() {
                            let plain_s = NSString::from_str("plain");
                            let font = NSFont::systemFontOfSize(13.0);
                            let font_obj: &AnyObject = &font;
                            let dict = NSDictionary::from_slices(
                                &[unsafe { NSFontAttributeName }],
                                &[font_obj],
                            );
                            let attr = unsafe {
                                NSAttributedString::initWithString_attributes(
                                    NSAttributedString::alloc(),
                                    &plain_s,
                                    Some(&dict),
                                )
                            };
                            let attr_obj: &AnyObject = &attr;
                            unsafe {
                                let _: () = msg_send![&*view, viewDidChangeEffectiveAppearance];
                                let _: () = msg_send![&*view, viewDidChangeEffectiveAppearance];
                                let _: () = msg_send![
                                    &*view,
                                    setMarkedText: attr_obj,
                                    selectedRange: NSRange::new(0, 2),
                                    replacementRange: NSRange::new(0, 0)
                                ];
                            }
                        }
                    }
                }
                2 => {
                    window.blur_focus();
                }
                3 => {
                    if let Some(ed) = self.ed_node {
                        let _ = window.focus_node(ed, true);
                    }
                    let ch_a = NSString::from_str("a");
                    if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                        NSEventType::KeyDown,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        &ch_a,
                        &ch_a,
                        false,
                        0,
                    ) {
                        app.postEvent_atStart(&ev, false);
                    }
                    let empty = NSString::from_str("");
                    if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                        NSEventType::KeyDown,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        &empty,
                        &empty,
                        false,
                        122,
                    ) {
                        app.postEvent_atStart(&ev, false);
                    }
                }
                4 => {
                    if let Some(win) = current_win {
                        let _ = win.makeFirstResponder(None);
                    }
                    window.blur_focus();
                }
                _ => {
                    self.cmds.push(HostCommand::CloseWindow);
                    return false;
                }
            }
            true
        }

        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }

        fn set_maximized(&mut self, _: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }

        fn shutdown(&mut self) {}
    }

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    let _isolation = ui::headless::HostIsolationGuard::enter();
    unsafe {
        let dark: Option<Retained<NSAppearance>> =
            NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua);
        app.setAppearance(dark.as_deref());
    }
    let events = Rc::new(RefCell::new(Vec::new()));
    let res = DesktopApp::run(
        WindowConfig {
            title: String::from("macos-dark-parity"),
            size: LogicalSize::new(px(280.0), px(180.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: false,
        },
        ParityDelegate {
            ticks: 0,
            cmds: Vec::new(),
            events: Rc::clone(&events),
            ed_node: None,
        },
    );
    app.setAppearance(None);
    res.expect("macos dark parity desktop run");

    let evs = events.borrow();
    assert!(evs.iter().any(|e| matches!(
        e,
        InputKind::Ime(ImeEvent::Preedit(p)) if p.text == "plain" && p.clauses.len() == 1
    )));
}

#[cfg(target_os = "macos")]
fn macos_modal_live_resize_and_display_link_fallback_probe() {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use objc2::{msg_send, rc::Retained};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
        NSWindow,
    };
    use objc2_foundation::{MainThreadMarker, NSNotification, NSPoint, NSRect, NSSize, ns_string};
    use ui::{
        app::Window,
        color::Color,
        event::InputKind,
        headless::RenderStats,
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle, VisualStyle},
    };

    const TITLE: &str = "macos-modal-resize-probe";

    struct ModalResizeDelegate {
        ticks: usize,
        should_close: Arc<AtomicBool>,
        frames: Rc<RefCell<Vec<(LogicalSize, RenderStats)>>>,
        resizes: Rc<RefCell<Vec<LogicalSize>>>,
    }

    impl WindowDelegate for ModalResizeDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            let root = window.root();
            let _ = window.create_box(
                root,
                LayoutStyle::default().fill(),
                VisualStyle::default().with_background(Color::hex(0x1E293B)),
            );
            let disp = ctx.dispatcher().clone();
            let should_close = Arc::clone(&self.should_close);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                let d1 = disp.clone();
                let sc1 = Arc::clone(&should_close);
                disp.post(move || {
                    let mtm = MainThreadMarker::new().expect("main thread");
                    let app = NSApplication::sharedApplication(mtm);
                    assert_eq!(
                        app.activationPolicy(),
                        NSApplicationActivationPolicy::Accessory
                    );
                    let win: Retained<NSWindow> = app
                        .windows()
                        .iter()
                        .filter(|w| w.title().to_string() == TITLE)
                        .last()
                        .expect("modal probe window");
                    assert!(!win.isVisible());
                    assert_eq!(win.alphaValue(), 0.0);
                    assert!(win.ignoresMouseEvents());
                    let view = win.contentView().expect("content view");
                    let layer = view.layer().expect("metal layer");
                    let pre_modal_tx: bool = unsafe { msg_send![&*layer, presentsWithTransaction] };
                    assert!(!pre_modal_tx);
                    let del = win.delegate().expect("window delegate");
                    let notif = unsafe {
                        NSNotification::notificationWithName_object(
                            ns_string!("KytrixModalStart"),
                            Some(&win),
                        )
                    };
                    unsafe {
                        let _: () = msg_send![&*del, windowWillStartLiveResize: &*notif];
                    }
                    let origin = win.frame().origin;
                    win.setFrame_display(
                        NSRect::new(origin, NSSize::new(360.0, 260.0)),
                        true,
                    );
                    if let Some(ev) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                        NSEventType::ApplicationDefined,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        0,
                        0,
                        0,
                    ) {
                        app.postEvent_atStart(&ev, false);
                    }
                    let d2 = d1.clone();
                    let sc2 = Arc::clone(&sc1);
                    d1.post(move || {
                        let mtm = MainThreadMarker::new().expect("main thread");
                        let app = NSApplication::sharedApplication(mtm);
                        let win: Retained<NSWindow> = app
                            .windows()
                            .iter()
                            .filter(|w| w.title().to_string() == TITLE)
                            .last()
                            .expect("modal probe window");
                        let origin = win.frame().origin;
                        win.setFrame_display(
                            NSRect::new(origin, NSSize::new(420.0, 300.0)),
                            true,
                        );
                        if let Some(ev) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                            NSEventType::ApplicationDefined,
                            NSPoint::new(0.0, 0.0),
                            NSEventModifierFlags::empty(),
                            0.0,
                            0,
                            None,
                            0,
                            0,
                            0,
                        ) {
                            app.postEvent_atStart(&ev, false);
                        }
                        let d3 = d2.clone();
                        let sc3 = Arc::clone(&sc2);
                        d2.post(move || {
                            let mtm = MainThreadMarker::new().expect("main thread");
                            let app = NSApplication::sharedApplication(mtm);
                            let win: Retained<NSWindow> = app
                                .windows()
                                .iter()
                                .filter(|w| w.title().to_string() == TITLE)
                                .last()
                                .expect("modal probe window");
                            let view = win.contentView().expect("content view");
                            let layer = view.layer().expect("metal layer");
                            let in_modal_tx: bool =
                                unsafe { msg_send![&*layer, presentsWithTransaction] };
                            assert!(in_modal_tx);
                            let del = win.delegate().expect("window delegate");
                            let notif = unsafe {
                                NSNotification::notificationWithName_object(
                                    ns_string!("KytrixModalEnd"),
                                    Some(&win),
                                )
                            };
                            unsafe {
                                let _: () = msg_send![&*del, windowDidEndLiveResize: &*notif];
                            }
                            let origin = win.frame().origin;
                            win.setFrame_display(
                                NSRect::new(origin, NSSize::new(300.0, 220.0)),
                                true,
                            );
                            d3.post(move || {
                                let mtm = MainThreadMarker::new().expect("main thread");
                                let app = NSApplication::sharedApplication(mtm);
                                let win: Retained<NSWindow> = app
                                    .windows()
                                    .iter()
                                    .filter(|w| w.title().to_string() == TITLE)
                                    .last()
                                    .expect("modal probe window");
                                let view = win.contentView().expect("content view");
                                let layer = view.layer().expect("metal layer");
                                let post_modal_tx: bool =
                                    unsafe { msg_send![&*layer, presentsWithTransaction] };
                                assert!(!post_modal_tx);
                                sc3.store(true, Ordering::Release);
                            });
                        });
                    });
                });
            });
        }

        fn handle_input(
            &mut self,
            _: &mut Window,
            _: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            if let InputKind::WindowResized { size, .. } = input {
                self.resizes.borrow_mut().push(*size);
            }
            true
        }

        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            false
        }

        fn chrome_regions(&self, window: &Window) -> ChromeRegions {
            self.frames
                .borrow_mut()
                .push((window.viewport(), window.last_render_stats()));
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }

        fn set_maximized(&mut self, _: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.should_close.load(Ordering::Acquire) {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }

        fn shutdown(&mut self) {}
    }

    let _isolation = ui::headless::HostIsolationGuard::enter();
    let frames = Rc::new(RefCell::new(Vec::new()));
    let resizes = Rc::new(RefCell::new(Vec::new()));
    let should_close = Arc::new(AtomicBool::new(false));
    DesktopApp::run(
        WindowConfig {
            title: TITLE.into(),
            size: LogicalSize::new(px(280.0), px(180.0)),
            min_size: Some(LogicalSize::new(px(160.0), px(120.0))),
            max_size: Some(LogicalSize::new(px(1024.0), px(768.0))),
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        ModalResizeDelegate {
            ticks: 0,
            should_close,
            frames: Rc::clone(&frames),
            resizes: Rc::clone(&resizes),
        },
    )
    .expect("modal resize probe");

    let recorded_frames = frames.borrow();
    let recorded_resizes = resizes.borrow();
    assert!(recorded_resizes.len() >= 3);
    assert!(
        recorded_frames
            .iter()
            .all(|(_, st)| !st.skipped && st.backend_name.contains("Metal")),
        "unexpected skipped/backend frame: {recorded_frames:?}"
    );
    for r in recorded_resizes.iter() {
        assert!(recorded_frames.iter().any(|(vp, _)| vp == r));
    }
}

#[cfg(target_os = "macos")]
fn macos_a11y_reentrancy_and_raise_probe() {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{NSApplication, NSWindow};
    use objc2_foundation::{MainThreadMarker, NSArray, NSNotification, NSPoint, ns_string};
    use ui::{
        app::Window,
        controls::button::{Button, ButtonTone},
        event::InputKind,
        kit::{context::UiContext, surface::CanvasRoot},
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle},
        theme::Theme,
        tree::NodeId,
    };

    const TITLE: &str = "macos-a11y-reentrancy-probe";

    struct A11yProbeDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
        btn1: Option<NodeId>,
        btn2: Option<NodeId>,
    }

    impl WindowDelegate for A11yProbeDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            let mut uctx = UiContext::new(window, Theme::dark());
            let root = CanvasRoot::mount(&mut uctx, LayoutStyle::default().column());
            let b1 = Button::new("First")
                .tone(ButtonTone::Primary)
                .mount(&mut uctx, root);
            let b2 = Button::new("Second")
                .tone(ButtonTone::Secondary)
                .mount(&mut uctx, root);
            let _ = uctx.window.focus_node(b1.root(), true);
            uctx.window.activate_a11y();
            self.btn1 = Some(b1.root());
            self.btn2 = Some(b2.root());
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
            self.ticks += 1;
            let mtm = MainThreadMarker::new().expect("main thread");
            let app = NSApplication::sharedApplication(mtm);
            let win: Retained<NSWindow> = app
                .windows()
                .iter()
                .filter(|w| w.title().to_string() == TITLE)
                .last()
                .expect("a11y probe window");
            let view = win.contentView().expect("content view");
            let del = win.delegate().expect("window delegate");
            match self.ticks {
                2 => unsafe {
                    let is_ax: bool = msg_send![&*view, isAccessibilityElement];
                    assert!(!is_ax);
                    let children: Option<Retained<NSArray>> =
                        msg_send![&*view, accessibilityChildren];
                    assert!(children.as_ref().is_some_and(|c| !c.is_empty()));
                    let focused: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityFocusedUIElement];
                    assert!(focused.is_some());
                    let hit_rect = win.convertRectToScreen(view.convertRect_toView(
                        objc2_foundation::NSRect::new(
                            NSPoint::new(20.0, 180.0),
                            objc2_foundation::NSSize::new(1.0, 1.0),
                        ),
                        None,
                    ));
                    let _: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityHitTest: hit_rect.origin];
                    let notif = NSNotification::notificationWithName_object(
                        ns_string!("KytrixA11yFocus"),
                        Some(&win),
                    );
                    let _: () = msg_send![&*del, windowDidResignKey: &*notif];
                    let _: Option<Retained<NSArray>> = msg_send![&*view, accessibilityChildren];
                    let _: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityFocusedUIElement];
                    let _: () = msg_send![&*del, windowDidBecomeKey: &*notif];
                    let _: Option<Retained<NSArray>> = msg_send![&*view, accessibilityChildren];
                    let focused_after: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityFocusedUIElement];
                    assert!(focused_after.is_some());
                    if let Some(b2) = self.btn2 {
                        let _ = window.focus_node(b2, true);
                    }
                    window.set_title("macos-a11y-reentrancy-probe-updated");
                },
                3 => unsafe {
                    let children: Option<Retained<NSArray>> =
                        msg_send![&*view, accessibilityChildren];
                    assert!(children.as_ref().is_some_and(|c| !c.is_empty()));
                    let focused: Option<Retained<AnyObject>> =
                        msg_send![&*view, accessibilityFocusedUIElement];
                    assert!(focused.is_some());
                    let notif = NSNotification::notificationWithName_object(
                        ns_string!("KytrixA11yFocus2"),
                        Some(&win),
                    );
                    let _: () = msg_send![&*del, windowDidResignKey: &*notif];
                    let _: () = msg_send![&*del, windowDidBecomeKey: &*notif];
                    self.cmds.push(HostCommand::CloseWindow);
                    return false;
                },
                _ => {}
            }
            true
        }

        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }

        fn set_maximized(&mut self, _: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }

        fn shutdown(&mut self) {}
    }

    let _isolation = ui::headless::HostIsolationGuard::enter();
    DesktopApp::run(
        WindowConfig {
            title: TITLE.into(),
            size: LogicalSize::new(px(320.0), px(220.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        A11yProbeDelegate {
            ticks: 0,
            cmds: Vec::new(),
            btn1: None,
            btn2: None,
        },
    )
    .expect("a11y reentrancy probe");
}

#[cfg(target_os = "macos")]
fn macos_keyboard_ime_utf16_and_pointer_boundary_probe() {
    use std::{cell::RefCell, rc::Rc};

    use objc2::{AnyThread, msg_send, rc::Retained, runtime::AnyObject, sel};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventModifierFlags, NSEventType,
        NSMarkedClauseSegmentAttributeName, NSUnderlineStyle, NSUnderlineStyleAttributeName,
        NSWindow,
    };
    use objc2_core_foundation::CGPoint;
    use objc2_core_graphics::{CGEvent, CGEventField, CGEventType, CGMouseButton};
    use objc2_foundation::{
        MainThreadMarker, NSAttributedString, NSDictionary, NSMutableAttributedString, NSNotFound,
        NSNotification, NSNumber, NSPoint, NSRange, NSRect, NSSize, NSString, ns_string,
    };
    use ui::{
        app::Window,
        event::{ImeClauseKind, ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton},
        kit::{context::UiContext, surface::CanvasRoot},
        math::{LogicalSize, px},
        reactive::ReactiveRuntime,
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        text::{edit::TextEditor, shaper::TextContent},
        theme::Theme,
        tree::{FocusPolicy, NodeId, TextNodeId},
    };

    const TITLE: &str = "macos-kbd-ime-probe";

    struct KbdImeProbeDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
        events: Rc<RefCell<Vec<InputKind>>>,
        ed1: Option<NodeId>,
        ed2: Option<NodeId>,
    }

    fn post_key(
        app: &NSApplication,
        ty: NSEventType,
        flags: NSEventModifierFlags,
        chars: &str,
        key_code: u16,
    ) {
        let s = NSString::from_str(chars);
        if let Some(ev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            ty,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &s,
            &s,
            false,
            key_code,
        ) {
            app.postEvent_atStart(&ev, false);
        }
    }

    fn make_multiclause_emoji_marked_text() -> Retained<NSMutableAttributedString> {
        let raw = NSString::from_str("a😀b");
        let mut_attr =
            NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &raw);
        unsafe {
            let s0: Retained<AnyObject> =
                Retained::cast_unchecked(NSNumber::new_isize(NSUnderlineStyle::Single.0));
            let seg0: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_isize(0));
            let d0 = NSDictionary::from_slices(
                &[
                    NSUnderlineStyleAttributeName,
                    NSMarkedClauseSegmentAttributeName,
                ],
                &[&*s0, &*seg0],
            );
            mut_attr.setAttributes_range(Some(&d0), NSRange::new(0, 1));

            let s1: Retained<AnyObject> =
                Retained::cast_unchecked(NSNumber::new_isize(NSUnderlineStyle::Thick.0));
            let seg1: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_isize(1));
            let d1 = NSDictionary::from_slices(
                &[
                    NSUnderlineStyleAttributeName,
                    NSMarkedClauseSegmentAttributeName,
                ],
                &[&*s1, &*seg1],
            );
            mut_attr.setAttributes_range(Some(&d1), NSRange::new(1, 2));

            let s2: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_isize(0));
            let seg2: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_isize(2));
            let d2 = NSDictionary::from_slices(
                &[
                    NSUnderlineStyleAttributeName,
                    NSMarkedClauseSegmentAttributeName,
                ],
                &[&*s2, &*seg2],
            );
            mut_attr.setAttributes_range(Some(&d2), NSRange::new(3, 1));
        }
        mut_attr
    }

    impl WindowDelegate for KbdImeProbeDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            let mut uctx = UiContext::new(window, Theme::dark());
            let root = CanvasRoot::mount(&mut uctx, LayoutStyle::default().column());
            let ed1 = uctx
                .window
                .create_text(
                    root,
                    TextNodeId(201),
                    LayoutStyle::default().size(px(180.0), px(28.0)),
                    VisualStyle::default(),
                    TextContent::plain("base"),
                )
                .expect("ed1");
            uctx.window.set_focus_policy(ed1, FocusPolicy::TabStop);
            uctx.window
                .insert_editor(ed1, TextEditor::with_text("base"));

            let ed2 = uctx
                .window
                .create_text(
                    root,
                    TextNodeId(202),
                    LayoutStyle::default().size(px(180.0), px(28.0)),
                    VisualStyle::default(),
                    TextContent::plain("other"),
                )
                .expect("ed2");
            uctx.window.set_focus_policy(ed2, FocusPolicy::TabStop);
            uctx.window
                .insert_editor(ed2, TextEditor::with_text("other"));

            assert!(uctx.window.focus_node(ed1, true));
            self.ed1 = Some(ed1);
            self.ed2 = Some(ed2);
        }

        fn handle_input(
            &mut self,
            window: &mut Window,
            _: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            self.events.borrow_mut().push(input.clone());
            window.handle_input(input).handled
        }

        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            let mtm = MainThreadMarker::new().expect("main thread");
            let app = NSApplication::sharedApplication(mtm);
            let win: Retained<NSWindow> = app
                .windows()
                .iter()
                .filter(|w| w.title().to_string() == TITLE)
                .last()
                .expect("kbd ime probe window");
            let view = win.contentView().expect("content view");
            let del = win.delegate().expect("window delegate");

            match self.ticks {
                2 => {
                    post_key(
                        &app,
                        NSEventType::FlagsChanged,
                        NSEventModifierFlags::Command,
                        "",
                        55,
                    );
                    for (ch, kc) in [("a", 0u16), ("c", 8), ("v", 9), ("x", 7), ("z", 6)] {
                        post_key(
                            &app,
                            NSEventType::KeyDown,
                            NSEventModifierFlags::Command,
                            ch,
                            kc,
                        );
                    }
                    post_key(
                        &app,
                        NSEventType::FlagsChanged,
                        NSEventModifierFlags::empty(),
                        "",
                        55,
                    );

                    post_key(
                        &app,
                        NSEventType::FlagsChanged,
                        NSEventModifierFlags::Command,
                        "",
                        54,
                    );
                    post_key(
                        &app,
                        NSEventType::KeyDown,
                        NSEventModifierFlags::Command,
                        "k",
                        40,
                    );
                    post_key(
                        &app,
                        NSEventType::FlagsChanged,
                        NSEventModifierFlags::empty(),
                        "",
                        54,
                    );
                    for (ty, kc, flags, ch) in [
                        (
                            NSEventType::KeyDown,
                            11u16,
                            NSEventModifierFlags::Command,
                            "b",
                        ),
                        (
                            NSEventType::KeyDown,
                            12u16,
                            NSEventModifierFlags::Command,
                            "q",
                        ),
                        (
                            NSEventType::KeyDown,
                            0u16,
                            NSEventModifierFlags::empty(),
                            "a",
                        ),
                        (
                            NSEventType::KeyUp,
                            11u16,
                            NSEventModifierFlags::Command,
                            "b",
                        ),
                    ] {
                        let s = NSString::from_str(ch);
                        if let Some(kev) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                            ty,
                            NSPoint::new(0.0, 0.0),
                            flags,
                            0.0,
                            0,
                            None,
                            &s,
                            &s,
                            false,
                            kc,
                        ) {
                            unsafe {
                                let _: bool = msg_send![&*view, performKeyEquivalent: &*kev];
                            }
                        }
                    }
                    let win_num = win.windowNumber();
                    if let Some(drag_ev) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                        NSEventType::LeftMouseDown,
                        NSPoint::new(140.0, 195.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        win_num,
                        None,
                        0,
                        1,
                        1.0,
                    ) {
                        unsafe {
                            let _: () = msg_send![&*view, mouseDown: &*drag_ev];
                        }
                    }
                    if let Some(app_def) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                        NSEventType::ApplicationDefined,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        0,
                        0,
                        0,
                    ) {
                        app.postEvent_atStart(&app_def, false);
                    }
                }
                3 => {
                    post_key(
                        &app,
                        NSEventType::KeyDown,
                        NSEventModifierFlags::empty(),
                        "\u{F708}",
                        96,
                    );
                    post_key(
                        &app,
                        NSEventType::KeyDown,
                        NSEventModifierFlags::empty(),
                        "\u{F704}",
                        122,
                    );
                    post_key(
                        &app,
                        NSEventType::KeyDown,
                        NSEventModifierFlags::empty(),
                        "\u{F746}",
                        114,
                    );
                    unsafe {
                        let _: () = msg_send![&*view, doCommandBySelector: sel!(noop:)];
                        let _: () = msg_send![&*view, doCommandBySelector: sel!(complete:)];
                        let _: () = msg_send![&*view, doCommandBySelector: sel!(showContextHelp:)];
                    }
                }
                4 => {
                    let attr = make_multiclause_emoji_marked_text();
                    let attr_obj: &AnyObject = &attr;
                    unsafe {
                        let _: () = msg_send![
                            &*view,
                            setMarkedText: attr_obj,
                            selectedRange: NSRange::new(3, 1),
                            replacementRange: NSRange::new(NSNotFound as usize, 0)
                        ];
                        let has_m: bool = msg_send![&*view, hasMarkedText];
                        assert!(has_m);
                        let mr: NSRange = msg_send![&*view, markedRange];
                        assert_eq!(mr, NSRange::new(0, 4));
                        let sr: NSRange = msg_send![&*view, selectedRange];
                        assert_eq!(sr, NSRange::new(3, 1));

                        let mut ar_emoji = NSRange::new(0, 0);
                        let sub_emoji: Option<Retained<NSAttributedString>> = msg_send![
                            &*view,
                            attributedSubstringForProposedRange: NSRange::new(1, 2),
                            actualRange: &mut ar_emoji as *mut NSRange
                        ];
                        assert_eq!(sub_emoji.expect("emoji sub").string().to_string(), "😀");
                        assert_eq!(ar_emoji, NSRange::new(1, 2));

                        let mut ar_prefix = NSRange::new(0, 0);
                        let sub_prefix: Option<Retained<NSAttributedString>> = msg_send![
                            &*view,
                            attributedSubstringForProposedRange: NSRange::new(0, 3),
                            actualRange: &mut ar_prefix as *mut NSRange
                        ];
                        assert_eq!(sub_prefix.expect("prefix sub").string().to_string(), "a😀");
                        assert_eq!(ar_prefix, NSRange::new(0, 3));

                        let mut ar_clamped = NSRange::new(0, 0);
                        let sub_clamped: Option<Retained<NSAttributedString>> = msg_send![
                            &*view,
                            attributedSubstringForProposedRange: NSRange::new(3, 10),
                            actualRange: &mut ar_clamped as *mut NSRange
                        ];
                        assert_eq!(sub_clamped.expect("clamped sub").string().to_string(), "b");
                        assert_eq!(ar_clamped, NSRange::new(3, 1));

                        let mut ar_split = NSRange::new(0, 0);
                        let sub_split: Option<Retained<NSAttributedString>> = msg_send![
                            &*view,
                            attributedSubstringForProposedRange: NSRange::new(1, 1),
                            actualRange: &mut ar_split as *mut NSRange
                        ];
                        if let Some(sub) = sub_split {
                            assert_eq!(sub.length(), ar_split.length);
                            assert!(sub.length() > 0);
                        }

                        let mut ar_rect = NSRange::new(0, 0);
                        let screen_rect: NSRect = msg_send![
                            &*view,
                            firstRectForCharacterRange: NSRange::new(1, 2),
                            actualRange: &mut ar_rect as *mut NSRange
                        ];
                        assert_eq!(ar_rect, NSRange::new(0, 4));
                        let snap = window.focused_editor_ime_snapshot().expect("snap");
                        let content_h = f64::from(window.viewport().height.0);
                        let ch = f64::from(snap.caret_rect.size.height.0.max(1.0));
                        let cy = content_h - f64::from(snap.caret_rect.origin.y.0) - ch;
                        let expected_win = view.convertRect_toView(
                            NSRect::new(
                                NSPoint::new(f64::from(snap.caret_rect.origin.x.0), cy),
                                NSSize::new(f64::from(snap.caret_rect.size.width.0.max(1.0)), ch),
                            ),
                            None,
                        );
                        let expected_screen = win.convertRectToScreen(expected_win);
                        assert!((screen_rect.origin.x - expected_screen.origin.x).abs() < 0.01);
                        assert!((screen_rect.origin.y - expected_screen.origin.y).abs() < 0.01);

                        let notif = NSNotification::notificationWithName_object(
                            ns_string!("KytrixResignIme"),
                            Some(&win),
                        );
                        let _: () = msg_send![&*del, windowDidResignKey: &*notif];
                        let has_after_resign: bool = msg_send![&*view, hasMarkedText];
                        assert!(!has_after_resign);
                    }
                }
                5 => {
                    let attr = make_multiclause_emoji_marked_text();
                    let attr_obj: &AnyObject = &attr;
                    unsafe {
                        let _: () = msg_send![
                            &*view,
                            setMarkedText: attr_obj,
                            selectedRange: NSRange::new(0, 3),
                            replacementRange: NSRange::new(NSNotFound as usize, 0)
                        ];
                        let has_m: bool = msg_send![&*view, hasMarkedText];
                        assert!(has_m);
                    }
                }
                6 => {
                    if let Some(ed2) = self.ed2 {
                        assert!(window.focus_node(ed2, true));
                    }
                }
                7 => {
                    unsafe {
                        let has_after_switch: bool = msg_send![&*view, hasMarkedText];
                        assert!(!has_after_switch);
                    }
                    if let Some(ed1) = self.ed1 {
                        assert!(window.focus_node(ed1, true));
                    }
                }
                8 => {
                    let attr = make_multiclause_emoji_marked_text();
                    let attr_obj: &AnyObject = &attr;
                    unsafe {
                        let _: () = msg_send![
                            &*view,
                            setMarkedText: attr_obj,
                            selectedRange: NSRange::new(0, 3),
                            replacementRange: NSRange::new(NSNotFound as usize, 0)
                        ];
                    }
                    if let Some(ed2) = self.ed2 {
                        assert!(window.focus_node(ed2, true));
                    }
                }
                9 => {
                    unsafe {
                        let has_after_same_tick_switch: bool = msg_send![&*view, hasMarkedText];
                        assert!(!has_after_same_tick_switch);
                    }
                    for btn in [2i64, 3, 4, 5] {
                        for ty in [CGEventType::OtherMouseDown, CGEventType::OtherMouseUp] {
                            if let Some(cg) = CGEvent::new_mouse_event(
                                None,
                                ty,
                                CGPoint::new(40.0, 40.0),
                                CGMouseButton(btn as u32),
                            ) {
                                CGEvent::set_integer_value_field(
                                    Some(&cg),
                                    CGEventField::MouseEventButtonNumber,
                                    btn,
                                );
                                if let Some(ev) = NSEvent::eventWithCGEvent(&cg) {
                                    app.postEvent_atStart(&ev, false);
                                }
                            }
                        }
                    }
                }
                10 => {
                    self.cmds.push(HostCommand::CloseWindow);
                    return false;
                }
                _ => {}
            }
            true
        }

        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }

        fn set_maximized(&mut self, _: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }

        fn shutdown(&mut self) {}
    }

    let _isolation = ui::headless::HostIsolationGuard::enter();
    let events = Rc::new(RefCell::new(Vec::new()));
    DesktopApp::run(
        WindowConfig {
            title: TITLE.into(),
            size: LogicalSize::new(px(320.0), px(220.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        KbdImeProbeDelegate {
            ticks: 0,
            cmds: Vec::new(),
            events: Rc::clone(&events),
            ed1: None,
            ed2: None,
        },
    )
    .expect("kbd ime probe");

    let evs = events.borrow();
    for expected in [
        KeyCode::KeyA,
        KeyCode::KeyC,
        KeyCode::KeyV,
        KeyCode::KeyX,
        KeyCode::KeyZ,
        KeyCode::KeyK,
    ] {
        assert!(
            evs.iter().any(|e| matches!(
                e,
                InputKind::Key {
                    code,
                    state: KeyState::Down,
                    modifiers,
                    ..
                } if *code == expected && modifiers.contains(Modifiers::META)
            )),
            "missing KeyDown for {expected:?}"
        );
        assert!(
            evs.iter().any(|e| matches!(
                e,
                InputKind::Key {
                    code,
                    state: KeyState::Up,
                    ..
                } if *code == expected
            )),
            "missing synthesized KeyUp for {expected:?}"
        );
    }

    for fn_code in [KeyCode::F5, KeyCode::F1, KeyCode::Insert] {
        assert!(
            evs.iter().any(|e| matches!(
                e,
                InputKind::Key {
                    code,
                    state: KeyState::Down,
                    ..
                } if *code == fn_code
            )),
            "missing KeyDown for {fn_code:?}"
        );
    }

    for btn in [
        PointerButton::Middle,
        PointerButton::Back,
        PointerButton::Forward,
        PointerButton::Other(5),
    ] {
        assert!(evs.iter().any(|e| matches!(
            e,
            InputKind::PointerDown { button, .. } if *button == btn
        )));
        assert!(evs.iter().any(|e| matches!(
            e,
            InputKind::PointerUp { button, .. } if *button == btn
        )));
    }

    let emoji_preedit = evs
        .iter()
        .find_map(|e| match e {
            InputKind::Ime(ImeEvent::Preedit(p)) if p.text == "a😀b" && p.cursor == Some(5..6) => {
                Some(p)
            }
            _ => None,
        })
        .expect("multi-clause emoji preedit with UTF-8 cursor 5..6");
    assert_eq!(emoji_preedit.clauses.len(), 3);
    assert_eq!(emoji_preedit.clauses[0].range, 0..1);
    assert_eq!(emoji_preedit.clauses[0].kind, ImeClauseKind::Converted);
    assert_eq!(emoji_preedit.clauses[1].range, 1..5);
    assert_eq!(emoji_preedit.clauses[1].kind, ImeClauseKind::Target);
    assert_eq!(emoji_preedit.clauses[2].range, 5..6);
    assert_eq!(emoji_preedit.clauses[2].kind, ImeClauseKind::Converted);
    assert!(
        evs.iter()
            .any(|e| matches!(e, InputKind::Ime(ImeEvent::Cancel)))
    );
}
