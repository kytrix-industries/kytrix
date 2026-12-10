use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use i18n::{Locale, Translate};
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    app::FrameOutcome,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{DomDumpNode, HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::Dispatcher,
    render::RgbaImage,
    tree::{NodeId, WindowId},
};
use ui_kit::{
    kit::{CanvasRoot, UiContext},
    theme::{Density, MarketColorScheme, ThemeConfig, ThemeSignal},
};

use crate::{
    contract::{InstrumentTabWidget, Widget},
    follow::FollowMissingTabPolicy,
    identity::PaneId,
    pane::WorkspaceManager,
    persistence::{
        InstrumentTabSpec, PaneContentSpec, PaneSpec, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::{PickerHandle, ServiceMap, WidgetHost},
    test_support::{assertions, spy::HostSpy},
};

pub struct WidgetTestHarness {
    pub runtime: tokio::runtime::Runtime,
    pub headless: HeadlessApp,
    pub win: WindowId,
    pub host: WidgetHost,
    pub registry: WidgetRegistry,
    pub manager: WorkspaceManager,
    pub spy: Arc<HostSpy>,
    pub primary_pane: PaneId,
}

impl WidgetTestHarness {
    pub fn for_widget<W: Widget>(
        config: W::Config,
        setup_services: impl FnOnce(&tokio::runtime::Handle, &ServiceMap, &mut WidgetHost),
    ) -> Self {
        let mut registry = WidgetRegistry::new();
        registry
            .register_widget::<W>()
            .expect("register widget in harness");
        let encoded = VersionedWidgetConfig::encode(&config).expect("encode widget config");
        let pane_id = PaneId::generate();
        let pane = PaneSpec {
            id: pane_id.clone(),
            content: PaneContentSpec::Widget {
                widget_id: SmolStr::new(W::DESCRIPTOR.id.as_str()),
                config: Some(encoded),
            },
            follow_group: None,
        };
        let ws_id = WorkspaceId::generate();
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            active: Some(ws_id.clone()),
            entries: vec![WorkspaceEntry {
                id: ws_id,
                name: SmolStr::new_static("Test"),
                layout: WorkspaceLayout::Pane { pane },
            }],
        };
        Self::for_workspace(
            registry,
            doc,
            LogicalSize::new(px(1280.0), px(800.0)),
            HeadlessBackend::CpuReference,
            setup_services,
        )
    }

    pub fn for_tabbed_widget<W: InstrumentTabWidget>(
        tabs: Vec<InstrumentTabSpec>,
        active_tab: usize,
        setup_services: impl FnOnce(&tokio::runtime::Handle, &ServiceMap, &mut WidgetHost),
    ) -> Self {
        let mut registry = WidgetRegistry::new();
        registry
            .register_tabbed::<W>()
            .expect("register tabbed widget in harness");
        let pane_id = PaneId::generate();
        let pane = PaneSpec {
            id: pane_id.clone(),
            content: PaneContentSpec::TabbedWidget {
                widget_id: SmolStr::new(W::DESCRIPTOR.id.as_str()),
                tabs,
                active_tab,
            },
            follow_group: None,
        };
        let ws_id = WorkspaceId::generate();
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            active: Some(ws_id.clone()),
            entries: vec![WorkspaceEntry {
                id: ws_id,
                name: SmolStr::new_static("Test"),
                layout: WorkspaceLayout::Pane { pane },
            }],
        };
        Self::for_workspace(
            registry,
            doc,
            LogicalSize::new(px(1280.0), px(800.0)),
            HeadlessBackend::CpuReference,
            setup_services,
        )
    }

    pub fn for_workspace(
        registry: WidgetRegistry,
        document: WorkspacesDocument,
        size: LogicalSize,
        backend: HeadlessBackend,
        setup_services: impl FnOnce(&tokio::runtime::Handle, &ServiceMap, &mut WidgetHost),
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let mut headless = HeadlessApp::new(backend);
        let win = headless
            .create_window("widget-test", size, ScaleFactor::ONE)
            .expect("headless window");
        let dispatcher = Dispatcher::new();
        let i18n_store = Arc::new(i18n_locales::load_embedded().expect("embedded i18n"));
        let translate = Translate::new(i18n_store, Locale::En);
        let spy = Arc::new(HostSpy::new());

        let mut host = {
            let reactive = &mut headless.app.reactive;
            let theme = ThemeSignal::new(reactive, ThemeConfig::default());
            WidgetHost::new(
                reactive,
                runtime.handle().clone(),
                dispatcher,
                theme,
                translate,
            )
        };
        let spy_url = Arc::clone(&spy);
        host.set_open_url(move |url| spy_url.record_open_url(url));
        let spy_clip = Arc::clone(&spy);
        host.set_clipboard_handler(move |text| spy_clip.record_clipboard(text));
        let spy_pick = Arc::clone(&spy);
        host.set_instrument_picker(move |req, on_picked| {
            if let Some(sel) = spy_pick.record_picker_request(req) {
                on_picked(sel);
            }
            PickerHandle::noop()
        });

        let services = Arc::clone(&host.services);
        setup_services(runtime.handle(), &services, &mut host);

        let mut manager = {
            let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("window");
            let theme = host.current_theme(reactive);
            let canvas = {
                let mut ui = UiContext::new(window, theme);
                CanvasRoot::mount(
                    &mut ui,
                    ui_core::style::LayoutStyle::default().column().fill(),
                )
            };
            WorkspaceManager::mount(
                window,
                reactive,
                canvas,
                document,
                &registry,
                &host,
                FollowMissingTabPolicy::PreviewSlot,
            )
        };
        let spy_save = Arc::clone(&spy);
        manager.set_on_save(move |doc| spy_save.record_saved_document(doc));

        let primary_pane = manager
            .stage()
            .pane_ids()
            .first()
            .cloned()
            .expect("workspace has at least one pane");

        let mut this = Self {
            runtime,
            headless,
            win,
            host,
            registry,
            manager,
            spy,
            primary_pane,
        };
        this.pump_frame(16.6);
        this
    }

    pub fn pump_frame(&mut self, dt_ms: f64) -> FrameOutcome {
        self.host.dispatcher.run_pending();
        {
            let (window, reactive) = self
                .headless
                .app
                .window_and_reactive_mut(self.win)
                .expect("window");
            self.manager
                .tick_pending(window, reactive, &self.registry, &self.host);
        }
        let outcome = self
            .headless
            .step_window(self.win, dt_ms)
            .expect("step window");
        self.host.dispatcher.run_pending();
        outcome
    }

    pub fn pump_frames(&mut self, count: usize, dt_ms: f64) -> FrameOutcome {
        let mut last = FrameOutcome::default();
        for _ in 0..count {
            last = self.pump_frame(dt_ms);
        }
        last
    }

    pub fn pump_until_idle(&mut self, max_frames: usize) -> FrameOutcome {
        for _ in 0..max_frames {
            let outcome = self.pump_frame(16.6);
            if outcome.idle {
                return outcome;
            }
        }
        panic!("widget failed to settle to idle within {max_frames} frames");
    }

    pub fn pump_until(&mut self, timeout: Duration, mut pred: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + timeout;
        loop {
            self.pump_frame(16.6);
            if pred(self) {
                return;
            }
            if Instant::now() >= deadline {
                let texts = self.visible_texts();
                panic!(
                    "pump_until timed out after {:?}; visible DOM texts: {:?}",
                    timeout, texts
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn window(&self) -> &ui_core::app::Window {
        self.headless.window(self.win).expect("window")
    }

    pub fn visible_texts(&self) -> Vec<String> {
        assertions::visible_texts(self.window())
    }

    pub fn dom_nodes(&self) -> Vec<DomDumpNode> {
        assertions::dom_nodes(self.window())
    }

    pub fn rect_of(&self, node: NodeId) -> LogicalRect {
        self.window()
            .tree
            .geometry(node)
            .expect("node geometry")
            .world_rect
    }

    pub fn click(&mut self, x: f32, y: f32) {
        self.headless.click(self.win, x, y);
        self.pump_frame(16.6);
    }

    pub fn double_click(&mut self, x: f32, y: f32) {
        self.headless.click(self.win, x, y);
        self.pump_frame(60.0);
        self.headless.click(self.win, x, y);
        self.pump_frame(16.6);
    }

    pub fn click_node(&mut self, node: NodeId) {
        let r = self.rect_of(node);
        let cx = r.origin.x.value() + r.size.width.value() * 0.5;
        let cy = r.origin.y.value() + r.size.height.value() * 0.5;
        self.click(cx, cy);
    }

    pub fn click_text(&mut self, needle: &str) {
        let node = assertions::find_node_by_text(self.window(), needle)
            .unwrap_or_else(|| panic!("no visible text node containing {needle:?}"));
        self.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
    }

    pub fn click_a11y(&mut self, role: accesskit::Role, label_needle: &str) {
        let node =
            assertions::find_node_by_a11y(self.window(), role, label_needle).unwrap_or_else(|| {
                panic!("no visible a11y node with role {role:?} containing {label_needle:?}")
            });
        self.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
    }

    pub fn hover(&mut self, x: f32, y: f32) {
        self.headless.inject_input(
            self.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        self.pump_frame(16.6);
    }

    pub fn hover_node(&mut self, node: NodeId) {
        let r = self.rect_of(node);
        self.hover(
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
    }

    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32), steps: usize) {
        let steps = steps.max(1);
        let start = LogicalPoint::new(px(from.0), px(from.1));
        self.headless.inject_input(
            self.win,
            InputKind::PointerMove {
                position: start,
                modifiers: Modifiers::empty(),
            },
        );
        self.headless.inject_input(
            self.win,
            InputKind::PointerDown {
                position: start,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        self.pump_frame(16.6);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let pos = LogicalPoint::new(
                px(from.0 + (to.0 - from.0) * t),
                px(from.1 + (to.1 - from.1) * t),
            );
            self.headless.inject_input(
                self.win,
                InputKind::PointerMove {
                    position: pos,
                    modifiers: Modifiers::empty(),
                },
            );
            self.pump_frame(16.6);
        }
        let end = LogicalPoint::new(px(to.0), px(to.1));
        self.headless.inject_input(
            self.win,
            InputKind::PointerUp {
                position: end,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        self.pump_frame(16.6);
    }

    pub fn wheel_px(&mut self, x: f32, y: f32, dx: f32, dy: f32, modifiers: Modifiers) {
        self.headless.inject_input(
            self.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(x), px(y)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
                phase: ScrollPhase::Update,
                modifiers,
            },
        );
        self.pump_frame(16.6);
    }

    pub fn key_tap(&mut self, code: KeyCode, modifiers: Modifiers) {
        self.headless.key_tap(self.win, code, modifiers);
        self.pump_frame(16.6);
    }

    pub fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            let s: SmolStr = ch.to_string().into();
            self.headless.inject_input(
                self.win,
                InputKind::Key {
                    code: KeyCode::Unknown(ch as u32),
                    state: KeyState::Down,
                    modifiers: Modifiers::empty(),
                    repeat: false,
                    text: Some(s),
                },
            );
            self.headless.inject_input(
                self.win,
                InputKind::Key {
                    code: KeyCode::Unknown(ch as u32),
                    state: KeyState::Up,
                    modifiers: Modifiers::empty(),
                    repeat: false,
                    text: None,
                },
            );
        }
        self.pump_frame(16.6);
    }

    pub fn set_market_scheme(&mut self, scheme: MarketColorScheme) {
        {
            let (window, reactive) = self
                .headless
                .app
                .window_and_reactive_mut(self.win)
                .expect("window");
            let mut cfg = self.host.theme.get_untracked(reactive).config;
            cfg.market_scheme = scheme;
            self.host.theme.set_config(reactive, cfg);
            self.manager
                .refresh_theme_or_locale(window, reactive, &self.host);
        }
        self.pump_frame(16.6);
    }

    pub fn set_density(&mut self, density: Density) {
        {
            let (window, reactive) = self
                .headless
                .app
                .window_and_reactive_mut(self.win)
                .expect("window");
            let mut cfg = self.host.theme.get_untracked(reactive).config;
            cfg.density = density;
            self.host.theme.set_config(reactive, cfg);
            self.manager
                .refresh_theme_or_locale(window, reactive, &self.host);
        }
        self.pump_frame(16.6);
    }

    pub fn set_reduce_motion(&mut self, enabled: bool) {
        {
            let (window, reactive) = self
                .headless
                .app
                .window_and_reactive_mut(self.win)
                .expect("window");
            let mut cfg = self.host.theme.get_untracked(reactive).config;
            cfg.reduce_motion = enabled;
            self.host.theme.set_config(reactive, cfg);
            self.manager
                .refresh_theme_or_locale(window, reactive, &self.host);
        }
        self.pump_frame(16.6);
    }

    pub fn set_language(&mut self, lang: Locale) {
        {
            let (window, reactive) = self
                .headless
                .app
                .window_and_reactive_mut(self.win)
                .expect("window");
            self.host.language.set_language(reactive, lang);
            self.manager
                .refresh_theme_or_locale(window, reactive, &self.host);
        }
        self.pump_frame(16.6);
    }

    pub fn set_time_zone(&mut self, offset: UtcOffset) {
        {
            let (window, reactive) = self
                .headless
                .app
                .window_and_reactive_mut(self.win)
                .expect("window");
            self.host.set_time_zone(reactive, offset);
            self.manager
                .refresh_theme_or_locale(window, reactive, &self.host);
        }
        self.pump_frame(16.6);
    }

    pub fn set_account(&mut self, account_id: Option<&str>) {
        self.host.account.set(account_id.map(SmolStr::new));
        self.pump_frame(16.6);
    }

    pub fn bump_catalog(&mut self) {
        self.host.catalog.bump();
        self.pump_frame(16.6);
    }

    pub fn resize(&mut self, width: f32, height: f32) {
        self.headless.resize_window(
            self.win,
            LogicalSize::new(px(width), px(height)),
            ScaleFactor::ONE,
        );
        self.pump_frame(16.6);
    }

    pub fn readback(&mut self) -> RgbaImage {
        self.headless.readback(self.win).expect("readback")
    }

    pub fn save_png(&mut self, path: impl AsRef<Path>) {
        self.headless
            .render_and_save_png(self.win, path)
            .expect("save png");
    }

    pub fn run_standard_ui_gates(&mut self) {
        let dark_img = self.readback();
        assertions::assert_not_blank(&dark_img);
        assertions::assert_no_visible_text_overlap(self.window());
        if let Some(container) = self.manager.stage().pane_container(&self.primary_pane) {
            assertions::assert_non_zero_area(self.window(), container);
        }

        self.set_market_scheme(MarketColorScheme::Asia);
        let asia_img = self.readback();
        assertions::assert_not_blank(&asia_img);
        self.set_market_scheme(MarketColorScheme::International);

        self.set_density(Density::Compact);
        let compact_img = self.readback();
        assertions::assert_not_blank(&compact_img);
        self.set_density(Density::Balanced);

        self.set_language(Locale::ZhCn);
        self.set_language(Locale::En);

        self.resize(420.0, 340.0);
        let narrow = self.readback();
        assertions::assert_not_blank(&narrow);
        self.resize(1280.0, 800.0);
    }
}
