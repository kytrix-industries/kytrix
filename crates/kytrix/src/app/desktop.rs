use crate::app::services::ShellServices;

pub fn open_external_url(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("rundll32.exe")
            .arg("url.dll,FileProtocolHandler")
            .arg(url)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(windows)]
pub fn run_desktop_app(services: ShellServices) -> Result<(), ui_core::error::EngineError> {
    use std::time::Instant;

    use ui_core::{
        app::{App, FramePacer},
        math::{LogicalSize, px},
        platform::{
            types::{Clipboard, Dispatcher, WindowConfig},
            windows::{
                chrome::ChromeLayout, clipboard::Win32Clipboard, event_loop::Win32EventLoop,
                window::Win32Window,
            },
        },
        render::wgpu_backend::{WgpuBackendMode, WgpuRenderer},
    };

    use crate::{
        app::{ShellApp, ShellHostCommand},
        chrome::TITLEBAR_HEIGHT,
    };

    let dispatcher = Dispatcher::new();
    let event_loop = Win32EventLoop::new(dispatcher.clone())?;
    let mut os_window = Win32Window::create(&WindowConfig {
        title: String::from("Kytrix"),
        size: LogicalSize::new(px(1280.0), px(860.0)),
        min_size: Some(LogicalSize::new(px(800.0), px(600.0))),
        max_size: None,
        resizable: true,
        borderless_chrome: true,
    })?;

    let mut renderer = WgpuRenderer::new_for_window(&os_window, WgpuBackendMode::Auto, true)?;

    let mut app = App::new();
    let win_id = app.create_window("Kytrix", os_window.size(), os_window.scale_factor());
    os_window.set_dark_mode(true);

    services.updater.start_background_schedule();
    let mut shell = {
        let (window, reactive) = app
            .window_and_reactive_mut(win_id)
            .expect("main desktop window");
        window.set_clipboard(Box::new(Win32Clipboard::new(os_window.hwnd())));
        ShellApp::mount(window, reactive, services, dispatcher, false)
    };

    let mut clipboard = Win32Clipboard::new(os_window.hwnd());
    let mut pacer = FramePacer::new(os_window.refresh_rate_hz());
    let start_instant = Instant::now();
    let mut last_tick = start_instant;

    loop {
        let alive = os_window.pump_with_live_resize(&event_loop, |size, scale| {
            let phys_w = (size.width.value() * scale.value()).round().max(1.0) as u32;
            let phys_h = (size.height.value() * scale.value()).round().max(1.0) as u32;
            renderer.resize(phys_w, phys_h);
            let now_s = start_instant.elapsed().as_secs_f64();
            if let Some((window, reactive)) = app.window_and_reactive_mut(win_id) {
                window.set_clock(now_s);
                window.resize(size, scale);
                let _ = shell.tick_frame(window, reactive, 0.0);
            }
            let _ = app.step_window_with(win_id, now_s, 0.0, &mut renderer);
        });
        if !alive || os_window.close_requested() {
            break;
        }

        let inputs = os_window.drain_inputs();
        let input_now_s = start_instant.elapsed().as_secs_f64();
        if let Some((window, reactive)) = app.window_and_reactive_mut(win_id) {
            window.set_clock(input_now_s);
            for input in &inputs {
                if let ui_core::event::InputKind::WindowResized { size, scale } = input {
                    window.resize(*size, *scale);
                    let phys_w = (size.width.value() * scale.value()).round().max(1.0) as u32;
                    let phys_h = (size.height.value() * scale.value()).round().max(1.0) as u32;
                    renderer.resize(phys_w, phys_h);
                } else if let ui_core::event::InputKind::WindowScaleChanged { scale } = input {
                    window.resize(os_window.size(), *scale);
                }
                shell.handle_input(window, reactive, input);
            }
        }

        shell.set_maximized(os_window.is_maximized());

        let now = Instant::now();
        let dt_s = now.saturating_duration_since(last_tick).as_secs_f64();
        last_tick = now;

        let animating = if let Some((window, reactive)) = app.window_and_reactive_mut(win_id) {
            shell.tick_frame(window, reactive, dt_s)
        } else {
            false
        };

        let mut close_now = false;
        for cmd in shell.drain_host_commands() {
            match cmd {
                ShellHostCommand::OpenUrl(url) => open_external_url(url.as_str()),
                ShellHostCommand::CopyClipboard(text) => {
                    let _ = clipboard.set_text(text.as_str());
                }
                ShellHostCommand::Minimize => os_window.minimize(),
                ShellHostCommand::ToggleMaximize => os_window.toggle_maximize(),
                ShellHostCommand::CloseWindow => close_now = true,
            }
        }
        if close_now {
            os_window.close();
            break;
        }

        let now_s = start_instant.elapsed().as_secs_f64();
        let outcome = app.step_window_with(win_id, now_s, dt_s, &mut renderer)?;
        if !outcome.idle {
            pacer.record_rendered(now_s, dt_s * 1000.0);
        }

        if let Some(window) = app.window(win_id) {
            let dpr = window.scale.value().max(1.0);
            let max_rect = shell
                .titlebar()
                .maximize_button_node()
                .and_then(|n| window.tree.geometry(n))
                .map(|g| {
                    let (_, dev) = window.scale.snap_rect(g.world_rect);
                    [dev[0], dev[1], dev[2] - dev[0], dev[3] - dev[1]]
                });
            let drag_rects = shell.titlebar().compute_drag_rects(window);
            os_window.set_chrome_layout(ChromeLayout {
                titlebar_height: (TITLEBAR_HEIGHT * dpr).round() as i32,
                resize_border: (8.0 * dpr).round() as i32,
                maximize_button_rect: max_rect,
                drag_rects,
            });
            os_window.set_cursor(shell.current_cursor());
            os_window.sync_ime_state(window.focused_editor_ime_snapshot().as_ref());
        }

        let window_needs_work = app.window_needs_work(win_id);
        let now_after = start_instant.elapsed().as_secs_f64();
        if let Some(deadline) =
            pacer.next_deadline_s(now_after, animating || !outcome.idle || window_needs_work)
        {
            let sleep_ms = ((deadline - now_after) * 1000.0).clamp(1.0, 16.0);
            event_loop.wait_for_events(Some(sleep_ms));
        } else {
            event_loop.wait_for_events(Some(250.0));
        }
    }

    shell.shutdown();
    Ok(())
}

#[cfg(not(windows))]
pub fn run_desktop_app(services: ShellServices) -> Result<(), ui_core::error::EngineError> {
    let _ = services;
    Err(ui_core::error::EngineError::Platform(
        ui_core::error::PlatformError::Init(
            "native desktop window runner requires platform window attachment".into(),
        ),
    ))
}
