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
    close_requested: bool,
    dispatcher: Dispatcher,
    pump_steps: VecDeque<(bool, Option<(LogicalSize, ScaleFactor)>)>,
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
}

impl MockHost {
    fn new() -> Self {
        Self {
            size: LogicalSize::new(px(640.0), px(400.0)),
            scale: ScaleFactor::new(1.25),
            maximized: false,
            close_requested: false,
            dispatcher: Dispatcher::new(),
            pump_steps: VecDeque::new(),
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
        60.0
    }
    fn is_maximized(&self) -> bool {
        self.maximized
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
    fn pump_with_live_resize(
        &mut self,
        on_resize: &mut dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout,
    ) -> bool {
        if let Some((alive, resize)) = self.pump_steps.pop_front() {
            if let Some((sz, sc)) = resize {
                self.size = sz;
                self.scale = sc;
                let chrome = on_resize(sz, sc);
                self.chrome_layouts.push(chrome);
            }
            alive
        } else {
            false
        }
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
    fn wait_for_next_frame(&mut self, active: bool, wait_ms: f64) {
        self.waits.push((active, wait_ms));
    }
}

struct MockRenderer {
    renders: usize,
    resizes: Vec<(u32, u32)>,
    fence: u64,
    fail_render: bool,
}

impl MockRenderer {
    fn new() -> Self {
        Self {
            renders: 0,
            resizes: Vec::new(),
            fence: 0,
            fail_render: false,
        }
    }
}

impl RendererBackend for MockRenderer {
    fn backend_name(&self) -> &'static str {
        "mock"
    }
    fn resize_surface(&mut self, w: u32, h: u32) {
        self.resizes.push((w, h));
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
    host.pump_steps.push_back((
        true,
        Some((
            LogicalSize::new(px(700.0), px(420.0)),
            ScaleFactor::new(1.5),
        )),
    ));
    host.pump_steps.push_back((true, None));
    host.pump_steps.push_back((true, None));
    host.pump_steps.push_back((true, None));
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
    assert!(renderer.resizes.len() >= 3);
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
fn desktop_app_exits_on_close_input_and_pump_exit() {
    let mut host = MockHost::new();
    host.pump_steps.push_back((true, None));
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
    host2.pump_steps.push_back((false, None));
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
    host3.pump_steps.push_back((true, None));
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
    DesktopApp::run(cfg_close, CloseNowDelegate).unwrap();
    #[cfg(not(target_os = "windows"))]
    let _ = DesktopApp::run(cfg_close, CloseNowDelegate);
}
