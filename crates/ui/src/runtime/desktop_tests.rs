use std::collections::VecDeque;

use accesskit::{Action, ActionRequest, NodeId as A11yNodeId, TreeId};
use smol_str::SmolStr;

use crate::{
    animation::MotionTable,
    app::Window,
    error::{PlatformError, RenderError},
    event::{EditorImeSnapshot, InputKind, KeyCode, KeyState, Modifiers},
    headless::{RenderStats, RgbaImage},
    math::{LogicalSize, ScaleFactor, px},
    platform::types::{ChromeLayout, Clipboard, PlatformHost},
    reactive::ReactiveRuntime,
    render::types::RendererBackend,
    runtime::{
        desktop::DesktopApp,
        types::{
            ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
        },
    },
    scene::DisplayList,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::atlas::GlyphAtlas,
    tree::{FocusPolicy, NodeId},
};

struct MockHost {
    size: LogicalSize,
    scale: ScaleFactor,
    maximized: bool,
    is_minimized: bool,
    in_modal: bool,
    close_requested: bool,
    refresh_hz: f64,
    refresh_hz_steps: VecDeque<f64>,
    close_steps: VecDeque<bool>,
    dispatcher: Dispatcher,
    pump_steps: VecDeque<bool>,
    minimized_steps: VecDeque<bool>,
    modal_steps: VecDeque<bool>,
    sleep_per_wait_ms: u64,
    input_batches: VecDeque<Vec<InputKind>>,
    a11y_batches: VecDeque<Vec<ActionRequest>>,
    opened_urls: Vec<String>,
    clipboard_sets: Vec<String>,
    titles: Vec<String>,
    dark_modes: Vec<bool>,
    cursors: Vec<Cursor>,
    chrome_layouts: Vec<ChromeLayout>,
    minimized: usize,
    toggled_maximize: usize,
    closed: usize,
    waits: Vec<(bool, f64)>,
    hold_samples: Vec<f64>,
}

impl MockHost {
    fn new() -> Self {
        Self {
            size: LogicalSize::new(px(640.0), px(400.0)),
            scale: ScaleFactor::new(1.25),
            maximized: false,
            is_minimized: false,
            in_modal: false,
            close_requested: false,
            refresh_hz: 60.0,
            refresh_hz_steps: VecDeque::new(),
            close_steps: VecDeque::new(),
            dispatcher: Dispatcher::new(),
            pump_steps: VecDeque::new(),
            minimized_steps: VecDeque::new(),
            modal_steps: VecDeque::new(),
            sleep_per_wait_ms: 0,
            input_batches: VecDeque::new(),
            a11y_batches: VecDeque::new(),
            opened_urls: Vec::new(),
            clipboard_sets: Vec::new(),
            titles: Vec::new(),
            dark_modes: Vec::new(),
            cursors: Vec::new(),
            chrome_layouts: Vec::new(),
            minimized: 0,
            toggled_maximize: 0,
            closed: 0,
            waits: Vec::new(),
            hold_samples: Vec::new(),
        }
    }
}

impl PlatformHost for MockHost {
    fn size(&self) -> LogicalSize {
        self.size
    }
    fn scale_factor(&self) -> ScaleFactor {
        self.scale
    }
    fn refresh_rate_hz(&self) -> f64 {
        self.refresh_hz
    }
    fn is_maximized(&self) -> bool {
        self.maximized
    }
    fn is_minimized(&self) -> bool {
        self.is_minimized
    }
    fn close_requested(&self) -> bool {
        self.close_requested
    }
    fn uses_macos_chrome(&self) -> bool {
        false
    }
    fn dispatcher(&self) -> Dispatcher {
        self.dispatcher.clone()
    }
    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        Box::new(String::new())
    }
    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clipboard_sets.push(text.to_owned());
        Ok(())
    }
    fn open_external_url(&mut self, url: &str) {
        self.opened_urls.push(url.to_owned());
    }
    fn set_title(&mut self, title: &str) {
        self.titles.push(title.to_owned());
    }
    fn set_dark_mode(&mut self, dark: bool) {
        self.dark_modes.push(dark);
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursors.push(cursor);
    }
    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.chrome_layouts.push(chrome);
    }
    fn sync_ime_state(&mut self, _snapshot: Option<&EditorImeSnapshot>) {}
    fn sync_a11y(&mut self, window: &mut Window) {
        let _ = window.build_a11y_update();
    }
    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.input_batches.pop_front().unwrap_or_default()
    }
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.a11y_batches.pop_front().unwrap_or_default()
    }
    fn pump(&mut self) -> bool {
        self.dispatcher.run_pending();
        if let Some(min) = self.minimized_steps.pop_front() {
            self.is_minimized = min;
        }
        if let Some(modal) = self.modal_steps.pop_front() {
            self.in_modal = modal;
        }
        if let Some(hz) = self.refresh_hz_steps.pop_front() {
            self.refresh_hz = hz;
        }
        if let Some(cr) = self.close_steps.pop_front() {
            self.close_requested = cr;
        }
        self.pump_steps.pop_front().unwrap_or(false)
    }
    fn minimize(&mut self) {
        self.minimized += 1;
    }
    fn toggle_maximize(&mut self) {
        self.toggled_maximize += 1;
        self.maximized = !self.maximized;
    }
    fn close(&mut self) {
        self.closed += 1;
        self.close_requested = true;
    }
    fn is_in_modal_loop(&self) -> bool {
        self.in_modal
    }
    fn hold_before_input_sample(&mut self, ewma_frame_ms: f64) {
        self.hold_samples.push(ewma_frame_ms);
    }
    fn wait_for_next_frame(&mut self, active: bool, wait_ms: f64) {
        self.waits.push((active, wait_ms));
        if self.sleep_per_wait_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(self.sleep_per_wait_ms));
        }
    }
}

struct MockRenderer {
    renders: usize,
    resizes: Vec<(u32, u32)>,
    trim_calls: usize,
    fence: u64,
    fail_render: bool,
    fail_resize: bool,
    fail_trim: bool,
    gpu_time_us: f64,
}

impl MockRenderer {
    fn new() -> Self {
        Self {
            renders: 0,
            resizes: Vec::new(),
            trim_calls: 0,
            fence: 0,
            fail_render: false,
            fail_resize: false,
            fail_trim: false,
            gpu_time_us: 0.0,
        }
    }
}

impl RendererBackend for MockRenderer {
    fn backend_name(&self) -> &'static str {
        "mock"
    }
    fn resize_surface(&mut self, w: u32, h: u32) -> Result<(), RenderError> {
        if self.fail_resize {
            return Err(RenderError::Surface("resize fail".into()));
        }
        self.resizes.push((w, h));
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        if self.fail_trim {
            return Err(RenderError::Surface("trim fail".into()));
        }
        self.trim_calls += 1;
        Ok(())
    }
    fn last_gpu_time_us(&self) -> f64 {
        self.gpu_time_us
    }
    fn render_frame(
        &mut self,
        _dl: &DisplayList,
        _motion: &MotionTable,
        _atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        if self.fail_render {
            return Err(RenderError::Surface("fail".into()));
        }
        self.renders += 1;
        self.fence += 1;
        Ok(RenderStats {
            draw_calls: 1,
            backend_name: "mock",
            ..Default::default()
        })
    }
    fn render_motion_only(
        &mut self,
        _dl: &DisplayList,
        _motion: &MotionTable,
        _atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.renders += 1;
        self.fence += 1;
        Ok(RenderStats {
            draw_calls: 1,
            backend_name: "mock",
            ..Default::default()
        })
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::Readback("mock".into()))
    }
    fn completed_fence(&self) -> u64 {
        self.fence
    }
}

struct MockDelegate {
    mounted: bool,
    shutdown_called: bool,
    maximized_seen: Vec<bool>,
    drag_node: Option<NodeId>,
    max_node: Option<NodeId>,
    command_batches: VecDeque<Vec<HostCommand>>,
    animating_batches: VecDeque<bool>,
    inputs_seen: usize,
}

impl MockDelegate {
    fn new() -> Self {
        Self {
            mounted: false,
            shutdown_called: false,
            maximized_seen: Vec::new(),
            drag_node: None,
            max_node: None,
            command_batches: VecDeque::new(),
            animating_batches: VecDeque::new(),
            inputs_seen: 0,
        }
    }
}

impl WindowDelegate for MockDelegate {
    fn mount(
        &mut self,
        window: &mut Window,
        _reactive: &mut ReactiveRuntime,
        ctx: &RuntimeContext,
    ) {
        self.mounted = true;
        assert!(!ctx.uses_macos_chrome());
        let _ = ctx.dispatcher().has_pending();
        let root = window.root();
        let _ = window.set_layout_style(root, LayoutStyle::default().row().fill());
        let drag = window
            .create_box(
                root,
                LayoutStyle::default().size(px(200.0), px(34.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let max_btn = window
            .create_box(
                root,
                LayoutStyle::default().size(px(36.0), px(34.0)),
                VisualStyle::default(),
            )
            .unwrap();
        window.set_focus_policy(max_btn, FocusPolicy::TabStop);
        self.drag_node = Some(drag);
        self.max_node = Some(max_btn);
    }
    fn handle_input(
        &mut self,
        window: &mut Window,
        _reactive: &mut ReactiveRuntime,
        input: &InputKind,
    ) -> bool {
        self.inputs_seen += 1;
        window.handle_input(input).handled
    }
    fn tick(&mut self, _window: &mut Window, _reactive: &mut ReactiveRuntime, _dt_s: f64) -> bool {
        self.animating_batches.pop_front().unwrap_or(false)
    }
    fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
        ChromeRegions {
            titlebar_height: 34.0,
            resize_border: 8.0,
            maximize_button: self.max_node,
            drag_nodes: self.drag_node.into_iter().collect(),
        }
    }
    fn current_cursor(&self) -> Cursor {
        Cursor::Pointer
    }
    fn set_maximized(&mut self, maximized: bool) {
        self.maximized_seen.push(maximized);
    }
    fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        self.command_batches.pop_front().unwrap_or_default()
    }
    fn shutdown(&mut self) {
        self.shutdown_called = true;
    }
}

#[test]
fn desktop_app_run_with_host_exercises_commands_inputs_resize_and_pacing() {
    let mut host = MockHost::new();
    host.pump_steps.push_back(true);
    host.pump_steps.push_back(true);
    host.pump_steps.push_back(true);
    host.pump_steps.push_back(true);
    host.input_batches.push_back(vec![InputKind::WindowResized {
        size: LogicalSize::new(px(700.0), px(420.0)),
        scale: ScaleFactor::new(1.5),
    }]);
    host.input_batches.push_back(vec![
        InputKind::WindowResized {
            size: LogicalSize::new(px(720.0), px(440.0)),
            scale: ScaleFactor::new(1.5),
        },
        InputKind::WindowScaleChanged {
            scale: ScaleFactor::new(2.0),
        },
        InputKind::Key {
            code: KeyCode::Tab,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    ]);
    host.a11y_batches.push_back(vec![ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: A11yNodeId(1),
        data: None,
    }]);

    let mut delegate = MockDelegate::new();
    delegate.animating_batches.push_back(true);
    delegate.animating_batches.push_back(true);
    delegate.animating_batches.push_back(false);
    delegate.command_batches.push_back(vec![
        HostCommand::OpenUrl(SmolStr::new_static("https://kytrix.io")),
        HostCommand::CopyClipboard(SmolStr::new_static("BTC")),
        HostCommand::Minimize,
        HostCommand::ToggleMaximize,
        HostCommand::SetTitle(SmolStr::new_static("Updated")),
        HostCommand::SetDarkMode(false),
    ]);
    delegate.command_batches.push_back(vec![]);
    delegate.command_batches.push_back(vec![]);
    delegate
        .command_batches
        .push_back(vec![HostCommand::CloseWindow]);

    let mut renderer = MockRenderer::new();
    let cfg = WindowConfig::default();
    DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate).unwrap();

    assert!(delegate.mounted);
    assert!(delegate.shutdown_called);
    assert_eq!(host.opened_urls, vec!["https://kytrix.io"]);
    assert_eq!(host.clipboard_sets, vec!["BTC"]);
    assert_eq!(host.titles, vec!["Updated"]);
    assert_eq!(host.dark_modes, vec![true, false]);
    assert_eq!(host.minimized, 1);
    assert_eq!(host.toggled_maximize, 1);
    assert_eq!(host.closed, 1);
    assert_eq!(renderer.resizes, vec![(1050, 630), (1440, 880)]);
    assert!(host.waits.iter().any(|&(active, _)| active));
    assert!(host.waits.iter().any(|&(active, _)| !active));
    assert!(!host.chrome_layouts.is_empty());
    assert!(host.chrome_layouts[0].maximize_button_rect.is_some());
    assert_eq!(host.chrome_layouts[0].drag_rects.len(), 1);
    assert!(host.chrome_layouts.iter().any(|c| {
        c.titlebar_height == (34.0 * 1.5_f32).round() as i32 && c.maximize_button_rect.is_some()
    }));
}

#[test]
fn desktop_app_coalesces_resize_burst_and_skips_minimized_rendering() {
    let mut host = MockHost::new();
    host.pump_steps
        .extend([true, true, true, true, true, false]);
    host.minimized_steps
        .extend([false, true, true, false, false]);
    let burst: Vec<InputKind> = (0..50)
        .map(|i| InputKind::WindowResized {
            size: LogicalSize::new(px(300.0 + i as f32), px(200.0 + i as f32)),
            scale: ScaleFactor::ONE,
        })
        .collect();
    host.input_batches.push_back(burst);
    host.input_batches.push_back(vec![]);
    host.input_batches.push_back(vec![]);
    host.input_batches.push_back(vec![]);
    host.input_batches.push_back(vec![]);

    struct MutatingDelegate {
        ticks: usize,
        resizes_seen: usize,
    }

    impl WindowDelegate for MutatingDelegate {
        fn mount(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            if matches!(input, InputKind::WindowResized { .. }) {
                self.resizes_seen += 1;
            }
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.ticks += 1;
            if self.ticks == 2 {
                window.set_clear_color(crate::color::Color::hex(0x112233));
            }
            self.ticks <= 3
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }

    let mut delegate = MutatingDelegate {
        ticks: 0,
        resizes_seen: 0,
    };
    let mut renderer = MockRenderer::new();
    DesktopApp::run_with_host(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut delegate,
    )
    .unwrap();

    assert_eq!(renderer.resizes, vec![(349, 249)]);
    assert_eq!(delegate.resizes_seen, 1);
    assert_eq!(delegate.ticks, 5);
    assert_eq!(renderer.renders, 2);
    assert_eq!(
        host.waits
            .iter()
            .filter(|&&(active, ms)| !active && (ms - 250.0).abs() < 1e-6)
            .count(),
        4
    );
}

#[test]
fn desktop_app_exits_on_close_input_and_pump_exit() {
    let mut host = MockHost::new();
    host.pump_steps.push_back(true);
    host.input_batches
        .push_back(vec![InputKind::CloseRequested]);
    let mut delegate = MockDelegate::new();
    let mut renderer = MockRenderer::new();
    DesktopApp::run_with_host(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut delegate,
    )
    .unwrap();
    assert!(delegate.shutdown_called);
    assert_eq!(delegate.inputs_seen, 1);

    let mut host2 = MockHost::new();
    host2.pump_steps.push_back(false);
    let mut delegate2 = MockDelegate::new();
    let mut renderer2 = MockRenderer::new();
    DesktopApp::run_with_host(
        &mut host2,
        &mut renderer2,
        &WindowConfig::default(),
        &mut delegate2,
    )
    .unwrap();
    assert!(delegate2.shutdown_called);

    let disp = Dispatcher::new();
    assert!(!disp.has_pending());
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w_cb = std::sync::Arc::clone(&wakes);
    disp.attach_waker(std::sync::Arc::new(move || {
        w_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 0);
    disp.post(|| {});
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    disp.detach_waker();
    disp.post(|| {});
    assert!(disp.has_pending());
    assert_eq!(disp.run_pending(), 2);

    let mut host3 = MockHost::new();
    host3.pump_steps.push_back(true);
    let mut delegate3 = MockDelegate::new();
    let mut fail_renderer = MockRenderer::new();
    fail_renderer.fail_render = true;
    assert!(
        DesktopApp::run_with_host(
            &mut host3,
            &mut fail_renderer,
            &WindowConfig::default(),
            &mut delegate3,
        )
        .is_err()
    );

    struct CloseNowDelegate;
    impl WindowDelegate for CloseNowDelegate {
        fn mount(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
        }
        fn handle_input(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _input: &InputKind,
        ) -> bool {
            false
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            false
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            vec![HostCommand::CloseWindow]
        }
        fn shutdown(&mut self) {}
    }
    let cfg_close = WindowConfig {
        title: "kytrix-desktop-run-test".into(),
        size: LogicalSize::new(px(120.0), px(80.0)),
        ..WindowConfig::default()
    };
    #[cfg(target_os = "windows")]
    {
        let _lock = crate::platform::windows::window::WIN32_GUI_TEST_LOCK.lock();
        DesktopApp::run(cfg_close, CloseNowDelegate).unwrap();
    }
    #[cfg(not(target_os = "windows"))]
    let _ = DesktopApp::run(cfg_close, CloseNowDelegate);
}

#[test]
fn desktop_app_flushes_layout_before_resize_input_and_tick_on_same_frame() {
    struct SameFrameLayoutDelegate {
        chart_pane: Option<NodeId>,
        rects_in_resize_input: Vec<f32>,
        rects_in_tick: Vec<(f32, f32)>,
    }

    impl WindowDelegate for SameFrameLayoutDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let root = window.root();
            let _ = window.set_layout_style(root, LayoutStyle::default().row().fill());
            let _sidebar = window
                .create_box(
                    root,
                    LayoutStyle::default().width(px(240.0)).height_percent(1.0),
                    VisualStyle::default(),
                )
                .expect("sidebar");
            let chart = window
                .create_box(
                    root,
                    LayoutStyle::default().flex_grow(1.0).height_percent(1.0),
                    VisualStyle::default(),
                )
                .expect("chart pane");
            self.chart_pane = Some(chart);
        }

        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            if matches!(input, InputKind::WindowResized { .. }) {
                let rect = window
                    .node_geometry(self.chart_pane.expect("chart pane"))
                    .expect("chart geom")
                    .world_rect;
                self.rects_in_resize_input.push(rect.size.width.value());
            }
            window.handle_input(input).handled
        }

        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            let rect = window
                .node_geometry(self.chart_pane.expect("chart pane"))
                .expect("chart geom")
                .world_rect;
            self.rects_in_tick
                .push((rect.size.width.value(), rect.size.height.value()));
            false
        }

        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }

        fn set_maximized(&mut self, _maximized: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }

        fn shutdown(&mut self) {}
    }

    let mut host = MockHost::new();
    host.size = LogicalSize::new(px(800.0), px(600.0));
    host.pump_steps.extend([true, true, true]);
    host.input_batches.push_back(vec![InputKind::WindowResized {
        size: LogicalSize::new(px(800.0), px(600.0)),
        scale: ScaleFactor::ONE,
    }]);
    host.input_batches.push_back(vec![InputKind::WindowResized {
        size: LogicalSize::new(px(1200.0), px(760.0)),
        scale: ScaleFactor::ONE,
    }]);
    host.input_batches.push_back(vec![InputKind::WindowResized {
        size: LogicalSize::new(px(640.0), px(480.0)),
        scale: ScaleFactor::ONE,
    }]);

    let mut renderer = MockRenderer::new();
    let mut delegate = SameFrameLayoutDelegate {
        chart_pane: None,
        rects_in_resize_input: Vec::new(),
        rects_in_tick: Vec::new(),
    };
    let cfg = WindowConfig {
        size: LogicalSize::new(px(800.0), px(600.0)),
        ..WindowConfig::default()
    };

    DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate).expect("run");

    assert_eq!(delegate.rects_in_resize_input, vec![560.0, 960.0, 400.0]);
    assert_eq!(
        delegate.rects_in_tick,
        vec![(560.0, 600.0), (960.0, 760.0), (400.0, 480.0)]
    );
}

#[test]
fn desktop_app_defers_idle_trim_until_modal_ends_and_settle_delay_elapses() {
    use std::time::Duration;

    let mut host = MockHost::new();
    host.sleep_per_wait_ms = 20;
    host.pump_steps.extend([true, true, true, true]);
    host.modal_steps.extend([true, true, false, false]);
    host.input_batches.push_back(vec![InputKind::WindowResized {
        size: LogicalSize::new(px(1400.0), px(900.0)),
        scale: ScaleFactor::ONE,
    }]);
    host.input_batches.push_back(Vec::new());
    host.input_batches.push_back(Vec::new());
    host.input_batches.push_back(Vec::new());

    let mut renderer = MockRenderer::new();
    let mut delegate = MockDelegate::new();
    let cfg = WindowConfig::default();

    DesktopApp::run_with_host_trim(
        &mut host,
        &mut renderer,
        &cfg,
        &mut delegate,
        Duration::from_millis(15),
    )
    .expect("run with trim");

    assert_eq!(renderer.resizes, vec![(1400, 900)]);
    assert_eq!(renderer.trim_calls, 1);
}

#[test]
fn desktop_app_idle_wait_respects_tooltip_timer_deadline_and_standalone_scale_change() {
    use crate::{event::Modifiers, math::LogicalPoint};

    struct TimerDelegate {
        target: Option<NodeId>,
    }

    impl WindowDelegate for TimerDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let root = window.root();
            let node = window
                .create_box(
                    root,
                    LayoutStyle::default().size(px(120.0), px(80.0)),
                    VisualStyle::default(),
                )
                .expect("tooltip target");
            window.set_tooltip(node, Some(SmolStr::new_static("hello")));
            self.target = Some(node);
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            false
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }

    let mut host = MockHost::new();
    host.pump_steps.extend([true, true, true, true, false]);
    host.input_batches.push_back(vec![
        InputKind::WindowScaleChanged {
            scale: ScaleFactor::new(1.5),
        },
        InputKind::PointerMove {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            modifiers: Modifiers::empty(),
        },
    ]);
    host.input_batches.push_back(Vec::new());
    host.input_batches.push_back(Vec::new());
    host.input_batches.push_back(Vec::new());

    let mut renderer = MockRenderer::new();
    let mut delegate = TimerDelegate { target: None };
    let cfg = WindowConfig::default();

    DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate).expect("timer run");
    assert!(
        host.waits
            .iter()
            .any(|&(active, ms)| !active && ms <= 250.0)
    );
}

#[test]
fn desktop_app_delivers_close_requested_and_propagates_resize_trim_errors() {
    let mut host = MockHost::new();
    host.pump_steps.extend([true, true]);
    host.close_steps.extend([false, true]);
    host.input_batches.push_back(vec![]);
    host.input_batches.push_back(vec![
        InputKind::Key {
            code: KeyCode::Tab,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
        InputKind::CloseRequested,
    ]);
    let mut delegate = MockDelegate::new();
    delegate.animating_batches.push_back(true);
    let mut renderer = MockRenderer::new();
    DesktopApp::run_with_host(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut delegate,
    )
    .unwrap();
    assert!(delegate.shutdown_called);
    assert_eq!(delegate.inputs_seen, 2);
    assert!(host.hold_samples.is_empty());

    let mut host_empty_close = MockHost::new();
    host_empty_close.pump_steps.push_back(true);
    host_empty_close.close_requested = true;
    let mut delegate_ec = MockDelegate::new();
    let mut renderer_ec = MockRenderer::new();
    DesktopApp::run_with_host(
        &mut host_empty_close,
        &mut renderer_ec,
        &WindowConfig::default(),
        &mut delegate_ec,
    )
    .unwrap();
    assert!(delegate_ec.shutdown_called);
    assert_eq!(renderer_ec.renders, 0);

    let mut host_rs = MockHost::new();
    host_rs.pump_steps.push_back(true);
    host_rs
        .input_batches
        .push_back(vec![InputKind::WindowResized {
            size: LogicalSize::new(px(800.0), px(500.0)),
            scale: ScaleFactor::ONE,
        }]);
    let mut delegate_rs = MockDelegate::new();
    let mut renderer_rs = MockRenderer::new();
    renderer_rs.fail_resize = true;
    assert!(
        DesktopApp::run_with_host(
            &mut host_rs,
            &mut renderer_rs,
            &WindowConfig::default(),
            &mut delegate_rs,
        )
        .is_err()
    );

    let mut host_tr = MockHost::new();
    host_tr.sleep_per_wait_ms = 20;
    host_tr.pump_steps.extend([true, true]);
    host_tr
        .input_batches
        .push_back(vec![InputKind::WindowResized {
            size: LogicalSize::new(px(900.0), px(500.0)),
            scale: ScaleFactor::ONE,
        }]);
    host_tr.input_batches.push_back(Vec::new());
    let mut delegate_tr = MockDelegate::new();
    let mut renderer_tr = MockRenderer::new();
    renderer_tr.fail_trim = true;
    assert!(
        DesktopApp::run_with_host_trim(
            &mut host_tr,
            &mut renderer_tr,
            &WindowConfig::default(),
            &mut delegate_tr,
            std::time::Duration::from_millis(10),
        )
        .is_err()
    );
}

#[test]
fn desktop_app_updates_refresh_rate_gpu_ewma_caret_wake_and_dispatcher() {
    use crate::{
        text::{edit::TextEditor, shaper::TextContent},
        tree::TextNodeId,
    };

    struct CaretAndDispatchDelegate {
        dispatcher: Option<Dispatcher>,
        tick_count: usize,
        dispatched_ran: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl WindowDelegate for CaretAndDispatchDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            ctx: &RuntimeContext,
        ) {
            self.dispatcher = Some(ctx.dispatcher().clone());
            let r = window.root();
            let ed = window
                .create_text(
                    r,
                    TextNodeId(1),
                    LayoutStyle::default().size(px(160.0), px(24.0)),
                    VisualStyle::default(),
                    TextContent::plain("abc"),
                )
                .unwrap();
            window.set_focus_policy(ed, FocusPolicy::TabStop);
            window.insert_editor(ed, TextEditor::with_text("abc"));
            window.focus_node(ed, false);
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.tick_count += 1;
            if self.tick_count == 2
                && let Some(d) = self.dispatcher.as_ref()
            {
                let flag = std::sync::Arc::clone(&self.dispatched_ran);
                d.post(move || {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                });
            }
            self.tick_count <= 3
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }

    let mut host = MockHost::new();
    host.pump_steps
        .extend([true, true, true, true, true, false]);
    host.refresh_hz_steps
        .extend([60.0, 120.0, 120.0, 120.0, 120.0]);
    host.input_batches.resize(5, Vec::new());

    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut delegate = CaretAndDispatchDelegate {
        dispatcher: None,
        tick_count: 0,
        dispatched_ran: std::sync::Arc::clone(&flag),
    };
    let mut renderer = MockRenderer::new();
    renderer.gpu_time_us = 12_000.0;

    DesktopApp::run_with_host(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut delegate,
    )
    .unwrap();

    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        host.hold_samples.iter().any(|&ewma| ewma > 2.5),
        "expected gpu time to raise ewma_frame_ms: {:?}",
        host.hold_samples
    );
    assert!(
        host.waits
            .iter()
            .any(|&(active, ms)| active && ms <= 1000.0 / 120.0 + 0.5),
        "expected dynamic 120Hz active wait <= 8.8ms: {:?}",
        host.waits
    );
    assert!(
        host.waits
            .iter()
            .any(|&(active, ms)| !active && ms <= 250.0),
        "expected idle caret wake wait: {:?}",
        host.waits
    );
}
