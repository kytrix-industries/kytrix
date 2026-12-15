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
                        ui::headless::verify_macos_isolation_defaults(&win);
                        win.orderOut(None);
                    }
                    self.cmds.push(HostCommand::SetDarkMode(true));
                }
                2 => {
                    window.activate_a11y();
                    if let Some(win) = app.windows().firstObject() {
                        win.makeKeyAndOrderFront(None);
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
                                1,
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
                        win.makeKeyAndOrderFront(None);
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

    assert!(MainThreadMarker::new().is_some());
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
}
