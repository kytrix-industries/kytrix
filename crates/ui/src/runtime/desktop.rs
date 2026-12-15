use std::time::{Duration, Instant};

use crate::{
    app::{App, FramePacer, Window},
    error::EngineError,
    event::InputKind,
    platform::types::{ChromeLayout, PlatformHost},
    render::types::RendererBackend,
    runtime::types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
};

const RESIZE_TRIM_SETTLE_DELAY: Duration = Duration::from_millis(1500);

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

    pub(crate) fn run_with_host(
        host: &mut dyn PlatformHost,
        renderer: &mut dyn RendererBackend,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
    ) -> Result<(), EngineError> {
        Self::run_with_host_trim(host, renderer, config, delegate, RESIZE_TRIM_SETTLE_DELAY)
    }

    pub(crate) fn run_with_host_trim(
        host: &mut dyn PlatformHost,
        renderer: &mut dyn RendererBackend,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
        trim_settle_delay: Duration,
    ) -> Result<(), EngineError> {
        host.set_dark_mode(config.dark_mode);
        let mut app = App::new();
        let win_id = app.create_window(config.title.clone(), host.size(), host.scale_factor());
        let rt_ctx = RuntimeContext::new(host.dispatcher(), host.uses_macos_chrome());

        {
            let (window, reactive) = app.window_and_reactive_mut(win_id).expect("desktop window");
            window.set_clipboard(host.take_clipboard());
            delegate.mount(window, reactive, &rt_ctx);
        }
        let _ = app.flush_window_layout(win_id);

        let mut pacer = FramePacer::new(host.refresh_rate_hz());
        let start = Instant::now();
        let mut last_tick = start;
        let mut last_resize_at: Option<Instant> = None;
        let mut ewma_frame_ms = 1.5f64;
        let mut was_active_wait = false;

        loop {
            if !host.pump() || host.close_requested() {
                break;
            }
            if was_active_wait {
                host.hold_before_input_sample(ewma_frame_ms);
                was_active_wait = false;
            }

            let inputs = host.drain_inputs();
            let a11y_actions = host.drain_a11y_actions();
            let input_now_s = start.elapsed().as_secs_f64();
            let mut close_from_input = false;
            let host_size = host.size();
            let (final_geom, final_scale_event, final_resize_event) = {
                let (window, reactive) =
                    app.window_and_reactive_mut(win_id).expect("desktop window");
                window.set_clock(input_now_s);
                let mut final_geom = None;
                let mut final_scale_event = None;
                let mut final_resize_event = None;
                for input in &inputs {
                    match input {
                        InputKind::WindowResized { size, scale } => {
                            final_geom = Some((*size, *scale));
                            final_resize_event = Some((*size, *scale));
                        }
                        InputKind::WindowScaleChanged { scale } => {
                            let size = final_geom.map_or(host_size, |(s, _)| s);
                            final_geom = Some((size, *scale));
                            final_scale_event = Some(*scale);
                            if let Some((rs, _)) = final_resize_event {
                                final_resize_event = Some((rs, *scale));
                            }
                        }
                        InputKind::CloseRequested => {
                            close_from_input = true;
                            let _ = delegate.handle_input(window, reactive, input);
                        }
                        _ => {
                            let _ = delegate.handle_input(window, reactive, input);
                        }
                    }
                }
                if let Some((size, scale)) = final_geom {
                    window.resize(size, scale);
                    let dpr = scale.value().max(1.0);
                    let phys_w = (size.width.value() * dpr).round().max(1.0) as u32;
                    let phys_h = (size.height.value() * dpr).round().max(1.0) as u32;
                    renderer.resize_surface(phys_w, phys_h);
                    last_resize_at = Some(Instant::now());
                }
                for req in a11y_actions {
                    let _ = window.handle_a11y_action(req);
                }
                (final_geom, final_scale_event, final_resize_event)
            };
            if final_geom.is_some() {
                let _ = app.flush_window_layout(win_id);
                let (window, reactive) =
                    app.window_and_reactive_mut(win_id).expect("desktop window");
                if let Some(scale) = final_scale_event {
                    let _ = delegate.handle_input(
                        window,
                        reactive,
                        &InputKind::WindowScaleChanged { scale },
                    );
                }
                if let Some((size, scale)) = final_resize_event {
                    let _ = delegate.handle_input(
                        window,
                        reactive,
                        &InputKind::WindowResized { size, scale },
                    );
                }
                let _ = app.flush_window_layout(win_id);
            }
            if close_from_input {
                break;
            }

            delegate.set_maximized(host.is_maximized());

            let now = Instant::now();
            let dt_s = now.saturating_duration_since(last_tick).as_secs_f64();
            last_tick = now;

            if !host.is_in_modal_loop()
                && let Some(resized_at) = last_resize_at
                && now.saturating_duration_since(resized_at) >= trim_settle_delay
            {
                renderer.trim_idle_resources();
                last_resize_at = None;
            }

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

            if host.is_minimized() {
                host.wait_for_next_frame(false, 250.0);
                continue;
            }

            let now_s = start.elapsed().as_secs_f64();
            renderer.set_in_modal_loop(host.is_in_modal_loop());
            let outcome = app.step_window_with(win_id, now_s, dt_s, renderer)?;
            if outcome.did_render {
                let frame_ms = (outcome.render_stats.frame_time_us as f64 / 1000.0).max(0.1);
                ewma_frame_ms = ewma_frame_ms * 0.8 + frame_ms * 0.2;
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
                was_active_wait = true;
            } else {
                let mut wait_ms = app
                    .window(win_id)
                    .and_then(Window::next_timer_deadline_s)
                    .map_or(250.0, |deadline| {
                        ((deadline - now_after) * 1000.0).clamp(1.0, 250.0)
                    });
                if !host.is_in_modal_loop()
                    && let Some(resized_at) = last_resize_at
                {
                    let rem = trim_settle_delay
                        .saturating_sub(resized_at.elapsed())
                        .as_secs_f64()
                        * 1000.0;
                    wait_ms = wait_ms.min(rem.clamp(1.0, 250.0));
                }
                host.wait_for_next_frame(false, wait_ms);
            }
        }

        delegate.shutdown();
        Ok(())
    }
}
