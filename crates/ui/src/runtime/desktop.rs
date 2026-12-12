use std::time::Instant;

use crate::{
    app::{App, FramePacer, Window},
    error::EngineError,
    event::InputKind,
    platform::types::{ChromeLayout, PlatformHost},
    render::types::RendererBackend,
    runtime::types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
};

pub struct DesktopApp;

impl DesktopApp {
    pub fn run<D: WindowDelegate>(
        config: WindowConfig,
        mut delegate: D,
    ) -> Result<(), EngineError> {
        crate::platform::host::run_native_desktop(config, &mut delegate)
    }

    pub(crate) fn compute_chrome_layout(window: &Window, regions: &ChromeRegions) -> ChromeLayout {
        let dpr = window.scale().value().max(1.0);
        let maximize_button_rect = regions
            .maximize_button
            .and_then(|n| window.snapped_device_rect(n));
        let drag_rects = regions
            .drag_nodes
            .iter()
            .filter_map(|&n| window.snapped_device_rect(n))
            .collect();
        ChromeLayout {
            titlebar_height: (regions.titlebar_height * dpr).round() as i32,
            resize_border: (regions.resize_border * dpr).round() as i32,
            maximize_button_rect,
            drag_rects,
        }
    }

    pub(crate) fn run_with_host<H, R, D>(
        host: &mut H,
        renderer: &mut R,
        config: &WindowConfig,
        delegate: &mut D,
    ) -> Result<(), EngineError>
    where
        H: PlatformHost,
        R: RendererBackend,
        D: WindowDelegate,
    {
        host.set_dark_mode(config.dark_mode);
        let mut app = App::new();
        let win_id = app.create_window(config.title.clone(), host.size(), host.scale_factor());
        let rt_ctx = RuntimeContext::new(host.dispatcher(), host.uses_macos_chrome());

        {
            let (window, reactive) = app.window_and_reactive_mut(win_id).expect("desktop window");
            window.set_clipboard(host.take_clipboard());
            delegate.mount(window, reactive, &rt_ctx);
        }

        let mut pacer = FramePacer::new(host.refresh_rate_hz());
        let start = Instant::now();
        let mut last_tick = start;

        loop {
            let alive = host.pump_with_live_resize(&mut |size, scale| {
                let dpr = scale.value().max(1.0);
                let phys_w = (size.width.value() * dpr).round().max(1.0) as u32;
                let phys_h = (size.height.value() * dpr).round().max(1.0) as u32;
                renderer.resize_surface(phys_w, phys_h);
                let now_s = start.elapsed().as_secs_f64();
                let (window, reactive) =
                    app.window_and_reactive_mut(win_id).expect("desktop window");
                window.set_clock(now_s);
                window.resize(size, scale);
                let _ = delegate.tick(window, reactive, 0.0);
                let _ = app.step_window_with(win_id, now_s, 0.0, renderer);
                let window = app.window(win_id).expect("desktop window");
                let regions = delegate.chrome_regions(window);
                Self::compute_chrome_layout(window, &regions)
            });
            if !alive || host.close_requested() {
                break;
            }

            let inputs = host.drain_inputs();
            let a11y_actions = host.drain_a11y_actions();
            let input_now_s = start.elapsed().as_secs_f64();
            let mut close_from_input = false;
            let host_size = host.size();
            {
                let (window, reactive) =
                    app.window_and_reactive_mut(win_id).expect("desktop window");
                window.set_clock(input_now_s);
                for input in &inputs {
                    match input {
                        InputKind::WindowResized { size, scale } => {
                            window.resize(*size, *scale);
                            let dpr = scale.value().max(1.0);
                            let phys_w = (size.width.value() * dpr).round().max(1.0) as u32;
                            let phys_h = (size.height.value() * dpr).round().max(1.0) as u32;
                            renderer.resize_surface(phys_w, phys_h);
                        }
                        InputKind::WindowScaleChanged { scale } => {
                            window.resize(host_size, *scale);
                            let dpr = scale.value().max(1.0);
                            let phys_w = (host_size.width.value() * dpr).round().max(1.0) as u32;
                            let phys_h = (host_size.height.value() * dpr).round().max(1.0) as u32;
                            renderer.resize_surface(phys_w, phys_h);
                        }
                        InputKind::CloseRequested => {
                            close_from_input = true;
                        }
                        _ => {}
                    }
                    let _ = delegate.handle_input(window, reactive, input);
                }
                for req in a11y_actions {
                    let _ = window.handle_a11y_action(req);
                }
            }
            if close_from_input {
                break;
            }

            delegate.set_maximized(host.is_maximized());

            let now = Instant::now();
            let dt_s = now.saturating_duration_since(last_tick).as_secs_f64();
            last_tick = now;

            let animating = app
                .window_and_reactive_mut(win_id)
                .is_some_and(|(w, r)| delegate.tick(w, r, dt_s));

            let mut close_now = false;
            for cmd in delegate.drain_host_commands() {
                match cmd {
                    HostCommand::OpenUrl(url) => host.open_external_url(url.as_str()),
                    HostCommand::CopyClipboard(text) => {
                        let _ = host.set_clipboard_text(text.as_str());
                    }
                    HostCommand::Minimize => host.minimize(),
                    HostCommand::ToggleMaximize => host.toggle_maximize(),
                    HostCommand::CloseWindow => close_now = true,
                    HostCommand::SetTitle(title) => {
                        host.set_title(title.as_str());
                        app.window_mut(win_id)
                            .expect("desktop window")
                            .set_title(title.as_str());
                    }
                    HostCommand::SetDarkMode(dark) => host.set_dark_mode(dark),
                }
            }
            if close_now {
                host.close();
                break;
            }

            let now_s = start.elapsed().as_secs_f64();
            let outcome = app.step_window_with(win_id, now_s, dt_s, renderer)?;
            if !outcome.idle {
                pacer.record_rendered(now_s, dt_s * 1000.0);
            }

            let window = app.window_mut(win_id).expect("desktop window");
            let regions = delegate.chrome_regions(window);
            let chrome = Self::compute_chrome_layout(window, &regions);
            host.set_chrome_layout(chrome);
            host.set_cursor(delegate.current_cursor());
            host.sync_ime_state(window.focused_editor_ime_snapshot().as_ref());
            host.sync_a11y(window);

            let active = animating || !outcome.idle || app.window_needs_work(win_id);
            let now_after = start.elapsed().as_secs_f64();
            if let Some(deadline) = pacer.next_deadline_s(now_after, active) {
                let wait_ms = ((deadline - now_after) * 1000.0).clamp(1.0, 16.0);
                host.wait_for_next_frame(true, wait_ms);
            } else if let Some(deadline) =
                app.window(win_id).and_then(Window::next_timer_deadline_s)
            {
                let wait_ms = ((deadline - now_after) * 1000.0).clamp(1.0, 250.0);
                host.wait_for_next_frame(false, wait_ms);
            } else {
                host.wait_for_next_frame(false, 250.0);
            }
        }

        delegate.shutdown();
        Ok(())
    }
}
