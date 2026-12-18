use std::time::{Duration, Instant};

use crate::{
    app::{App, PreparedFirstFrame, Window},
    error::{EngineError, RenderError},
    event::InputKind,
    math::{LogicalSize, ScaleFactor},
    platform::types::{ChromeLayout, PlatformHost},
    render::types::RendererBackend,
    runtime::types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
    tree::WindowId,
};

const RESIZE_TRIM_SETTLE_DELAY: Duration = Duration::from_millis(1500);

enum ActiveRenderer<'a> {
    #[cfg(test)]
    Borrowed(&'a mut dyn RendererBackend),
    Owned(Box<dyn RendererBackend>, std::marker::PhantomData<&'a ()>),
}

impl ActiveRenderer<'_> {
    fn as_ref(&self) -> &dyn RendererBackend {
        match self {
            #[cfg(test)]
            Self::Borrowed(r) => *r,
            Self::Owned(r, _) => r.as_ref(),
        }
    }

    fn as_mut(&mut self) -> &mut dyn RendererBackend {
        match self {
            #[cfg(test)]
            Self::Borrowed(r) => *r,
            Self::Owned(r, _) => r.as_mut(),
        }
    }
}

fn phys_dims_for(size: LogicalSize, scale: ScaleFactor) -> (u32, u32) {
    let dpr = scale.value().max(1.0);
    (
        (size.width.value() * dpr).round().max(1.0) as u32,
        (size.height.value() * dpr).round().max(1.0) as u32,
    )
}

pub struct DesktopApp;

impl DesktopApp {
    pub fn prewarm_gpu() {
        #[cfg(target_os = "windows")]
        platform_desktop_render::windows::bootstrap::prewarm_default_d3d12();
        #[cfg(target_os = "macos")]
        platform_desktop_render::macos::bootstrap::prewarm_default_metal();
    }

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

    #[cfg(test)]
    pub(crate) fn run_with_host(
        host: &mut dyn PlatformHost,
        renderer: &mut dyn RendererBackend,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
    ) -> Result<(), EngineError> {
        Self::run_with_host_trim(host, renderer, config, delegate, RESIZE_TRIM_SETTLE_DELAY)
    }

    #[cfg(test)]
    pub(crate) fn run_with_host_trim(
        host: &mut dyn PlatformHost,
        renderer: &mut dyn RendererBackend,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
        trim_settle_delay: Duration,
    ) -> Result<(), EngineError> {
        let mut slot = Some(renderer);
        Self::run_core(
            host,
            &mut |_, _| {
                Ok(ActiveRenderer::Borrowed(
                    slot.take().expect("renderer created once"),
                ))
            },
            config,
            delegate,
            trim_settle_delay,
        )
    }

    pub(crate) fn run_with_deferred_renderer<R: RendererBackend + 'static>(
        host: &mut dyn PlatformHost,
        make_renderer: &mut dyn FnMut(LogicalSize, ScaleFactor) -> Result<R, RenderError>,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
    ) -> Result<(), EngineError> {
        Self::run_with_deferred_renderer_trim(
            host,
            make_renderer,
            config,
            delegate,
            RESIZE_TRIM_SETTLE_DELAY,
        )
    }

    pub(crate) fn run_with_deferred_renderer_trim<R: RendererBackend + 'static>(
        host: &mut dyn PlatformHost,
        make_renderer: &mut dyn FnMut(LogicalSize, ScaleFactor) -> Result<R, RenderError>,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
        trim_settle_delay: Duration,
    ) -> Result<(), EngineError> {
        Self::run_core(
            host,
            &mut |size, scale| {
                make_renderer(size, scale)
                    .map(|r| ActiveRenderer::Owned(Box::new(r), std::marker::PhantomData))
            },
            config,
            delegate,
            trim_settle_delay,
        )
    }

    fn run_core<'a>(
        host: &mut dyn PlatformHost,
        make_renderer: &mut dyn FnMut(
            LogicalSize,
            ScaleFactor,
        ) -> Result<ActiveRenderer<'a>, RenderError>,
        config: &WindowConfig,
        delegate: &mut dyn WindowDelegate,
        trim_settle_delay: Duration,
    ) -> Result<(), EngineError> {
        host.set_dark_mode(config.dark_mode);
        let mut app = App::new();
        let initial_size = host.size();
        let initial_scale = host.scale_factor();
        let win_id = app.create_window(config.title.clone(), initial_size, initial_scale);
        let rt_ctx = RuntimeContext::new(
            host.dispatcher(),
            host.uses_macos_chrome(),
            host.macos_traffic_light_inset(),
        );

        {
            let (window, reactive) = app.window_and_reactive_mut(win_id).expect("desktop window");
            window.set_clipboard(host.take_clipboard());
            window
                .pacer_mut()
                .set_refresh_rate_hz(host.refresh_rate_hz());
            delegate.mount(window, reactive, &rt_ctx);
        }

        let start = Instant::now();
        let prepared_first = app.prepare_first_frame(win_id, 0.0);
        let mut renderer = make_renderer(initial_size, initial_scale)?;
        let mut state = DesktopRunState {
            app: &mut app,
            win_id,
            renderer: &mut renderer,
            delegate,
            start,
            trim_settle_delay,
            prepared_first,
            last_tick: start,
            last_resize_at: None,
            ewma_frame_ms: 1.5,
            was_active_wait: false,
            revealed: false,
            animating: false,
            should_break: false,
        };

        loop {
            let keep = host.pump_with_modal_step(&mut |step_host| state.step_modal(step_host))?;
            if !keep || state.should_break {
                break;
            }
            match state.step_frame_body(host)? {
                StepAction::Break => break,
                StepAction::Minimized => {
                    host.wait_for_next_frame(false, 250.0);
                    continue;
                }
                StepAction::Continue => {}
            }

            if host.dispatcher().has_pending() {
                continue;
            }
            let active = state.animating || state.app.window_needs_work(state.win_id);
            let now_after = state.start.elapsed().as_secs_f64();
            let window = state.app.window(state.win_id).expect("desktop window");
            let pacer_dl = window.pacer().next_deadline_s(now_after, active);
            if let Some(deadline) = pacer_dl {
                let max_frame_ms = (1000.0 / window.pacer().refresh_rate_hz()).clamp(1.0, 42.0);
                let mut wait_ms = ((deadline - now_after) * 1000.0).clamp(1.0, max_frame_ms);
                if let Some(wake_dl) = window.next_wake_deadline_s(now_after) {
                    wait_ms =
                        wait_ms.min(((wake_dl - now_after) * 1000.0).clamp(1.0, max_frame_ms));
                }
                if !host.is_in_modal_loop()
                    && let Some(resized_at) = state.last_resize_at
                {
                    let rem = state
                        .trim_settle_delay
                        .saturating_sub(resized_at.elapsed())
                        .as_secs_f64()
                        * 1000.0;
                    wait_ms = wait_ms.min(rem.clamp(1.0, max_frame_ms));
                }
                host.wait_for_next_frame(true, wait_ms);
                state.was_active_wait = true;
            } else {
                let mut wait_ms = window
                    .next_wake_deadline_s(now_after)
                    .map_or(250.0, |deadline| {
                        ((deadline - now_after) * 1000.0).clamp(1.0, 250.0)
                    });
                if !host.is_in_modal_loop()
                    && let Some(resized_at) = state.last_resize_at
                {
                    let rem = state
                        .trim_settle_delay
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

enum StepAction {
    Continue,
    Minimized,
    Break,
}

struct DesktopRunState<'a, 'b> {
    app: &'a mut App,
    win_id: WindowId,
    renderer: &'a mut ActiveRenderer<'b>,
    delegate: &'a mut dyn WindowDelegate,
    start: Instant,
    trim_settle_delay: Duration,
    prepared_first: Option<PreparedFirstFrame>,
    last_tick: Instant,
    last_resize_at: Option<Instant>,
    ewma_frame_ms: f64,
    was_active_wait: bool,
    revealed: bool,
    animating: bool,
    should_break: bool,
}

impl DesktopRunState<'_, '_> {
    fn step_modal(&mut self, host: &mut dyn PlatformHost) -> Result<(), EngineError> {
        let _ = self.step_frame_body(host)?;
        Ok(())
    }

    fn step_frame_body(&mut self, host: &mut dyn PlatformHost) -> Result<StepAction, EngineError> {
        if self.was_active_wait {
            self.was_active_wait = false;
            if !host.close_requested() {
                let will_reconfig = host.pending_geometry().is_some_and(|(sz, sc)| {
                    let (pw, ph) = phys_dims_for(sz, sc);
                    self.renderer.as_ref().will_reconfigure_on_resize(pw, ph)
                });
                host.hold_before_input_sample(self.ewma_frame_ms, will_reconfig);
            }
        }

        let inputs = host.drain_inputs();
        let a11y_actions = host.drain_a11y_actions();
        if !inputs.is_empty() || !a11y_actions.is_empty() {
            self.prepared_first = None;
        }
        let input_now_s = self.start.elapsed().as_secs_f64();
        let mut close_from_input = false;
        let host_size = host.size();
        let host_hz = host.refresh_rate_hz();
        let (final_geom, final_scale_event, final_resize_event) = {
            let (window, reactive) = self
                .app
                .window_and_reactive_mut(self.win_id)
                .expect("desktop window");
            window.pacer_mut().set_refresh_rate_hz(host_hz);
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
                        let _ = self.delegate.handle_input(window, reactive, input);
                    }
                    _ => {
                        let _ = self.delegate.handle_input(window, reactive, input);
                    }
                }
            }
            if let Some((size, scale)) = final_geom {
                window.resize(size, scale);
                let (phys_w, phys_h) = phys_dims_for(size, scale);
                self.renderer.as_mut().resize_surface(phys_w, phys_h)?;
                self.last_resize_at = Some(Instant::now());
            }
            for req in a11y_actions {
                let _ = window.handle_a11y_action(req);
            }
            (final_geom, final_scale_event, final_resize_event)
        };
        if final_geom.is_some() {
            let _ = self.app.flush_window_layout(self.win_id);
            let (window, reactive) = self
                .app
                .window_and_reactive_mut(self.win_id)
                .expect("desktop window");
            if let Some(scale) = final_scale_event {
                let _ = self.delegate.handle_input(
                    window,
                    reactive,
                    &InputKind::WindowScaleChanged { scale },
                );
            }
            if let Some((size, scale)) = final_resize_event {
                let _ = self.delegate.handle_input(
                    window,
                    reactive,
                    &InputKind::WindowResized { size, scale },
                );
            }
            let _ = self.app.flush_window_layout(self.win_id);
        }
        if close_from_input || host.close_requested() {
            self.should_break = true;
            return Ok(StepAction::Break);
        }

        self.delegate.set_maximized(host.is_maximized());

        let now = Instant::now();
        let dt_s = now.saturating_duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;

        if !host.is_in_modal_loop()
            && let Some(resized_at) = self.last_resize_at
            && now.saturating_duration_since(resized_at) >= self.trim_settle_delay
        {
            self.renderer.as_mut().trim_idle_resources()?;
            self.last_resize_at = None;
        }

        self.animating = self
            .app
            .window_and_reactive_mut(self.win_id)
            .is_some_and(|(w, r)| self.delegate.tick(w, r, dt_s));

        let mut close_now = false;
        for cmd in self.delegate.drain_host_commands() {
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
                    self.app
                        .window_mut(self.win_id)
                        .expect("desktop window")
                        .set_title(title.as_str());
                }
                HostCommand::SetDarkMode(dark) => host.set_dark_mode(dark),
            }
        }
        if close_now {
            host.close();
            self.should_break = true;
            return Ok(StepAction::Break);
        }

        if host.is_minimized() {
            return Ok(StepAction::Minimized);
        }

        let now_s = self.start.elapsed().as_secs_f64();
        self.renderer
            .as_mut()
            .set_in_modal_loop(host.is_in_modal_loop());
        let outcome = match self.prepared_first.take() {
            Some(prep) if !self.app.window_has_pending_mutation(self.win_id) => self
                .app
                .submit_prepared_first_frame(self.win_id, now_s, prep, self.renderer.as_mut())?,
            _ => self
                .app
                .step_window_with(self.win_id, now_s, dt_s, self.renderer.as_mut())?,
        };
        if outcome.did_render {
            let cpu_ms = outcome.render_stats.frame_time_us as f64 / 1000.0;
            let gpu_ms = self.renderer.as_ref().last_gpu_time_us() / 1000.0;
            let total_ms = (self.start.elapsed().as_secs_f64() - now_s) * 1000.0;
            let frame_ms = cpu_ms.max(gpu_ms).max(total_ms).max(0.1);
            self.ewma_frame_ms = self.ewma_frame_ms * 0.8 + frame_ms * 0.2;
            self.app
                .window_mut(self.win_id)
                .expect("desktop window")
                .pacer_mut()
                .record_rendered(now_s, frame_ms);
            if !self.revealed {
                host.reveal_after_first_present();
                self.revealed = true;
            }
        }

        let window = self.app.window_mut(self.win_id).expect("desktop window");
        let regions = self.delegate.chrome_regions(window);
        let chrome = DesktopApp::compute_chrome_layout(window, &regions);
        host.set_chrome_layout(chrome);
        host.set_cursor(self.delegate.current_cursor());
        host.sync_ime_state(window.focused_editor_ime_snapshot().as_ref());
        host.sync_a11y(window);

        Ok(StepAction::Continue)
    }
}
