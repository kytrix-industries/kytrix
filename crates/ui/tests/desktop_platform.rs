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

    struct MacOsDesktopTestDelegate {
        ticks: usize,
        cmds: Vec<HostCommand>,
        drag_node: Option<NodeId>,
        borderless: bool,
    }

    impl WindowDelegate for MacOsDesktopTestDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            assert!(ctx.uses_macos_chrome());
            assert!(ctx.macos_traffic_light_inset() >= 72.0);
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
                    TextContent::plain("mac-ime"),
                )
                .expect("ed");
            window.set_focus_policy(ed, FocusPolicy::TabStop);
            window.insert_editor(ed, TextEditor::with_text("mac-ime"));
            assert!(window.focus_node(ed, true));
            window.activate_a11y();
            self.drag_node = Some(drag);
            ctx.dispatcher().wake();
            self.cmds
                .push(HostCommand::SetTitle("kytrix-macos-live".into()));
            self.cmds.push(HostCommand::SetDarkMode(!self.borderless));
            self.cmds
                .push(HostCommand::CopyClipboard("kytrix-macos".into()));
            self.cmds
                .push(HostCommand::OpenUrl("https://example.invalid".into()));
            if self.borderless {
                self.cmds.push(HostCommand::ToggleMaximize);
            }
        }

        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            true
        }

        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            if !self.borderless || self.ticks >= CURSORS.len() {
                self.cmds.push(HostCommand::CloseWindow);
            } else if self.ticks == 1 {
                self.cmds.push(HostCommand::Minimize);
            }
            self.borderless && self.ticks <= CURSORS.len()
        }

        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            if self.borderless {
                ChromeRegions {
                    titlebar_height: 36.0,
                    resize_border: 0.0,
                    maximize_button: None,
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

    let isolation = ui::headless::HostIsolationGuard::enter();

    DesktopApp::run(
        WindowConfig {
            title: "kytrix-macos-borderless".into(),
            size: LogicalSize::new(px(280.0), px(180.0)),
            min_size: Some(LogicalSize::new(px(120.0), px(80.0))),
            max_size: Some(LogicalSize::new(px(900.0), px(700.0))),
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        },
        MacOsDesktopTestDelegate {
            ticks: 0,
            cmds: Vec::new(),
            drag_node: None,
            borderless: true,
        },
    )
    .expect("macos desktop borderless");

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
            cmds: Vec::new(),
            drag_node: None,
            borderless: false,
        },
    )
    .expect("macos desktop plain");

    assert!(!isolation.take_captured_spawns().is_empty());
}
